//! An Open Infra export back into the drawing: the inverse of `geoexport`.
//!
//! A GeoPackage or GeoJSON that Open Infra wrote is marked as such
//! ([`geoexport::FORMAT`]); one from before the marker is known by its
//! `laag`, `cad_type` and `cad_handle` fields. Its elements come back as
//! they were: on their own layers, rebuilt per `cad_type` (texts as texts,
//! circles and arcs as such, closed shapes closed, symbols as block
//! references), with their own colour and linetype where they had one and
//! their object data (XDATA): every field the export did not make itself
//! ([`geoexport::generated_field`]). Where an export lacks the exact shape
//! ([`geoexport::CAD_EXTRA`], before version 1) it is taken from the
//! geometry.
//!
//! A file from before the marker is only taken as an export when every
//! element's `cad_type` and `cad_handle` fit and its geometry can make that
//! kind (`legacy_fits`). In such a GeoPackage, object data whose name made
//! the same column (`Cad_Type`) took that column; there the fields must
//! also establish the kind, and an arc or circle must lie as the export
//! sampled it. A file that does not fit is read as plain GIS data, as it
//! was before, with every geometry and value kept.
//!
//! The exact shapes are in the export's CRS. Put back in another CRS, they
//! are approximated ([`Rebuilt::approximated`]): arcs go through their
//! transformed points, so they still meet what joins them; a circle whose
//! transformed points still lie on one circle stays a circle, else it
//! becomes the closed polyline through them ([`Rebuilt::circles_as_polylines`]);
//! ellipses become polylines; polylines keep their bulges on transformed
//! vertices; sizes and angles (texts, symbols, widths, hatch patterns) take
//! the scale and rotation of the transformation at the element.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::Path;

use ocs_plugin_api::host::codec::entities::hatch::PolylineEdge;
use ocs_plugin_api::host::codec::entities::{
    Arc, AttachmentPoint, BoundaryEdge, BoundaryPath, Circle, Ellipse, Hatch, HatchPattern, HatchPatternLine, HatchStyleType, Insert, Line, LwPolyline, MText, Point, Polyline3D, Solid, Text,
    TextHorizontalAlignment, TextVerticalAlignment,
};
use ocs_plugin_api::host::codec::{Color, EntityType, LineWeight, Vector2, Vector3};
use serde_json::Value;

use crate::geoexport::{self, GeoFeature, Geom, LayerStyle, Layers, LinetypeDef, P3};
use crate::gis::crs::Transformer;
use crate::gis::files;
use crate::gis::site::Site;
use crate::lang::tr;

/// An Open Infra export, read back.
#[derive(Clone, Debug, Default)]
pub struct Export {
    /// [`geoexport::FORMAT_VERSION`] of the file; 0 for one from before the marker.
    pub version: u32,
    /// The elements, in the CRS [`read`] was asked for, heights in metres.
    pub features: Vec<GeoFeature>,
    /// The CRS of the exact shapes: the project CRS of the export.
    pub shape_crs: Option<String>,
    /// The layers' styles as the drawing had them (none before version 1).
    pub layers: Layers,
    /// The definitions of the linetypes the layers and elements use, as the
    /// drawing had them (none before version 1).
    pub linetypes: BTreeMap<String, LinetypeDef>,
    /// The tables of a GeoPackage, all read.
    pub tables: Vec<String>,
    /// How far (metres) the positions may lie from the drawing's by the
    /// rounding of the file: a GeoJSON without full-precision positions
    /// (`xy`, from before version 1) has longitude and latitude to 8
    /// decimals.
    pub rounding_m: f64,
    /// Elements that could not be read.
    pub warnings: Vec<String>,
}

