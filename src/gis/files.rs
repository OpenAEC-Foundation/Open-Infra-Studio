//! Local GIS files → features: GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX
//! and CSV with coordinate columns. Each reader returns the features with
//! their attributes and, when the file says so, its coordinate system.

use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value};

use crate::lang::tr;

use super::crs::XY;

type P3 = [f64; 3];
use super::vector::{self, Feature};

/// What a file held.
#[derive(Clone, Debug, Default)]
pub struct FileData {
    pub format: &'static str,
    pub features: Vec<Feature>,
    /// The CRS the file declares (`EPSG:xxxx`), if it does.
    pub crs: Option<String>,
    /// Layers in a GeoPackage (all are read, unless one is asked for).
    pub layers: Vec<String>,
    /// Read diagnostics, kept separate from object attributes.
    pub warnings: Vec<String>,
    /// Source objects omitted while keeping the rest of the file readable.
    pub skipped: usize,
    /// The system the geometry was read in, when reading depends on it (GML
    /// arcs given by a radius), or the GeoJSON default when none was given.
    pub source_crs: Option<String>,
}

/// The source system a file is read in, when the caller knows more than the
/// file: `chosen` (by the user, for this import) overrides the file's own,
/// `fallback` (the project's) applies when the file declares none.
#[derive(Clone, Copy, Debug, Default)]
pub struct Source<'a> {
    pub chosen: Option<&'a str>,
    pub fallback: Option<&'a str>,
}

impl Source<'_> {
    /// The system a file that `declared` one is read and placed in. This is
    /// the one place that decides it.
    pub fn resolve(&self, declared: Option<&str>) -> Option<String> {
        self.chosen.or(declared).or(self.fallback).map(super::crs::normalize)
    }
}

/// Whether coordinates in `crs` are metres, asked of the system's definition
/// at most once, and only when a curve needs it (an arc by radius). Loading
/// the definition here also keeps it for placement.
pub(crate) fn metres_once(crs: Option<String>) -> impl Fn() -> Result<bool, String> {
    let answer = std::cell::OnceCell::new();
    move || {
        answer
            .get_or_init(|| match &crs {
                Some(c) => super::crs::in_metres(c).map_err(|e| format!("{c}: {e}")),
                None => Err(tr("geen bronstelsel bekend", "no source system known").into()),
            })
            .clone()
    }
}

impl FileData {
    /// Keep object-level read diagnostics in the final import result.
    pub fn report(&self, message: String) -> String {
        report(message, &self.warnings)
    }

    /// Coordinate bounds of all features (file CRS).
    pub fn bounds(&self) -> Option<[f64; 4]> {
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        let mut any = false;
        for f in &self.features {
            for p in f.lines.iter().flat_map(|(l, _)| l.iter()).chain(f.points.iter()) {
                b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
                any = true;
            }
        }
        any.then_some(b)
    }

    /// Attribute names, in first-seen order.
    pub fn fields(&self) -> Vec<String> {
        vector::property_names(&self.features).into_iter().filter(|k| !k.starts_with("__imro_")).collect()
    }
}

/// Attach the same object diagnostics before or after FileData is available.
pub(crate) fn report(message: String, warnings: &[String]) -> String {
    if warnings.is_empty() { message } else { format!("{message}\n{}", warnings.join("\n")) }
}

/// Read a file by its extension. `layer` picks a GeoPackage table.
pub fn read(path: &Path, layer: Option<&str>) -> Result<FileData, String> {
    read_in(path, layer, Source::default())
}

/// [`read`] in the source system `source` resolves to: GML arcs given by a
/// radius depend on it.
pub fn read_in(path: &Path, layer: Option<&str>, source: Source) -> Result<FileData, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "geojson" | "json" => geojson(&std::fs::read(path).map_err(|e| io(path, e))?),
        "shp" | "dbf" | "shx" => shapefile(&path.with_extension("shp")),
        "gpkg" => geopackage(path, layer),
        "kml" => kml(&std::fs::read_to_string(path).map_err(|e| io(path, e))?),
        "kmz" => kmz(path),
        "gpx" => gpx(&std::fs::read_to_string(path).map_err(|e| io(path, e))?),
        "gml" | "xml" => gml_in(&std::fs::read_to_string(path).map_err(|e| io(path, e))?, source),
        "csv" | "txt" | "tsv" => csv(&std::fs::read_to_string(path).map_err(|e| io(path, e))?),
        other => Err(format!("unsupported file type .{other} (GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX, GML, CSV)")),
    }
}

fn io(path: &Path, e: std::io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// Vector file extensions this module reads (for file dialogs).
pub const EXTENSIONS: &[&str] = &["geojson", "json", "shp", "gpkg", "kml", "kmz", "gpx", "gml", "csv", "txt"];

/// What kind of geodata a file is, by its extension: the one file dialog
/// routes vector files here and rasters / point clouds to their own readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vector,
    Raster,
    PointCloud,
    Unknown,
}

pub fn kind(path: &Path) -> Kind {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        // Bare coordinates without a header row: a point cloud (XYZ in .txt).
        "txt" if super::pointcloud::txt_is_points(path) => Kind::PointCloud,
        e if EXTENSIONS.contains(&e) || e == "dbf" || e == "shx" || e == "xml" => Kind::Vector,
        "tif" | "tiff" | "asc" | "jpg" | "jpeg" | "png" | "jp2" => Kind::Raster,
        "las" | "laz" | "e57" | "ply" | "pts" | "xyz" => Kind::PointCloud,
        _ => Kind::Unknown,
    }
}

// ── CRS from declarations ───────────────────────────────────────────────────

/// `EPSG:xxxx` from a GeoJSON `crs` name, a URN or a URL.
fn epsg_from_name(name: &str) -> Option<String> {
    let name = name.trim().to_ascii_uppercase();
    let last = name.rsplit([':', '/', '#']).next()?;
    if last == "CRS84" {
        return Some("EPSG:4326".into());
    }
    // The legacy GML form http://www.opengis.net/gml/srs/epsg.xml#3857.
    let legacy = name.rsplit_once('#').is_some_and(|(head, _)| head.rsplit('/').next() == Some("EPSG.XML"));
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) && (legacy || name.split([':', '/', '#']).any(|s| s == "EPSG")))
        .then(|| format!("EPSG:{last}"))
}

/// The EPSG code a WKT names: the root `AUTHORITY` / `ID` (the last one in
/// the text), or a well-known ESRI name when there is none.
pub fn epsg_from_wkt(wkt: &str) -> Option<String> {
    let up = wkt.to_ascii_uppercase();
    for key in ["AUTHORITY[\"EPSG\",", "ID[\"EPSG\","] {
        if let Some(i) = up.rfind(key) {
            let rest = &up[i + key.len()..];
            let code: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
            if !code.is_empty() {
                return Some(format!("EPSG:{code}"));
            }
        }
    }
    let name = up.split('"').nth(1).unwrap_or("").replace(' ', "_");
    let known: &[(&str, &str)] = &[
        ("RD_NEW", "EPSG:28992"),
        ("AMERSFOORT_RD_NEW", "EPSG:28992"),
        ("BELGE_LAMBERT_1972", "EPSG:31370"),
        ("BELGE_LAMBERT_2008", "EPSG:3812"),
        ("BRITISH_NATIONAL_GRID", "EPSG:27700"),
        ("OSGB_1936_BRITISH_NATIONAL_GRID", "EPSG:27700"),
        ("CH1903+_LV95", "EPSG:2056"),
        ("RGF93_LAMBERT_93", "EPSG:2154"),
        ("RGF93_V1_LAMBERT-93", "EPSG:2154"),
        ("GCS_WGS_1984", "EPSG:4326"),
        ("WGS_84", "EPSG:4326"),
        ("WGS_1984_WEB_MERCATOR_AUXILIARY_SPHERE", "EPSG:3857"),
        ("ETRS89_/_LAEA_EUROPE", "EPSG:3035"),
        ("GDA2020_MGA_ZONE_55", "EPSG:7855"),
        ("GDA2020_MGA_ZONE_56", "EPSG:7856"),
    ];
    if let Some((_, c)) = known.iter().find(|(n, _)| *n == name) {
        return Some((*c).into());
    }
    // (WGS_1984|ETRS_1989|NAD_1983)_UTM_ZONE_31N and friends.
    let utm = name.split("UTM_ZONE_").nth(1)?;
    let zone: u32 = utm.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()?;
    let north = !utm.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with('S');
    if name.starts_with("ETRS") && north && (28..=38).contains(&zone) {
        Some(format!("EPSG:{}", 25800 + zone))
    } else if name.starts_with("NAD_1983") && north && (1..=23).contains(&zone) {
        Some(format!("EPSG:{}", 26900 + zone))
    } else if name.starts_with("WGS") || name.starts_with("ETRS") {
        Some(format!("EPSG:{}", if north { 32600 } else { 32700 } + zone))
    } else {
        None
    }
}

// ── GeoJSON ─────────────────────────────────────────────────────────────────

/// The CRS a GeoJSON document declares, and the one it is read in when it
/// declares none ([`FileData::crs`] and [`FileData::source_crs`]). RFC 7946
/// uses longitude, latitude. A legacy declaration that we cannot understand
/// is different from a file without one: both are then `None`.
pub(crate) fn geojson_crs(v: &Value) -> (Option<String>, Option<String>) {
    match v.get("crs") {
        None => (None, Some("EPSG:4326".into())),
        Some(c) => (c["properties"]["name"].as_str().and_then(epsg_from_name), None),
    }
}

pub fn geojson(bytes: &[u8]) -> Result<FileData, String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("GeoJSON: {e}"))?;
    let (crs, source_crs) = geojson_crs(&v);
    let v = if v["type"] == "Feature" { serde_json::json!({"type": "FeatureCollection", "features": [v]}) } else { v };
    let mut features = vector::parse_geojson(&v);
    if v["openinfra"]["formaat"] == crate::geoexport::FORMAT {
        for f in &mut features {
            without_restore_fields(&mut f.props, &Map::new());
        }
    }
    let mut warnings = Vec::new();
    if vector::more_results(&v, features.len()) {
        warnings.push(tr("Dit bestand bevat een deel van de resultaten.", "This file contains part of the results.").to_owned());
    }
    Ok(FileData { format: "GeoJSON", features, crs, source_crs, warnings, ..Default::default() })
}

/// The attributes of an element of an Open Infra drawing export without
/// the fields it made only to restore the drawing
/// ([`crate::geoexport::restore_field`]): a plain GIS import keeps the
/// room of the object data for the element's own attributes, as for an
/// export from before those fields. The element's own attributes that the
/// export kept apart in the [`crate::geoexport::CAD_EXTRA`] (`attributen`),
/// because a field of the export had their name, come back under that name
/// where it is free again (`cad_extra`, a text's `teksthoogte` and
/// `teksthoek`); one named like a field that stays (`laag`, `cad_type`)
/// gave way to it, as in an export from before. `renamed` maps a
/// GeoPackage column to the field it stands for, where they differ.
fn without_restore_fields(props: &mut Map<String, Value>, renamed: &Map<String, Value>) {
    let key = |column: &str| renamed.get(column).and_then(Value::as_str).unwrap_or(column).to_string();
    let field = |name: &str| props.iter().find(|(c, _)| key(c) == name).and_then(|(_, v)| v.as_str()).unwrap_or("").to_string();
    let (kind, layer) = (field("cad_type"), field("laag"));
    let apart = serde_json::from_str::<Value>(&field(crate::geoexport::CAD_EXTRA)).ok().and_then(|x| x["attributen"].as_object().cloned()).unwrap_or_default();
    props.retain(|c, _| !crate::geoexport::restore_field(&key(c), &kind, &layer));
    for (name, value) in apart {
        if !props.keys().any(|c| key(c).eq_ignore_ascii_case(&name)) {
            props.insert(name, value);
        }
    }
}

// ── Shapefile ───────────────────────────────────────────────────────────────

fn dbf_value(v: &shapefile::dbase::FieldValue) -> Value {
    use shapefile::dbase::FieldValue as F;
    match v {
        F::Character(Some(s)) | F::Memo(s) => Value::String(s.trim().to_string()),
        F::Numeric(Some(n)) | F::Double(n) | F::Currency(n) => serde_json::Number::from_f64(*n).map(Value::Number).unwrap_or(Value::Null),
        F::Float(Some(n)) => serde_json::Number::from_f64(*n as f64).map(Value::Number).unwrap_or(Value::Null),
        F::Integer(i) => Value::from(*i),
        F::Logical(Some(b)) => Value::Bool(*b),
        F::Date(Some(d)) => Value::String(format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())),
        _ => Value::Null,
    }
}

