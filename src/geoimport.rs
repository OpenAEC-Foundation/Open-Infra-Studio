use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::Path;

use ocs_plugin_api::host::codec::entities::hatch::PolylineEdge;
use ocs_plugin_api::host::codec::entities::{
    Arc, AttachmentPoint, BoundaryEdge, BoundaryPath, Circle, Ellipse, Hatch, HatchPattern, HatchPatternLine, HatchStyleType, Insert, Line, LwPolyline, MText, Point, Polyline3D, Solid, Text,
    TextHorizontalAlignment, TextVerticalAlignment,
};
use ocs_plugin_api::host::codec::types::Transform;
use ocs_plugin_api::host::codec::{Color, EntityType, Handle, LineWeight, Vector2, Vector3};
use serde_json::Value;

use crate::geoexport::{self, GeoFeature, Geom, LayerStyle, Layers, LinetypeDef, P3};
use crate::georest::{self, Frame, REST};
use crate::gis::crs::{self, Transformer};
use crate::gis::files;
use crate::gis::site::Site;
use crate::gis::vector::AreaId;
use crate::identity;
use crate::lang::tr;
use crate::object_data::Part;

#[derive(Clone, Debug, Default)]
pub struct Export {
    pub version: u32,
    pub features: Vec<GeoFeature>,
    pub shape_crs: Option<String>,
    pub position: crs::Position,
    pub frame: Option<Frame>,
    pub layers: Layers,
    pub linetypes: BTreeMap<String, LinetypeDef>,
    pub tables: Vec<String>,
    pub rounding_m: f64,
    pub warnings: Vec<String>,
}

impl Export {
    pub fn layer_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.features {
            if let Some(l) = f.props.get("laag") {
                if !out.contains(l) {
                    out.push(l.clone());
                }
            }
        }
        out
    }
}

const OWN_FIELDS: [&str; 3] = ["laag", "cad_type", "cad_handle"];

fn legacy_fits(f: &GeoFeature, geopackage: bool) -> bool {
    let p = &f.props;
    let handle = p.get("cad_handle").is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c)));
    let kind = p.get("cad_type").map(String::as_str).unwrap_or("");
    let (text, block) = (p.contains_key("tekst"), p.get("blok").is_some_and(|b| !b.is_empty()));
    let point = |is_text: bool, is_block: bool| !geopackage || (text == is_text && block == is_block);
    handle
        && match (&f.geom, kind) {
            (Geom::Point(_) | Geom::Point2D(_), "punt") => point(false, false),
            (Geom::Point(_) | Geom::Point2D(_), "tekst") => point(true, false),
            (Geom::Point(_) | Geom::Point2D(_), "symbool") => point(false, true),
            (Geom::Line(v), "lijn") => v.len() == 2,
            (Geom::Line(v), "boog") => arc_through(v).is_some() && (!geopackage || sampled_arc(v)),
            (Geom::Line(_), "polylijn" | "ellips" | "spline") => true,
            (Geom::Polygon(r), "arcering") => !r.is_empty(),
            (Geom::Polygon(r), "vlak") => r.len() == 1 && r[0].len() == 5,
            (Geom::Polygon(r), "cirkel") => r.len() == 1 && open_ring(&r[0]).len() >= 3 && (!geopackage || sampled_arc(&open_ring(&r[0]))),
            (Geom::Polygon(r), "polylijn" | "ellips") => r.len() == 1,
            _ => false,
        }
}

fn arc_through(v: &[P3]) -> Option<([f64; 2], f64)> {
    let (a, b, c) = (v.first()?, v.get(v.len() / 2)?, v.last()?);
    (v.len() >= 3).then(|| circumcircle([a[0], a[1]], [b[0], b[1]], [c[0], c[1]])).flatten()
}

fn sampled_arc(v: &[P3]) -> bool {
    let Some((c, r)) = arc_through(v) else { return false };
    let tol = 1e-4 * r;
    let step = |a: &P3, b: &P3| (b[0] - a[0]).hypot(b[1] - a[1]);
    let first = step(&v[0], &v[1]);
    first <= 2.0 * r * 2.5f64.to_radians().sin() + tol
        && v.iter().all(|p| ((p[0] - c[0]).hypot(p[1] - c[1]) - r).abs() <= tol)
        && v.windows(2).all(|w| (step(&w[0], &w[1]) - first).abs() <= tol)
}

fn checked(mut out: Export, fits: bool, marker: Option<&Value>) -> Option<Export> {
    if out.version == 0 && !fits {
        return None;
    }
    if out.version >= 1 {
        let optional_z = marker.is_some_and(|m| m["punt_z_optioneel"] == true);
        for feature in &mut out.features {
            restore_survey_height(feature, optional_z);
        }
    }
    Some(out)
}

fn restore_survey_height(f: &mut GeoFeature, optional_z: bool) {
    if f.props.get("cad_type").map(String::as_str) != Some("punt") {
        return;
    }
    let layer = f.props.get("laag").map(String::as_str).unwrap_or("");
    let fields = f.props.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    let record = crate::object_data::PointRecord::read(layer, fields);
    if !record.is_survey() {
        return;
    }
    let (xy, original) = match f.geom {
        Geom::Point2D(xy) => (xy, None),
        Geom::Point([x, y, z]) => ([x, y], Some(z)),
        _ => return,
    };
    let height = if optional_z { original } else { record.legacy_height_m(original) };
    f.geom = Geom::point(xy, height);
    for (key, value) in [("x", xy[0]), ("y", xy[1])] {
        let recorded = f.props.get(key).and_then(|v| v.parse::<f64>().ok());
        if recorded.is_some_and(|r| (r - value).abs() > 0.0005) {
            f.props.insert(key.into(), format!("{value:.3}"));
        }
    }
    let recorded = f.props.get("z").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
    match height {
        None if recorded.is_some() => {
            f.props.remove("z");
        }
        Some(0.0) if optional_z && recorded != Some(0.0) => {
            f.props.insert("z".into(), "0.000".into());
        }
        Some(z) if recorded.map_or(z != 0.0, |h| (h - z).abs() > 0.0005) => {
            f.props.insert("z".into(), format!("{z:.3}"));
        }
        _ => {}
    }
}

pub fn read(path: &Path, crs: &str) -> Result<Option<Export>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut x = match ext.as_str() {
        "gpkg" => read_geopackage(path, crs)?,
        "geojson" | "json" => read_geojson(&std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?, crs)?,
        _ => None,
    };
    if let Some(x) = &mut x {
        x.features.sort_by_key(|f| {
            let set = f.props.get(geoexport::CAD_EXTRA).and_then(|x| serde_json::from_str::<Value>(x).ok()).and_then(|x| x["volgorde"].as_str().map(str::to_string));
            set.as_deref().or(f.props.get("cad_handle").map(String::as_str)).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(u64::MAX)
        });
    }
    Ok(x)
}

fn our_marker(v: Option<Value>) -> Option<Value> {
    v.filter(|m| m["formaat"] == geoexport::FORMAT)
}