impl Export {
    /// The layers the elements are on, in order of appearance.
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

/// The fields every export (also one from before the marker) has.
const OWN_FIELDS: [&str; 3] = ["laag", "cad_type", "cad_handle"];

/// Whether an element of an export from before the marker carries the
/// export's own `cad_type` and `cad_handle`: a handle in hexadecimal, and a
/// kind its geometry can make (a line has two points, an arc a circle
/// through its first, middle and last, only a hatch has islands, a solid
/// four corners).
///
/// That export's GeoJSON kept every name as it was and its own fields
/// over object data of the same name: its `cad_type` is its own. In its
/// GeoPackage, object data whose name made the same column (`Cad_Type`)
/// took the column and the export's own value was lost; such a value may
/// still name a kind. There (`geopackage`) the fields must also establish
/// the kind, as that export made them:
///
/// - a point is a text when it has `tekst`, a symbol when it has `blok`,
///   else a point; with both, which one it was is unknown;
/// - an arc or a circle lies as the export sampled it ([`sampled_arc`]),
///   not a polyline whose object data said `boog`.
///
/// What the file cannot establish (a point whose `Cad_Type` was `punt`)
/// it cannot tell apart from the export's own value.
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

/// The circle through the first, middle and last point of `v`, as an arc
/// from before the exact shapes is rebuilt.
fn arc_through(v: &[P3]) -> Option<([f64; 2], f64)> {
    let (a, b, c) = (v.first()?, v.get(v.len() / 2)?, v.last()?);
    (v.len() >= 3).then(|| circumcircle([a[0], a[1]], [b[0], b[1]], [c[0], c[1]])).flatten()
}

/// Whether `v` lies as the export from before the marker sampled an arc
/// (or a circle, without its closing point): every point on the circle
/// [`arc_through`], in equal steps of at most 5 degrees. A polyline whose
/// object data said `boog` does not, unless it is one such arc.
fn sampled_arc(v: &[P3]) -> bool {
    let Some((c, r)) = arc_through(v) else { return false };
    // Checked in the file's CRS, before any transformation.
    let tol = 1e-4 * r;
    let step = |a: &P3, b: &P3| (b[0] - a[0]).hypot(b[1] - a[1]);
    let first = step(&v[0], &v[1]);
    first <= 2.0 * r * 2.5f64.to_radians().sin() + tol
        && v.iter().all(|p| ((p[0] - c[0]).hypot(p[1] - c[1]) - r).abs() <= tol)
        && v.windows(2).all(|w| (step(&w[0], &w[1]) - first).abs() <= tol)
}

/// `out`, unless it is an export from before the marker with an element
/// whose own fields do not fit ([`legacy_fits`], `fits` false): then the
/// file is no export to put back, and is read as plain GIS data.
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

/// A GIS editor can change a point's elevation while leaving the exported
/// survey attribute untouched. Only a survey record gives `z` this meaning.
/// Its `x` and `y` follow the restored position likewise.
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
    // The record's position is where the point now is: in another project
    // CRS, or moved in a GIS editor, not where the export had it.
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
        // A legacy point at display zero can take its entire elevation
        // from this attribute. A previous 0.0004 m would override a new
        // zero on reopen even though both round to the same millimetre.
        Some(0.0) if optional_z && recorded != Some(0.0) => {
            f.props.insert("z".into(), "0.000".into());
        }
        Some(z) if recorded.map_or(z != 0.0, |h| (h - z).abs() > 0.0005) => {
            f.props.insert("z".into(), format!("{z:.3}"));
        }
        _ => {}
    }
}

/// The export in `path` with its coordinates in `crs`, or `None` when the
/// file is not an Open Infra export.
pub fn read(path: &Path, crs: &str) -> Result<Option<Export>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut x = match ext.as_str() {
        "gpkg" => read_geopackage(path, crs)?,
        "geojson" | "json" => read_geojson(&std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?, crs)?,
        _ => None,
    };
    // In the order the drawing had them (across a GeoPackage's tables), as
    // their handles give it or the draw order set apart (`volgorde`): a
    // hatch stays under the text on it.
    if let Some(x) = &mut x {
        x.features.sort_by_key(|f| {
            let set = f.props.get(geoexport::CAD_EXTRA).and_then(|x| serde_json::from_str::<Value>(x).ok()).and_then(|x| x["volgorde"].as_str().map(str::to_string));
            set.as_deref().or(f.props.get("cad_handle").map(String::as_str)).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(u64::MAX)
        });
    }
    Ok(x)
}

/// The marker when it names our format.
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

/// An attribute value as the export wrote it (text); `None` for none.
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
        // Before the marker: every table has the export's own fields.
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
        layers: marker.as_ref().map(layers_of).unwrap_or_default(),
        linetypes: marker.as_ref().map(linetypes_of).unwrap_or_default(),
        tables: tables.iter().map(|t| t.0.clone()).collect(),
        ..Default::default()
    };
    let mut fits = true;
    // First every row in its table's CRS; then the survey transformations,
    // before any geometry is transformed (see [`SurveyShifts`]).
    let mut read = Vec::new();
    let mut survey = SurveyShifts::default();
    for (table, geom_col, srs) in &tables {
        // The project's CRS stands in for an undefined one, for map geometry
        // only. Survey points need the system an authority names.
        let from = files::gpkg_crs(&db, *srs);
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
                        shapes = Some(files::gpkg_measured_shapes(b));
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
                    // Checked in the file's CRS, where the export wrote it.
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
        read.push((shift, table_rows));
    }
    let survey = survey.build(crs)?;
    for (shift, rows) in read {
        for (where_, survey_from, f) in rows {
            let to_drawing = survey_from.map_or(&shift, |from| &survey[&from]);
            out.features.push(GeoFeature { geom: to_drawing.geom(f.geom).map_err(|e| format!("{where_}: {e}"))?, props: f.props });
        }
    }
    Ok(checked(out, fits, marker.as_ref()))
}

/// From the file's CRS to the drawing's, when they differ.
struct Shift(Option<Transformer>);

impl Shift {
    fn new(from: &str, to: &str) -> Result<Shift, String> {
        if from.eq_ignore_ascii_case(to) {
            return Ok(Shift(None));
        }
        crate::gis::crs::ensure(from)?;
        crate::gis::crs::ensure(to)?;
        Ok(Shift(Some(Transformer::new(from, to)?)))
    }