pub fn shapefile(path: &Path) -> Result<FileData, String> {
    use shapefile::Shape;
    let mut reader = shapefile::Reader::from_path(path).map_err(|e| format!("Shapefile {}: {e}", path.display()))?;
    let crs = std::fs::read_to_string(path.with_extension("prj")).ok().and_then(|w| epsg_from_wkt(&w));
    let mut features = Vec::new();
    for item in reader.iter_shapes_and_records() {
        let (shape, record) = item.map_err(|e| format!("Shapefile: {e}"))?;
        let mut f = Feature::default();
        let mut props = Map::new();
        for (k, v) in record {
            props.insert(k, dbf_value(&v));
        }
        f.props = props;
        let p2 = |x: f64, y: f64| -> XY { [x, y] };
        match shape {
            Shape::NullShape => {}
            Shape::Point(p) => f.points.push(p2(p.x, p.y)),
            Shape::PointM(p) => f.points.push(p2(p.x, p.y)),
            Shape::PointZ(p) => f.points.push(p2(p.x, p.y)),
            Shape::Multipoint(m) => f.points.extend(m.points().iter().map(|p| p2(p.x, p.y))),
            Shape::MultipointM(m) => f.points.extend(m.points().iter().map(|p| p2(p.x, p.y))),
            Shape::MultipointZ(m) => f.points.extend(m.points().iter().map(|p| p2(p.x, p.y))),
            Shape::Polyline(l) => f.lines.extend(l.parts().iter().map(|part| (part.iter().map(|p| p2(p.x, p.y)).collect(), false))),
            Shape::PolylineM(l) => f.lines.extend(l.parts().iter().map(|part| (part.iter().map(|p| p2(p.x, p.y)).collect(), false))),
            Shape::PolylineZ(l) => f.lines.extend(l.parts().iter().map(|part| (part.iter().map(|p| p2(p.x, p.y)).collect(), false))),
            Shape::Polygon(g) => f.lines.extend(g.rings().iter().map(|r| (r.points().iter().map(|p| p2(p.x, p.y)).collect(), true))),
            Shape::PolygonM(g) => f.lines.extend(g.rings().iter().map(|r| (r.points().iter().map(|p| p2(p.x, p.y)).collect(), true))),
            Shape::PolygonZ(g) => f.lines.extend(g.rings().iter().map(|r| (r.points().iter().map(|p| p2(p.x, p.y)).collect(), true))),
            Shape::Multipatch(_) => {}
        }
        features.push(f);
    }
    Ok(FileData { format: "Shapefile", features, crs, layers: Vec::new(), warnings: Vec::new(), skipped: 0, source_crs: None })
}

// ── WKB (GeoPackage) ────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpkgGeometryError {
    Corrupt,
    Unsupported(u32),
    UnsupportedEncoding,
}

struct Wkb<'a> {
    b: &'a [u8],
    i: usize,
}

impl Wkb<'_> {
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn u32(&mut self, le: bool) -> Option<u32> {
        let s: [u8; 4] = self.b.get(self.i..self.i + 4)?.try_into().ok()?;
        self.i += 4;
        Some(if le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    }
    fn f64(&mut self, le: bool) -> Option<f64> {
        let s: [u8; 8] = self.b.get(self.i..self.i + 8)?.try_into().ok()?;
        self.i += 8;
        Some(if le { f64::from_le_bytes(s) } else { f64::from_be_bytes(s) })
    }

    /// One geometry into `out`. ISO (1001, 2001, 3001) and EWKB-style flag
    /// dimensions are both read. Keep missing point Z distinct from zero.
    fn geometry(&mut self, out: &mut MeasuredShapes) -> Result<Option<u32>, GpkgGeometryError> {
        use GpkgGeometryError::{Corrupt, Unsupported};
        // WKB stores children immediately after each collection header. A
        // count of pending geometries consumes that preorder stream without
        // recursion or a fixed nesting limit.
        let mut pending = 1usize;
        let mut unsupported = None;
        while pending > 0 {
            pending -= 1;
            let le = match self.u8().ok_or(Corrupt)? { 0 => false, 1 => true, _ => return Err(Corrupt) };
            let raw = self.u32(le).ok_or(Corrupt)?;
            let (base, dims, has_z) = match raw {
                r if r & 0x8000_0000 != 0 || r & 0x4000_0000 != 0 => (r & 0xFFFF, 2 + (r & 0x8000_0000 != 0) as usize + (r & 0x4000_0000 != 0) as usize, r & 0x8000_0000 != 0),
                r if r >= 3000 => (r - 3000, 4, true),
                r if r >= 2000 => (r - 2000, 3, false),
                r if r >= 1000 => (r - 1000, 3, true),
                r => (r, 2, false),
            };
            let point = |w: &mut Self| {
                let x = w.f64(le)?;
                let y = w.f64(le)?;
                let z = if has_z { Some(w.f64(le)?).filter(|z| z.is_finite()) } else { None };
                for _ in 2 + has_z as usize..dims { w.f64(le)?; }
                Some(([x, y], z))
            };
            let line = |w: &mut Self| -> Option<Vec<P3>> {
                let n = w.u32(le)? as usize;
                if n.checked_mul(dims * 8)? > w.b.len().saturating_sub(w.i) { return None; }
                let points: Vec<P3> = (0..n).map(|_| point(w).map(position)).collect::<Option<_>>()?;
                points.iter().all(|p| p[0].is_finite() && p[1].is_finite()).then_some(points)
            };
            match base {
                1 => {
                    let (p, z) = point(self).ok_or(Corrupt)?;
                    if p[0].is_finite() && p[1].is_finite() { out.points.push((p, z)); }
                    else if !(p[0].is_nan() && p[1].is_nan()) { return Err(Corrupt); }
                }
                2 => out.lines.push(line(self).ok_or(Corrupt)?),
                3 => {
                    let rings = self.u32(le).ok_or(Corrupt)? as usize;
                    if rings > self.b.len().saturating_sub(self.i) / 4 { return Err(Corrupt); }
                    let polygon = (0..rings).map(|_| line(self).ok_or(Corrupt)).collect::<Result<Vec<_>, _>>()?;
                    out.polygons.push(polygon);
                }
                4..=7 => {
                    let count = self.u32(le).ok_or(Corrupt)? as usize;
                    if count > self.b.len().saturating_sub(self.i) / 5 { return Err(Corrupt); }
                    pending = pending.checked_add(count).ok_or(Corrupt)?;
                }
                8 => {
                    // CircularString uses a point array. Validate its bytes
                    // but do not turn a curve into straight segments. Empty
                    // curves preserve their record and optional attributes.
                    if !line(self).ok_or(Corrupt)?.is_empty() { unsupported.get_or_insert(base); }
                }
                _ => return Err(Unsupported(base)),
            }
        }
        Ok(unsupported)
    }
}

/// The parts of one geometry with their heights (0 where the file has none):
/// points, line strings and polygons (outer ring first, then islands).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shapes<P = P3> {
    pub points: Vec<P>,
    pub lines: Vec<Vec<P3>>,
    pub polygons: Vec<Vec<Vec<P3>>>,
}

pub(crate) type MeasuredShapes = Shapes<([f64; 2], Option<f64>)>;

fn position(([x, y], z): ([f64; 2], Option<f64>)) -> P3 {
    [x, y, z.unwrap_or(0.0)]
}

/// A GeoPackage geometry blob: the `GP` header (with an optional envelope),
/// then standard WKB.
pub fn gpkg_geometry(blob: &[u8], f: &mut Feature) -> bool {
    gpkg_geometry_result(blob, f).is_ok()
}

fn gpkg_geometry_result(blob: &[u8], f: &mut Feature) -> Result<(), GpkgGeometryError> {
    let parsed = gpkg_shapes_result(blob)?;
    let xy = |p: &P3| [p[0], p[1]];
    f.points.extend(parsed.points.iter().map(|(xy, _)| *xy));
    f.lines.extend(parsed.lines.iter().map(|l| (l.iter().map(xy).collect(), false)));
    for polygon in &parsed.polygons {
        f.push_area(polygon.iter().map(|r| r.iter().map(xy).collect()));
    }
    Ok(())
}

/// A GeoPackage geometry blob with its heights, or why it cannot be read.
pub fn gpkg_shapes(blob: &[u8]) -> Result<Shapes, String> {
    let Shapes { points, lines, polygons } = gpkg_measured_shapes(blob)?;
    Ok(Shapes { points: points.into_iter().map(position).collect(), lines, polygons })
}

/// Drawing restores need to know which points carry an actual height.
pub(crate) fn gpkg_measured_shapes(blob: &[u8]) -> Result<MeasuredShapes, String> {
    gpkg_shapes_result(blob).map_err(gpkg_error_text)
}

fn gpkg_error_text(error: GpkgGeometryError) -> String {
    match error {
        GpkgGeometryError::Corrupt => tr("onleesbare geometrie", "unreadable geometry").to_string(),
        GpkgGeometryError::Unsupported(kind) => format!("{} {kind}", tr("niet ondersteunde geometriesoort", "unsupported geometry type")),
        GpkgGeometryError::UnsupportedEncoding => tr("niet ondersteunde uitgebreide geometrie", "unsupported extended geometry").to_string(),
    }
}

fn gpkg_shapes_result(blob: &[u8]) -> Result<MeasuredShapes, GpkgGeometryError> {
    use GpkgGeometryError::{Corrupt, Unsupported, UnsupportedEncoding};
    let mut extended = false;
    let bytes = if blob.starts_with(b"GP") {
        if blob.len() < 8 || blob[2] != 0 || blob[3] & 0b1100_0000 != 0 { return Err(Corrupt); }
        extended = blob[3] & 0x20 != 0;
        let envelope = match (blob[3] >> 1) & 0b111 {
            0 => 0,
            1 => 32,
            2 | 3 => 48,
            4 => 64,
            _ => return Err(Corrupt),
        };
        blob.get(8 + envelope..).ok_or(Corrupt)?
    } else { blob };
    let mut parsed = Shapes::default();
    let mut wkb = Wkb { b: bytes, i: 0 };
    let kind = match wkb.geometry(&mut parsed) {
        Err(Corrupt) if extended => return Err(UnsupportedEncoding),
        result => result?,
    };
    // Legacy extended headers with fully readable WKB keep working. An
    // unknown extended payload is unsupported; standard WKB must be complete.
    if wkb.i != bytes.len() { return Err(if extended { UnsupportedEncoding } else { Corrupt }); }
    if let Some(kind) = kind { return Err(Unsupported(kind)); }
    Ok(parsed)
}

/// The feature tables of a GeoPackage: name, geometry column and srs id,
/// alphabetically.
pub fn gpkg_tables(db: &rusqlite::Connection) -> Result<Vec<(String, String, i64)>, String> {
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let mut st = db.prepare("SELECT c.table_name, g.column_name, g.srs_id FROM gpkg_contents c JOIN gpkg_geometry_columns g ON g.table_name = c.table_name WHERE c.data_type = 'features' ORDER BY c.table_name").map_err(err)?;
    let tables = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.filter_map(Result::ok).collect();
    Ok(tables)
}

/// `EPSG:xxxx` of a GeoPackage srs id: the one its spatial reference names
/// ([`gpkg_epsg`]), else the srs id itself when it is positive, as many
/// writers number them. Good enough to put map geometry in place.
pub fn gpkg_crs(db: &rusqlite::Connection, srs: i64) -> Option<String> {
    gpkg_epsg(db, srs).or_else(|| (srs > 0).then(|| format!("EPSG:{srs}")))
}