fn linetypes_of(marker: &Value) -> BTreeMap<String, LinetypeDef> {
    marker["lijntypen"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(name, d)| {
                    Some((name.clone(), LinetypeDef {
                        description: d["omschrijving"].as_str().unwrap_or("").to_string(),
                        pattern: d["patroon"].as_array()?.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>()?,
                        simplified: d["vereenvoudigd"].as_bool().unwrap_or(false),
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn layers_of(marker: &Value) -> Layers {
    marker["lagen"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(name, s)| {
                    Some((name.clone(), LayerStyle {
                        color: s["kleur"].as_str()?.to_string(),
                        linetype: s["lijntype"].as_str().unwrap_or("").to_string(),
                        lineweight: s["lijndikte"].as_i64().map(|v| v as i16),
                    }))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn value_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn read_geopackage(path: &Path, crs: &str) -> Result<Option<Export>, String> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
    let marker = our_marker(
        db.query_row("SELECT metadata FROM gpkg_metadata WHERE md_standard_uri = ?1 ORDER BY id LIMIT 1", [geoexport::MARKER_URI], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok()),
    );
    let tables = files::gpkg_tables(&db)?;
    let columns = |table: &str| -> Result<Vec<String>, String> {
        let st = db.prepare(&format!("SELECT * FROM {} LIMIT 0", files::sql_name(table))).map_err(err)?;
        Ok(st.column_names().into_iter().map(str::to_string).collect())
    };
    if marker.is_none() {
        if tables.is_empty() {
            return Ok(None);
        }
        for (t, _, _) in &tables {
            let cols = columns(t)?;
            if !OWN_FIELDS.iter().all(|f| cols.iter().any(|c| c == f)) {
                return Ok(None);
            }
        }
    }
    let mut out = Export {
        version: marker.as_ref().and_then(|m| m["versie"].as_u64()).unwrap_or(0) as u32,
        shape_crs: marker.as_ref().and_then(|m| m["crs"].as_str()).map(str::to_string),
        frame: marker.as_ref().and_then(Frame::read),
        layers: marker.as_ref().map(layers_of).unwrap_or_default(),
        linetypes: marker.as_ref().map(linetypes_of).unwrap_or_default(),
        tables: tables.iter().map(|t| t.0.clone()).collect(),
        ..Default::default()
    };
    let mut fits = true;
    let mut read = Vec::new();
    let mut survey = SurveyShifts::default();
    for (table, geom_col, srs) in &tables {
        let from = files::gpkg_crs(&db, *srs).map_err(|said| said.question(table, Some(&format!("GIS_FILE_IMPORT \"{}\"", path.display())), crs))?;
        let survey_crs = files::gpkg_epsg(&db, *srs);
        let shift = Shift::new(from.as_deref().unwrap_or(crs), crs)?;
        let renamed = marker.as_ref().and_then(|m| m["kolommen"][table.as_str()].as_object().cloned()).unwrap_or_default();
        let mut st = db.prepare(&format!("SELECT * FROM {}", files::sql_name(table))).map_err(err)?;
        let names: Vec<String> = st.column_names().into_iter().map(str::to_string).collect();
        let mut rows = st.query([]).map_err(err)?;
        let mut row_index = 0;
        let mut table_rows = Vec::new();
        while let Some(row) = rows.next().map_err(err)? {
            row_index += 1;
            let mut props = BTreeMap::new();
            let mut shapes = None;
            for (i, n) in names.iter().enumerate() {
                let v = row.get_ref(i).map_err(err)?;
                if n.eq_ignore_ascii_case(geom_col) {
                    if let ValueRef::Blob(b) = v {
                        shapes = Some(files::gpkg_shapes(b));
                    }
                    continue;
                }
                if n == "fid" {
                    continue;
                }
                let text = match v {
                    ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                    ValueRef::Integer(x) => x.to_string(),
                    ValueRef::Real(x) => x.to_string(),
                    ValueRef::Null | ValueRef::Blob(_) => continue,
                };
                let key = renamed.get(n).and_then(Value::as_str).unwrap_or(n.as_str()).to_string();
                props.insert(key, text);
            }
            let where_ = format!("GeoPackage: {} {table}, {} {row_index}", tr("laag", "layer"), tr("rij", "row"));
            match shapes {
                Some(Ok(s)) => {
                    let geoms = geoms_of(s);
                    if geoms.is_empty() {
                        out.warnings.push(format!("{where_} {}: {}", tr("overgeslagen", "skipped"), tr("lege geometrie", "empty geometry")));
                    }
                    let check = match &geoms[..] {
                        [g] => geoexport::shape_check(g),
                        _ => String::new(),
                    };
                    without_edited_positions(&check, &mut props);
                    let survey_from = is_survey(&props).then(|| survey.need(survey_crs.as_deref(), table));
                    for geom in geoms {
                        let f = GeoFeature { geom, props: props.clone() };
                        fits &= marker.is_some() || legacy_fits(&f, true);
                        table_rows.push((where_.clone(), survey_from.clone(), f));
                    }
                }
                Some(Err(e)) => out.warnings.push(format!("{where_} {}: {e}", tr("overgeslagen", "skipped"))),
                None => out.warnings.push(format!("{where_} {}: {}", tr("overgeslagen", "skipped"), tr("geen geometrie", "no geometry"))),
            }
        }
        read.push((from, shift, table_rows));
    }
    let survey = survey.build(crs)?;
    let mut origins = Origins::default();
    for (from, shift, rows) in &read {
        for (where_, survey_from, f) in rows {
            let (from, to_drawing) = survey_from.as_ref().map_or((from.as_deref(), shift), |from| (Some(from.as_str()), &survey[from]));
            origins.add(from, to_drawing);
            out.features.push(GeoFeature { geom: to_drawing.geom(f.geom.clone()).map_err(|e| format!("{where_}: {e}"))?, props: f.props.clone() });
        }
    }
    out.position = origins.position(crs);
    Ok(checked(out, fits, marker.as_ref()))
}

struct Shift(Option<Transformer>);

#[derive(Default)]
struct Origins<'a>(Vec<(Option<&'a str>, Vec<&'a Shift>, usize)>);

impl<'a> Origins<'a> {
    fn add(&mut self, from: Option<&'a str>, shift: &'a Shift) {
        let known = self.0.iter().position(|(system, ..)| *system == from);
        let at = known.unwrap_or_else(|| {
            self.0.push((from, Vec::new(), 0));
            self.0.len() - 1
        });
        let (_, shifts, objects) = &mut self.0[at];
        *objects += 1;
        if !shifts.iter().any(|known| std::ptr::eq(*known, shift)) {
            shifts.push(shift);
        }
    }

    fn position(self, to: &str) -> crs::Position {
        let several = self.0.len() > 1;
        let mut position = crs::Position::default();
        for (from, shifts, objects) in self.0 {
            let conversions: Vec<&Transformer> = shifts.into_iter().filter_map(|shift| shift.0.as_ref()).collect();
            let own = crs::Position::after(from, to, &conversions);
            position.include(if several { own.of_objects(objects) } else { own });
        }
        position
    }
}

impl Shift {
    fn new(from: &str, to: &str) -> Result<Shift, String> {
        if from.eq_ignore_ascii_case(to) {
            return Ok(Shift(None));
        }
        crate::gis::crs::ensure(from)?;
        crate::gis::crs::ensure(to)?;
        Ok(Shift(Some(Transformer::new(from, to)?)))
    }

    fn local(&self, p: [f64; 2], from_unit: f64, to_unit: f64) -> (f64, f64) {
        let Some(t) = &self.0 else { return (1.0, 0.0) };
        let step = 1.0 / from_unit;
        let (Ok(o), Ok(x), Ok(y)) = (t.apply(p), t.apply([p[0] + step, p[1]]), t.apply([p[0], p[1] + step])) else { return (1.0, 0.0) };
        let k = ((x[0] - o[0]).hypot(x[1] - o[1]) + (y[0] - o[0]).hypot(y[1] - o[1])) * to_unit / 2.0;
        let gamma = (x[1] - o[1]).atan2(x[0] - o[0]);
        if k.is_finite() && k > 0.0 && gamma.is_finite() {
            (k, gamma)
        } else {
            (1.0, 0.0)
        }
    }

    fn xy(&self, p: [f64; 2]) -> Result<[f64; 2], String> {
        match &self.0 {
            None => Ok(p),
            Some(t) => t.apply(p),
        }
    }

    fn apply(&self, [x, y, z]: P3) -> Result<P3, String> {
        let [x, y] = self.xy([x, y])?;
        Ok([x, y, z])
    }

    fn geom(&self, g: Geom) -> Result<Geom, String> {
        let line = |v: Vec<P3>| v.into_iter().map(|p| self.apply(p)).collect::<Result<Vec<_>, _>>();
        Ok(match g {
            Geom::Point2D(p) => Geom::Point2D(self.xy(p)?),
            Geom::Point(p) => Geom::Point(self.apply(p)?),
            Geom::Line(v) => Geom::Line(line(v)?),
            Geom::Polygon(r) => Geom::Polygon(r.into_iter().map(line).collect::<Result<Vec<_>, _>>()?),
        })
    }
}

fn is_survey(props: &BTreeMap<String, String>) -> bool {
    props.get(crate::survey::KIND).is_some_and(|k| k == "survey")
}

#[derive(Default)]
struct SurveyShifts {
    from: BTreeSet<String>,
    unidentified: Option<String>,
}

impl SurveyShifts {
    fn need(&mut self, from: Option<&str>, place: &str) -> String {
        match from {
            Some(from) => {
                self.from.insert(from.to_owned());
                from.to_owned()
            }
            None => {
                self.unidentified.get_or_insert_with(|| place.to_owned());
                String::new()
            }
        }
    }

    fn refused(e: String) -> String {
        format!("{} · {e}", tr("Meetpunten in deze export", "Survey points in this export"))
    }

    fn build(self, to: &str) -> Result<BTreeMap<String, Shift>, String> {
        let refused = Self::refused;
        if let Some(place) = self.unidentified {
            return Err(refused(format!("{place} · {}", tr(
                "Het bestand noemt het coördinatenstelsel van deze punten niet met een EPSG-code. Zet ze terug vanuit een export met die code erin.",
                "The file does not name the coordinate system of these points by an EPSG code. Restore them from an export that names it."))));
        }
        self.from.into_iter().map(|from| {
            let shift = Transformer::within(&from, to, crate::gis::crs::SURVEY_GRADE).map_err(refused)?;
            Ok((from, Shift(Some(shift))))
        }).collect()
    }
}

fn geoms_of(s: files::MeasuredShapes) -> Vec<Geom> {
    let points = s.points.into_iter().map(|(xy, z)| Geom::point(xy, z));
    let line = |line: Vec<files::Measured>| line.into_iter().map(files::level_where_unknown).collect();
    let polygon = |rings: Vec<Vec<files::Measured>>| Geom::Polygon(rings.into_iter().map(line).collect());
    points.chain(s.lines.into_iter().map(line).map(Geom::Line)).chain(s.polygons.into_iter().map(polygon)).collect()
}

fn read_geojson(bytes: &[u8], crs: &str) -> Result<Option<Export>, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("GeoJSON: {e}"))?;
    let marker = our_marker(v.get("openinfra").cloned());
    let Some(list) = v["features"].as_array() else { return Ok(None) };
    if marker.is_none() {
        let ours = v["name"] == "Open Infra" && !list.is_empty() && list.iter().all(|f| OWN_FIELDS.iter().all(|k| f["properties"].get(*k).is_some()));
        if !ours {
            return Ok(None);
        }
    }
    let height = v["openaec:project_z_property"].as_str().map(str::to_string);
    let shift = Shift::new("EPSG:4326", crs)?;
    let mut out = Export {
        version: marker.as_ref().and_then(|m| m["versie"].as_u64()).unwrap_or(0) as u32,
        shape_crs: marker.as_ref().and_then(|m| m["crs"].as_str()).map(str::to_string),
        frame: marker.as_ref().and_then(Frame::read),
        layers: marker.as_ref().map(layers_of).unwrap_or_default(),
        linetypes: marker.as_ref().map(linetypes_of).unwrap_or_default(),
        ..Default::default()
    };
    let precise_from = out.shape_crs.clone().filter(|_| out.version >= 1);
    let precise = match &precise_from {
        Some(from) => Some(Shift::new(from, crs)?),
        None => None,
    };
    let mut survey = SurveyShifts::default();
    let public = files::geojson_crs(&v);
    if public.unread_crs.is_some() { return Ok(None); }
    let public_crs = crate::survey::coordinate_crs(&public, None, None);
    let mut read = Vec::with_capacity(list.len());
    for f in list {
        let is_survey = f["properties"][crate::survey::KIND] == "survey";
        let mut props: BTreeMap<String, String> = f["properties"]
            .as_object()
            .map(|m| m.iter().filter(|(k, _)| Some(k.as_str()) != height.as_deref()).filter_map(|(k, v)| {
                let text = if is_survey && k.starts_with(crate::survey::FIELD) {
                    crate::survey::stored_value(v)
                } else {
                    value_text(v)?
                };
                Some((k.clone(), text))
            }).collect())
            .unwrap_or_default();
        without_edited_positions(&geoexport::geometry_check(&f["geometry"]), &mut props);
        let surveyed = match is_survey.then(|| precise_from.as_deref().and_then(|_| precise_geometry(f, &props))) {
            None => None,
            Some(Some(exact)) => Some((survey.need(precise_from.as_deref(), "GeoJSON"), Some(exact))),
            Some(None) => {
                let from = public_crs.as_deref().map_err(|e| SurveyShifts::refused(format!("GeoJSON · {e}")))?;
                Some((survey.need(Some(from), "GeoJSON"), None))
            }
        };
        read.push((f, props, surveyed));
    }
    let survey = survey.build(crs)?;
    let mut all_precise = true;
    let mut origins = Origins::default();
    for (i, (f, props, surveyed)) in read.iter().enumerate() {
        let z = height.as_ref().map(|h| &f["properties"][h]).unwrap_or(&Value::Null);
        let (geoms, from, used) = match surveyed {
            Some((from, exact)) => {
                all_precise &= exact.is_some();
                let geoms = geojson_geom(exact.as_ref().unwrap_or(&f["geometry"]), z, &survey[from]);
                (Ok(geoms.map_err(|e| format!("GeoJSON: {} {}: {e}", tr("object", "feature"), i + 1))?), Some(from.as_str()), &survey[from])
            }
            None => {
                let exact = precise.as_ref().and_then(|to_drawing| precise_geometry(f, props).and_then(|g| geojson_geom(&g, z, to_drawing).ok()));
                all_precise &= exact.is_some();
                let (from, used) = precise.as_ref().filter(|_| exact.is_some()).map_or((Some("EPSG:4326"), &shift), |precise| (precise_from.as_deref(), precise));
                (exact.map(Ok).unwrap_or_else(|| geojson_geom(&f["geometry"], z, &shift)), from, used)
            }
        };
        match geoms {
            Ok(geoms) if !geoms.is_empty() => {
                origins.add(from, used);
                out.features.extend(geoms.into_iter().map(|geom| GeoFeature { geom, props: props.clone() }));
            }
            Ok(_) => out.warnings.push(format!("GeoJSON: {} {}: {}", tr("object", "feature"), i + 1, tr("geen tekenbare geometrie", "no drawable geometry"))),
            Err(e) => out.warnings.push(format!("GeoJSON: {} {}: {e}", tr("object", "feature"), i + 1)),
        }
    }
    if !all_precise {
        out.rounding_m = GEOJSON_ROUNDING_M;
    }
    out.position = origins.position(crs);
    let fits = out.features.iter().all(|f| legacy_fits(f, false));
    Ok(checked(out, fits, marker.as_ref()))
}

const GEOJSON_ROUNDING_M: f64 = 5e-3;

fn without_edited_positions(check: &str, props: &mut BTreeMap<String, String>) {
    let Some(mut extra) = props.get(geoexport::CAD_EXTRA).and_then(|s| serde_json::from_str::<Value>(s).ok()) else { return };
    match extra["xy_controle"].as_str() {
        Some(kept) if kept != check => {}
        _ => return,
    }
    without_positions(&mut extra);
    props.insert(geoexport::CAD_EXTRA.to_string(), extra.to_string());
}

pub(crate) fn without_shape_positions(shape: &mut Value) {
    let Some(shape) = shape.as_object_mut() else { return };
    if shape.contains_key("uitlijnpunt") && !shape.contains_key("uitlijnverschil") {
        shape.remove("uitlijning");
    }
    for k in ["punten", "middelpunt", "uitlijnpunt"] {
        shape.remove(k);
    }
}

fn without_positions(extra: &mut Value) {
    if let Some(shape) = extra.get_mut("vorm") {
        without_shape_positions(shape);
    }
    for hole in extra.get_mut(geoexport::HOLES).and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(mut own) = hole[geoexport::CAD_EXTRA].as_str().and_then(|t| serde_json::from_str(t).ok()) else { continue };
        without_positions(&mut own);
        hole[geoexport::CAD_EXTRA] = Value::String(own.to_string());
    }
    if let Some(rest) = extra.get_mut(REST) {
        georest::without_shape(rest, true);
    }
}

fn precise_geometry(f: &Value, props: &BTreeMap<String, String>) -> Option<Value> {
    let extra: Value = serde_json::from_str(props.get(geoexport::CAD_EXTRA)?).ok()?;
    if extra["xy_controle"].as_str()? != geoexport::geometry_check(&f["geometry"]) || !same_nesting(&extra["xy"], &f["geometry"]["coordinates"]) {
        return None;
    }
    Some(serde_json::json!({"type": f["geometry"]["type"], "coordinates": extra["xy"]}))
}

fn same_nesting(xy: &Value, public: &Value) -> bool {
    match (xy.as_array(), public.as_array()) {
        (Some(x), Some(p)) if p.first().is_some_and(Value::is_array) => x.len() == p.len() && x.iter().zip(p).all(|(x, p)| same_nesting(x, p)),
        (Some(x), Some(_)) => x.len() == 2 && x.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
        _ => false,
    }
}

fn geojson_geom(g: &Value, z: &Value, shift: &Shift) -> Result<Vec<Geom>, String> {
    let pos = |c: &Value, z: &Value| -> Result<([f64; 2], Option<f64>), String> {
        let a = c.as_array().ok_or(tr("ongeldige coördinaat", "invalid coordinate"))?;
        let (x, y) = (a.first().and_then(Value::as_f64).ok_or(tr("ongeldige x", "invalid x"))?, a.get(1).and_then(Value::as_f64).ok_or(tr("ongeldige y", "invalid y"))?);
        Ok((shift.xy([x, y])?, z.as_f64().or_else(|| a.get(2).and_then(Value::as_f64))))
    };
    let point = |c: &Value, z: &Value| pos(c, z).map(|(xy, z)| Geom::point(xy, z));
    let line = |c: &Value, z: &Value| -> Result<Vec<P3>, String> {
        c.as_array().ok_or(tr("ongeldige lijn", "invalid line"))?.iter().enumerate().map(|(i, p)| {
            let ([x, y], h) = pos(p, &z[i])?;
            Ok([x, y, h.unwrap_or(0.0)])
        }).collect()
    };
    let rings = |c: &Value, z: &Value| -> Result<Vec<Vec<P3>>, String> {
        c.as_array().ok_or(tr("ongeldig vlak", "invalid polygon"))?.iter().enumerate().map(|(i, r)| line(r, &z[i])).collect()
    };
    let c = &g["coordinates"];
    Ok(match g["type"].as_str() {
        Some("Point") => vec![point(c, z)?],
        Some("LineString") => vec![Geom::Line(line(c, z)?)],
        Some("Polygon") => vec![Geom::Polygon(rings(c, z)?)],
        Some("MultiPoint") => c.as_array().into_iter().flatten().enumerate().map(|(i, p)| point(p, &z[i])).collect::<Result<_, _>>()?,
        Some("MultiLineString") => c.as_array().into_iter().flatten().enumerate().map(|(i, l)| line(l, &z[i]).map(Geom::Line)).collect::<Result<_, _>>()?,
        Some("MultiPolygon") => c.as_array().into_iter().flatten().enumerate().map(|(i, r)| rings(r, &z[i]).map(Geom::Polygon)).collect::<Result<_, _>>()?,
        _ => Vec::new(),
    })
}

pub(crate) fn carried_over(features: Vec<GeoFeature>, own: &Site, site: &Site, unit_factor: f64) -> Result<Rebuilt, String> {
    let shift = Shift::new(&own.crs, &site.crs)?;
    let mut x = Export { version: geoexport::FORMAT_VERSION, shape_crs: Some(own.crs.clone()), frame: Some(Frame { site: own.clone(), unit_factor }), ..Default::default() };
    for feature in features {
        x.features.push(GeoFeature { geom: shift.geom(feature.geom)?, props: feature.props });
        restore_survey_height(x.features.last_mut().unwrap(), true);
    }
    entities(&x, site, unit_factor, "", 1.0, &mut |_| true)
}

#[derive(Debug, Default)]
pub struct Rebuilt {
    pub entities: Vec<EntityType>,
    pub exported_from: Vec<Option<Handle>>,
    pub without_block: usize,
    pub approximated: usize,
    pub circles_as_polylines: usize,
    pub warnings: Vec<String>,
}

pub fn entities(x: &Export, site: &Site, unit_factor: f64, fallback_layer: &str, text_m: f64, block: &mut dyn FnMut(&str) -> bool) -> Result<Rebuilt, String> {
    let f = unit_factor.max(1e-9);
    let shape_crs = x.shape_crs.as_deref().unwrap_or(&site.crs);
    let shift = Shift::new(shape_crs, &site.crs)?;
    let back = Shift::new(&site.crs, shape_crs)?;
    let exact = shift.0.is_none();
    let site_unit = site.drawing_metres_per_unit();
    let shape_unit = if exact {
        site_unit
    } else {
        crs::plane_unit_in_metres(shape_crs)
    };
    let mut out = Rebuilt::default();
    let rings = x.features.iter().flat_map(rings_apart);
    let mut outer = None;
    for (nth, feat) in rings {
        let feat = feat.as_ref();
        if let Some((0, _)) = nth {
            outer = None;
        }
        let extra = if x.version >= 1 { feat.props.get(geoexport::CAD_EXTRA).and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null) } else { Value::Null };
        let b = Builder { site, f, site_unit, shape_unit, shift: &shift, back: &back, exact, from: x.frame.as_ref(), version: x.version, feat, extra, text_m, rounding_m: x.rounding_m };
        match b.placed(block) {
            Some(Placed { entity: mut e, block: kept_block, moved }) => {
                let kind = b.prop("cad_type").unwrap_or("");
                if kept_block.is_none() && kind == "symbool" {
                    out.without_block += 1;
                }
                if !exact && (!b.shape().is_null() || georest::holds_whole_shape(b.rest()) || matches!(kind, "boog" | "cirkel" | "ellips" | "tekst" | "symbool" | "arcering")) {
                    out.approximated += 1;
                }
                if kind == "cirkel" && !matches!(e, EntityType::Circle(_)) {
                    out.circles_as_polylines += 1;
                }
                b.style(&mut e, fallback_layer, kept_block.is_none());
                georest::complete(b.rest(), &mut e);
                if let Some(moved) = moved {
                    e.as_entity_mut().apply_transform(&moved);
                }
                if let Some(alignment) = b.alignment_with_its_records(&e, shape_crs) {
                    e = alignment;
                }
                if !exact && crate::civiel::herkomst::came_in(&e, shape_crs) {
                    crate::civiel::herkomst::now_in_the_project(&mut e, site);
                }
                match (nth, outer) {
                    (Some((0, new)), _) => {
                        let area = match Part::of(&e) {
                            Some(Part::Outline(kept)) => kept,
                            _ => new,
                        };
                        Part::Outline(area).mark(&mut e);
                        outer = Some((identity::join_ring(&mut e, None, 0), area));
                    }
                    (Some((n, _)), Some((of, area))) => {
                        identity::join_ring(&mut e, Some(of), n);
                        Part::Hole(area).mark(&mut e);
                    }
                    _ => {}
                }
                out.entities.push(e);
                out.exported_from.push(b.prop("cad_handle").and_then(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from));
            }
            None => out.warnings.push(format!(
                "{} {} ({}): {}",
                feat.props.get("cad_type").map(String::as_str).unwrap_or("?"),
                feat.props.get("cad_handle").map(String::as_str).unwrap_or(""),
                feat.props.get("laag").map(String::as_str).unwrap_or(fallback_layer),
                tr("geometrie past niet bij de soort", "geometry does not fit the kind")
            )),
        }
    }
    Ok(out)
}

fn rings_apart(f: &GeoFeature) -> Vec<(Option<(u32, AreaId)>, Cow<'_, GeoFeature>)> {
    let filled = matches!(f.props.get("cad_type").map(String::as_str), Some("arcering" | "vlak"));
    let rings = match &f.geom {
        Geom::Polygon(r) if r.len() > 1 && !filled => r,
        _ => return vec![(None, Cow::Borrowed(f))],
    };
    let own = Some(geoexport::holes_of(&f.props)).filter(|own| own.len() < rings.len()).unwrap_or_default();
    let props = |i: usize| match i.checked_sub(1) {
        None => f.props.clone(),
        Some(hole) => own.get(hole).cloned().unwrap_or_else(|| added_hole(&f.props)),
    };
    let area = AreaId::of(&rings.iter().map(|r| r.iter().map(|p| [p[0], p[1]]).collect()).collect::<Vec<_>>()).of_object(f.props.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()]));
    rings.iter().enumerate().map(|(i, r)| (Some((i as u32, area)), Cow::Owned(GeoFeature { geom: Geom::Polygon(vec![r.clone()]), props: props(i) }))).collect()
}

fn added_hole(outer: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut props = outer.clone();
    props.insert("cad_type".into(), "polylijn".into());
    if let Some(Value::Object(mut extra)) = outer.get(geoexport::CAD_EXTRA).and_then(|t| serde_json::from_str(t).ok()) {
        extra.retain(|k, _| ["kleur", "lijntype", "lijndikte", "lijntypeschaal", "attributen"].contains(&k.as_str()));
        props.insert(geoexport::CAD_EXTRA.into(), Value::Object(extra).to_string());
    }
    props
}

pub(crate) fn rebuilt_in_place(feat: &GeoFeature, extra: Value, site: &Site, unit_factor: f64) -> (Option<EntityType>, Value) {
    let here = Shift(None);
    let site_unit = site.drawing_metres_per_unit();
    let b = Builder { site, f: unit_factor, site_unit, shape_unit: site_unit, shift: &here, back: &here, exact: true, from: None, version: geoexport::FORMAT_VERSION, feat, extra, text_m: 1.0, rounding_m: 0.0 };
    (b.entity(&mut |_| true).map(|(e, _)| e), b.extra)
}

struct Placed {
    entity: EntityType,
    block: Option<String>,
    moved: Option<Transform>,
}

struct Builder<'a> {
    site: &'a Site,
    f: f64,
    site_unit: f64,
    shape_unit: f64,
    shift: &'a Shift,
    back: &'a Shift,
    exact: bool,
    from: Option<&'a Frame>,
    version: u32,
    feat: &'a GeoFeature,
    extra: Value,
    text_m: f64,
    rounding_m: f64,
}

impl Builder<'_> {
    fn alignment_with_its_records(&self, e: &EntityType, shape_crs: &str) -> Option<EntityType> {
        let EntityType::LwPolyline(line) = e else { return None };
        let without_a_frame = || Frame { site: Site { crs_proj4: String::new(), absolute: true, drawing_scale: None, ..self.site.clone() }, unit_factor: self.f };
        let Frame { site, unit_factor: drawn_in } = self.from.cloned().unwrap_or_else(without_a_frame);
        crate::civiel::herkomst::axis_on_any_layer(e).filter(|_| !self.exact || self.f != drawn_in)?;
        let own = Site { crs: shape_crs.to_owned(), ..site };
        let mut as_exported = line.clone();
        for vertex in &mut as_exported.vertices {
            let at = self.back.xy(self.site.from_drawing([vertex.location.x, vertex.location.y], self.f)).ok()?;
            [vertex.location.x, vertex.location.y] = own.to_drawing(at, drawn_in);
        }
        let place = |p: [f64; 2]| self.shift.xy(own.from_drawing(p, drawn_in)).map(|q| self.site.to_drawing(q, self.f));
        crate::civiel::landxml::alignment_placed_by(&EntityType::LwPolyline(as_exported), drawn_in, self.f, &place).ok()
    }

    fn prop(&self, k: &str) -> Option<&str> {
        self.feat.props.get(k).map(String::as_str)
    }

    fn number(&self, k: &str) -> Option<f64> {
        self.prop(k).and_then(|v| v.trim().parse().ok()).filter(|v: &f64| v.is_finite())
    }

    fn shape(&self) -> &Value {
        &self.extra["vorm"]
    }

    fn rest(&self) -> &Value {
        &self.extra[REST]
    }

    fn placed(&self, block: &mut dyn FnMut(&str) -> bool) -> Option<Placed> {
        let made = self.entity(block);
        let here = |made: Option<(EntityType, Option<String>)>| made.map(|(entity, block)| Placed { entity, block, moved: None });
        let symbol = self.prop("cad_type") == Some("symbool");
        let (Some(from), true) = (self.from, self.rest().is_object()) else { return here(made) };
        if symbol && made.as_ref().is_none_or(|(_, block)| block.is_none()) {
            return here(made);
        }
        let kept_block = made.as_ref().and_then(|(_, block)| block.clone());
        let anchor = georest::anchor(self.rest());
        if anchor.is_none() && !self.exact {
            let mut rest = self.rest().clone();
            georest::without_shape(&mut rest, false);
            let restored = made.as_ref().and_then(|(e, _)| georest::shaped(&rest, Some(e.clone())));
            return restored.map(|entity| Placed { entity, block: None, moved: None }).or_else(|| here(made));
        }
        let restored = || -> Option<Placed> {
            let p = point(&self.feat.geom)?;
            let feat = GeoFeature { geom: anchor.map_or_else(|| self.feat.geom.clone(), Geom::Point), props: self.feat.props.clone() };
            let still = Shift(None);
            let source_unit = from.site.drawing_metres_per_unit();
            let source = Builder { site: &from.site, f: from.unit_factor, site_unit: source_unit, shape_unit: source_unit, shift: &still, back: &still, exact: true, from: None, version: self.version, feat: &feat, extra: self.extra.clone(), text_m: self.text_m, rounding_m: self.rounding_m };
            let entity = georest::shaped(self.rest(), source.entity(&mut |_| true).map(|(e, _)| e))?;
            let (k, turn) = self.local();
            let unscaled = kept_block.as_deref().is_some_and(|b| !crate::basisdata::known_symbol(b));
            let units = if unscaled { 1.0 } else { self.f * self.shape_unit / from.units_per_crs_unit() };
            let moved = georest::placing(source.at(anchor.unwrap_or(p)), self.at(p), units * k, turn);
            Some(Placed { entity, block: kept_block.clone(), moved })
        };
        restored().or_else(|| here(made))
    }

    fn at(&self, p: P3) -> Vector3 {
        let q = self.site.to_drawing([p[0], p[1]], self.f);
        Vector3::new(q[0], q[1], p[2] * self.f)
    }

    fn shape_at(&self, v: &Value) -> Option<Vector3> {
        let a = v.as_array()?;
        let p = [a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2).and_then(Value::as_f64).unwrap_or(0.0)];
        Some(self.at(self.shift.apply(p).ok()?))
    }

    fn local(&self) -> (f64, f64) {
        if self.exact {
            return (1.0, 0.0);
        }
        let Some(p) = point(&self.feat.geom) else { return (1.0, 0.0) };
        let (k, gamma) = self.back.local([p[0], p[1]], self.site_unit, self.shape_unit);
        (1.0 / k, -gamma)
    }

    fn rad(v: &Value) -> Option<f64> {
        v.as_f64().map(f64::to_radians)
    }

    fn entity(&self, block: &mut dyn FnMut(&str) -> bool) -> Option<(EntityType, Option<String>)> {
        let kind = self.prop("cad_type").unwrap_or("");
        let shape = self.shape();
        let g = &self.feat.geom;
        let e = match kind {
            "punt" => EntityType::Point(Point::at(self.at(point(g)?))),
            "lijn" => {
                let Geom::Line(v) = g else { return None };
                if v.len() > 2 {
                    return self.polyline(&Value::Null).map(|e| (e, None));
                }
                EntityType::Line(Line::from_points(self.at(*v.first()?), self.at(*v.last()?)))
            }
            "boog" => self.arc(shape).or_else(|| self.polyline(&Value::Null))?,
            "cirkel" => self.circle(shape)?,
            "ellips" => self.ellipse(shape).filter(|_| self.exact).or_else(|| self.polyline(&Value::Null))?,
            "tekst" => self.text(shape)?,
            "symbool" => {
                let name = self.prop("blok").unwrap_or("");
                let p = self.at(point(g)?);
                if !name.is_empty() && block(name) {
                    let (k, gamma) = self.local();
                    let s = &shape["schaal"];
                    let known = crate::basisdata::known_symbol(name);
                    let per_m = &shape["schaal_per_meter"];
                    let scale = |i: usize| {
                        let own = per_m[i].as_f64().filter(|v| known && *v != 0.0).map(|v| v * self.f);
                        own.or_else(|| s[i].as_f64().filter(|v| *v != 0.0)).unwrap_or(1.0) * k
                    };
                    let mut ins = Insert::new(name, p).with_scale(scale(0), scale(1), scale(2));
                    ins.rotation = Self::rad(&shape["hoek"]).unwrap_or(0.0) + gamma;
                    return Some((EntityType::Insert(ins.into()), Some(name.to_string())));
                }
                EntityType::Circle(Circle::from_center_radius(p, 0.25 * self.text_m * self.f))
            }
            "arcering" => self.hatch(shape)?,
            "vlak" => {
                let r = ring(g)?;
                if r.len() < 3 {
                    return None;
                }
                if open_ring(r).len() > 4 || matches!(g, Geom::Polygon(rings) if rings.len() > 1) {
                    return self.hatch(&Value::Null).map(|e| (e, None));
                }
                let c = |i: usize| self.at(r[i.min(r.len() - 1)]);
                EntityType::Solid(Solid::new(c(0), c(1), c(3), c(2)).into())
            }
            _ if matches!(g, Geom::Point(_) | Geom::Point2D(_)) => EntityType::Point(Point::at(self.at(point(g)?))),
            _ => self.polyline(shape)?,
        };
        Some((e, None))
    }

    fn polyline(&self, shape: &Value) -> Option<EntityType> {
        if let Some(pts) = shape["punten"].as_array() {
            let w = self.f * self.local().0;
            let mut lw = LwPolyline::new();
            for p in pts {
                let at = self.shape_at(p)?;
                let n = |i: usize| p.get(i).and_then(Value::as_f64).unwrap_or(0.0);
                lw.add_point_with_bulge(Vector2::new(at.x, at.y), n(2));
                let v = lw.vertices.last_mut()?;
                v.start_width = n(3) * w;
                v.end_width = n(4) * w;
            }
            lw.is_closed = shape["gesloten"].as_bool().unwrap_or(false);
            lw.elevation = shape["hoogte"].as_f64().unwrap_or(0.0) * self.f;
            lw.constant_width = shape["breedte"].as_f64().unwrap_or(0.0) * w;
            return (lw.vertices.len() >= 2).then_some(EntityType::LwPolyline(lw));
        }
        let (pts, closed) = match &self.feat.geom {
            Geom::Point(_) | Geom::Point2D(_) => return None,
            Geom::Line(v) => (v.clone(), false),
            Geom::Polygon(r) => (open_ring(r.first()?), true),
        };
        if pts.len() < 2 {
            return None;
        }
        let pts: Vec<Vector3> = pts.into_iter().map(|p| self.at(p)).collect();
        let flat = pts.iter().all(|p| (p.z - pts[0].z).abs() < 1e-9);
        if flat && shape["3d"] != true {
            let mut lw = LwPolyline::new();
            for p in &pts {
                lw.add_point_with_bulge(Vector2::new(p.x, p.y), 0.0);
            }
            lw.is_closed = closed;
            lw.elevation = pts[0].z;
            Some(EntityType::LwPolyline(lw))
        } else {
            let mut pl = Polyline3D::from_points(pts);
            pl.flags.closed = closed;
            for v in &mut pl.vertices {
                v.layer = self.prop("laag").unwrap_or("").to_string();
            }
            Some(EntityType::Polyline3D(pl.into()))
        }
    }

    fn arc(&self, shape: &Value) -> Option<EntityType> {
        let mut a = Arc::new();
        match (self.exact, self.shape_at(&shape["middelpunt"]), shape["straal"].as_f64()) {
            (true, Some(c), Some(r)) => {
                a.center = c;
                a.radius = r * self.f;
                a.start_angle = Self::rad(&shape["start"])?;
                a.end_angle = Self::rad(&shape["eind"])?;
            }
            _ => {
                let Geom::Line(v) = &self.feat.geom else { return None };
                let pts: Vec<Vector3> = v.iter().map(|p| self.at(*p)).collect();
                let (p, q, s) = (pts.first()?, &pts[pts.len() / 2], pts.last()?);
                let (c, r) = circumcircle([p.x, p.y], [q.x, q.y], [s.x, s.y])?;
                if self.version >= 1 {
                    let own: Vec<P3> = v.iter().map(|p| self.back.apply(*p)).collect::<Result<_, _>>().ok()?;
                    let (oc, or) = arc_through(&own)?;
                    let tol = (1e-6 + self.rounding_m + if self.exact { 0.0 } else { 1e-3 }) / self.shape_unit;
                    if !own.iter().all(|p| ((p[0] - oc[0]).hypot(p[1] - oc[1]) - or).abs() <= tol) {
                        return None;
                    }
                }
                let angle = |p: &Vector3| (p.y - c[1]).atan2(p.x - c[0]).rem_euclid(2.0 * PI);
                let (mut start, mut end) = (angle(p), angle(s));
                if (angle(q) - start).rem_euclid(2.0 * PI) > (end - start).rem_euclid(2.0 * PI) {
                    std::mem::swap(&mut start, &mut end);
                }
                a.center = Vector3::new(c[0], c[1], p.z);
                a.radius = r;
                a.start_angle = start;
                a.end_angle = end;
            }
        }
        Some(EntityType::Arc(a))
    }

    fn circle(&self, shape: &Value) -> Option<EntityType> {
        if let (true, Some(c), Some(r)) = (self.exact, self.shape_at(&shape["middelpunt"]), shape["straal"].as_f64()) {
            return Some(EntityType::Circle(Circle::from_center_radius(c, r * self.f)));
        }
        if matches!(&self.feat.geom, Geom::Point(_) | Geom::Point2D(_)) && crate::nlcs::is_klic_detail(self.prop("laag").unwrap_or(""), &self.feat.props) {
            let c = self.at(point(&self.feat.geom)?);
            let radius = shape["straal"].as_f64()? * self.f * self.local().0;
            return Some(EntityType::Circle(Circle::from_center_radius(c, radius)));
        }
        let r = open_ring(ring(&self.feat.geom)?);
        if r.len() < 3 {
            return None;
        }
        let pts: Vec<Vector3> = r.into_iter().map(|p| self.at(p)).collect();
        let n = pts.len() as f64;
        let c = Vector3::new(pts.iter().map(|p| p.x).sum::<f64>() / n, pts.iter().map(|p| p.y).sum::<f64>() / n, pts[0].z);
        let radius = pts.iter().map(|p| (p.x - c.x).hypot(p.y - c.y)).sum::<f64>() / n;
        let tol = (1e-6 + self.rounding_m) * self.f;
        let sampled = self.version == 0 || pts.len() >= FEWEST_CIRCLE_POINTS;
        if sampled && pts.iter().all(|p| ((p.x - c.x).hypot(p.y - c.y) - radius).abs() <= tol) {
            return Some(EntityType::Circle(Circle::from_center_radius(c, radius)));
        }
        let mut lw = LwPolyline::new();
        for p in &pts {
            lw.add_point_with_bulge(Vector2::new(p.x, p.y), 0.0);
        }
        lw.is_closed = true;
        lw.elevation = pts[0].z;
        Some(EntityType::LwPolyline(lw))
    }

    fn ellipse(&self, shape: &Value) -> Option<EntityType> {
        let c = self.shape_at(&shape["middelpunt"])?;
        let axis = shape["as"].as_array()?;
        let v = |i: usize| axis.get(i).and_then(Value::as_f64).unwrap_or(0.0) * self.f;
        let mut el = Ellipse::from_center_axes(c, Vector3::new(v(0), v(1), v(2)), shape["verhouding"].as_f64()?);
        el.start_parameter = Self::rad(&shape["start"]).unwrap_or(0.0);
        el.end_parameter = Self::rad(&shape["eind"]).unwrap_or(2.0 * PI);
        Some(EntityType::Ellipse(el.into()))
    }

    fn text(&self, shape: &Value) -> Option<EntityType> {
        let p = self.at(point(&self.feat.geom)?);
        let (k, gamma) = self.local();
        let value = self.prop("tekst").unwrap_or("").to_string();
        let own = |key: &str| if self.version >= 1 { self.number(key) } else { None };
        let height = own("teksthoogte").filter(|h| *h > 0.0).unwrap_or(self.text_m) * self.f * k;
        let rotation = own("teksthoek").unwrap_or(0.0).to_radians() + gamma;
        let style = shape["stijl"].as_str();
        if shape["mtekst"] == true {
            let mut t = MText::with_value(value, p).with_height(height);
            t.rotation = rotation;
            if let Some(w) = shape["breedte"].as_f64() {
                t.rectangle_width = w * self.f * k;
            }
            if let Some(a) = shape["aanhechting"].as_i64() {
                t.attachment_point = AttachmentPoint::from(a as i16);
            }
            if let Some(s) = shape["regelafstand"].as_f64() {
                t.line_spacing_factor = s;
            }
            let mask = &shape["achtergrond"];
            if let Some(flags) = mask["vlaggen"].as_i64() {
                t.background_fill_flags = flags as i32;
                t.background_scale = mask["schaal"].as_f64().unwrap_or(t.background_scale);
                t.background_color = mask["kleur"].as_str().and_then(geoexport::color_from_text).unwrap_or(t.background_color);
                t.background_transparency = mask["transparantie"].as_i64().unwrap_or(0) as i32;
            }
            if let Some(s) = style {
                t.style = s.to_string();
            }
            return Some(EntityType::MText(Box::new(t)));
        }
        let mut t = Text::with_value(value, p).with_height(height);
        t.rotation = rotation;
        match serde_json::from_value::<(TextHorizontalAlignment, TextVerticalAlignment)>(shape["uitlijning"].clone()) {
            Ok((h, v)) => {
                t.horizontal_alignment = h;
                t.vertical_alignment = v;
                t.alignment_point = self.shape_at(&shape["uitlijnpunt"]).or_else(|| {
                    let d = shape["uitlijnverschil"].as_array()?;
                    let n = |i: usize| d.get(i).and_then(Value::as_f64).unwrap_or(0.0) * self.f;
                    let (sin, cos) = gamma.sin_cos();
                    Some(Vector3::new(p.x + k * (n(0) * cos - n(1) * sin), p.y + k * (n(0) * sin + n(1) * cos), p.z + n(2)))
                });
            }
            Err(_) if shape.is_null() => {
                t.horizontal_alignment = TextHorizontalAlignment::Center;
                t.vertical_alignment = TextVerticalAlignment::Middle;
                t.alignment_point = Some(p);
            }
            Err(_) => {}
        }
        if let Some(w) = shape["breedtefactor"].as_f64() {
            t.width_factor = w;
        }
        if let Some(o) = Self::rad(&shape["schuin"]) {
            t.oblique_angle = o;
        }
        if let Some(s) = style {
            t.style = s.to_string();
        }
        Some(EntityType::Text(t.into()))
    }

    fn hatch(&self, shape: &Value) -> Option<EntityType> {
        let Geom::Polygon(rings) = &self.feat.geom else { return None };
        let (k, gamma) = self.local();
        let mut h = match shape["lijnen"].as_array() {
            Some(lines) if shape["massief"] != true => {
                let mut pattern = HatchPattern::new(shape["patroon"].as_str().unwrap_or("OPEN_INFRA"));
                let (sin, cos) = gamma.sin_cos();
                for l in lines {
                    let o = &l["verschuiving"];
                    let (ox, oy) = (o[0].as_f64().unwrap_or(0.0) * self.f * k, o[1].as_f64().unwrap_or(0.0) * self.f * k);
                    let base = self.shape_at(&l["basis"]).map(|b| Vector2::new(b.x, b.y)).unwrap_or(Vector2::new(0.0, 0.0));
                    pattern.add_line(HatchPatternLine {
                        angle: Self::rad(&l["hoek"]).unwrap_or(0.0) + gamma,
                        base_point: base,
                        offset: Vector2::new(ox * cos - oy * sin, ox * sin + oy * cos),
                        dash_lengths: l["streepjes"].as_array().map(|d| d.iter().filter_map(Value::as_f64).map(|d| d * self.f * k).collect()).unwrap_or_default(),
                    });
                }
                let mut h = Hatch::with_pattern(pattern);
                if let Ok(kind) = serde_json::from_value(shape["soort"].clone()) {
                    h.pattern_type = kind;
                }
                h.pattern_scale = shape["schaal"].as_f64().unwrap_or(1.0);
                h.pattern_angle = Self::rad(&shape["hoek"]).unwrap_or(0.0) + gamma;
                h
            }
            _ => Hatch::solid(),
        };
        h.style = serde_json::from_value(shape["stijl"].clone()).unwrap_or(HatchStyleType::Normal);
        h.is_double = shape["dubbel"] == true;
        for (i, r) in rings.iter().enumerate() {
            let v: Vec<Vector2> = open_ring(r).into_iter().map(|p| self.at(p)).map(|p| Vector2::new(p.x, p.y)).collect();
            if v.len() < 3 {
                continue;
            }
            let mut path = if i == 0 { BoundaryPath::external() } else { BoundaryPath::new() };
            path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(v, true)));
            h.paths.push(path);
        }
        if h.paths.is_empty() {
            return None;
        }
        h.elevation = rings.first().and_then(|r| r.first()).map(|p| p[2] * self.f).unwrap_or(0.0);
        Some(EntityType::Hatch(Box::new(h)))
    }

    fn style(&self, e: &mut EntityType, fallback_layer: &str, keep_block: bool) {
        let kind = self.prop("cad_type").unwrap_or("");
        let layer = self.prop("laag").unwrap_or("");
        let x = &self.extra;
        let c = e.common_mut();
        c.layer = Some(layer).filter(|l| !l.trim().is_empty()).unwrap_or(fallback_layer).to_string();
        c.color = x["kleur"].as_str().and_then(geoexport::color_from_text).unwrap_or(Color::ByLayer);
        if let Some(lt) = x["lijntype"].as_str().filter(|l| !l.is_empty()) {
            c.linetype = lt.to_string();
        }
        c.line_weight = match &x["lijndikte"] {
            Value::String(s) if s == "dublok" => LineWeight::ByBlock,
            Value::String(s) if s == "standaard" => LineWeight::Default,
            v => v.as_i64().map(|v| LineWeight::Value(v as i16)).unwrap_or(LineWeight::ByLayer),
        };
        if let Some(s) = x["lijntypeschaal"].as_f64().filter(|s| *s > 0.0) {
            c.linetype_scale = s;
        }
        let mut pairs: Vec<(String, String)> =
            self.feat.props.iter().filter(|(k, _)| !geoexport::generated_field(k, kind, layer, self.version)).map(|(k, v)| (k.clone(), v.clone())).collect();
        if let Some(apart) = x["attributen"].as_object() {
            pairs.extend(apart.iter().filter_map(|(k, v)| Some((k.clone(), value_text(v)?))));
        }
        if let Some(block) = self.prop("blok").filter(|b| keep_block && kind == "symbool" && !b.is_empty()) {
            let values = georest::attributes(self.rest()).into_iter().map(|a| (a.tag, a.value));
            for (name, value) in std::iter::once(("blok".to_string(), block.to_string())).chain(values) {
                let key = (1..)
                    .map(|i| if i == 1 { name.clone() } else { format!("{name}_{i}") })
                    .find(|k| !pairs.iter().any(|(p, _)| p.eq_ignore_ascii_case(k)))
                    .expect("a free name");
                pairs.push((key, value));
            }
        }
        let data = crate::bridge::object_data(pairs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        if !data.is_empty() {
            c.extended_data.add_record(data);
        }
    }
}