    /// The scale and rotation (radians) of the transformation around `p`;
    /// (1, 0) without one.
    fn local(&self, p: [f64; 2]) -> (f64, f64) {
        let Some(t) = &self.0 else { return (1.0, 0.0) };
        let (Ok(o), Ok(x), Ok(y)) = (t.apply(p), t.apply([p[0] + 1.0, p[1]]), t.apply([p[0], p[1] + 1.0])) else { return (1.0, 0.0) };
        let k = ((x[0] - o[0]).hypot(x[1] - o[1]) + (y[0] - o[0]).hypot(y[1] - o[1])) / 2.0;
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

/// The transformations the survey points of one restore need. A survey
/// point lands only as a described import places it: through
/// [`Transformer::verified`], which also refuses a CRS whose two ordinates
/// fix no position (geocentric), the same CRS on both sides included. The
/// reader first notes the CRS of each survey point's coordinates
/// ([`Self::need`]), then builds them all ([`Self::build`]) before it
/// transforms any geometry: a correction grid one of them needs is then
/// there for every table and feature of the restore alike, and a refusal
/// comes before anything was drawn.
#[derive(Default)]
struct SurveyShifts {
    from: BTreeSet<String>,
    /// The first table whose survey points have no identified CRS.
    unidentified: Option<String>,
}

impl SurveyShifts {
    /// Note that survey points in `place` have coordinates in `from`.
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

    /// Why the survey points of the export cannot be put back.
    fn refused(e: String) -> String {
        format!("{} · {e}", tr("Meetpunten in deze export", "Survey points in this export"))
    }

    fn build(self, to: &str) -> Result<BTreeMap<String, Shift>, String> {
        let refused = Self::refused;
        if let Some(place) = self.unidentified {
            // The project's CRS is no evidence of where they were measured.
            return Err(refused(format!("{place} · {}", tr(
                "Het bestand noemt het coördinatenstelsel van deze punten niet met een EPSG-code. Zet ze terug vanuit een export met die code erin.",
                "The file does not name the coordinate system of these points by an EPSG code. Restore them from an export that names it."))));
        }
        self.from.into_iter().map(|from| {
            let shift = Transformer::verified(&from, to).map_err(refused)?;
            Ok((from, Shift(Some(shift))))
        }).collect()
    }
}

/// One geometry per part: a multi-part geometry (from a file edited
/// elsewhere) gives each part the same attributes.
fn geoms_of(s: files::MeasuredShapes) -> Vec<Geom> {
    let points = s.points.into_iter().map(|(xy, z)| Geom::point(xy, z));
    points.chain(s.lines.into_iter().map(Geom::Line)).chain(s.polygons.into_iter().map(Geom::Polygon)).collect()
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
    // The heights beside the positions, where the collection names their
    // property; an older export kept them as a third ordinate, and a
    // property of that name is then object data.
    let height = v["openaec:project_z_property"].as_str().map(str::to_string);
    let shift = Shift::new("EPSG:4326", crs)?;
    let mut out = Export {
        version: marker.as_ref().and_then(|m| m["versie"].as_u64()).unwrap_or(0) as u32,
        shape_crs: marker.as_ref().and_then(|m| m["crs"].as_str()).map(str::to_string),
        layers: marker.as_ref().map(layers_of).unwrap_or_default(),
        linetypes: marker.as_ref().map(linetypes_of).unwrap_or_default(),
        ..Default::default()
    };
    // The full-precision positions, from the export's CRS into the drawing's.
    let precise_from = out.shape_crs.clone().filter(|_| out.version >= 1);
    let precise = match &precise_from {
        Some(from) => Some(Shift::new(from, crs)?),
        None => None,
    };
    // First which coordinates each survey point has: the exact positions the
    // export kept in its CRS, or, without them or when its geometry was
    // edited elsewhere, its longitude and latitude. Then their verified
    // transformations, before any geometry is transformed (see [`SurveyShifts`]).
    let mut survey = SurveyShifts::default();
    // An edited survey point's longitude and latitude are in the system the
    // file declares, read by the rule of a described import.
    let (crs_declared, crs_default) = files::geojson_crs(&v);
    let public_crs = crate::survey::coordinate_crs(&files::FileData { crs: crs_declared, source_crs: crs_default, ..Default::default() }, None, None);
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
    for (i, (f, props, surveyed)) in read.into_iter().enumerate() {
        let z = height.as_ref().map(|h| &f["properties"][h]).unwrap_or(&Value::Null);
        let geoms = match surveyed {
            // A survey point in the coordinates chosen for it, and no others:
            // one it cannot place there stops the restore, as in a GeoPackage.
            Some((from, exact)) => {
                all_precise &= exact.is_some();
                let geoms = geojson_geom(exact.as_ref().unwrap_or(&f["geometry"]), z, &survey[&from]);
                Ok(geoms.map_err(|e| format!("GeoJSON: {} {}: {e}", tr("object", "feature"), i + 1))?)
            }
            None => {
                let exact = precise.as_ref().and_then(|to_drawing| precise_geometry(f, &props).and_then(|g| geojson_geom(&g, z, to_drawing).ok()));
                all_precise &= exact.is_some();
                exact.map(Ok).unwrap_or_else(|| geojson_geom(&f["geometry"], z, &shift))
            }
        };
        match geoms {
            Ok(geoms) if !geoms.is_empty() => out.features.extend(geoms.into_iter().map(|geom| GeoFeature { geom, props: props.clone() })),
            Ok(_) => out.warnings.push(format!("GeoJSON: {} {}: {}", tr("object", "feature"), i + 1, tr("geen tekenbare geometrie", "no drawable geometry"))),
            Err(e) => out.warnings.push(format!("GeoJSON: {} {}: {e}", tr("object", "feature"), i + 1)),
        }
    }
    if !all_precise {
        out.rounding_m = GEOJSON_ROUNDING_M;
    }
    let fits = out.features.iter().all(|f| legacy_fits(f, false));
    Ok(checked(out, fits, marker.as_ref()))
}

/// How far a position of a GeoJSON export may lie from where it was, in
/// metres: longitude and latitude to 8 decimals, through a projection.
const GEOJSON_ROUNDING_M: f64 = 5e-3;

/// Where the geometry was edited elsewhere (its `check`, by
/// [`geoexport::geometry_check`] in a GeoJSON and [`geoexport::shape_check`]
/// in a GeoPackage, is no longer the one the export kept), the edited
/// coordinates hold for
/// the whole element: its exact shape keeps only what does not place it
/// (style, text box and alignment, a symbol's scale and angle, a hatch
/// pattern). Without its vertices, centre and alignment point, a polyline,
/// arc, circle, ellipse or text is rebuilt from the edited geometry, so it
/// moves with what joins it instead of staying where the export had it; an
/// arc or circle only while the edited points still lie on one.
fn without_edited_positions(check: &str, props: &mut BTreeMap<String, String>) {
    let Some(mut extra) = props.get(geoexport::CAD_EXTRA).and_then(|s| serde_json::from_str::<Value>(s).ok()) else { return };
    match extra["xy_controle"].as_str() {
        Some(kept) if kept != check => {}
        _ => return,
    }
    if let Some(shape) = extra.get_mut("vorm").and_then(Value::as_object_mut) {
        // A text keeps its alignment where its alignment point can move with
        // its insertion point (`uitlijnverschil`).
        if shape.contains_key("uitlijnpunt") && !shape.contains_key("uitlijnverschil") {
            shape.remove("uitlijning");
        }
        for k in ["punten", "middelpunt", "uitlijnpunt"] {
            shape.remove(k);
        }
    }
    props.insert(geoexport::CAD_EXTRA.to_string(), extra.to_string());
}

/// The feature's geometry from its full-precision positions (`xy` in the
/// [`geoexport::CAD_EXTRA`]), in the export's CRS; `None` without them,
/// when they do not have the geometry's parts and positions
/// ([`same_nesting`]), or when the geometry is no longer the one the export
/// wrote (edited elsewhere, by its [`geoexport::geometry_check`]): that
/// geometry then holds. The check compares the file with itself, so the
/// positions hold whatever transformation wrote the longitudes and
/// latitudes (with or without the RD correction grid) and whatever one
/// reads them.
fn precise_geometry(f: &Value, props: &BTreeMap<String, String>) -> Option<Value> {
    let extra: Value = serde_json::from_str(props.get(geoexport::CAD_EXTRA)?).ok()?;
    if extra["xy_controle"].as_str()? != geoexport::geometry_check(&f["geometry"]) || !same_nesting(&extra["xy"], &f["geometry"]["coordinates"]) {
        return None;
    }
    Some(serde_json::json!({"type": f["geometry"]["type"], "coordinates": extra["xy"]}))
}

/// Whether the exact positions `xy` have the parts, rings and positions of
/// the `public` coordinates, each position two finite numbers.
fn same_nesting(xy: &Value, public: &Value) -> bool {
    match (xy.as_array(), public.as_array()) {
        (Some(x), Some(p)) if p.first().is_some_and(Value::is_array) => x.len() == p.len() && x.iter().zip(p).all(|(x, p)| same_nesting(x, p)),
        (Some(x), Some(_)) => x.len() == 2 && x.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
        _ => false,
    }
}

/// A GeoJSON geometry with the heights the export kept beside it (same
/// nesting as the positions), in the drawing's CRS.
fn geojson_geom(g: &Value, z: &Value, shift: &Shift) -> Result<Vec<Geom>, String> {
    let pos = |c: &Value, z: &Value| -> Result<([f64; 2], Option<f64>), String> {
        let a = c.as_array().ok_or("coördinaat")?;
        let (x, y) = (a.first().and_then(Value::as_f64).ok_or("x")?, a.get(1).and_then(Value::as_f64).ok_or("y")?);
        // An older export kept the height as a third ordinate.
        Ok((shift.xy([x, y])?, z.as_f64().or_else(|| a.get(2).and_then(Value::as_f64))))
    };
    let point = |c: &Value, z: &Value| pos(c, z).map(|(xy, z)| Geom::point(xy, z));
    let line = |c: &Value, z: &Value| -> Result<Vec<P3>, String> {
        c.as_array().ok_or("lijn")?.iter().enumerate().map(|(i, p)| {
            let ([x, y], h) = pos(p, &z[i])?;
            Ok([x, y, h.unwrap_or(0.0)])
        }).collect()
    };
    let rings = |c: &Value, z: &Value| -> Result<Vec<Vec<P3>>, String> {
        c.as_array().ok_or("vlak")?.iter().enumerate().map(|(i, r)| line(r, &z[i])).collect()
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

// ── Back into drawing elements ───────────────────────────────────────────────

/// What [`entities`] made.
#[derive(Debug, Default)]
pub struct Rebuilt {
    pub entities: Vec<EntityType>,
    /// Symbols whose block the drawing lacks, drawn as small circles.
    pub without_block: usize,
    /// Elements whose exact shape was approximated, because the drawing's
    /// CRS is not the export's.
    pub approximated: usize,
    /// Circles whose points no longer lay on one circle (another CRS),
    /// drawn as the closed polyline through them.
    pub circles_as_polylines: usize,
    /// Elements whose geometry did not fit their `cad_type`.
    pub warnings: Vec<String>,
}

/// The elements of an export in drawing units (`unit_factor` per metre).
/// `block` says whether the drawing has (or can make) a block; a symbol
/// without its block becomes a small circle that keeps the block name in
/// its object data. `fallback_layer` takes elements without a layer, and
/// texts of an export without text heights get `text_m` metres.
pub fn entities(x: &Export, site: &Site, unit_factor: f64, fallback_layer: &str, text_m: f64, block: &mut dyn FnMut(&str) -> bool) -> Result<Rebuilt, String> {
    let f = unit_factor.max(1e-9);
    let shape_crs = x.shape_crs.as_deref().unwrap_or(&site.crs);
    let shift = Shift::new(shape_crs, &site.crs)?;
    let back = Shift::new(&site.crs, shape_crs)?;
    let exact = shift.0.is_none();
    let mut out = Rebuilt::default();
    // A ring added elsewhere to an element other than a hatch (a hole in a
    // circle) has no place in one element: each ring its own.
    let rings: Vec<GeoFeature> = x
        .features
        .iter()
        .flat_map(|f| match &f.geom {
            Geom::Polygon(r) if r.len() > 1 && f.props.get("cad_type").map(String::as_str) != Some("arcering") => {
                r.iter().map(|ring| GeoFeature { geom: Geom::Polygon(vec![ring.clone()]), props: f.props.clone() }).collect()
            }
            _ => vec![f.clone()],
        })
        .collect();
    for feat in &rings {
        let extra = if x.version >= 1 { feat.props.get(geoexport::CAD_EXTRA).and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null) } else { Value::Null };
        let b = Builder { site, f, shift: &shift, back: &back, exact, version: x.version, feat, extra, text_m, rounding_m: x.rounding_m };
        match b.entity(block) {
            Some((mut e, kept_block)) => {
                let kind = b.prop("cad_type").unwrap_or("");
                if kept_block.is_none() && kind == "symbool" {
                    out.without_block += 1;
                }
                if !exact && (!b.shape().is_null() || matches!(kind, "boog" | "cirkel" | "ellips" | "tekst" | "symbool" | "arcering")) {
                    out.approximated += 1;
                }
                if kind == "cirkel" && !matches!(e, EntityType::Circle(_)) {
                    out.circles_as_polylines += 1;
                }
                b.style(&mut e, fallback_layer, kept_block.is_none());
                out.entities.push(e);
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

struct Builder<'a> {
    site: &'a Site,
    f: f64,
    /// From the export's CRS to the drawing's, and back.
    shift: &'a Shift,
    back: &'a Shift,
    /// The drawing is in the export's CRS: the exact shapes hold as they are.
    exact: bool,
    version: u32,
    feat: &'a GeoFeature,
    /// The [`geoexport::CAD_EXTRA`] field (`Null` without it).
    extra: Value,
    text_m: f64,
    /// [`Export::rounding_m`].
    rounding_m: f64,
}

impl Builder<'_> {
    fn prop(&self, k: &str) -> Option<&str> {
        self.feat.props.get(k).map(String::as_str)
    }

    fn number(&self, k: &str) -> Option<f64> {
        self.prop(k).and_then(|v| v.trim().parse().ok()).filter(|v: &f64| v.is_finite())
    }

    /// The exact shape the export kept (`Null` without it).
    fn shape(&self) -> &Value {
        &self.extra["vorm"]
    }

    /// A point of the geometry (drawing CRS, m) in drawing units.
    fn at(&self, p: P3) -> Vector3 {
        let q = self.site.to_drawing([p[0], p[1]], self.f);
        Vector3::new(q[0], q[1], p[2] * self.f)
    }

    /// A point of the shape ([x, y] or [x, y, z] in the export's CRS).
    fn shape_at(&self, v: &Value) -> Option<Vector3> {
        let a = v.as_array()?;
        let p = [a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2).and_then(Value::as_f64).unwrap_or(0.0)];
        Some(self.at(self.shift.apply(p).ok()?))
    }

    /// The scale and rotation (radians) from the export's CRS to the
    /// drawing's around the element: (1, 0) in the same CRS.
    fn local(&self) -> (f64, f64) {
        if self.exact {
            return (1.0, 0.0);
        }
        let Some(p) = point(&self.feat.geom) else { return (1.0, 0.0) };
        // The inverse of the way back: for a conformal projection a scale
        // and a rotation.
        let (k, gamma) = self.back.local([p[0], p[1]]);
        (1.0 / k, -gamma)
    }

    fn rad(v: &Value) -> Option<f64> {
        v.as_f64().map(f64::to_radians)
    }

    /// The element, and the block of a symbol placed as such.
    fn entity(&self, block: &mut dyn FnMut(&str) -> bool) -> Option<(EntityType, Option<String>)> {
        let kind = self.prop("cad_type").unwrap_or("");
        let shape = self.shape();
        let g = &self.feat.geom;
        let e = match kind {
            "punt" => EntityType::Point(Point::at(self.at(point(g)?))),
            "lijn" => {
                let Geom::Line(v) = g else { return None };
                EntityType::Line(Line::from_points(self.at(*v.first()?), self.at(*v.last()?)))
            }
            // Edited elsewhere into points on no circle: those points.
            "boog" => self.arc(shape).or_else(|| self.polyline(&Value::Null))?,
            "cirkel" => self.circle(shape)?,
            // In another CRS an ellipse is no ellipse: its points.
            "ellips" => self.ellipse(shape).filter(|_| self.exact).or_else(|| self.polyline(&Value::Null))?,
            "tekst" => self.text(shape)?,
            "symbool" => {
                let name = self.prop("blok").unwrap_or("");
                let p = self.at(point(g)?);
                if !name.is_empty() && block(name) {
                    let (k, gamma) = self.local();
                    let s = &shape["schaal"];
                    // A survey symbol is in paper millimetres in every drawing:
                    // its scale per metre, in these drawing units.
                    let survey = crate::civiel::landmeten::survey_block_shape(name).is_some();
                    let per_m = &shape["schaal_per_meter"];
                    let scale = |i: usize| {
                        let own = per_m[i].as_f64().filter(|v| survey && *v != 0.0).map(|v| v * self.f);
                        own.or_else(|| s[i].as_f64().filter(|v| *v != 0.0)).unwrap_or(1.0) * k
                    };
                    let mut ins = Insert::new(name, p).with_scale(scale(0), scale(1), scale(2));
                    ins.rotation = Self::rad(&shape["hoek"]).unwrap_or(0.0) + gamma;
                    return Some((EntityType::Insert(ins), Some(name.to_string())));
                }
                EntityType::Circle(Circle::from_center_radius(p, 0.25 * self.text_m * self.f))
            }
            "arcering" => self.hatch(shape)?,
            "vlak" => {
                let r = ring(g)?;
                if r.len() < 3 {
                    return None;
                }
                let c = |i: usize| self.at(r[i.min(r.len() - 1)]);
                // The export walks the corners 1, 2, 4, 3.
                EntityType::Solid(Solid::new(c(0), c(1), c(3), c(2)))
            }
            _ => self.polyline(shape)?,
        };
        Some((e, None))
    }

    /// A polyline: with its bulges and widths from the shape, else through
    /// the points of the geometry (an area closed); 3D where the heights
    /// differ.
    fn polyline(&self, shape: &Value) -> Option<EntityType> {
        if let Some(pts) = shape["punten"].as_array() {
            // Widths in metres; in another CRS at the local scale.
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
            Some(EntityType::Polyline3D(pl))
        }
    }

    /// An arc: exact in the export's CRS, else the circle through the
    /// first, middle and last point of its geometry, so it still meets
    /// what joins it; `None` when its points lie on no one circle.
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
                // Every point on one circle in the export's CRS, where it
                // was sampled (to a millimetre through a transformation and
                // back); else (edited elsewhere) the points themselves. An
                // export from before the marker has no CRS of its own, and
                // its arcs were checked as sampled when it was read
                // ([`legacy_fits`]).
                if self.version >= 1 {
                    let own: Vec<P3> = v.iter().map(|p| self.back.apply(*p)).collect::<Result<_, _>>().ok()?;
                    let (oc, or) = arc_through(&own)?;
                    let tol = 1e-6 + self.rounding_m + if self.exact { 0.0 } else { 1e-3 };
                    if !own.iter().all(|p| ((p[0] - oc[0]).hypot(p[1] - oc[1]) - or).abs() <= tol) {
                        return None;
                    }
                }
                let angle = |p: &Vector3| (p.y - c[1]).atan2(p.x - c[0]).rem_euclid(2.0 * PI);
                let (mut start, mut end) = (angle(p), angle(s));
                // A CAD arc runs counterclockwise: points that run the other
                // way (reversed elsewhere) are the arc from the last to the
                // first, through the middle one.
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

    /// A circle: exact in the export's CRS, else from the points of its
    /// ring: the circle through them (centre and mean radius) while they
    /// lie on one, to a micrometre and the rounding of the file; else, as
    /// another CRS can make it, the closed polyline through them, so what
    /// joins it at a point still does.
    fn circle(&self, shape: &Value) -> Option<EntityType> {
        if let (true, Some(c), Some(r)) = (self.exact, self.shape_at(&shape["middelpunt"]), shape["straal"].as_f64()) {
            return Some(EntityType::Circle(Circle::from_center_radius(c, r * self.f)));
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
        if pts.iter().all(|p| ((p.x - c.x).hypot(p.y - c.y) - radius).abs() <= tol) {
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
        Some(EntityType::Ellipse(el))
    }

    fn text(&self, shape: &Value) -> Option<EntityType> {
        let p = self.at(point(&self.feat.geom)?);
        let (k, gamma) = self.local();
        let value = self.prop("tekst").unwrap_or("").to_string();
        // Before version 1 a `teksthoogte` or `teksthoek` is object data.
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
                    // Moved elsewhere: as far from the insertion point as it was.
                    let d = shape["uitlijnverschil"].as_array()?;
                    let n = |i: usize| d.get(i).and_then(Value::as_f64).unwrap_or(0.0) * self.f;
                    let (k, g) = self.local();
                    Some(Vector3::new(p.x + k * (n(0) * g.cos() - n(1) * g.sin()), p.y + k * (n(0) * g.sin() + n(1) * g.cos()), p.z + n(2)))
                });
            }
            // Before version 1 the point is where Open Infra centres its texts.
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
        Some(EntityType::Text(t))
    }

    /// A hatch over the rings (outer first); solid, or with the pattern
    /// lines the export kept.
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
        // An export without them had the defaults: islands left open, one
        // family of lines.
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

    /// Layer, own colour, linetype and lineweight, and the object data:
    /// every field the export did not make, and the object data it kept
    /// apart. `keep_block` keeps the block name of a symbol drawn without it,
    /// as `blok`, or where the object data has that name the first free one
    /// of `blok_2`, `blok_3`, …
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
            let key = (1..)
                .map(|i| if i == 1 { "blok".to_string() } else { format!("blok_{i}") })
                .find(|k| !pairs.iter().any(|(p, _)| p.eq_ignore_ascii_case(k)))
                .expect("a free name");
            pairs.push((key, block.to_string()));
        }
        let data = crate::bridge::object_data(pairs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        // An empty record makes the DWG unreadable (#153).
        if !data.is_empty() {
            c.extended_data.add_record(data);
        }
    }
}

/// A ring without its closing point(s): a circle's last arc point lies a
/// rounding error from its first.
fn open_ring(r: &[P3]) -> Vec<P3> {
    let mut v = r.to_vec();
    while v.len() > 1 && (v[v.len() - 1][0] - v[0][0]).hypot(v[v.len() - 1][1] - v[0][1]) < 1e-7 {
        v.pop();
    }
    v
}

fn point(g: &Geom) -> Option<P3> {
    match g {
        // CAD requires a display Z even for XY observations. The survey
        // record retains the absence of a measured height.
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

/// The circle through three points: centre and radius. Worked out around
/// the first point: squared absolute coordinates (RD, in millimetres)
/// would lose the digits a small arc needs.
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
    // Three points on a line: no circle, or one far too large to be the arc.
    if !r.is_finite() || r > 1e6 * b[0].hypot(b[1]).max(c[0].hypot(c[1])) {
        return None;
    }
    Some(([a[0] + x, a[1] + y], r))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 mm arc at absolute RD coordinates fits to its own radius.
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

    /// Object data named like a field the export makes (or like the
    /// prefix of its own fields) comes back as object data.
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

    /// An export from before the marker made only its own few fields: a
    /// `cad_kleur` or `teksthoogte` of the object data stays object data.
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

    /// A polyline's widths come back, also on a straight one.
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

    /// Put back in another CRS, an arc goes through the transformed ends of
    /// its geometry, so the line it meets still meets it; the exact radius
    /// of the export's CRS would not.
    #[test]
    fn arc_in_another_crs_meets_its_neighbour() {
        let rd = Site { crs: "EPSG:28992".into(), absolute: true, ..Site::default() };
        crate::gis::crs::ensure("EPSG:28992").unwrap();
        crate::gis::crs::ensure("EPSG:3857").unwrap();
        let to = Transformer::new("EPSG:28992", "EPSG:3857").unwrap();
        // A 10 m arc around (155000, 463000) from 0 to 90 degrees, sampled as the export does.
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

    /// An older GeoJSON export kept the height as a third ordinate and named
    /// no height property: object data called `openaec:project_z` is the
    /// element's own, and stays (#194).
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
        // A collection that names the property: that one is the heights.
        let mut named = file.clone();
        named["openaec:project_z_property"] = "openaec:project_z".into();
        named["features"][0]["properties"]["openaec:project_z"] = 2.5.into();
        let x = read_geojson(named.to_string().as_bytes(), "EPSG:4326").unwrap().unwrap();
        assert!(!x.features[0].props.contains_key("openaec:project_z"));
        assert_eq!(x.features[0].geom, Geom::Point([4.0, 52.0, 2.5]));
    }

    /// A file from before the marker whose `cad_type` does not fit the
    /// geometry, or (in a GeoPackage) whose fields do not establish that
    /// kind, is no export to put back (#194).
    #[test]
    fn legacy_fields_must_fit_their_geometry() {
        let f = |geom: Geom, kind: &str, handle: &str| feature(geom, &[("laag", "L"), ("cad_type", kind), ("cad_handle", handle)]);
        let gpkg = |x: &GeoFeature| legacy_fits(x, true);
        let p = || Geom::Point([0.0, 0.0, 0.0]);
        assert!(gpkg(&f(p(), "punt", "1F")));
        assert!(!gpkg(&f(p(), "inspection", "1F")));
        assert!(!gpkg(&f(p(), "lijn", "1F")));
        assert!(!gpkg(&f(p(), "punt", "put 12")));
        // A text has its value, a symbol its block, a point neither.
        assert!(!gpkg(&f(p(), "tekst", "1F")), "Cad_Type=tekst on a point");
        assert!(gpkg(&feature(p(), &[("cad_type", "tekst"), ("cad_handle", "1F"), ("tekst", "")])));
        assert!(!gpkg(&f(p(), "symbool", "1F")));
        assert!(gpkg(&feature(p(), &[("cad_type", "symbool"), ("cad_handle", "1F"), ("blok", "B")])));
        assert!(!gpkg(&feature(p(), &[("cad_type", "punt"), ("cad_handle", "1F"), ("tekst", "A")])), "a text whose Cad_Type was punt");
        assert!(!gpkg(&feature(p(), &[("cad_type", "tekst"), ("cad_handle", "1F"), ("tekst", "A"), ("blok", "B")])), "unknown which");
        // The GeoJSON kept its own cad_type over object data: a survey point
        // with a note `tekst` is a point.
        assert!(legacy_fits(&feature(p(), &[("cad_type", "punt"), ("cad_handle", "1F"), ("tekst", "Duiker gecontroleerd")]), false));
        // A line has two points; only a hatch has islands.
        let line = |n: usize| Geom::Line((0..n).map(|i| [i as f64, 0.0, 0.0]).collect());
        assert!(gpkg(&f(line(2), "lijn", "2")) && !gpkg(&f(line(5), "lijn", "2")));
        let ring = vec![[0.0, 0.0, 0.0]; 5];
        assert!(gpkg(&f(Geom::Polygon(vec![ring.clone()]), "vlak", "3")));
        assert!(!gpkg(&f(Geom::Polygon(vec![vec![[0.0, 0.0, 0.0]; 9]]), "vlak", "3")));
        assert!(gpkg(&f(Geom::Polygon(vec![ring.clone(), ring.clone()]), "arcering", "3")));
        assert!(!gpkg(&f(Geom::Polygon(vec![ring.clone(), ring]), "polylijn", "3")));
    }

    /// An arc from before the marker is one its geometry can make: in a
    /// GeoPackage, where object data `Cad_Type=boog` of a polyline took
    /// the column, also one sampled as the export sampled arcs. A straight
    /// polyline, or a bent one of unequal steps, is no arc to put back and
    /// the file is read as plain GIS data, every element kept (#194).
    #[test]
    fn legacy_arc_and_circle_are_ones_their_geometry_makes() {
        let f = |geom: Geom, kind: &str| feature(geom, &[("laag", "L"), ("cad_type", kind), ("cad_handle", "2A")]);
        // As the export sampled them: 5 degree steps, at RD coordinates.
        let (cx, cy, r) = (155000.0, 463000.0, 4.0);
        let on = |deg: f64| [cx + r * deg.to_radians().cos(), cy + r * deg.to_radians().sin(), 0.0];
        let arc: Vec<P3> = (0..=18).map(|i| on(i as f64 * 5.0)).collect();
        let short: Vec<P3> = (0..=2).map(|i| on(10.0 + i as f64 * 4.0)).collect();
        let circle: Vec<P3> = (0..=72).map(|i| on(i as f64 * 5.0)).collect();
        for geopackage in [true, false] {
            assert!(legacy_fits(&f(Geom::Line(arc.clone()), "boog"), geopackage));
            assert!(legacy_fits(&f(Geom::Line(short.clone()), "boog"), geopackage), "an arc of two steps");
            assert!(legacy_fits(&f(Geom::Polygon(vec![circle.clone()]), "cirkel"), geopackage));
            // A straight polyline: no circle through it.
            let straight = vec![[cx, cy, 0.0], [cx + 5.0, cy, 0.0], [cx + 10.0, cy, 0.0]];
            assert!(!legacy_fits(&f(Geom::Line(straight), "boog"), geopackage));
        }
        // A polyline whose object data said boog: bent, but not in equal
        // steps of at most 5 degrees on one circle.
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

    /// An arc of an export, edited elsewhere into a straight line, comes
    /// back as the polyline through the edited points, not dropped (#194).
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

    /// A symbol without its block keeps the block name beside object data
    /// named `blok`, and both survive the next export (#194).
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

    /// A circle that is no longer round in the drawing's CRS becomes the
    /// closed polyline through its transformed points: a line that met it
    /// at one of them still does (#194).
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
        // The east point, where a line met the circle.
        assert!((p.vertices[0].location.x - ring[0][0]).abs() < 1e-6 && (p.vertices[0].location.y - ring[0][1]).abs() < 1e-6);
        assert_eq!((rebuilt.approximated, rebuilt.circles_as_polylines), (1, 1));
        // In a CRS that keeps it round, a circle stays a circle.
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

    /// A survey symbol keeps its size on paper in a drawing in other units:
    /// 1:500 in metres (scale 0.5) is 500 in millimetres (#194).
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