/// `EPSG:xxxx` when the spatial reference of a GeoPackage srs id is EPSG's
/// (its `organization`); a database-local id is no evidence of a system.
pub fn gpkg_epsg(db: &rusqlite::Connection, srs: i64) -> Option<String> {
    db.query_row("SELECT organization, organization_coordsys_id FROM gpkg_spatial_ref_sys WHERE srs_id = ?1", [srs], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .ok()
        .and_then(|(org, id)| org.eq_ignore_ascii_case("EPSG").then(|| format!("EPSG:{id}")))
}

/// Quote an SQLite identifier.
pub fn sql_name(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// The feature tables of a GeoPackage: `layer`, or all of them (in the CRS
/// of the first; a table in another CRS is left out with a warning). Each
/// feature of a file with several tables carries its table
/// ([`Feature::table`]).
pub fn geopackage(path: &Path, layer: Option<&str>) -> Result<FileData, String> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
    let tables = gpkg_tables(&db)?;
    let layers: Vec<String> = tables.iter().map(|t| t.0.clone()).collect();
    let chosen: Vec<(String, String, i64)> = match layer {
        Some(l) => vec![tables.iter().find(|t| t.0 == l).cloned().ok_or_else(|| format!("GeoPackage: no layer {l}"))?],
        None if tables.is_empty() => return Err("GeoPackage: no feature layers".into()),
        None => tables.clone(),
    };
    let crs = gpkg_crs(&db, chosen[0].2);
    // An Open Infra drawing export: its marker, with the fields its
    // columns stand for.
    let marker: Option<Value> = db
        .query_row("SELECT metadata FROM gpkg_metadata WHERE md_standard_uri = ?1 ORDER BY id LIMIT 1", [crate::geoexport::MARKER_URI], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|m| m["formaat"] == crate::geoexport::FORMAT);
    let mut features = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped = 0;
    for (table, geom_col, srs) in &chosen {
        let table_crs = gpkg_crs(&db, *srs);
        if table_crs != crs {
            warnings.push(format!(
                "GeoPackage: {} {table} {}: {} ({}); {}",
                tr("laag", "layer"),
                tr("overgeslagen", "skipped"),
                tr("ander coördinatenstelsel", "another coordinate system"),
                table_crs.as_deref().unwrap_or("?"),
                tr("kies die laag apart", "choose that layer on its own")
            ));
            continue;
        }
        let renamed = marker.as_ref().map(|m| m["kolommen"][table.as_str()].as_object().cloned().unwrap_or_default());
        let mut st = db.prepare(&format!("SELECT * FROM {}", sql_name(table))).map_err(err)?;
        let names: Vec<String> = st.column_names().into_iter().map(str::to_string).collect();
        let gi = names.iter().position(|n| n.eq_ignore_ascii_case(geom_col)).ok_or("GeoPackage: geometry column missing")?;
        let mut rows = st.query([]).map_err(err)?;
        let mut row_index = 0;
        'rows: while let Some(row) = rows.next().map_err(err)? {
            row_index += 1;
            let mut f = Feature::default();
            for (i, n) in names.iter().enumerate() {
                let v = row.get_ref(i).map_err(err)?;
                if i == gi {
                    if let ValueRef::Blob(b) = v {
                        if let Err(error) = gpkg_geometry_result(b, &mut f) {
                            warnings.push(format!("GeoPackage: {} {table}, {} {row_index} {}: {}", tr("laag", "layer"), tr("rij", "row"), tr("overgeslagen", "skipped"), gpkg_error_text(error)));
                            skipped += 1;
                            continue 'rows;
                        }
                    } else if !matches!(v, ValueRef::Null) {
                        warnings.push(format!("GeoPackage: {} {table}, {} {row_index} {}: {}", tr("laag", "layer"), tr("rij", "row"), tr("overgeslagen", "skipped"), tr("geometrie is geen blob", "geometry is not a blob")));
                        skipped += 1;
                        continue 'rows;
                    }
                    continue;
                }
                let val = match v {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(x) => Value::from(x),
                    ValueRef::Real(x) => serde_json::Number::from_f64(x).map(Value::Number).unwrap_or(Value::Null),
                    ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(_) => continue,
                };
                f.props.insert(n.clone(), val);
            }
            if let Some(renamed) = &renamed {
                without_restore_fields(&mut f.props, renamed);
            }
            if chosen.len() > 1 {
                f.table = Some(table.clone());
            }
            features.push(f);
        }
    }
    Ok(FileData { format: "GeoPackage", features, crs, layers, warnings, skipped, source_crs: None })
}

// ── KML / KMZ / GPX ─────────────────────────────────────────────────────────

fn kml_coords(text: &str) -> Vec<XY> {
    text.split_whitespace()
        .filter_map(|t| {
            let mut it = t.split(',').map(|v| v.trim().parse::<f64>());
            Some([it.next()?.ok()?, it.next()?.ok()?])
        })
        .collect()
}

fn kml_geometry(node: roxmltree::Node, f: &mut Feature) {
    let coords = |n: roxmltree::Node| n.descendants().find(|d| d.has_tag_name("coordinates")).and_then(|c| c.text()).map(kml_coords).unwrap_or_default();
    // MultiGeometry nests freely: an explicit stack keeps it off the call stack.
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match node.tag_name().name() {
            "Point" => f.points.extend(coords(node)),
            "LineString" => f.lines.push((coords(node), false)),
            "LinearRing" => f.lines.push((coords(node), true)),
            "Polygon" => {
                // The outer boundary first, whatever the order in the file.
                let mut rings: Vec<_> = node.descendants().filter(|d| d.has_tag_name("LinearRing")).collect();
                rings.sort_by_key(|r| !r.ancestors().any(|a| a.has_tag_name("outerBoundaryIs")));
                f.push_area(rings.into_iter().map(coords));
            }
            "MultiGeometry" => {
                pending.extend(node.children().rev().filter(|c| c.is_element()));
            }
            _ => {}
        }
    }
}

pub fn kml(text: &str) -> Result<FileData, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("KML: {e}"))?;
    let mut features = Vec::new();
    for pm in doc.descendants().filter(|n| n.has_tag_name("Placemark")) {
        let mut f = Feature::default();
        for child in pm.children().filter(|c| c.is_element()) {
            match child.tag_name().name() {
                "name" | "description" => {
                    if let Some(t) = child.text() {
                        f.props.insert(child.tag_name().name().into(), Value::String(t.trim().into()));
                    }
                }
                "ExtendedData" => {
                    for d in child.descendants().filter(|d| d.has_tag_name("Data") || d.has_tag_name("SimpleData")) {
                        let key = d.attribute("name").unwrap_or("").to_string();
                        let val = if d.has_tag_name("Data") { d.children().find(|c| c.has_tag_name("value")).and_then(|v| v.text()) } else { d.text() };
                        if !key.is_empty() {
                            f.props.insert(key, Value::String(val.unwrap_or("").trim().into()));
                        }
                    }
                }
                _ => kml_geometry(child, &mut f),
            }
        }
        features.push(f);
    }
    Ok(FileData { format: "KML", features, crs: Some("EPSG:4326".into()), layers: Vec::new(), warnings: Vec::new(), skipped: 0, source_crs: None })
}

pub fn kmz(path: &Path) -> Result<FileData, String> {
    let file = std::fs::File::open(path).map_err(|e| io(path, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("KMZ: {e}"))?;
    let name = (0..zip.len())
        .filter_map(|i| zip.by_index(i).ok().map(|f| f.name().to_string()))
        .find(|n| n.to_ascii_lowercase().ends_with(".kml"))
        .ok_or("KMZ: no .kml inside")?;
    let mut text = String::new();
    zip.by_name(&name).map_err(|e| format!("KMZ: {e}"))?.read_to_string(&mut text).map_err(|e| format!("KMZ: {e}"))?;
    let mut d = kml(&text)?;
    d.format = "KMZ";
    Ok(d)
}

pub fn gpx(text: &str) -> Result<FileData, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("GPX: {e}"))?;
    let pt = |n: roxmltree::Node| -> Option<XY> { Some([n.attribute("lon")?.parse().ok()?, n.attribute("lat")?.parse().ok()?]) };
    let name = |n: roxmltree::Node| n.children().find(|c| c.has_tag_name("name")).and_then(|c| c.text()).map(|t| t.trim().to_string());
    let mut features = Vec::new();
    for n in doc.root_element().children().filter(|c| c.is_element()) {
        let mut f = Feature::default();
        match n.tag_name().name() {
            "wpt" => {
                f.points.extend(pt(n));
                for c in n.children().filter(|c| c.is_element() && c.text().is_some()) {
                    f.props.insert(c.tag_name().name().into(), Value::String(c.text().unwrap_or("").trim().into()));
                }
            }
            "rte" => f.lines.push((n.children().filter(|c| c.has_tag_name("rtept")).filter_map(pt).collect(), false)),
            "trk" => {
                for seg in n.children().filter(|c| c.has_tag_name("trkseg")) {
                    f.lines.push((seg.children().filter(|c| c.has_tag_name("trkpt")).filter_map(pt).collect(), false));
                }
            }
            _ => continue,
        }
        if let Some(nm) = name(n) {
            f.props.entry("name").or_insert(Value::String(nm));
        }
        f.props.insert("gpx_type".into(), Value::String(n.tag_name().name().into()));
        features.push(f);
    }
    Ok(FileData { format: "GPX", features, crs: Some("EPSG:4326".into()), layers: Vec::new(), warnings: Vec::new(), skipped: 0, source_crs: None })
}

// ── GML (simple features, GML 2 and 3) ─────────────────────────────────────

fn gml_numbers(text: &str, separator: Option<char>) -> Result<Vec<f64>, String> {
    text.split(|c: char| separator.map_or_else(|| c.is_whitespace(), |s| c == s)).filter(|t| separator.is_some() || !t.is_empty()).map(|t| {
        let v = t.trim().parse::<f64>().map_err(|_| format!("GML: {} '{t}'", tr("ongeldig coördinaatgetal", "invalid coordinate number")))?;
        if !v.is_finite() { return Err(format!("GML: {} '{t}'", tr("niet-eindig coördinaatgetal", "non-finite coordinate number"))); }
        Ok(v)
    }).collect()
}

fn gml_dimension(node: roxmltree::Node, fallback: usize) -> Result<usize, String> {
    match node.ancestors().find_map(|n| n.attribute("srsDimension")) {
        Some(text) => match text.trim().parse::<usize>() {
            Ok(d) if d >= 2 => Ok(d),
            _ => Err(format!("GML: srsDimension '{text}' {}", tr("kan niet naar XY worden gelezen", "cannot be read as XY"))),
        },
        None => Ok(fallback),
    }
}

// XML comments can split a simple value into several text nodes. Joining
// without added whitespace preserves the XML value, including split numbers.
fn gml_text(node: roxmltree::Node) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn gml_coords(node: roxmltree::Node, dim: usize) -> Result<Vec<XY>, String> {
    // GML 3: inherit the nearest dimension from the coordinate or geometry.
    if let Some(list) = node.descendants().find(|d| d.has_tag_name("posList")) {
        let d = gml_dimension(list, dim)?;
        let v = gml_numbers(gml_text(list).trim(), None)?;
        if v.len() % d != 0 { return Err(tr("GML: onvolledige coördinaat in posList", "GML: incomplete coordinate in posList").into()); }
        return Ok(v.chunks_exact(d).map(|c| [c[0], c[1]]).collect());
    }
    let mut pos = Vec::new();
    for p in node.descendants().filter(|d| d.has_tag_name("pos")) {
        let v = gml_numbers(gml_text(p).trim(), None)?;
        let d = gml_dimension(p, v.len())?;
        if d < 2 || v.len() != d { return Err(tr("GML: onvolledige coördinaat in pos", "GML: incomplete coordinate in pos").into()); }
        pos.push([v[0], v[1]]);
    }
    if !pos.is_empty() { return Ok(pos); }
    // GML 2: x,y[,z] tuples, separated by whitespace.
    if let Some(c) = node.descendants().find(|d| d.has_tag_name("coordinates")) {
        let mut dimension = None;
        return gml_text(c).split_whitespace().map(|tuple| {
            let v = gml_numbers(tuple, Some(','))?;
            let d = *dimension.get_or_insert(gml_dimension(c, v.len())?);
            if d < 2 || v.len() != d { return Err(tr("GML: onvolledige coordinates-tuple", "GML: incomplete coordinates tuple").into()); }
            Ok([v[0], v[1]])
        }).collect();
    }
    Ok(Vec::new())
}

/// What a general GML document holds for its curves: the elements by
/// `gml:id` (`None` for an id used twice), and whether its coordinates are in
/// metres.
struct GmlDoc<'a, 'i, 'm> {
    ids: std::collections::HashMap<&'a str, Option<roxmltree::Node<'a, 'i>>>,
    metres: &'m dyn Fn() -> Result<bool, String>,
}