const FEWEST_CIRCLE_POINTS: usize = 12;

fn open_ring(r: &[P3]) -> Vec<P3> {
    let mut v = r.to_vec();
    while v.len() > 1 && (v[v.len() - 1][0] - v[0][0]).hypot(v[v.len() - 1][1] - v[0][1]) < 1e-7 {
        v.pop();
    }
    v
}

fn point(g: &Geom) -> Option<P3> {
    match g {
        Geom::Point2D([x, y]) => Some([*x, *y, 0.0]),
        Geom::Point(p) => Some(*p),
        Geom::Line(v) => v.first().copied(),
        Geom::Polygon(r) => r.first()?.first().copied(),
    }
}

fn ring(g: &Geom) -> Option<&[P3]> {
    match g {
        Geom::Polygon(r) => r.first().map(Vec::as_slice),
        Geom::Line(v) => Some(v.as_slice()),
        Geom::Point(_) | Geom::Point2D(_) => None,
    }
}

fn circumcircle(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<([f64; 2], f64)> {
    let (b, c) = ([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
    let d = 2.0 * (b[0] * c[1] - b[1] * c[0]);
    if d == 0.0 || !d.is_finite() {
        return None;
    }
    let (sb, sc) = (b[0] * b[0] + b[1] * b[1], c[0] * c[0] + c[1] * c[1]);
    let x = (c[1] * sb - b[1] * sc) / d;
    let y = (b[0] * sc - c[0] * sb) / d;
    let r = x.hypot(y);
    if !r.is_finite() || r > 1e6 * b[0].hypot(b[1]).max(c[0].hypot(c[1])) {
        return None;
    }
    Some(([a[0] + x, a[1] + y], r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_arc_at_absolute_coordinates_keeps_its_radius() {
        let (cx, cy, r) = (155000.0, 463000.0, 0.01);
        let at = |a: f64| [cx + r * a.cos(), cy + r * a.sin()];
        let (c, fitted) = circumcircle(at(0.25), at(1.125), at(2.0)).unwrap();
        assert!((fitted - r).abs() < 1e-9, "{fitted}");
        assert!((c[0] - cx).abs() < 1e-9 && (c[1] - cy).abs() < 1e-9, "{c:?}");
        assert!(circumcircle([0.0, 0.0], [1.0, 1.0], [2.0, 2.0]).is_none());
    }

    fn feature(geom: Geom, props: &[(&str, &str)]) -> GeoFeature {
        GeoFeature { geom, props: props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn object_data_is_everything_the_export_did_not_make() {
        let site = Site { crs: "EPSG:28992".into(), ..Site::default() };
        let extra = serde_json::json!({"kleur": "1", "attributen": {"laag": "eigen waarde", "cad_kleur": "rood"}}).to_string();
        let x = Export {
            version: 1,
            features: vec![feature(Geom::Point([1.0, 2.0, 0.0]), &[("laag", "MIJN-LAAG"), ("cad_type", "punt"), ("cad_handle", "1F"), ("cad_inspectie", "2026"), (geoexport::CAD_EXTRA, extra.as_str())])],
            ..Export::default()
        };
        let r = entities(&x, &site, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let e = &r.entities[0];
        assert_eq!(e.common().layer, "MIJN-LAAG");
        assert_eq!(e.common().color, Color::Index(1));
        let data = crate::library::infra::host::data(e);
        assert_eq!(
            data,
            BTreeMap::from([("cad_inspectie".to_string(), "2026".to_string()), ("laag".to_string(), "eigen waarde".to_string()), ("cad_kleur".to_string(), "rood".to_string())])
        );
    }

    #[test]
    fn legacy_export_strips_only_the_fields_it_made() {
        let site = Site { crs: "EPSG:28992".into(), ..Site::default() };
        let x = Export {
            version: 0,
            features: vec![feature(Geom::Point([1.0, 2.0, 0.0]), &[("laag", "MIJN-LAAG"), ("cad_type", "tekst"), ("cad_handle", "1F"), ("tekst", "A"), ("cad_kleur", "rood"), ("teksthoogte", "9"), ("nlcs_object", "X")])],
            ..Export::default()
        };
        let r = entities(&x, &site, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let EntityType::Text(t) = &r.entities[0] else { panic!("{:?}", r.entities[0]) };
        assert_eq!((t.value.as_str(), t.height), ("A", 1.0), "the height of the object data is no text height");
        assert_eq!(t.common.color, Color::ByLayer);
        let data = crate::library::infra::host::data(&r.entities[0]);
        let keys: Vec<&str> = data.keys().map(String::as_str).collect();
        assert_eq!(keys, ["cad_kleur", "nlcs_object", "teksthoogte"], "not an NLCS layer: its nlcs_ field is object data");
    }

    #[test]
    fn polyline_widths_come_back_in_drawing_units() {
        let site = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        let extra = serde_json::json!({"vorm": {"punten": [[0.0, 0.0, 0.0, 0.5, 0.25], [10.0, 0.0, 0.0]], "hoogte": 0.0, "gesloten": false, "breedte": 0.2}}).to_string();
        let x = Export {
            version: 1,
            features: vec![feature(Geom::Line(vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]), &[("laag", "L"), ("cad_type", "polylijn"), ("cad_handle", "2"), (geoexport::CAD_EXTRA, extra.as_str())])],
            ..Export::default()
        };
        let r = entities(&x, &site, 1000.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let EntityType::LwPolyline(p) = &r.entities[0] else { panic!("{:?}", r.entities[0]) };
        assert_eq!((p.vertices[0].start_width, p.vertices[0].end_width), (500.0, 250.0));
        assert_eq!((p.vertices[1].start_width, p.vertices[1].end_width), (0.0, 0.0));
        assert_eq!(p.constant_width, 200.0);
        assert_eq!(r.approximated, 0);
    }

    #[test]
    fn arc_in_another_crs_meets_its_neighbour() {
        let rd = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        crate::gis::crs::ensure("EPSG:28992").unwrap();
        crate::gis::crs::ensure("EPSG:3857").unwrap();
        let to = Transformer::new("EPSG:28992", "EPSG:3857").unwrap();
        let (cx, cy, r) = (155000.0, 463000.0, 10.0);
        let pts: Vec<P3> = (0..=18).map(|i| {
            let a = (i as f64 * 5.0).to_radians();
            let q = to.apply([cx + r * a.cos(), cy + r * a.sin()]).unwrap();
            [q[0], q[1], 0.0]
        }).collect();
        let extra = serde_json::json!({"vorm": {"middelpunt": [cx, cy, 0.0], "straal": r, "start": 0.0, "eind": 90.0}}).to_string();
        let x = Export {
            version: 1,
            shape_crs: Some("EPSG:28992".into()),
            features: vec![feature(Geom::Line(pts.clone()), &[("laag", "L"), ("cad_type", "boog"), ("cad_handle", "3"), (geoexport::CAD_EXTRA, extra.as_str())])],
            ..Export::default()
        };
        let mercator = Site { crs: "EPSG:3857".into(), ..rd };
        let rebuilt = entities(&x, &mercator, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let EntityType::Arc(a) = &rebuilt.entities[0] else { panic!("{:?}", rebuilt.entities[0]) };
        let end = |angle: f64| [a.center.x + a.radius * angle.cos(), a.center.y + a.radius * angle.sin()];
        let (s, e) = (end(a.start_angle), end(a.end_angle));
        assert!((s[0] - pts[0][0]).hypot(s[1] - pts[0][1]) < 1e-6, "{s:?} {:?}", pts[0]);
        assert!((e[0] - pts[18][0]).hypot(e[1] - pts[18][1]) < 1e-6, "{e:?} {:?}", pts[18]);
        assert!(a.radius > 15.0, "Web Mercator is larger here: {}", a.radius);
        assert_eq!(rebuilt.approximated, 1);
    }

    #[test]
    fn older_geojson_keeps_object_data_named_like_the_height_property() {
        let file = serde_json::json!({
            "type": "FeatureCollection",
            "name": "Open Infra",
            "features": [{
                "type": "Feature",
                "geometry": {"type": "Point", "coordinates": [4.0, 52.0, 1.25]},
                "properties": {"laag": "L", "cad_type": "punt", "cad_handle": "1F", "openaec:project_z": "surveyed"}
            }]
        });
        let x = read_geojson(file.to_string().as_bytes(), "EPSG:4326").unwrap().expect("an export from before the marker");
        assert_eq!(x.features[0].props.get("openaec:project_z").map(String::as_str), Some("surveyed"));
        assert_eq!(x.features[0].geom, Geom::Point([4.0, 52.0, 1.25]), "the height from the third ordinate");
        let mut named = file.clone();
        named["openaec:project_z_property"] = "openaec:project_z".into();
        named["features"][0]["properties"]["openaec:project_z"] = 2.5.into();
        let x = read_geojson(named.to_string().as_bytes(), "EPSG:4326").unwrap().unwrap();
        assert!(!x.features[0].props.contains_key("openaec:project_z"));
        assert_eq!(x.features[0].geom, Geom::Point([4.0, 52.0, 2.5]));
    }

    #[test]
    fn legacy_fields_must_fit_their_geometry() {
        let f = |geom: Geom, kind: &str, handle: &str| feature(geom, &[("laag", "L"), ("cad_type", kind), ("cad_handle", handle)]);
        let gpkg = |x: &GeoFeature| legacy_fits(x, true);
        let p = || Geom::Point([0.0, 0.0, 0.0]);
        assert!(gpkg(&f(p(), "punt", "1F")));
        assert!(!gpkg(&f(p(), "inspection", "1F")));
        assert!(!gpkg(&f(p(), "lijn", "1F")));
        assert!(!gpkg(&f(p(), "punt", "put 12")));
        assert!(!gpkg(&f(p(), "tekst", "1F")), "Cad_Type=tekst on a point");
        assert!(gpkg(&feature(p(), &[("cad_type", "tekst"), ("cad_handle", "1F"), ("tekst", "")])));
        assert!(!gpkg(&f(p(), "symbool", "1F")));
        assert!(gpkg(&feature(p(), &[("cad_type", "symbool"), ("cad_handle", "1F"), ("blok", "B")])));
        assert!(!gpkg(&feature(p(), &[("cad_type", "punt"), ("cad_handle", "1F"), ("tekst", "A")])), "a text whose Cad_Type was punt");
        assert!(!gpkg(&feature(p(), &[("cad_type", "tekst"), ("cad_handle", "1F"), ("tekst", "A"), ("blok", "B")])), "unknown which");
        assert!(legacy_fits(&feature(p(), &[("cad_type", "punt"), ("cad_handle", "1F"), ("tekst", "Duiker gecontroleerd")]), false));
        let line = |n: usize| Geom::Line((0..n).map(|i| [i as f64, 0.0, 0.0]).collect());
        assert!(gpkg(&f(line(2), "lijn", "2")) && !gpkg(&f(line(5), "lijn", "2")));
        let ring = vec![[0.0, 0.0, 0.0]; 5];
        assert!(gpkg(&f(Geom::Polygon(vec![ring.clone()]), "vlak", "3")));
        assert!(!gpkg(&f(Geom::Polygon(vec![vec![[0.0, 0.0, 0.0]; 9]]), "vlak", "3")));
        assert!(gpkg(&f(Geom::Polygon(vec![ring.clone(), ring.clone()]), "arcering", "3")));
        assert!(!gpkg(&f(Geom::Polygon(vec![ring.clone(), ring]), "polylijn", "3")));
    }

    #[test]
    fn legacy_arc_and_circle_are_ones_their_geometry_makes() {
        let f = |geom: Geom, kind: &str| feature(geom, &[("laag", "L"), ("cad_type", kind), ("cad_handle", "2A")]);
        let (cx, cy, r) = (155000.0, 463000.0, 4.0);
        let on = |deg: f64| [cx + r * deg.to_radians().cos(), cy + r * deg.to_radians().sin(), 0.0];
        let arc: Vec<P3> = (0..=18).map(|i| on(i as f64 * 5.0)).collect();
        let short: Vec<P3> = (0..=2).map(|i| on(10.0 + i as f64 * 4.0)).collect();
        let circle: Vec<P3> = (0..=72).map(|i| on(i as f64 * 5.0)).collect();
        for geopackage in [true, false] {
            assert!(legacy_fits(&f(Geom::Line(arc.clone()), "boog"), geopackage));
            assert!(legacy_fits(&f(Geom::Line(short.clone()), "boog"), geopackage), "an arc of two steps");
            assert!(legacy_fits(&f(Geom::Polygon(vec![circle.clone()]), "cirkel"), geopackage));
            let straight = vec![[cx, cy, 0.0], [cx + 5.0, cy, 0.0], [cx + 10.0, cy, 0.0]];
            assert!(!legacy_fits(&f(Geom::Line(straight), "boog"), geopackage));
        }
        let bent = vec![[cx, cy, 0.0], [cx + 5.0, cy + 1.0, 0.0], [cx + 10.0, cy, 0.0], [cx + 12.0, cy - 3.0, 0.0]];
        assert!(!legacy_fits(&f(Geom::Line(bent.clone()), "boog"), true));
        let v = vec![[cx, cy, 0.0], [cx + 5.0, cy + 5.0, 0.0], [cx + 10.0, cy, 0.0]];
        assert!(!legacy_fits(&f(Geom::Line(v), "boog"), true), "three points on a circle, 90 degrees apart");
        let square = vec![[cx, cy, 0.0], [cx + 1.0, cy, 0.0], [cx + 1.0, cy + 1.0, 0.0], [cx, cy + 1.0, 0.0], [cx, cy, 0.0]];
        assert!(!legacy_fits(&f(Geom::Polygon(vec![square]), "cirkel"), true));
        let x = Export { features: vec![f(Geom::Line(bent), "boog")], ..Export::default() };
        let fits = x.features.iter().all(|f| legacy_fits(f, true));
        assert!(checked(x, fits, None).is_none());
    }

    #[test]
    fn arc_whose_points_lie_on_no_circle_comes_back_as_its_points() {
        let site = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        let x = Export {
            version: 1,
            features: vec![feature(Geom::Line(vec![[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]]), &[("laag", "L"), ("cad_type", "boog"), ("cad_handle", "3")])],
            ..Export::default()
        };
        let r = entities(&x, &site, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let EntityType::LwPolyline(p) = &r.entities[0] else { panic!("{:?}", r.entities) };
        assert_eq!(p.vertices.len(), 3);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }

    #[test]
    fn fallback_symbol_keeps_its_block_name_beside_object_data_named_blok() {
        let site = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        let extra = serde_json::json!({"attributen": {"blok": "inventory label"}}).to_string();
        let x = Export {
            version: 1,
            features: vec![feature(Geom::Point([1.0, 2.0, 0.0]), &[("laag", "L"), ("cad_type", "symbool"), ("cad_handle", "1F"), ("blok", "TREE_CUSTOM"), (geoexport::CAD_EXTRA, extra.as_str())])],
            ..Export::default()
        };
        let r = entities(&x, &site, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        assert_eq!(r.without_block, 1);
        let mut doc = ocs_plugin_api::host::codec::CadDocument::new();
        doc.add_entity(r.entities[0].clone()).unwrap();
        let again = geoexport::features(&doc, &site, 1.0, &geoexport::Options { round_trip: true, ..Default::default() });
        assert_eq!(again[0].props.get("blok").map(String::as_str), Some("inventory label"));
        assert_eq!(again[0].props.get("blok_2").map(String::as_str), Some("TREE_CUSTOM"));
    }

    #[test]
    fn circle_no_longer_round_in_another_crs_becomes_a_polyline_through_its_points() {
        crate::gis::crs::ensure("EPSG:4326").unwrap();
        crate::gis::crs::ensure("EPSG:3857").unwrap();
        let to = Transformer::new("EPSG:4326", "EPSG:3857").unwrap();
        let (cx, cy, r) = (4.0, 52.0, 0.001);
        let ring: Vec<P3> = (0..=72).map(|i| {
            let a = (i as f64 * 5.0).to_radians();
            let q = to.apply([cx + r * a.cos(), cy + r * a.sin()]).unwrap();
            [q[0], q[1], 0.0]
        }).collect();
        let extra = serde_json::json!({"vorm": {"middelpunt": [cx, cy, 0.0], "straal": r}}).to_string();
        let x = Export {
            version: 1,
            shape_crs: Some("EPSG:4326".into()),
            features: vec![feature(Geom::Polygon(vec![ring.clone()]), &[("laag", "L"), ("cad_type", "cirkel"), ("cad_handle", "4"), (geoexport::CAD_EXTRA, extra.as_str())])],
            ..Export::default()
        };
        let mercator = Site { crs: "EPSG:3857".into(), absolute: true, ..Site::default() };
        let rebuilt = entities(&x, &mercator, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        let EntityType::LwPolyline(p) = &rebuilt.entities[0] else { panic!("{:?}", rebuilt.entities[0]) };
        assert!(p.is_closed);
        assert_eq!(p.vertices.len(), 72);
        assert!((p.vertices[0].location.x - ring[0][0]).abs() < 1e-6 && (p.vertices[0].location.y - ring[0][1]).abs() < 1e-6);
        assert_eq!((rebuilt.approximated, rebuilt.circles_as_polylines), (1, 1));
        let rd = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        let round: Vec<P3> = (0..=72).map(|i| {
            let a = (i as f64 * 5.0).to_radians();
            [155000.0 + 2.5 * a.cos(), 463000.0 + 2.5 * a.sin(), 0.0]
        }).collect();
        let x = Export { version: 0, features: vec![feature(Geom::Polygon(vec![round]), &[("laag", "L"), ("cad_type", "cirkel"), ("cad_handle", "5")])], ..Export::default() };
        let rebuilt = entities(&x, &rd, 1.0, "GIS", 1.0, &mut |_: &str| false).unwrap();
        assert!(matches!(&rebuilt.entities[0], EntityType::Circle(c) if (c.radius - 2.5).abs() < 1e-9), "{:?}", rebuilt.entities[0]);
        assert_eq!(rebuilt.circles_as_polylines, 0);
    }

    #[test]
    fn survey_symbol_scale_follows_the_drawing_units() {
        let site = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        let extra = serde_json::json!({"vorm": {"schaal": [0.5, 0.5, 0.5], "hoek": 0.0, "schaal_per_meter": [0.5, 0.5, 0.5]}}).to_string();
        let x = Export {
            version: 1,
            features: vec![
                feature(Geom::Point([1.0, 2.0, 0.0]), &[("laag", "L"), ("cad_type", "symbool"), ("cad_handle", "1F"), ("blok", "OI_SYMBOOL_BOOM"), (geoexport::CAD_EXTRA, extra.as_str())]),
                feature(Geom::Point([1.0, 2.0, 0.0]), &[("laag", "L"), ("cad_type", "symbool"), ("cad_handle", "20"), ("blok", "EIGEN_BLOK"), (geoexport::CAD_EXTRA, extra.as_str())]),
            ],
            ..Export::default()
        };
        let r = entities(&x, &site, 1000.0, "GIS", 1.0, &mut |_: &str| true).unwrap();
        let scale = |e: &EntityType| match e {
            EntityType::Insert(i) => i.x_scale(),
            other => panic!("{other:?}"),
        };
        assert_eq!(scale(&r.entities[0]), 500.0);
        assert_eq!(scale(&r.entities[1]), 0.5, "a block of its own keeps its scale");
    }
}