// A curve is read whole, arcs densified, before any length check; an
// unhandled part must not become a partial ring.
fn gml_curve<'a, 'i>(root: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>) -> Result<Vec<XY>, String> {
    let resolve = |href: &str| -> Result<roxmltree::Node<'a, 'i>, String> {
        let id = href.strip_prefix('#').ok_or_else(|| format!("GML: {} '{href}'", tr("externe verwijzing wordt niet ondersteund", "external reference is unsupported")))?;
        match doc.ids.get(id) {
            Some(Some(node)) => Ok(*node),
            Some(None) => Err(format!("GML: {} '{id}'", tr("dubbel gml:id", "duplicate gml:id"))),
            None => Err(format!("GML: {} '{id}'", tr("ontbrekende geometrie", "missing geometry"))),
        }
    };
    super::gml_curve::curve(root, &|n| gml_coords(n, 2), &resolve, doc.metres)
}

/// The geometry elements directly under a property, read into `f`.
fn gml_geometry<'a, 'i>(node: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>, f: &mut Feature) -> Result<bool, String> {
    let mut pending = vec![node];
    let mut recognized = false;
    while let Some(node) = pending.pop() {
        let name = node.tag_name().name();
        match name {
            "Point" => {
                let points = gml_coords(node, 2)?;
                if points.len() != 1 { return Err(tr("GML: Point verwacht één coördinaat", "GML: Point expects one coordinate").into()); }
                f.points.extend(points);
            }
            "LineString" | "Curve" | "LineStringSegment" | "LinearRing" | "Ring" | "CompositeCurve" | "OrientableCurve" => {
                let ring = matches!(name, "LinearRing" | "Ring");
                let points = gml_curve(node, doc)?;
                if ring && points.len() < 3 { return Err(format!("GML: {} {name}", tr("te weinig coördinaten in", "too few coordinates in"))); }
                if !points.is_empty() { f.lines.push((points, ring)); }
            }
            "Polygon" | "Surface" | "PolygonPatch" => {
                let rings: Vec<_> = node.descendants().filter(|d| d.has_tag_name("LinearRing") || d.has_tag_name("Ring")).collect();
                pending.extend(rings.into_iter().rev());
            }
            "MultiPoint" | "MultiCurve" | "MultiLineString" | "MultiSurface" | "MultiPolygon" | "MultiGeometry" | "CompositeSurface" => {
                // pointMember / surfaceMembers: the geometries one level down.
                let parts: Vec<_> = node.children().filter(|c| c.is_element()).flat_map(|m| m.children().filter(|c| c.is_element())).collect();
                pending.extend(parts.into_iter().rev());
            }
            _ => continue,
        }
        recognized = true;
    }
    Ok(recognized)
}

/// Features from a GML file: every member of a feature collection (or of a
/// WFS response) with its geometry and its simple properties. The CRS comes
/// from the first `srsName`.
pub fn gml(text: &str) -> Result<FileData, String> {
    gml_in(text, Source::default())
}

/// [`gml`], read in the source system `source` resolves to.
pub fn gml_in(text: &str, source: Source) -> Result<FileData, String> {
    if super::planning::gml::is_imro(text) { return Ok(super::planning::gml::parse_in(text, source)?.file_data()); }
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("GML: {e}"))?;
    let root = doc.root_element();
    let crs = doc.descendants().find_map(|n| n.attribute("srsName")).and_then(epsg_from_name);
    // The link index holds `gml:id` only (GML 3.1 and 3.2): an application
    // attribute named `id` is no link target.
    let mut ids = std::collections::HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element()) {
        if let Some(id) = n.attributes().find(|a| a.name() == "id" && a.namespace().is_some_and(|ns| matches!(ns, "http://www.opengis.net/gml" | "http://www.opengis.net/gml/3.2"))) {
            ids.entry(id.value()).and_modify(|e| *e = None).or_insert(Some(n));
        }
    }
    let source_crs = source.resolve(crs.as_deref());
    let metres = metres_once(source_crs.clone());
    let curves = GmlDoc { ids, metres: &metres };
    let members: Vec<roxmltree::Node> = root
        .children()
        .filter(|c| c.is_element())
        .flat_map(|m| {
            let n = m.tag_name().name();
            if n == "featureMember" || n == "member" {
                m.children().filter(|c| c.is_element()).collect::<Vec<_>>()
            } else if n == "featureMembers" {
                m.children().filter(|c| c.is_element()).collect()
            } else {
                Vec::new()
            }
        })
        .collect();
    let mut features = Vec::new();
    let mut warnings = Vec::new();
    for (index, fnode) in members.into_iter().enumerate() {
        let id = fnode.attributes().find(|a| a.name() == "id").map(|a| a.value().to_string());
        let parsed = (|| -> Result<Feature, String> {
        let mut f = Feature::default();
        for prop in fnode.children().filter(|c| c.is_element()) {
            let mut geom = false;
            for g in prop.children().filter(|c| c.is_element()) {
                if gml_geometry(g, &curves, &mut f)? { geom = true; break; }
            }
            if !geom {
                if let Some(t) = prop.text().map(str::trim).filter(|t| !t.is_empty()) {
                    if prop.children().all(|c| !c.is_element()) {
                        f.props.insert(prop.tag_name().name().to_string(), number(t).and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| Value::String(t.to_string())));
                    }
                }
            }
        }
        if let Some(id) = &id {
            f.props.entry("gml_id").or_insert(Value::String(id.clone()));
        }
        Ok(f)
        })();
        match parsed {
            Ok(f) => features.push(f),
            Err(error) => warnings.push(format!("GML: object {} {}: {}", id.filter(|id| !id.trim().is_empty()).unwrap_or_else(|| (index + 1).to_string()), tr("overgeslagen", "skipped"), error.strip_prefix("GML: ").unwrap_or(&error))),
        }
    }
    let skipped = warnings.len();
    Ok(FileData { format: "GML", features, crs, layers: Vec::new(), warnings, skipped, source_crs })
}

// ── CSV ─────────────────────────────────────────────────────────────────────

struct CsvRecord {
    end: usize,
    lines: usize,
    fields: Vec<String>,
    invalid: bool,
}

/// One decoder for complete records and physical-line recovery. Recovery
/// keeps main's permissive fields, but never joins two physical lines.
fn csv_record(text: &str, sep: char, physical: bool) -> CsvRecord {
    let mut out = CsvRecord { end: text.len(), lines: 0, fields: Vec::new(), invalid: false };
    let mut cur = String::new();
    let mut quoted = false;
    let mut quoted_field = false;
    let field = |fields: &mut Vec<String>, cur: &mut String, quoted: bool| {
        let value = std::mem::take(cur);
        fields.push(if quoted { value } else { value.trim().to_string() });
    };
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '\r' | '\n') {
            let end = if c == '\r' && chars.peek().is_some_and(|(_, c)| *c == '\n') {
                chars.next(); i + 2
            } else { i + 1 };
            out.lines += 1;
            if !quoted || physical {
                field(&mut out.fields, &mut cur, quoted_field);
                out.end = end;
                return out;
            }
            cur.push_str(&text[i..end]);
            continue;
        }
        match c {
            '"' if quoted && chars.peek().is_some_and(|(_, c)| *c == '"') => {
                cur.push('"');
                chars.next();
            }
            '"' => {
                if !physical {
                    let next = chars.clone().map(|(_, c)| c)
                        .find(|c| !c.is_whitespace() || matches!(*c, '\r' | '\n') || *c == sep);
                    let invalid_close = quoted && next.is_some_and(|c| c != sep && !matches!(c, '\r' | '\n'));
                    let invalid_open = !quoted && !cur.trim().is_empty();
                    if invalid_close || invalid_open {
                        out.end = i;
                        out.invalid = true;
                        return out;
                    }
                }
                if !quoted && cur.trim().is_empty() { quoted_field = true; cur.clear(); }
                quoted = !quoted;
            }
            c if c == sep && !quoted => {
                field(&mut out.fields, &mut cur, quoted_field);
                quoted_field = false;
            }
            c if quoted_field && !quoted && c.is_whitespace() => {}
            c => cur.push(c),
        }
    }
    field(&mut out.fields, &mut cur, quoted_field);
    out.invalid = quoted && !physical;
    out
}

/// Complete records with their physical start line. Keep newlines inside
/// quoted fields verbatim. Malformed records are replayed by the same
/// decoder one physical line at a time, preserving later readable rows.
fn csv_records(text: &str, sep: char, warnings: &mut Vec<String>) -> Vec<(usize, Vec<String>)> {
    let mut records = Vec::new();
    let (mut start, mut line) = (0usize, 1usize);
    while start < text.len() {
        let tail = &text[start..];
        let record = csv_record(tail, sep, false);
        if !record.invalid {
            if !tail[..record.end].trim().is_empty() { records.push((line, record.fields)); }
            line += record.lines;
            start += record.end;
            continue;
        }
        warnings.push(format!("CSV: {} {line}; {}",
            crate::lang::tr("niet afgesloten aangehaald veld vanaf regel", "unterminated quoted field starting on line"),
            crate::lang::tr("resterende regels afzonderlijk gelezen", "remaining lines read separately")));
        // Recover only the first physical line. The following record may
        // contain valid quoted newlines and must use normal decoding again.
        let physical = csv_record(tail, sep, true);
        if !tail[..physical.end].trim().is_empty() { records.push((line, physical.fields)); }
        line += physical.lines;
        start += physical.end;
    }
    records
}

fn number(s: &str) -> Option<f64> {
    let t = s.trim();
    t.parse().ok().or_else(|| if t.matches(',').count() == 1 && !t.contains('.') { t.replace(',', ".").parse().ok() } else { None })
}

/// Points from a table with coordinate columns: x/y, easting/northing,
/// lon/lat (also Dutch names). `;`, tab or `,` separated.
pub fn csv(text: &str) -> Result<FileData, String> {
    let head = text.lines().find(|line| !line.trim().is_empty()).ok_or("CSV: empty file")?;
    let sep = [';', '\t', ','].into_iter().max_by_key(|s| head.matches(*s).count()).unwrap_or(',');
    let mut warnings = Vec::new();
    let mut records = csv_records(text, sep, &mut warnings).into_iter();
    let (_, head) = records.next().ok_or("CSV: empty file")?;
    let cols: Vec<String> = head.into_iter().map(|c| c.trim().trim_start_matches('\u{feff}').to_string()).collect();
    let find = |names: &[&str]| cols.iter().position(|c| names.iter().any(|n| c.eq_ignore_ascii_case(n)));
    let (ix, iy, geographic) = if let (Some(x), Some(y)) = (find(&["lon", "lng", "long", "longitude", "lengtegraad"]), find(&["lat", "latitude", "breedtegraad"])) {
        (x, y, true)
    } else if let (Some(x), Some(y)) = (find(&["x", "easting", "east", "e", "x_rd", "rd_x", "xcoord", "x_coord"]), find(&["y", "northing", "north", "n", "y_rd", "rd_y", "ycoord", "y_coord"])) {
        (x, y, false)
    } else {
        return Err(format!("CSV: no coordinate columns (x/y, easting/northing or lon/lat) in {}", cols.join(", ")));
    };
    let mut features = Vec::new();
    let mut skipped = 0;
    for (line_number, vals) in records {
        let coordinate = |index: usize| {
            vals.get(index).and_then(|v| number(v)).filter(|v| v.is_finite()).ok_or_else(|| format!("CSV: {} {line_number}: {} {}; {}", crate::lang::tr("regel", "line"), crate::lang::tr("ontbrekende of ongeldige coördinaat in kolom", "missing or invalid coordinate in column"), cols[index], crate::lang::tr("rij overgeslagen", "row skipped")))
        };
        let (x, y) = match coordinate(ix).and_then(|x| coordinate(iy).map(|y| (x, y))) {
            Ok(xy) => xy,
            Err(error) => { skipped += 1; warnings.push(error); continue; }
        };
        let mut f = Feature { points: vec![[x, y]], ..Default::default() };
        for (i, c) in cols.iter().enumerate() {
            if i != ix && i != iy {
                if let Some(v) = vals.get(i) {
                    f.props.insert(c.clone(), number(v).and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| Value::String(v.clone())));
                }
            }
        }
        features.push(f);
    }
    Ok(FileData { format: "CSV", features, crs: geographic.then(|| "EPSG:4326".to_string()), layers: Vec::new(), warnings, skipped, source_crs: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_csv_recovery_keeps_a_multiline_successor(source: &str) {
        let expected_points = vec![[100.0, 200.0], [110.0, 220.0], [120.0, 240.0]];
        let mut failures = Vec::new();
        for separator in [',', ';', '\t'] {
            for newline in ["\n", "\r\n"] {
                let text = source.replace(',', &separator.to_string()).replace('\n', newline);
                let data = match csv(&text) {
                    Ok(data) => data,
                    Err(error) => { failures.push(format!("{separator:?}/{newline:?}: {error}")); continue; }
                };
                let points = data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>();
                let note = data.features.get(1).and_then(|f| f.props.get("note")).and_then(Value::as_str);
                let expected_note = format!("put{newline}west");
                if points != expected_points || data.skipped != 1 || note != Some(expected_note.as_str()) {
                    failures.push(format!("{separator:?}/{newline:?}: points={points:?}, skipped={}, note={note:?}", data.skipped));
                }
            }
        }
        // Collect every variant before failing, so the negative control
        // proves both line endings and all three separators independently.
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn sol_csv_note_first_recovery_preserves_the_next_multiline_record() {
        assert_csv_recovery_keeps_a_multiline_successor(
            "note,x,y\ngoed,100,200\n\"onaf,bad,210\n\"put\nwest\",110,220\neind,120,240");
    }

    #[test]
    fn sol_csv_coordinate_first_recovery_preserves_the_next_multiline_note() {
        assert_csv_recovery_keeps_a_multiline_successor(
            "x,y,note\n100,200,goed\nbad,210,\"onaf\n110,220,\"put\nwest\"\n120,240,eind");
    }

    #[test]
    fn sol_csv_broken_note_with_bad_coordinates_keeps_both_later_rows() {
        let text = "x,y,note\n100,200,goed\nbad,210,\"onaf\n110,220,\"normaal\"\n120,240,goed";
        let data = csv(text).unwrap();
        assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(),
            vec![[100.0, 200.0], [110.0, 220.0], [120.0, 240.0]]);
        assert_eq!(data.skipped, 1);
        assert_eq!(data.features[1].props["note"], "normaal");
        assert!(!data.warnings.is_empty());
    }

    #[test]
    fn sol_csv_broken_note_with_valid_coordinates_keeps_every_point() {
        let text = "x,y,note\n100,200,goed\n105,210,\"onaf\n110,220,\"normaal\"\n120,240,goed";
        let data = csv(text).unwrap();
        assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(),
            vec![[100.0, 200.0], [105.0, 210.0], [110.0, 220.0], [120.0, 240.0]]);
        assert_eq!(data.skipped, 0);
        assert_eq!(data.features[1].props["note"], "onaf");
        assert_eq!(data.features[2].props["note"], "normaal");
        assert!(!data.warnings.is_empty());
    }

    #[test]
    fn sol_csv_multiline_note_preserves_both_points_full_text_and_no_warnings() {
        let text = "x,y,note\n100,200,\"put\nwest\"\n110,220,normaal";
        let data = csv(text).unwrap();
        assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(), vec![[100.0, 200.0], [110.0, 220.0]]);
        assert_eq!(data.features[0].props["note"], "put\nwest");
        assert_eq!(data.features[1].props["note"], "normaal");
        assert!(data.warnings.is_empty(), "geen onterechte waarschuwing voor west: {:?}", data.warnings);
    }

    #[test]
    fn csv_unterminated_note_diagnostic_does_not_count_a_skipped_point() {
        let data = csv("x,y,note\n100,200,\"unfinished\n110,220,normaal\n").unwrap();
        assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(), vec![[100.0, 200.0], [110.0, 220.0]]);
        assert_eq!(data.warnings.len(), 1);
        assert_eq!(data.skipped, 0);
    }

    #[test]
    fn csv_and_gml_keep_read_diagnostics_in_the_result() {
        let csv_data = csv("x,y\n100,200\nbad,220\n").unwrap();
        assert_eq!(csv_data.skipped, 1);
        assert_eq!(csv_data.warnings.len(), 1);

        let generic = gml(include_str!("../../tests/fixtures/gml/mixed.gml")).unwrap();
        assert_eq!((generic.features.len(), generic.skipped, generic.warnings.len()), (1, 1, 1));
    }

    #[test]
    fn imro_unreadable_geometry_diagnostics_stay_in_the_read_result() {
        let text = include_str!("../../tests/fixtures/planning/synthetic-imro.gml").replace("<imro:geometrie xlink:href=\"#polygon\"/>", "");
        let data = gml(&text).unwrap();
        assert_eq!(data.format, "IMRO");
        assert!(!data.features.is_empty());
        assert!(data.warnings.iter().any(|w| w == &format!("zone: {}", tr("geen tekenbare geometrie", "no drawable geometry"))));
    }

    const GML: &str = include_str!("../../tests/fixtures/gml/features.gml");

    fn with_first_gml_line(geometry: &str) -> String {
        let doc = roxmltree::Document::parse(GML).unwrap();
        let line = doc.descendants().find(|n| n.has_tag_name("LineString")).unwrap();
        let mut text = GML.to_string();
        text.replace_range(line.range(), geometry);
        text
    }

    #[test]
    fn gml_fixture_inherits_dimensions_and_preserves_crs_and_ids() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gml/features.gml");
        let data = read(&path, None).unwrap();
        assert_eq!(data.crs.as_deref(), Some("EPSG:2056"));
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[0].props["gml_id"], "line-1");
        assert_eq!(data.features[0].lines[0].0, vec![[2600000.0, 1200000.0], [2600010.0, 1200020.0]]);
        assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
    }

    #[test]
    fn gml_skips_invalid_or_incomplete_coordinate_tuples_with_internal_details() {
        for (from, to) in [
            ("2600000 1200000 5 2600010 1200020 6", "2600000 bad 1200000 5 2600010 1200020 6"),
            ("2600000 1200000 5 2600010 1200020 6", "2600000 1200000 5 2600010 1200020"),
            ("2600000 1200000 5 2600010 1200020 6", ""),
            ("2600005 1200005", "2600005 bad 1200005"),
            ("2600005 1200005", "2600005"),
            ("2600005 1200005", "NaN 1200005"),
            ("2600005 1200005", "inf 1200005"),
            ("srsDimension=\"3\"", "srsDimension=\"0\""),
            ("srsDimension=\"3\"", "srsDimension=\"bad\""),
        ] {
            let bad = GML.replace(from, to);
            assert_ne!(bad, GML);
            let data = gml(&bad).unwrap();
            assert_eq!(data.features.len(), 1, "{from} -> {to}");
            assert_eq!(data.warnings.len(), 1, "{from} -> {to}");
            assert!(data.warnings[0].contains(tr("overgeslagen", "skipped")));
        }
    }

    #[test]
    fn gml2_coordinates_reject_invalid_numbers_without_shifting_tuples() {
        let text = GML.replace("<gml:pos>2600005 1200005</gml:pos>", "<gml:coordinates>2600005,1200005,7</gml:coordinates>");
        assert_eq!(gml(&text).unwrap().features[1].points[0], [2600005.0, 1200005.0]);
        for tuple in ["2600005,bad,1200005", "2600005,NaN,7", "2600005,1200005,inf", "2600005"] {
            let data = gml(&text.replace("2600005,1200005,7", tuple)).unwrap();
            assert_eq!(data.features.len(), 1, "{tuple}");
            assert_eq!(data.features[0].props["gml_id"], "line-1");
            assert_eq!(data.warnings.len(), 1);
        }
    }

    #[test]
    fn gml_handles_empty_missing_optional_fields_large_numbers_and_broken_xml() {
        let empty = r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml"/>"#;
        assert!(gml(empty).unwrap().features.is_empty());
        let huge = gml(&GML.replace("2600005 1200005", "1e100 -1e100")).unwrap();
        assert_eq!(huge.features[1].points[0], [1e100, -1e100]);
        for text in ["", "<", &GML[..GML.len() / 2]] {
            assert!(gml(text).is_err());
        }
    }

    #[test]
    fn gml_nil_properties_preserve_other_features_without_fake_coordinates() {
        for geometry in [
            "<t:geometry nilReason=\"unknown\"/>",
            "<t:geometry xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\"/>",
            "<t:geometry><gml:MultiSurface/></t:geometry>",
        ] {
            let missing = format!("<wfs:member><t:missing gml:id=\"missing\">{geometry}<t:height xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\"/></t:missing></wfs:member>");
            let text = GML.replace("</wfs:FeatureCollection>", &format!("{missing}</wfs:FeatureCollection>"));
            let data = gml(&text).unwrap();
            assert_eq!(data.features.len(), 3);
            assert_eq!(data.features[0].lines[0].0, vec![[2600000.0, 1200000.0], [2600010.0, 1200020.0]]);
            assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
            assert!(data.features[2].points.is_empty() && data.features[2].lines.is_empty());
            assert_eq!(data.features[2].props["gml_id"], "missing");
        }
    }

    #[test]
    fn gml_composite_ring_keeps_every_part_and_the_adjacent_point() {
        let ring = "<gml:Polygon><gml:exterior><gml:Ring><gml:curveMember><gml:LineString><gml:posList>0 0 10 0</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:LineString><gml:posList>10 0 10 10</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:LineString><gml:posList>10 10 0 0</gml:posList></gml:LineString></gml:curveMember></gml:Ring></gml:exterior></gml:Polygon>";
        let data = gml(&with_first_gml_line(ring)).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[0].lines[0], (vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 0.0]], true));
        assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn gml_empty_curve_container_does_not_hide_the_adjacent_point() {
        let text = with_first_gml_line("<gml:Curve><gml:segments/></gml:Curve>");
        assert_ne!(text, GML);
        let data = gml(&text).unwrap();
        assert_eq!(data.features.len(), 2);
        assert!(data.features[0].lines.is_empty());
        assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
    }

    #[test]
    fn gml_projects_complete_four_and_five_dimensional_tuples_to_xy() {
        for (dim, values) in [(4, "1 2 3 4 5 6 7 8"), (5, "1 2 3 4 5 6 7 8 9 10")] {
            let text = GML.replace("srsDimension=\"3\"", &format!("srsDimension=\"{dim}\""))
                .replace("2600000 1200000 5 2600010 1200020 6", values);
            let data = gml(&text).unwrap();
            assert_eq!(data.features[0].lines[0].0, vec![[1.0, 2.0], [if dim == 4 { 5.0 } else { 6.0 }, if dim == 4 { 6.0 } else { 7.0 }]]);
            assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
        }
    }

    #[test]
    fn gml_bad_object_does_not_discard_the_valid_adjacent_point() {
        let data = gml(&GML.replace("2600000 1200000 5 2600010 1200020 6", "2600000 broken 5 2600010 1200020 6")).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(&format!("line-1 {}", tr("overgeslagen", "skipped"))));
        assert_eq!(data.skipped, 1);
    }

    #[test]
    fn gml_bad_line_between_two_points_is_skipped_and_counted() {
        let text = r#"<gml:FeatureCollection xmlns:gml="http://www.opengis.net/gml" xmlns:t="urn:test">
          <gml:featureMember><t:point gml:id="p1"><t:geometry><gml:Point><gml:pos>0 0</gml:pos></gml:Point></t:geometry></t:point></gml:featureMember>
          <gml:featureMember><t:line gml:id="broken"><t:geometry><gml:LineString><gml:posList>1 2 bad 3 4</gml:posList></gml:LineString></t:geometry></t:line></gml:featureMember>
          <gml:featureMember><t:point gml:id="p2"><t:geometry><gml:Point><gml:pos>10 10</gml:pos></gml:Point></t:geometry></t:point></gml:featureMember>
        </gml:FeatureCollection>"#;
        let data = gml(text).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[0].points, vec![[0.0, 0.0]]);
        assert_eq!(data.features[1].points, vec![[10.0, 10.0]]);
        assert_eq!(data.skipped, 1);
    }

    #[test]
    fn gml_projects_pos_in_any_complete_dimension_and_trims_the_attribute() {
        for (dimension, values) in [("4", "1 2 3 4"), (" 2 ", "1 2"), ("5", "1 2 3 4 5")] {
            let text = GML.replace("<gml:Point>", &format!("<gml:Point srsDimension=\"{dimension}\">"))
                .replace("2600005 1200005", values);
            assert_ne!(text, GML);
            let data = gml(&text).unwrap();
            assert_eq!(data.features.len(), 2);
            assert_eq!(data.features[1].points, vec![[1.0, 2.0]]);
            assert_eq!(data.skipped, 0);
        }
    }

    #[test]
    fn gml_deep_curves_and_collections_keep_the_geometry_read_by_main() {
        for depth in [65, 256] {
            for (container, member) in [("CompositeCurve", "curveMember"), ("MultiGeometry", "geometryMember")] {
                let mut geometry = "<gml:LineString><gml:posList>0 0 10 0</gml:posList></gml:LineString>".to_string();
                for _ in 0..depth {
                    geometry = format!("<gml:{container}><gml:{member}>{geometry}</gml:{member}></gml:{container}>");
                }
                let data = gml(&with_first_gml_line(&geometry)).unwrap();
                assert_eq!(data.features.len(), 2, "{container}, depth {depth}");
                assert_eq!(data.features[0].lines[0], (vec![[0.0, 0.0], [10.0, 0.0]], false));
                assert_eq!(data.features[1].points, vec![[2600005.0, 1200005.0]]);
                assert_eq!(data.skipped, 0);
            }
        }
    }

    #[test]
    fn gml_coordinate_comments_preserve_every_text_part() {
        let text = GML.replace("2600000 1200000 5 2600010 1200020 6", "2600000 1200000 5<!--comment--> 2600010 1200020 6");
        let data = gml(&text).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[0].lines[0].0, vec![[2600000.0, 1200000.0], [2600010.0, 1200020.0]]);
        assert_eq!(data.skipped, 0);
    }

    #[test]
    fn gml_bad_number_after_a_comment_cannot_hide_behind_a_valid_prefix() {
        let text = GML.replace("2600000 1200000 5 2600010 1200020 6", "2600000 1200000 5 2600010 1200020 6<!--comment--> BAD");
        let data = gml(&text).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
        assert_eq!(data.skipped, 1);
    }

    #[test]
    fn gml_linear_segments_are_joined_and_unsupported_parts_are_reported() {
        let curve = "<gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>0 0 10 0</gml:posList></gml:LineStringSegment><gml:LineStringSegment><gml:posList>10 0 10 10</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>";
        let data = gml(&with_first_gml_line(curve)).unwrap();
        assert_eq!(data.features[0].lines[0], (vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], false));
        assert!(data.warnings.is_empty());
        for curve in [curve.replace("LineStringSegment", "BSpline"), curve.replace("10 0 10 10", "20 0 10 10")] {
            let data = gml(&with_first_gml_line(&curve)).unwrap();
            assert_eq!(data.features.len(), 1);
            assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
            assert_eq!(data.warnings.len(), 1);
            assert_eq!(data.skipped, 1);
        }
    }

    #[test]
    fn gml_arcs_are_densified_between_linear_segments() {
        // A half circle over (5, 0) between two straight parts, then the same
        // curve reversed through an OrientableCurve.
        let curve = "<gml:Curve><gml:segments><gml:LineStringSegment><gml:posList>-5 -5 0 0</gml:posList></gml:LineStringSegment><gml:Arc><gml:posList>0 0 5 5 10 0</gml:posList></gml:Arc><gml:LineStringSegment><gml:posList>10 0 15 -5</gml:posList></gml:LineStringSegment></gml:segments></gml:Curve>";
        let data = gml(&with_first_gml_line(curve)).unwrap();
        assert!(data.warnings.is_empty(), "{:?}", data.warnings);
        let (line, closed) = &data.features[0].lines[0];
        assert!(!closed);
        assert_eq!((line[0], line[1], *line.last().unwrap()), ([-5.0, -5.0], [0.0, 0.0], [15.0, -5.0]));
        assert!(line.len() > 30, "{}", line.len());
        assert!(line.windows(2).all(|w| w[0] != w[1]));
        let arc = &line[1..line.len() - 1];
        assert!(arc.iter().all(|p| ((p[0] - 5.0).hypot(p[1]) - 5.0).abs() < 1e-9 && p[1] >= -1e-9));
        let reversed = format!("<gml:OrientableCurve orientation=\"-\"><gml:baseCurve>{curve}</gml:baseCurve></gml:OrientableCurve>");
        let data = gml(&with_first_gml_line(&reversed)).unwrap();
        let mut back = data.features[0].lines[0].0.clone();
        back.reverse();
        assert_eq!(&back, line);
    }

    #[test]
    fn gml_reversed_curve_follows_a_link_in_the_same_document() {
        // The base curve lives in the second feature; the first runs it backwards.
        let linked = r##"<gml:OrientableCurve xmlns:xlink="http://www.w3.org/1999/xlink" orientation="-"><gml:baseCurve xlink:href="#base"/></gml:OrientableCurve>"##;
        let text = with_first_gml_line(linked).replace(
            "<gml:Point><gml:pos>2600005 1200005</gml:pos></gml:Point>",
            r#"<gml:LineString gml:id="base"><gml:posList>0 0 10 0 10 10</gml:posList></gml:LineString>"#,
        );
        let data = gml(&text).unwrap();
        assert!(data.warnings.is_empty(), "{:?}", data.warnings);
        assert_eq!(data.features[0].lines[0], (vec![[10.0, 10.0], [10.0, 0.0], [0.0, 0.0]], false));
        assert_eq!(data.features[1].lines[0], (vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], false));
        // An application attribute named `id` is no link target.
        let shadowed = text.replace("<t:geometry>", "<t:geometry id=\"base\">");
        assert_ne!(shadowed, text);
        assert!(gml(&shadowed).unwrap().warnings.is_empty());
        // A missing target, or an id used twice, skips only the linking feature.
        for broken in [text.replace("#base", "#missing"), text.replace("gml:id=\"point-1\"", "gml:id=\"base\"")] {
            let data = gml(&broken).unwrap();
            assert_eq!((data.features.len(), data.skipped), (1, 1), "{:?}", data.warnings);
        }
    }

    #[test]
    fn gml_arc_by_centre_needs_coordinates_in_metres() {
        let arc = |srs: &str| format!(r#"<gml:Curve srsName="{srs}"><gml:segments><gml:ArcByCenterPoint><gml:pos>2600000 1200000</gml:pos><gml:radius uom="m">5</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint></gml:segments></gml:Curve>"#);
        let data = gml(&with_first_gml_line(&arc("urn:ogc:def:crs:EPSG::2056"))).unwrap();
        assert!(data.warnings.is_empty(), "{:?}", data.warnings);
        let line = &data.features[0].lines[0].0;
        assert!(line.iter().all(|p| ((p[0] - 2600000.0).hypot(p[1] - 1200000.0) - 5.0).abs() < 1e-6));
        // In degrees, and with no system known (a local name): skipped, each
        // with its own reason.
        let mut reasons = vec![];
        for srs in ["urn:ogc:def:crs:EPSG::4326", "urn:x:local"] {
            let data = gml(&with_first_gml_line(&arc(srs))).unwrap();
            assert_eq!((data.features.len(), data.skipped), (1, 1), "{srs}");
            assert!(data.features.iter().all(|f| f.lines.is_empty()), "{srs}");
            reasons.push(data.warnings[0].clone());
        }
        // A named system without a definition is neither: its arcs wait for
        // the definition instead of being declared to be in degrees.
        let local = gml_in(&with_first_gml_line(&arc("x").replace(" srsName=\"x\"", "")), Source { chosen: Some("LOCAL:1"), fallback: None }).unwrap();
        assert_eq!(local.skipped, 1);
        assert!(local.warnings[0].contains("LOCAL:1"), "{:?}", local.warnings);
        reasons.push(local.warnings[0].clone());
        assert!(reasons[0] != reasons[1] && reasons[0] != reasons[2] && reasons[1] != reasons[2], "{reasons:?}");
        // A system chosen for the import, or the project's for a file without
        // one, is the system the arcs are read in.
        let unnamed = with_first_gml_line(&arc("x").replace(" srsName=\"x\"", ""));
        for source in [Source { chosen: Some("EPSG:2056"), fallback: None }, Source { chosen: None, fallback: Some("EPSG:2056") }] {
            let data = gml_in(&unnamed, source).unwrap();
            assert_eq!((data.features[0].lines.len(), data.source_crs.as_deref()), (1, Some("EPSG:2056")), "{source:?}");
        }
        let declared = with_first_gml_line(&arc("EPSG:4326"));
        assert_eq!(gml_in(&declared, Source { chosen: None, fallback: Some("EPSG:2056") }).unwrap().skipped, 1, "the file's own beats the project's");
        assert_eq!(gml_in(&declared, Source { chosen: Some("EPSG:2056"), fallback: None }).unwrap().skipped, 0, "a choice beats the file's own");
    }

    #[test]
    fn gml_file_import_counts_a_skipped_feature_and_keeps_the_good_one() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gml/mixed.gml");
        let data = read(&path, None).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points, vec![[2600005.0, 1200005.0]]);
        assert_eq!(data.warnings.len(), 1);
        assert_eq!(data.skipped, 1);
        assert!(data.warnings[0].contains("broken-line"));
    }

    #[test]
    fn wkt_codes() {
        assert_eq!(epsg_from_wkt(r#"PROJCS["Amersfoort / RD New",GEOGCS["Amersfoort",AUTHORITY["EPSG","4289"]],AUTHORITY["EPSG","28992"]]"#).as_deref(), Some("EPSG:28992"));
        assert_eq!(epsg_from_wkt(r#"PROJCS["ETRS_1989_UTM_Zone_32N",GEOGCS["GCS_ETRS_1989"]]"#).as_deref(), Some("EPSG:25832"));
        assert_eq!(epsg_from_wkt(r#"PROJCS["WGS_1984_UTM_Zone_33S",GEOGCS["GCS_WGS_1984"]]"#).as_deref(), Some("EPSG:32733"));
        assert_eq!(epsg_from_wkt(r#"PROJCS["RD_New",GEOGCS["GCS_Amersfoort"]]"#).as_deref(), Some("EPSG:28992"));
        assert_eq!(epsg_from_name("urn:ogc:def:crs:EPSG::28992").as_deref(), Some("EPSG:28992"));
        assert_eq!(epsg_from_name("urn:ogc:def:crs:OGC:1.3:CRS84").as_deref(), Some("EPSG:4326"));
    }

    #[test]
    fn csv_points() {
        let d = csv("naam;x;y\nput 1;104885,5;425320\nput 2;104890;425330\n").unwrap();
        assert_eq!(d.features.len(), 2);
        assert_eq!(d.features[0].points[0], [104885.5, 425320.0]);
        assert_eq!(d.features[0].props["naam"], "put 1");
        assert!(d.crs.is_none());
        let g = csv("name,lon,lat\nA,4.66,51.81\n").unwrap();
        assert_eq!(g.crs.as_deref(), Some("EPSG:4326"));
    }

    #[test]
    fn kml_and_gpx() {
        let k = kml(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document><Placemark><name>A</name><ExtendedData><Data name="type"><value>tree</value></Data></ExtendedData><Point><coordinates>4.66,51.81,0</coordinates></Point></Placemark><Placemark><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></Document></kml>"#).unwrap();
        assert_eq!(k.features.len(), 2);
        assert_eq!(k.features[0].props["type"], "tree");
        assert_eq!(k.features[1].lines.len(), 1);
        let g = gpx(r#"<gpx><wpt lat="51.8" lon="4.6"><name>W</name></wpt><trk><trkseg><trkpt lat="51.8" lon="4.6"/><trkpt lat="51.9" lon="4.7"/></trkseg></trk></gpx>"#).unwrap();
        assert_eq!(g.features.len(), 2);
        assert_eq!(g.features[1].lines[0].0.len(), 2);
    }

    #[test]
    fn wkb_polygon_in_gpkg_blob() {
        // GP header, no envelope, then little-endian WKB polygon with an
        // exterior and a hole.
        let mut b = vec![b'G', b'P', 0, 0b0000_0001, 0, 0, 0, 0];
        b.push(1);
        b.extend(3u32.to_le_bytes());
        b.extend(2u32.to_le_bytes());
        for ring in [[(0.0f64, 0.0f64), (4.0, 0.0), (4.0, 4.0), (0.0, 0.0)], [(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (1.0, 1.0)]] {
            b.extend(4u32.to_le_bytes());
            for (x, y) in ring {
                b.extend(x.to_le_bytes());
                b.extend(y.to_le_bytes());
            }
        }
        // Added to a feature that already has a line: the polygon's rings
        // stay grouped, so placement clips the hole with its exterior.
        let mut f = Feature::default();
        f.lines.push((vec![[9.0, 9.0], [8.0, 8.0]], false));
        assert!(gpkg_geometry(&b, &mut f));
        assert_eq!(f.lines.len(), 3);
        assert_eq!(f.lines[1].0.len(), 4);
        assert_eq!(f.areas, vec![1..3]);
    }

    const WKB_POINT: &[u8] = include_bytes!("../../tests/fixtures/geopackage/point.wkb");
    const WKB_LINE: &[u8] = include_bytes!("../../tests/fixtures/geopackage/line.wkb");

    fn gpkg_blob(wkb: &[u8]) -> Vec<u8> {
        let mut blob = vec![b'G', b'P', 0, 1];
        blob.extend(2056i32.to_le_bytes());
        blob.extend(wkb);
        blob
    }

    fn temporary_gpkg(name: &str, blob: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("oi-gpkg-{name}-{}.gpkg", std::process::id()));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE IF EXISTS gpkg_contents; DROP TABLE IF EXISTS gpkg_geometry_columns; DROP TABLE IF EXISTS gpkg_spatial_ref_sys; DROP TABLE IF EXISTS sample;
            CREATE TABLE gpkg_contents (table_name TEXT, data_type TEXT);
            CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, srs_id INTEGER);
            CREATE TABLE gpkg_spatial_ref_sys (srs_id INTEGER, organization TEXT, organization_coordsys_id INTEGER);
            CREATE TABLE sample (id INTEGER, geom BLOB, name TEXT);
            INSERT INTO gpkg_contents VALUES ('sample','features');
            INSERT INTO gpkg_geometry_columns VALUES ('sample','geom',2056);
            INSERT INTO gpkg_spatial_ref_sys VALUES (2056,'EPSG',2056);").unwrap();
        db.execute("INSERT INTO sample VALUES (1,?1,'synthetic')", [blob]).unwrap();
        path
    }

    fn circular_string() -> Vec<u8> {
        include_bytes!("../../tests/fixtures/geopackage/circular.wkb").to_vec()
    }

    fn broken_collection() -> Vec<u8> {
        let mut wkb = vec![1];
        wkb.extend(7u32.to_le_bytes());
        wkb.extend(2u32.to_le_bytes());
        wkb.extend(WKB_POINT);
        wkb.extend(&WKB_LINE[..10]);
        wkb
    }

    fn mixed_layer_gpkg(name: &str, middle: &[u8]) -> std::path::PathBuf {
        let path = temporary_gpkg(name, &gpkg_blob(WKB_LINE));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE IF EXISTS a_mix; DROP TABLE IF EXISTS b_good;
            ALTER TABLE sample RENAME TO a_mix;
            UPDATE gpkg_contents SET table_name = 'a_mix';
            UPDATE gpkg_geometry_columns SET table_name = 'a_mix';
            CREATE TABLE b_good (id INTEGER, geom BLOB, name TEXT);
            INSERT INTO gpkg_contents VALUES ('b_good','features');
            INSERT INTO gpkg_geometry_columns VALUES ('b_good','geom',2056);").unwrap();
        db.execute("INSERT INTO a_mix VALUES (2,?1,'middle')", [&gpkg_blob(middle)]).unwrap();
        db.execute("INSERT INTO a_mix VALUES (3,?1,'point')", [&gpkg_blob(WKB_POINT)]).unwrap();
        db.execute("INSERT INTO b_good VALUES (1,?1,'healthy')", [&gpkg_blob(WKB_POINT)]).unwrap();
        path
    }

    fn assert_readable_neighbours_and_layers(path: &Path) {
        let mixed = read(path, None).unwrap();
        assert_eq!(mixed.layers, vec!["a_mix", "b_good"]);
        let line = mixed.features.iter().find(|f| f.props["id"] == 1).unwrap();
        let point = mixed.features.iter().find(|f| f.props["id"] == 3).unwrap();
        let mut expected = Feature::default();
        assert!(gpkg_geometry(WKB_LINE, &mut expected));
        assert_eq!(line.lines, expected.lines);
        assert_eq!(point.points, vec![[2600000.25, 1200000.5]]);
        let healthy = read(path, Some("b_good")).unwrap();
        assert_eq!(healthy.layers, vec!["a_mix", "b_good"]);
        assert_eq!(healthy.features.len(), 1);
        assert_eq!(healthy.features[0].points, point.points);
        assert_eq!(healthy.crs.as_deref(), Some("EPSG:2056"));
    }

    #[test]
    fn sol_gpkg_circular_string_keeps_readable_rows_and_other_layer() {
        let path = mixed_layer_gpkg("sol-curve", &circular_string());
        assert_readable_neighbours_and_layers(&path);
        let data = read(&path, Some("a_mix")).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(&format!("{} 8", tr("geometriesoort", "geometry type"))));
        assert!(!data.warnings[0].contains(tr("onleesbare geometrie", "unreadable geometry")));
    }

    #[test]
    fn sol_gpkg_truncated_wkb_keeps_readable_rows_and_other_layer() {
        let path = mixed_layer_gpkg("sol-truncated", &WKB_LINE[..10]);
        assert_readable_neighbours_and_layers(&path);
        let data = read(&path, Some("a_mix")).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(tr("onleesbare geometrie", "unreadable geometry")));
    }

    #[test]
    fn sol_gpkg_broken_collection_keeps_readable_rows_and_other_layer() {
        let path = mixed_layer_gpkg("sol-collection", &broken_collection());
        assert_readable_neighbours_and_layers(&path);
        let data = read(&path, Some("a_mix")).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[1].points.len(), 1);
        assert_eq!(data.warnings.len(), 1);
    }

    #[test]
    fn gpkg_unreadable_first_layer_keeps_the_healthy_layer() {
        let path = mixed_layer_gpkg("empty-default", &broken_collection());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("DELETE FROM a_mix WHERE id != 2", []).unwrap();
        drop(db);
        // All layers by default: the healthy one is read, the broken row reported.
        let data = read(&path, None).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].table.as_deref(), Some("b_good"));
        assert_eq!((data.skipped, data.warnings.len()), (1, 1));
        assert!(read(&path, Some("a_mix")).unwrap().features.is_empty());
        assert_eq!(data.layers, vec!["a_mix", "b_good"]);
        assert_eq!(read(&path, Some("b_good")).unwrap().features[0].points, vec![[2600000.25, 1200000.5]]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn gpkg_layer_in_another_crs_is_left_out_of_all_layers_with_a_warning() {
        let path = mixed_layer_gpkg("other-crs", &WKB_POINT);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE gpkg_geometry_columns SET srs_id = 4326 WHERE table_name = 'b_good'", []).unwrap();
        drop(db);
        let data = read(&path, None).unwrap();
        assert_eq!(data.crs.as_deref(), Some("EPSG:2056"));
        assert!(data.features.iter().all(|f| f.table.as_deref() == Some("a_mix")));
        assert_eq!((data.skipped, data.warnings.len()), (0, 1));
        assert!(data.warnings[0].contains("b_good") && data.warnings[0].contains("EPSG:4326"));
        assert_eq!(read(&path, Some("b_good")).unwrap().crs.as_deref(), Some("EPSG:4326"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn sol_gpkg_65_nested_collections_preserve_the_point_read_by_main() {
        let mut wkb = Vec::new();
        for _ in 0..65 {
            wkb.push(1);
            wkb.extend(7u32.to_le_bytes());
            wkb.extend(1u32.to_le_bytes());
        }
        wkb.extend(WKB_POINT);
        let path = temporary_gpkg("sol-depth-65", &gpkg_blob(&wkb));
        let data = read(&path, None).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points, vec![[2600000.25, 1200000.5]]);
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn gpkg_many_nested_collections_do_not_use_the_call_stack() {
        let mut wkb = Vec::new();
        for _ in 0..5000 {
            wkb.push(1);
            wkb.extend(7u32.to_le_bytes());
            wkb.extend(1u32.to_le_bytes());
        }
        wkb.extend(WKB_POINT);
        let mut feature = Feature::default();
        assert!(gpkg_geometry(&wkb, &mut feature));
        assert_eq!(feature.points, vec![[2600000.25, 1200000.5]]);
    }

    #[test]
    fn gpkg_truncated_circular_string_is_corrupt_instead_of_unsupported() {
        let curve = circular_string();
        let path = mixed_layer_gpkg("truncated-curve", &curve[..curve.len() - 1]);
        let data = read(&path, Some("a_mix")).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(tr("onleesbare geometrie", "unreadable geometry")));
        assert!(!data.warnings[0].contains(tr("niet ondersteunde", "unsupported")));
    }

    #[test]
    fn gpkg_unsupported_collection_does_not_commit_a_readable_prefix() {
        let mut wkb = vec![1];
        wkb.extend(7u32.to_le_bytes());
        wkb.extend(2u32.to_le_bytes());
        wkb.extend(WKB_POINT);
        wkb.extend(circular_string());
        let mut feature = Feature { points: vec![[1.0, 2.0]], ..Default::default() };
        assert!(!gpkg_geometry(&wkb, &mut feature));
        assert_eq!(feature.points, vec![[1.0, 2.0]]);
        assert!(feature.lines.is_empty());
    }

    #[test]
    fn gpkg_main_compatible_neighbours_and_layers_stay_available() {
        for (name, middle) in [("compat-curve", circular_string()), ("compat-truncated", WKB_LINE[..10].to_vec()), ("compat-collection", broken_collection())] {
            let path = mixed_layer_gpkg(name, &middle);
            assert_readable_neighbours_and_layers(&path);
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn gpkg_fixed_wkb_and_file_route_preserve_geometry_and_crs() {
        for (wkb, points, lines) in [(WKB_POINT, 1, 0), (WKB_LINE, 0, 1)] {
            let mut f = Feature::default();
            assert!(gpkg_geometry(&gpkg_blob(wkb), &mut f));
            assert_eq!((f.points.len(), f.lines.len()), (points, lines));
        }
        let path = temporary_gpkg("valid", &gpkg_blob(WKB_POINT));
        let data = read(&path, None).unwrap();
        assert_eq!(data.crs.as_deref(), Some("EPSG:2056"));
        assert_eq!(data.features[0].points[0], [2600000.25, 1200000.5]);
        assert_eq!(data.features[0].props["name"], "synthetic");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn gpkg_preserves_big_endian_iso_dimensions_and_empty_points() {
        let mut big_endian = vec![0];
        big_endian.extend(1u32.to_be_bytes());
        big_endian.extend(12.0f64.to_be_bytes());
        big_endian.extend(34.0f64.to_be_bytes());
        let mut f = Feature::default();
        assert!(gpkg_geometry(&big_endian, &mut f));
        assert_eq!(f.points, vec![[12.0, 34.0]]);
        for kind in [1001u32, 2001, 3001, 0x8000_0001, 0x4000_0001] {
            let mut point = vec![1];
            point.extend(kind.to_le_bytes());
            point.extend(12.0f64.to_le_bytes());
            point.extend(34.0f64.to_le_bytes());
            point.extend(5.0f64.to_le_bytes());
            if kind == 3001 { point.extend(6.0f64.to_le_bytes()); }
            let mut f = Feature::default();
            assert!(gpkg_geometry(&point, &mut f), "{kind}");
            assert_eq!(f.points, vec![[12.0, 34.0]]);
        }
        let mut empty = WKB_POINT.to_vec();
        empty[5..13].copy_from_slice(&f64::NAN.to_le_bytes());
        empty[13..21].copy_from_slice(&f64::NAN.to_le_bytes());
        let mut f = Feature::default();
        assert!(gpkg_geometry(&empty, &mut f));
        assert!(f.points.is_empty());
    }

    #[test]
    fn gpkg_preserves_envelopes_and_valid_geometry_collections() {
        let mut envelope = vec![b'G', b'P', 0, 3];
        envelope.extend(2056i32.to_le_bytes());
        for bound in [2600000.0f64, 2600010.0, 1200000.0, 1200020.0] {
            envelope.extend(bound.to_le_bytes());
        }
        envelope.extend(WKB_POINT);
        let mut f = Feature::default();
        assert!(gpkg_geometry(&envelope, &mut f));
        assert_eq!(f.points.len(), 1);
        let mut collection = vec![1];
        collection.extend(7u32.to_le_bytes());
        collection.extend(2u32.to_le_bytes());
        collection.extend(WKB_POINT);
        collection.extend(WKB_LINE);
        let mut f = Feature::default();
        assert!(gpkg_geometry(&collection, &mut f));
        assert_eq!((f.points.len(), f.lines.len()), (1, 1));
    }

    #[test]
    fn gpkg_legacy_extended_flag_keeps_the_readable_point_from_main() {
        let mut blob = gpkg_blob(WKB_POINT);
        blob[3] |= 0x20;
        let mut feature = Feature::default();
        assert!(gpkg_geometry(&blob, &mut feature));
        assert_eq!(feature.points, vec![[2600000.25, 1200000.5]]);
    }

    #[test]
    fn gpkg_empty_circular_string_preserves_the_record_attributes() {
        let mut empty = vec![1];
        empty.extend(8u32.to_le_bytes());
        empty.extend(0u32.to_le_bytes());
        let mut blob = gpkg_blob(&empty);
        blob[3] |= 0x10;
        let path = temporary_gpkg("empty-circular", &blob);
        let data = read(&path, None).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].props["name"], "synthetic");
        assert!(data.features[0].points.is_empty() && data.features[0].lines.is_empty());
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn gpkg_sql_null_geometry_preserves_the_feature_and_attributes() {
        let path = temporary_gpkg("null", &gpkg_blob(WKB_POINT));
        {
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute("UPDATE sample SET geom = NULL WHERE id = 1", []).unwrap();
        }
        let data = read(&path, None).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].props["name"], "synthetic");
        assert!(data.features[0].points.is_empty() && data.features[0].lines.is_empty());
        assert_eq!(data.crs.as_deref(), Some("EPSG:2056"));
    }

    #[test]
    fn gpkg_empty_geometries_remain_supported_with_the_empty_flag() {
        let mut point = WKB_POINT.to_vec();
        point[5..13].copy_from_slice(&f64::NAN.to_le_bytes());
        point[13..21].copy_from_slice(&f64::NAN.to_le_bytes());
        let mut empty = vec![point];
        for kind in 2..=7u32 {
            let mut wkb = vec![1];
            wkb.extend(kind.to_le_bytes());
            wkb.extend(0u32.to_le_bytes());
            empty.push(wkb);
        }
        for wkb in empty {
            let mut blob = gpkg_blob(&wkb);
            blob[3] |= 0x10;
            let mut f = Feature::default();
            assert!(gpkg_geometry(&blob, &mut f));
            assert!(f.points.is_empty() && f.lines.iter().all(|(line, _)| line.is_empty()));
        }
    }

    #[test]
    fn gpkg_rejects_bad_headers_byte_order_and_trailing_data() {
        let mut version = gpkg_blob(WKB_POINT);
        version[2] = 1;
        let mut envelope = gpkg_blob(WKB_POINT);
        envelope[3] = 1 | (5 << 1);
        let mut byte_order = vec![9];
        byte_order.extend(1u32.to_be_bytes());
        byte_order.extend(1.0f64.to_be_bytes());
        byte_order.extend(2.0f64.to_be_bytes());
        let mut trailing = WKB_POINT.to_vec();
        trailing.push(0);
        for blob in [version, envelope, byte_order, trailing] {
            assert!(!gpkg_geometry(&blob, &mut Feature::default()), "{blob:?}");
        }
    }

    #[test]
    fn gpkg_failure_does_not_leave_partial_geometry() {
        let mut collection = vec![1];
        collection.extend(7u32.to_le_bytes());
        collection.extend(2u32.to_le_bytes());
        collection.extend(WKB_POINT);
        collection.extend(&WKB_LINE[..10]);
        let mut f = Feature { points: vec![[1.0, 2.0]], ..Default::default() };
        assert!(!gpkg_geometry(&collection, &mut f));
        assert_eq!(f.points, vec![[1.0, 2.0]], "failed parse must be atomic");
        assert!(f.lines.is_empty());
    }

    #[test]
    fn gpkg_reports_corrupt_geometry_through_the_real_file_reader() {
        let path = temporary_gpkg("broken", &gpkg_blob(&WKB_LINE[..10]));
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("INSERT INTO sample (id, geom) VALUES (2, ?1)", [&gpkg_blob(WKB_POINT)]).unwrap();
        drop(db);
        let result = read(&path, None);
        std::fs::remove_file(path).unwrap();
        let data = result.unwrap();
        assert_eq!(data.features.len(), 1);
        assert_eq!(data.features[0].points.len(), 1);
        assert_eq!(data.features[0].props["id"], 2);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(&format!("{} 1", tr("rij", "row"))));
        assert_eq!(data.skipped, 1);
    }

    #[test]
    fn gpkg_reads_deep_collections_and_rejects_nonfinite_lines() {
        let mut nested = WKB_POINT.to_vec();
        for _ in 0..100 {
            let mut outer = vec![1];
            outer.extend(7u32.to_le_bytes());
            outer.extend(1u32.to_le_bytes());
            outer.extend(nested);
            nested = outer;
        }
        assert!(gpkg_geometry(&nested, &mut Feature::default()));
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut line = WKB_LINE.to_vec();
            line[9..17].copy_from_slice(&value.to_le_bytes());
            assert!(!gpkg_geometry(&line, &mut Feature::default()));
        }
        let mut large = WKB_POINT.to_vec();
        large[5..13].copy_from_slice(&1e100f64.to_le_bytes());
        assert!(gpkg_geometry(&large, &mut Feature::default()));
    }

    #[test]
    fn gpkg_rejects_every_truncation_and_impossible_point_count() {
        let blob = gpkg_blob(WKB_LINE);
        for end in 0..blob.len() {
            assert!(!gpkg_geometry(&blob[..end], &mut Feature::default()), "{end}");
        }
        let mut line = WKB_LINE.to_vec();
        line[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(!gpkg_geometry(&line, &mut Feature::default()));
    }

    #[test]
    fn test_files_read() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/gisbestanden");
        let shp = read(&dir.join("zurich_lines.shp"), None).unwrap();
        assert_eq!(shp.features.len(), 2);
        assert_eq!(shp.crs.as_deref(), Some("EPSG:2056"));
        assert_eq!(shp.features[0].props["NAME"], "Track west");
        assert_eq!(shp.features[1].lines[0].0.len(), 3);
        let gpkg = read(&dir.join("zurich.gpkg"), None).unwrap();
        assert_eq!(gpkg.features.len(), 2);
        assert_eq!(gpkg.crs.as_deref(), Some("EPSG:2056"));
        assert_eq!(gpkg.features[0].props["number"], "P-1");
        assert_eq!(gpkg.features[0].lines[0].0.len(), 5);
        for name in ["zurich.geojson", "zurich.gpx", "zurich.kml", "zurich_lv95.csv"] {
            let d = read(&dir.join(name), None).unwrap();
            assert!(!d.features.is_empty(), "{name}");
        }
    }

    #[test]
    fn gml_features() {
        let g = gml(r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:x="urn:x"><wfs:member><x:pipe gml:id="p1"><x:name>A</x:name><x:diameter>300</x:diameter><x:geom><gml:LineString srsName="urn:ogc:def:crs:EPSG::28992"><gml:posList>1 2 3 4</gml:posList></gml:LineString></x:geom></x:pipe></wfs:member><wfs:member><x:pit gml:id="q1"><x:geom><gml:Point><gml:pos>5 6</gml:pos></gml:Point></x:geom></x:pit></wfs:member></wfs:FeatureCollection>"#).unwrap();
        assert_eq!(g.crs.as_deref(), Some("EPSG:28992"));
        assert_eq!(g.features.len(), 2);
        assert_eq!(g.features[0].lines[0].0, vec![[1.0, 2.0], [3.0, 4.0]]);
        assert_eq!(g.features[0].props["name"], "A");
        assert_eq!(g.features[1].points[0], [5.0, 6.0]);
        assert_eq!(kind(Path::new("a.tif")), Kind::Raster);
        assert_eq!(kind(Path::new("a.GML")), Kind::Vector);
    }

    #[test]
    fn geojson_crs_member() {
        let d = geojson(br#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::28992"}},"features":[{"type":"Feature","properties":{"a":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
        assert_eq!(d.crs.as_deref(), Some("EPSG:28992"));
        assert_eq!(d.features[0].points[0], [1.0, 2.0]);
    }

    #[test]
    fn csv_multiline_records_keep_the_points_read_by_main() {
        let text = include_str!("../../tests/fixtures/csv/multiline.csv");
        let data = csv(text).unwrap();
        assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(), vec![[100.0, 200.0], [110.0, 220.0]]);
    }

    #[test]
    fn csv_multiline_records_preserve_the_whole_quoted_attribute() {
        for newline in ["\n", "\r\n"] {
            // A Windows checkout may already have CRLF: start from LF.
            let text = include_str!("../../tests/fixtures/csv/multiline.csv").replace("\r\n", "\n").replace('\n', newline);
            let data = csv(&text).unwrap();
            assert_eq!(data.features.len(), 2);
            assert_eq!(data.features[0].props["note"], format!("put{newline}west"));
            assert!(data.warnings.is_empty());
            let text = text.replace(&format!("put{newline}west"), &format!("put{newline}{newline}\"\"west\"\", vijf"));
            let data = csv(&text).unwrap();
            assert_eq!(data.features[0].props["note"], format!("put{newline}{newline}\"west\", vijf"));
            assert_eq!(data.features[1].points, vec![[110.0, 220.0]]);
            assert!(data.warnings.is_empty());
        }
    }

    #[test]
    fn csv_multiline_records_report_the_physical_start_line_of_a_bad_record() {
        let text = "\nx,y,note\n100,200,\"put\nwest\"\nbad,220,kapot\n110,220,normaal\n";
        let data = csv(text).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(crate::lang::tr("regel 5", "line 5")));
    }

    #[test]
    fn csv_unterminated_quotes_keep_the_points_read_by_main() {
        for note in ["text\"", "\"unfinished"] {
            let data = csv(&format!("x,y,note\n100,200,{note}\n110,220,normaal\n")).unwrap();
            assert_eq!(data.features.iter().flat_map(|f| &f.points).copied().collect::<Vec<_>>(), vec![[100.0, 200.0], [110.0, 220.0]]);
        }
    }

    #[test]
    fn csv_fixture_preserves_decimal_commas_quotes_and_optional_fields() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/csv/points.csv");
        let data = read(&path, None).unwrap();
        assert_eq!(data.features.len(), 2);
        assert_eq!(data.features[0].points[0], [100.25, 200.5]);
        assert_eq!(data.features[1].props["type"], "boom; groot");
        assert_eq!(data.crs, None);
        assert_eq!(csv("lon,lat\n4.6,51.8\n").unwrap().crs.as_deref(), Some("EPSG:4326"));
        assert_eq!(csv("x;y;name\n1;2\n").unwrap().features[0].points[0], [1.0, 2.0]);
    }

    #[test]
    fn csv_keeps_good_rows_and_reports_bad_or_nonfinite_coordinates() {
        for row in ["p2;bad;220;tree", "p2;NaN;220;tree", "p2;110;inf;tree", "p2;1e999;220;tree", "p2;110", "p2;;220;tree"] {
            let text = format!("id;x;y;type\np1;100;200;put\n{row}\n");
            let data = csv(&text).unwrap();
            assert_eq!(data.features.len(), 1, "{row}");
            assert_eq!(data.features[0].points, vec![[100.0, 200.0]]);
            assert_eq!(data.warnings.len(), 1);
            assert!(data.warnings[0].starts_with("CSV:") && data.warnings[0].contains(crate::lang::tr("regel 3", "line 3")));
        }
    }

    #[test]
    fn csv_handles_empty_missing_columns_and_large_finite_coordinates() {
        for text in ["", "\n", "id;name\np1;tree\n"] {
            assert!(csv(text).is_err());
        }
        assert!(csv("x;y\n").unwrap().features.is_empty());
        let large = csv("x;y\n1e100;-1e100\n").unwrap();
        assert_eq!(large.features[0].points[0], [1e100, -1e100]);
    }
}
