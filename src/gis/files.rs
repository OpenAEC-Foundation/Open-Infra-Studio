use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{value::RawValue, Map, Value};

use crate::lang::tr;

use super::{crs::{self, XY}, shapefile_text};

type P3 = [f64; 3];
use super::vector::{self, Feature};

#[derive(Clone, Debug, Default)]
pub struct FileData {
    pub format: &'static str,
    pub features: Vec<Feature>,
    pub crs: Option<String>,
    pub layers: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped: usize,
    pub without_place: Vec<serde_json::Map<String, serde_json::Value>>,
    pub lines: Vec<usize>,
    pub source_crs: Option<String>,
    pub unread_crs: Option<Unresolved>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Source<'a> {
    pub chosen: Option<&'a str>,
    pub fallback: Option<&'a str>,
}

impl Source<'_> {
    pub fn resolve(&self, declared: Option<&str>) -> Option<String> {
        self.chosen.or(declared).or(self.fallback).map(super::crs::normalize)
    }
}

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

pub(crate) type Statement = Result<Option<String>, Unresolved>;

impl FileData {
    fn with_system(mut self, stated: Statement) -> Self {
        match stated {
            Ok(code) => self.crs = code,
            Err(said) => self.unread_crs = Some(said),
        }
        self
    }

    pub(crate) fn needs_system(&self, chosen: Option<&str>) -> Option<&Unresolved> {
        self.unread_crs.as_ref().filter(|_| chosen.is_none_or(|s| s.trim().is_empty()))
    }

    pub fn system_is_known(&self) -> bool {
        match self.format {
            "CSV" => false,
            "GeoJSON" => self.crs.is_some() || self.source_crs.as_deref() == Some("EPSG:4326"),
            _ => self.crs.is_some(),
        }
    }

    pub fn report(&self, message: String) -> String {
        report(message, &self.warnings)
    }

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

    pub fn fields(&self) -> Vec<String> {
        vector::property_names(&self.features).into_iter().filter(|k| !k.starts_with("__imro_")).collect()
    }
}

pub(crate) fn report(message: String, warnings: &[String]) -> String {
    if warnings.is_empty() { message } else { format!("{message}\n{}", warnings.join("\n")) }
}

pub fn read(path: &Path, layer: Option<&str>) -> Result<FileData, String> {
    read_in(path, layer, Source::default())
}

#[derive(Default)]
pub(crate) struct GeoJsonRange {
    degrees: Option<(usize, XY)>,
    outside: Option<(usize, XY)>,
    counts: [usize; 2],
    bounds: Option<[f64; 4]>,
}

impl GeoJsonRange {
    pub(crate) fn point(&mut self, feature: usize, [x, y]: XY) {
        if x.abs() <= 180.0 && y.abs() <= 90.0 {
            self.degrees.get_or_insert((feature, [x, y]));
            self.counts[0] += 1;
            return;
        }
        self.outside.get_or_insert((feature, [x, y]));
        self.counts[1] += 1;
        let b = self.bounds.get_or_insert([x, y, x, y]);
        *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }

    pub(crate) fn system(&self, project: Option<(&str, [f64; 4])>) -> Statement {
        let Some(outside) = self.outside else { return Ok(Some("EPSG:4326".into())) };
        if let Some(point) = self.degrees {
            let stray = if self.counts[0] == 1 && self.counts[1] > 1 { point } else { outside };
            return Err(Unresolved { stray: Some(stray), ..Default::default() });
        }
        let fits = project.zip(self.bounds).filter(|((code, area), [x0, y0, x1, y1])| {
            !crs::is_geographic(code) && vector::inside([*x0, *y0], *area) && vector::inside([*x1, *y1], *area)
        });
        if let Some(((code, _), _)) = fits {
            return Ok(Some(code.to_owned()));
        }
        Err(Unresolved { outside_degrees: true, ..Default::default() })
    }
}

pub(crate) fn read_for_project(path: &Path, layer: Option<&str>, chosen: Option<&str>, site: &super::site::Site) -> Result<FileData, String> {
    let mut data = read_in(path, layer, Source { chosen, fallback: Some(&site.crs) })?;
    if data.format == "GeoJSON" && data.source_crs.is_some() && chosen.is_none() {
        let mut range = GeoJsonRange::default();
        for (i, f) in data.features.iter().enumerate() {
            for &p in f.points.iter().chain(f.lines.iter().flat_map(|(line, _)| line)) {
                range.point(i + 1, p);
            }
        }
        match range.system(Some((&site.crs, site.bbox()))) {
            Ok(code) => data.source_crs = code,
            Err(said) => {
                data.source_crs = None;
                data.unread_crs = Some(said);
            }
        }
    }
    Ok(data)
}

pub fn read_in(path: &Path, layer: Option<&str>, source: Source) -> Result<FileData, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "geojson" | "json" => geojson(&std::fs::read(path).map_err(|e| io(path, e))?),
        "shp" | "dbf" | "shx" => shapefile(&beside(path, "shp")),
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

pub const EXTENSIONS: &[&str] = &["geojson", "json", "shp", "gpkg", "kml", "kmz", "gpx", "gml", "csv", "txt"];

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
        "txt" if super::pointcloud::txt_is_points(path) => Kind::PointCloud,
        e if EXTENSIONS.contains(&e) || e == "dbf" || e == "shx" || e == "xml" => Kind::Vector,
        "tif" | "tiff" | "asc" | "jpg" | "jpeg" | "png" | "jp2" => Kind::Raster,
        "las" | "laz" | "e57" | "ply" | "pts" | "xyz" => Kind::PointCloud,
        _ => Kind::Unknown,
    }
}

fn wfs_1_1(root: roxmltree::Node) -> bool {
    if !root.has_tag_name(("http://www.opengis.net/wfs", "FeatureCollection")) {
        return false;
    }
    if let Some(version) = root.attribute("version") {
        return version == "1.1" || version.starts_with("1.1.");
    }
    let schema = root.attribute(("http://www.w3.org/2001/XMLSchema-instance", "schemaLocation")).unwrap_or_default();
    if let Some(url) = schema.split_whitespace().find(|url| url.contains("/wfs/1.")) {
        return url.contains("/wfs/1.1.");
    }
    root.has_attribute("numberOfFeatures") || root.has_attribute("timeStamp")
}

fn north_first(srs_name: &str, wfs_1_1: bool) -> bool {
    let name = srs_name.trim().trim_end_matches('/').to_ascii_uppercase();
    let stated = crate::sources::techniques::wfs::names_axis_order(&name) || (wfs_1_1 && name.starts_with("EPSG:"));
    stated && horizontal_name(&name).is_some_and(crs::northing_first)
}

fn horizontal_name(name: &str) -> Option<&str> {
    if let Some(pair) = name.strip_prefix("URN:OGC:DEF:CRS,CRS:") {
        let Some((plan, height)) = pair.split_once(",CRS:") else { return (!pair.contains(',')).then_some(pair) };
        return (!height.is_empty() && !height.contains(',') && epsg_from_name(height).is_none_or(|c| crs::known(&c).is_none() || crs::is_vertical(&c))).then_some(plan);
    }
    Some(name.split_once('+').filter(|(_, height)| height.bytes().all(|c| c.is_ascii_digit())).map_or(name, |(plan, _)| plan))
}

pub(crate) fn epsg_from_name(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('/').to_ascii_uppercase();
    let name = horizontal_name(&name)?;
    let last = name.rsplit([':', '/', '#']).next()?;
    if last == "CRS84" || name == "CRS:84" {
        return Some("EPSG:4326".into());
    }
    if last == "CRS84H" {
        return Some("EPSG:4979".into());
    }
    if name.split([':', '/']).any(|s| s == "ESRI") && !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format!("ESRI:{last}"));
    }
    let legacy = name.rsplit_once('#').is_some_and(|(head, _)| head.rsplit('/').next() == Some("EPSG.XML"));
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) && (legacy || name.split([':', '/', '#']).any(|s| s == "EPSG")))
        .then(|| format!("EPSG:{last}"))
}

fn wkt_identity(wkt: &str, otherwise: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let Some(parts) = super::wkt::identity(wkt) else {
        return wkt.split('"').nth(1).and_then(crs::code_for_name);
    };
    let unit = super::wkt::projected_metres_per_unit(wkt);
    for id in &parts {
        if let Some(code) = id.code.as_ref().filter(|c| crs::known(c).is_some()) {
            return Some(code.clone());
        }
        let Some(name) = id.name.as_deref() else { continue };
        let Some(code) = crs::code_for_name(name) else { continue };
        if unit.is_some_and(|metres| !crs::counts_in(&code, metres)) {
            continue;
        }
        return crs::matching_projection(name, code, wkt, unit);
    }
    otherwise(wkt).or_else(|| parts.first()?.code.clone())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Unresolved {
    pub name: String,
    pub metres_per_unit: Option<f64>,
    outside_degrees: bool,
    stray: Option<(usize, XY)>,
    explanation: Option<String>,
    candidates: Vec<&'static str>,
    different_units: bool,
}

impl Unresolved {
    pub(crate) fn named(name: Option<String>, metres_per_unit: Option<f64>) -> Unresolved {
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| tr("een eigen stelsel zonder naam", "an own system without a name").to_owned());
        let mut candidates = crs::codes_for_name(&name);
        if candidates.len() < 2 { candidates.clear(); }
        Unresolved { name, metres_per_unit, candidates, ..Default::default() }
    }

    pub(crate) fn ambiguous(name: &str, candidates: Vec<&'static str>) -> Self {
        Self { candidates, name: name.to_owned(), ..Default::default() }
    }

    pub(crate) fn conflicting(first: &str, other: &str, unit: f64) -> Self {
        let label = |code: &str| match crs::known(code) {
            Some(info) if !crs::is_code(code) => info.name,
            _ => code.to_owned(),
        };
        let (first_name, other_name) = (label(first), label(other));
        Self {
            explanation: Some(crate::lang::tr_format!(
                "de omschrijvingen van «{first_name}» en «{other_name}» spreken elkaar tegen.",
                "the definitions of «{first_name}» and «{other_name}» disagree."
            )),
            metres_per_unit: Some(unit),
            different_units: !crs::counts_in(first, unit) || !crs::counts_in(other, unit),
            ..Default::default()
        }
    }

    pub(crate) fn partly_unread() -> Self {
        Self {
            explanation: Some(tr(
                "niet alle gegevens achter de punten zijn te lezen, en het stelsel kan daarin staan.",
                "not all records behind the points can be read, and the system may be in one of them."
            ).to_owned()),
            ..Default::default()
        }
    }

    pub(crate) fn local_numbers(name: &str, unit: f64) -> Self {
        Self {
            explanation: Some(crate::lang::tr_format!(
                "«{name}» is geen kaartprojectie. De getallen lijken lokale coördinaten. Controleer de ligging.",
                "«{name}» does not specify a map projection. These look like local site coordinates. Check the position."
            )),
            metres_per_unit: Some(unit),
            ..Default::default()
        }
    }

    pub(crate) fn explanation(&self) -> Option<&str> { self.explanation.as_deref() }

    pub(crate) fn reason(&self, file: &str) -> String {
        if let Some(reason) = &self.explanation { return format!("{file}: {reason}"); }
        if let Some((feature, [x, y])) = self.stray {
            if x.abs() > 180.0 || y.abs() > 90.0 {
                return crate::lang::tr_format!(
                    "GeoJSON: object {feature} bevat ({x}, {y}), buiten het bereik van lengte- en breedtegraden. Andere punten passen wel. Controleer de coördinaten in het bestand.",
                    "GeoJSON: feature {feature} contains ({x}, {y}), outside the range of longitude and latitude. Other points fit. Check the coordinates in the file."
                );
            }
            return crate::lang::tr_format!(
                "{file}: controleer object {feature} op ({x}, {y}). Alleen dit punt past binnen het bereik van lengte- en breedtegraden.",
                "{file}: check feature {feature} at ({x}, {y}). Only this point fits the range of longitude and latitude."
            );
        }
        if let [one] = self.candidates.as_slice() {
            return crate::lang::tr_format!("{}: «{}» bepaalt het stelsel niet. De coördinaten passen bij {}.", "{}: «{}» does not identify a system. The coordinates fit {}.", file, self.name, one);
        }
        if !self.candidates.is_empty() {
            let mut choices = self.candidates.iter().take(5).filter_map(|code| crs::known(code))
                .map(|c| format!("{} ({})", c.name, c.code)).collect::<Vec<_>>().join(", ");
            if self.candidates.len() > 5 {
                choices.push_str(&crate::lang::tr_format!(", en nog {}", ", and {} more", self.candidates.len() - 5));
            }
            return crate::lang::tr_format!("{}: bij «{}» passen meerdere stelsels: {}.", "{}: «{}» matches several systems: {}.", file, self.name, choices);
        }
        if self.outside_degrees {
            return format!("{file}: {}", tr("de coördinaten kunnen geen lengte- en breedtegraden zijn en passen niet in het projectgebied.", "the coordinates cannot be longitude and latitude and do not fit the project area."));
        }
        crate::lang::tr_format!("{}: het coördinatenstelsel «{}» is niet herkend.", "{}: the coordinate system «{}» is not recognised.", file, self.name)
    }

    pub(crate) fn question(&self, file: &str, typed: Option<&str>, project: &str) -> String {
        if let (Some(line), [one]) = (typed, self.candidates.as_slice()) {
            return format!("{} {} {line} {one}", self.reason(file), tr("Klopt dit? Dan:", "If correct, run:"));
        }
        format!("{} {}.{}", unread_warning(file, self), tr("of zet de code achter het bestand: EPSG:code", "or put its code behind the file: EPSG:code"), self.if_it_is_the_project(typed, project))
    }

    pub(crate) fn if_it_is_the_project(&self, typed: Option<&str>, project: &str) -> String {
        let counts_alike = self.metres_per_unit.is_none_or(|metres| super::crs::counts_in(project, metres));
        if !counts_alike || self.different_units || !super::crs::is_code(project) {
            return String::new();
        }
        match typed {
            Some(typed) => format!(" {} {typed} {project}", tr("Staat het in het stelsel van dit project? Dan:", "Is it in the system of this project? Then:")),
            None => format!(" {} {project}", tr("Staat het in het stelsel van dit project? Zet dan dit achter de opdracht:", "Is it in the system of this project? Then put this behind the command:")),
        }
    }
}

fn told_apart(wkt: &str, name: String) -> String {
    match super::wkt::projected_metres_per_unit(wkt).zip(super::crs::code_for_name(&name)) {
        Some((metres, code)) if !super::crs::counts_in(&code, metres) => in_another_unit(&name),
        _ => name,
    }
}

pub(crate) fn in_another_unit(name: &str) -> String {
    format!("{name}, {}", tr("maar in een andere eenheid", "but in another unit"))
}

pub(crate) fn system_said(wkt: &str) -> Option<Unresolved> {
    const NONE: &str = "EPSG:0";
    let Some(said) = super::wkt::identity(wkt).and_then(|said| said.into_iter().next()) else {
        return Some(Unresolved::named(Some(tr("een tekst die geen stelsel beschrijft", "a text that describes no system").to_owned()), None));
    };
    if said.code.as_deref() == Some(NONE) {
        return None;
    }
    let name = said.name.filter(|name| !name.trim().is_empty()).map(|name| told_apart(wkt, name));
    Some(Unresolved::named(name, super::wkt::metres_per_unit(wkt)))
}

pub(crate) fn unread_warning(file: &str, said: &Unresolved) -> String {
    format!("{} {}", said.reason(file), tr("Kies het bronstelsel", "Choose the source system"))
}

pub(crate) fn named_system(name: &str) -> Statement {
    let name = name.trim();
    let upper = name.to_ascii_uppercase();
    let code = match upper.as_str() {
        "URN:ADV:CRS:DE_DHHN2016_NH" | "DE_DHHN2016_NH" => Some("EPSG:7837".into()),
        _ if name.contains('[') => crs_from_wkt(name),
        _ => epsg_from_name(name)
            .or_else(|| crs::code_for_name(name))
            .or_else(|| super::geodata::epsg_from_definition(name))
            .or_else(|| super::citygml::adv_system(name)),
    };
    match code.as_deref() {
        Some(code) if crs::known(code).is_some() => Ok(Some(code.to_owned())),
        _ if name.contains('[') => system_said(name).map_or(Ok(None), Err),
        _ => Err(Unresolved::named(Some(name.to_owned()), None)),
    }
}

pub(crate) fn beside(path: &Path, ending: &str) -> PathBuf {
    let usual = path.with_extension(ending);
    if usual.is_file() {
        return usual;
    }
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let same_name = |file: &PathBuf| file.file_name().zip(usual.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    std::fs::read_dir(folder).ok().and_then(|files| files.flatten().map(|file| file.path()).find(same_name)).unwrap_or(usual)
}

fn prj_text(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(beside(path, "prj"))?;
    let wkt = String::from_utf8(bytes).unwrap_or_else(|e| encoding_rs::WINDOWS_1252.decode_without_bom_handling(e.as_bytes()).0.into_owned());
    Ok(wkt.trim_start_matches('\u{feff}').to_owned())
}

pub(crate) fn prj_beside(path: &Path) -> Result<Option<String>, Unresolved> {
    let wkt = match prj_text(path) {
        Ok(wkt) => wkt,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Unresolved::named(beside(path, "prj").file_name().map(|name| name.to_string_lossy().into_owned()), None)),
    };
    crs_from_wkt(&wkt).map(Some).ok_or_else(|| system_said(&wkt).unwrap_or_else(|| Unresolved::named(None, None)))
}

pub(crate) fn prj_height_unit(path: &Path) -> Option<super::units::Stated> {
    super::wkt::height_unit(&prj_text(path).ok()?)
}

pub(crate) fn crs_from_wkt(wkt: &str) -> Option<String> {
    wkt_identity(wkt, crs::register_wkt)
}

pub fn epsg_from_wkt(wkt: &str) -> Option<String> {
    wkt_identity(wkt, |_| None)
}

pub(crate) fn geojson_system(member: &Value) -> Statement {
    let properties = &member["properties"];
    if let Some(name) = member.as_str().or_else(|| properties["name"].as_str()).or_else(|| properties["href"].as_str()) {
        return named_system(name);
    }
    if member["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("EPSG")) {
        let code = &properties["code"];
        if let Some(number) = code.as_u64().map(|n| n.to_string()).or_else(|| code.as_str().map(str::to_owned)) {
            return named_system(&format!("EPSG:{number}"));
        }
    }
    Err(Unresolved::named(None, None))
}

pub(crate) fn geojson_crs(v: &Value) -> FileData {
    let data = FileData { format: "GeoJSON", ..Default::default() };
    match v.get("crs").filter(|c| !c.is_null()) {
        None => FileData { source_crs: Some("EPSG:4326".into()), ..data },
        Some(member) => data.with_system(geojson_system(member)),
    }
}

struct Collection<'a> {
    head: Value,
    features: Vec<&'a RawValue>,
}

impl<'de> serde::Deserialize<'de> for Collection<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> serde::de::Visitor<'de> for Members {
            type Value = Collection<'de>;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a GeoJSON object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut members: A) -> Result<Self::Value, A::Error> {
                let mut head = Map::new();
                let mut features = Vec::new();
                while let Some(key) = members.next_key::<String>()? {
                    if key == "features" {
                        features = members.next_value()?;
                    } else {
                        head.insert(key, members.next_value()?);
                    }
                }
                Ok(Collection { head: Value::Object(head), features })
            }
        }
        deserializer.deserialize_map(Members)
    }
}

fn features_apart(bytes: &[u8]) -> Option<(Value, Vec<Feature>)> {
    let collection: Collection = serde_json::from_slice(bytes).ok().filter(|c: &Collection| c.head["type"] != "Feature")?;
    let features = crate::parallel::map(&collection.features, |raw| Some(vector::owned_geojson_feature(serde_json::from_str(raw.get()).ok()?)));
    Some((collection.head, features.into_iter().collect::<Option<_>>()?))
}

fn features_in_whole(bytes: &[u8]) -> Result<(Value, Vec<Feature>), String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| format!("GeoJSON: {e}"))?;
    if v["type"] == "Feature" {
        let head = v.get("crs").map(|crs| ("crs".to_owned(), crs.clone())).into_iter().collect();
        return Ok((Value::Object(head), vec![vector::owned_geojson_feature(v)]));
    }
    let features = vector::parse_geojson(&v);
    Ok((v, features))
}

pub fn geojson(bytes: &[u8]) -> Result<FileData, String> {
    let (head, mut features) = match features_apart(bytes) {
        Some(parts) => parts,
        None => features_in_whole(bytes)?,
    };
    if head["openinfra"]["formaat"] == crate::geoexport::FORMAT {
        for f in &mut features {
            without_restore_fields(&mut f.props, &Map::new());
        }
    }
    let mut warnings = Vec::new();
    if vector::more_results(&head, features.len()) {
        warnings.push(tr("Dit bestand bevat een deel van de resultaten.", "This file contains part of the results.").to_owned());
    }
    Ok(FileData { features, warnings, ..geojson_crs(&head) })
}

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

pub fn shapefile(path: &Path) -> Result<FileData, String> {
    use shapefile::{PolygonRing, Shape};
    let mut reader = shapefile_text::open(path).map_err(|e| format!("Shapefile {}: {e}", path.display()))?;
    let text = shapefile_text::Text::of(path);
    let warnings = text.assumed.clone().into_iter().collect();
    let mut features = Vec::new();
    for item in reader.iter_shapes_and_records() {
        let (shape, record) = item.map_err(|e| format!("Shapefile: {e}"))?;
        let mut f = Feature { props: text.properties(record), ..Feature::default() };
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
            Shape::Polygon(g) => shapefile_areas(&mut f, g.rings().iter().map(|r| (matches!(r, PolygonRing::Outer(_)), r.points().iter().map(|p| p2(p.x, p.y)).collect()))),
            Shape::PolygonM(g) => shapefile_areas(&mut f, g.rings().iter().map(|r| (matches!(r, PolygonRing::Outer(_)), r.points().iter().map(|p| p2(p.x, p.y)).collect()))),
            Shape::PolygonZ(g) => shapefile_areas(&mut f, g.rings().iter().map(|r| (matches!(r, PolygonRing::Outer(_)), r.points().iter().map(|p| p2(p.x, p.y)).collect()))),
            Shape::Multipatch(_) => {}
        }
        features.push(f);
    }
    Ok(FileData { format: "Shapefile", features, warnings, ..Default::default() }.with_system(prj_beside(path)))
}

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

    fn geometry(&mut self, out: &mut MeasuredShapes) -> Result<Option<u32>, GpkgGeometryError> {
        use GpkgGeometryError::{Corrupt, Unsupported};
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
            let line = |w: &mut Self| -> Option<Vec<Measured>> {
                let n = w.u32(le)? as usize;
                if n.checked_mul(dims * 8)? > w.b.len().saturating_sub(w.i) { return None; }
                let points: Vec<Measured> = (0..n).map(|_| point(w)).collect::<Option<_>>()?;
                points.iter().all(|(p, _)| p[0].is_finite() && p[1].is_finite()).then_some(points)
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
                    if !line(self).ok_or(Corrupt)?.is_empty() { unsupported.get_or_insert(base); }
                }
                _ => return Err(Unsupported(base)),
            }
        }
        Ok(unsupported)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeasuredShapes {
    pub points: Vec<Measured>,
    pub lines: Vec<Vec<Measured>>,
    pub polygons: Vec<Vec<Vec<Measured>>>,
}

pub type Measured = ([f64; 2], Option<f64>);

pub fn level_where_unknown(([x, y], z): Measured) -> P3 {
    [x, y, z.unwrap_or(0.0)]
}

pub fn gpkg_geometry(blob: &[u8], f: &mut Feature) -> bool {
    gpkg_geometry_result(blob, f).is_ok()
}

fn gpkg_geometry_result(blob: &[u8], f: &mut Feature) -> Result<(), GpkgGeometryError> {
    let parsed = gpkg_shapes_result(blob)?;
    let xy = |(xy, _): &Measured| *xy;
    f.points.extend(parsed.points.iter().map(xy));
    f.lines.extend(parsed.lines.iter().map(|l| (l.iter().map(xy).collect(), false)));
    for polygon in &parsed.polygons {
        f.push_area(polygon.iter().map(|r| r.iter().map(xy).collect()));
    }
    Ok(())
}

pub(crate) fn gpkg_shapes(blob: &[u8]) -> Result<MeasuredShapes, String> {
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
    let mut parsed = MeasuredShapes::default();
    let mut wkb = Wkb { b: bytes, i: 0 };
    let kind = match wkb.geometry(&mut parsed) {
        Err(Corrupt) if extended => return Err(UnsupportedEncoding),
        result => result?,
    };
    if wkb.i != bytes.len() { return Err(if extended { UnsupportedEncoding } else { Corrupt }); }
    if let Some(kind) = kind { return Err(Unsupported(kind)); }
    Ok(parsed)
}

pub fn gpkg_tables(db: &rusqlite::Connection) -> Result<Vec<(String, String, i64)>, String> {
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let mut st = db.prepare("SELECT c.table_name, g.column_name, g.srs_id FROM gpkg_contents c JOIN gpkg_geometry_columns g ON g.table_name = c.table_name WHERE c.data_type = 'features' ORDER BY c.table_name").map_err(err)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?;
    let readable = |row: &rusqlite::Result<_>| matches!(row, Ok(_) | Err(rusqlite::Error::SqliteFailure(..)));
    rows.filter(readable).collect::<rusqlite::Result<_>>().map_err(err)
}

pub(crate) fn gpkg_crs(db: &rusqlite::Connection, srs: i64) -> Statement {
    if matches!(srs, -1 | 0) {
        return Ok(None);
    }
    let authority = gpkg_epsg(db, srs);
    if authority.as_deref().is_some_and(|code| crs::known(code).is_some()) {
        return Ok(authority);
    }
    let (name, definitions) = db.query_row("SELECT * FROM gpkg_spatial_ref_sys WHERE srs_id = ?1", [srs], |row| {
        let text = |column: &str| row.get::<_, String>(column).ok().filter(|s| !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("undefined"));
        Ok((text("srs_name"), [text("definition_12_063"), text("definition")]))
    }).unwrap_or_default();
    for wkt in definitions.iter().flatten() {
        if let Some(code) = crs_from_wkt(wkt).filter(|code| crs::known(code).is_some()) {
            return Ok(Some(code));
        }
    }
    let wkt = definitions.iter().flatten().next();
    let unit = wkt.and_then(|w| super::wkt::metres_per_unit(w));
    if let Some(code) = name.as_deref().and_then(crs::code_for_name).filter(|code| unit.is_none_or(|m| crs::counts_in(code, m))) {
        return Ok(Some(code));
    }
    let label = name.or_else(|| wkt.and_then(|w| super::wkt::identity(w)?.into_iter().next()?.name)).or(authority).unwrap_or_else(|| format!("srs_id {srs}"));
    Err(Unresolved::named(Some(label), unit))
}

pub fn gpkg_epsg(db: &rusqlite::Connection, srs: i64) -> Option<String> {
    db.query_row("SELECT organization, organization_coordsys_id FROM gpkg_spatial_ref_sys WHERE srs_id = ?1", [srs], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .ok()
        .and_then(|(org, id)| org.eq_ignore_ascii_case("EPSG").then(|| format!("EPSG:{id}")))
}

pub fn sql_name(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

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
    let system = gpkg_crs(&db, chosen[0].2);
    let marker: Option<Value> = db
        .query_row("SELECT metadata FROM gpkg_metadata WHERE md_standard_uri = ?1 ORDER BY id LIMIT 1", [crate::geoexport::MARKER_URI], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(|m| m["formaat"] == crate::geoexport::FORMAT);
    let mut features = Vec::new();
    let mut warnings = Vec::new();
    let mut skipped = 0;
    for (table, geom_col, srs) in &chosen {
        let table_crs = if *srs == chosen[0].2 { system.clone() } else { gpkg_crs(&db, *srs) };
        if *srs != chosen[0].2 && (system.is_err() || table_crs != system) {
            warnings.push(format!(
                "GeoPackage: {} {table} {}: {} ({}); {}",
                tr("laag", "layer"),
                tr("overgeslagen", "skipped"),
                tr("ander coördinatenstelsel", "another coordinate system"),
                table_crs.as_ref().map_or_else(|said| said.name.as_str(), |c| c.as_deref().unwrap_or("?")),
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
    Ok(FileData { format: "GeoPackage", features, layers, warnings, skipped, ..Default::default() }.with_system(system))
}

fn shapefile_areas(f: &mut Feature, rings: impl Iterator<Item = (bool, Vec<XY>)>) {
    let (mut outlines, mut holes) = (Vec::new(), Vec::new());
    for (is_outline, ring) in rings {
        if is_outline { &mut outlines } else { &mut holes }.push(ring);
    }
    let wound_the_wrong_way = f.push_areas(outlines, holes);
    wound_the_wrong_way.into_iter().for_each(|ring| f.push_area([ring]));
}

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
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match node.tag_name().name() {
            "Point" => f.points.extend(coords(node)),
            "LineString" => f.lines.push((coords(node), false)),
            "LinearRing" => f.lines.push((coords(node), true)),
            "Polygon" => {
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
    Ok(FileData { format: "KML", features, crs: Some("EPSG:4326".into()), ..Default::default() })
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
    Ok(FileData { format: "GPX", features, crs: Some("EPSG:4326".into()), ..Default::default() })
}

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

fn gml_text(node: roxmltree::Node) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn gml_coords(node: roxmltree::Node, wfs_1_1: bool) -> Result<Vec<XY>, String> {
    if let Some(list) = node.descendants().find(|d| d.has_tag_name("posList")) {
        let d = gml_dimension(list, 2)?;
        let v = gml_numbers(gml_text(list).trim(), None)?;
        if v.len() % d != 0 { return Err(tr("GML: onvolledige coördinaat in posList", "GML: incomplete coordinate in posList").into()); }
        return Ok(gml_east_north(list, wfs_1_1, v.chunks_exact(d).map(|c| [c[0], c[1]]).collect()));
    }
    let mut pos = Vec::new();
    for p in node.descendants().filter(|d| d.has_tag_name("pos")) {
        let v = gml_numbers(gml_text(p).trim(), None)?;
        let d = gml_dimension(p, v.len())?;
        if d < 2 || v.len() != d { return Err(tr("GML: onvolledige coördinaat in pos", "GML: incomplete coordinate in pos").into()); }
        pos.extend(gml_east_north(p, wfs_1_1, vec![[v[0], v[1]]]));
    }
    if !pos.is_empty() { return Ok(pos); }
    if let Some(c) = node.descendants().find(|d| d.has_tag_name("coordinates")) {
        let mut dimension = None;
        let points = gml_text(c).split_whitespace().map(|tuple| {
            let v = gml_numbers(tuple, Some(','))?;
            let d = *dimension.get_or_insert(gml_dimension(c, v.len())?);
            if d < 2 || v.len() != d { return Err(tr("GML: onvolledige coordinates-tuple", "GML: incomplete coordinates tuple").into()); }
            Ok([v[0], v[1]])
        }).collect::<Result<_, String>>()?;
        return Ok(gml_east_north(c, wfs_1_1, points));
    }
    Ok(Vec::new())
}

struct GmlDoc<'a, 'i, 'm> {
    wfs_1_1: bool,
    ids: std::collections::HashMap<&'a str, Option<roxmltree::Node<'a, 'i>>>,
    metres: &'m dyn Fn() -> Result<bool, String>,
}

fn gml_curve<'a, 'i>(root: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>) -> Result<Vec<XY>, String> {
    let resolve = |href: &str| -> Result<roxmltree::Node<'a, 'i>, String> {
        let id = href.strip_prefix('#').ok_or_else(|| format!("GML: {} '{href}'", tr("externe verwijzing wordt niet ondersteund", "external reference is unsupported")))?;
        match doc.ids.get(id) {
            Some(Some(node)) => Ok(*node),
            Some(None) => Err(format!("GML: {} '{id}'", tr("dubbel gml:id", "duplicate gml:id"))),
            None => Err(format!("GML: {} '{id}'", tr("ontbrekende geometrie", "missing geometry"))),
        }
    };
    super::gml_curve::curve(root, &|n| gml_coords(n, doc.wfs_1_1), &resolve, doc.metres)
}

pub(super) fn gml_axis_at(n: roxmltree::Node, wfs_1_1: bool) -> Option<bool> {
    let order = |n: roxmltree::Node| {
        if let Some(labels) = n.attribute("axisLabels") {
            let labels = labels.to_ascii_lowercase();
            let mut axes = labels.split_whitespace();
            match (axes.next(), axes.next()) {
                (Some("long" | "lon" | "longitude"), Some("lat" | "latitude")) => return Some(false),
                (Some("lat" | "latitude"), Some("long" | "lon" | "longitude")) => return Some(true),
                _ => {}
            }
        }
        n.attribute("srsName").map(|name| north_first(name, wfs_1_1))
    };
    order(n).or_else(|| {
        let bounds = n.children().find(|c| c.is_element() && c.tag_name().name() == "boundedBy")?;
        bounds.children().find(|c| c.is_element() && c.tag_name().name() == "Envelope").and_then(order)
    })
}

pub(super) fn gml_northing_first(node: roxmltree::Node, wfs_1_1: bool) -> Option<bool> {
    node.ancestors().find_map(|n| gml_axis_at(n, wfs_1_1))
}

fn gml_east_north(node: roxmltree::Node, wfs_1_1: bool, points: Vec<XY>) -> Vec<XY> {
    if gml_northing_first(node, wfs_1_1).unwrap_or(false) {
        points.into_iter().map(|p| [p[1], p[0]]).collect()
    } else {
        points
    }
}

fn gml_ring<'a, 'i>(node: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>) -> Result<Vec<XY>, String> {
    let points = gml_curve(node, doc)?;
    if points.len() < 3 { return Err(format!("GML: {} {}", tr("te weinig coördinaten in", "too few coordinates in"), node.tag_name().name())); }
    Ok(points)
}

fn gml_areas<'a, 'i>(surface: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>, f: &mut Feature) -> Result<(), String> {
    let side_of = |ring: &roxmltree::Node<'a, 'i>| ring.parent().map_or("", |side| side.tag_name().name());
    let polygon_of = |ring: &roxmltree::Node<'a, 'i>| ring.parent().and_then(|side| side.parent());
    let mut rings: Vec<_> = surface.descendants().filter(|d| d.has_tag_name("LinearRing") || d.has_tag_name("Ring")).collect();
    rings.sort_by_key(|ring| (polygon_of(ring).map(|polygon| polygon.id().get_usize()), !matches!(side_of(ring), "exterior" | "outerBoundaryIs")));
    for polygon in rings.chunk_by(|a, b| polygon_of(a) == polygon_of(b)) {
        let read = polygon.iter().map(|ring| gml_ring(*ring, doc)).collect::<Result<Vec<_>, _>>()?;
        if matches!(side_of(&polygon[0]), "exterior" | "outerBoundaryIs") {
            f.push_area(read);
        } else {
            f.lines.extend(read.into_iter().map(|ring| (ring, true)));
        }
    }
    Ok(())
}

fn gml_geometry<'a, 'i>(node: roxmltree::Node<'a, 'i>, doc: &GmlDoc<'a, 'i, '_>, f: &mut Feature) -> Result<bool, String> {
    let mut pending = vec![node];
    let mut recognized = false;
    while let Some(node) = pending.pop() {
        let name = node.tag_name().name();
        match name {
            "Point" => {
                let points = gml_coords(node, doc.wfs_1_1)?;
                if points.len() != 1 { return Err(tr("GML: Point verwacht één coördinaat", "GML: Point expects one coordinate").into()); }
                f.points.extend(points);
            }
            "LinearRing" | "Ring" => f.lines.push((gml_ring(node, doc)?, true)),
            "LineString" | "Curve" | "LineStringSegment" | "CompositeCurve" | "OrientableCurve" => {
                let points = gml_curve(node, doc)?;
                if !points.is_empty() { f.lines.push((points, false)); }
            }
            "Polygon" | "Surface" | "PolygonPatch" => gml_areas(node, doc, f)?,
            "MultiPoint" | "MultiCurve" | "MultiLineString" | "MultiSurface" | "MultiPolygon" | "MultiGeometry" | "CompositeSurface" => {
                let parts: Vec<_> = node.children().filter(|c| c.is_element()).flat_map(|m| m.children().filter(|c| c.is_element())).collect();
                pending.extend(parts.into_iter().rev());
            }
            _ => continue,
        }
        recognized = true;
    }
    Ok(recognized)
}

#[derive(Default, Debug)]
pub(crate) struct Reference {
    pub code: Option<String>,
    pub north: bool,
    pub height: Option<String>,
}

impl Reference {
    pub(crate) fn for_city(mut self) -> Self {
        self.code = self.code.map(|c| crs::without_height(&c));
        self
    }
}

pub(crate) fn height_code(name: &str) -> Option<String> {
    match name.trim().to_ascii_uppercase().as_str() {
        "PL-KRON86-NH" => Some("EPSG:9650".into()),
        "PL-EVRF2007-NH" => Some("EPSG:9651".into()),
        _ => named_system(name).ok().flatten().filter(|c| crs::is_vertical(c)),
    }
}

pub(crate) fn height_note(height: &str) -> String {
    let name = height_code(height).filter(|code| code == height || !height.contains(code)).map_or_else(|| height.to_owned(), |code| {
        if code == height { crs::known(height).map_or(code, |c| format!("{} ({})", c.name, c.code)) } else { format!("{height} ({code})") }
    });
    crate::lang::tr_format!("Hoogtestelsel «{name}»: hoogten overgenomen zonder omrekening van het peil.", "Height system «{name}»: heights taken as supplied, without a datum conversion.")
}

fn named_height(name: &str) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    let height = if let Some(pair) = upper.strip_prefix("URN:OGC:DEF:CRS,CRS:") {
        let (_, height) = pair.split_once(",CRS:")?;
        &name[name.len() - height.len()..]
    } else if upper.starts_with("URN:ADV:CRS:") {
        name.split_once('*')?.1
    } else {
        let (_, height) = name.split_once('+')?;
        return height.parse::<u32>().ok().map(|number| format!("EPSG:{number}"));
    };
    Some(height_code(height).unwrap_or_else(|| height.to_owned()))
}

pub(crate) fn xml_system(xml: &str, keep_heights: bool) -> Result<Reference, Unresolved> {
    use quick_xml::{events::Event, Reader};
    let mut reader = Reader::from_str(xml);
    let mut names = Vec::new();
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                if let Some(attr) = tag.attributes().flatten().find(|a| a.key.as_ref() == b"srsName") {
                    let name = attr.decoded_and_normalized_value(quick_xml::XmlVersion::Implicit1_0, reader.decoder()).map_err(|_| Unresolved::named(None, None))?;
                    if names.last().map(String::as_str) != Some(name.as_ref()) {
                        names.push(name.into_owned());
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    gml_system(names.iter().map(String::as_str), keep_heights)
}

fn gml_system<'a>(names: impl Iterator<Item = &'a str>, keep_heights: bool) -> Result<Reference, Unresolved> {
    let mut seen = std::collections::HashSet::new();
    let mut system = Reference::default();
    for name in names.filter(|name| seen.insert(*name)) {
        let Some(code) = named_system(name)? else { continue };
        let vertical = crs::is_vertical(&code);
        let height = if vertical { Some(code.clone()) } else {
            crs::vertical_part(&code).map(str::to_owned).or_else(|| named_height(name))
        };
        if let Some(height) = height {
            match &mut system.height {
                Some(first) if *first != height && keep_heights => return Err(Unresolved::named(Some(format!("{first}, {height}")), None)),
                Some(first) if !first.split(", ").any(|s| s == height) => first.push_str(&format!(", {height}")),
                None => system.height = Some(height),
                _ => {}
            }
        }
        if vertical { continue; }
        if let Some(first) = &system.code {
            if crs::without_height(first) != crs::without_height(&code) {
                let unit = crs::metres_per_unit(first).map(|m| if crs::counts_in(&code, m) { m } else { f64::NAN });
                return Err(Unresolved::named(Some(format!("{first}, {code}")), unit));
            }
        } else {
            system.north = north_first(name, false);
            system.code = Some(code);
        }
    }
    if system.code.is_none() && system.height.is_some() {
        return Err(Unresolved::named(system.height, None));
    }
    Ok(system)
}

pub(crate) fn city_reference(name: &str) -> Result<Reference, Unresolved> {
    gml_system(std::iter::once(name), true).map(Reference::for_city)
}

pub fn gml(text: &str) -> Result<FileData, String> {
    gml_in(text, Source::default())
}

pub fn gml_in(text: &str, source: Source) -> Result<FileData, String> {
    if super::planning::gml::is_imro(text) { return Ok(super::planning::gml::parse_in(text, source)?.file_data()); }
    let doc = crate::xmldoc::parse(text, false).map_err(|e| format!("GML: {e}"))?;
    let root = doc.root_element();
    let names = doc.descendants().filter_map(|n| n.attribute("srsName"));
    let reference = gml_system(names, false);
    let height = reference.as_ref().ok().and_then(|r| r.height.clone());
    let system = reference.map(|reference| reference.code);
    let mut ids = std::collections::HashMap::new();
    for n in doc.descendants().filter(|n| n.is_element()) {
        if let Some(id) = n.attributes().find(|a| a.name() == "id" && a.namespace().is_some_and(|ns| matches!(ns, "http://www.opengis.net/gml" | "http://www.opengis.net/gml/3.2"))) {
            ids.entry(id.value()).and_modify(|e| *e = None).or_insert(Some(n));
        }
    }
    let source_crs = match &system {
        Ok(code) => source.resolve(code.as_deref()),
        Err(_) => source.chosen.map(crs::normalize),
    };
    let metres = metres_once(source_crs.clone());
    let curves = GmlDoc { wfs_1_1: wfs_1_1(root), ids, metres: &metres };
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
    if let Some(height) = height {
        warnings.push(crate::lang::tr_format!("Hoogtestelsel «{height}»: alleen de ligging is ingelezen.", "Height system «{height}»: only horizontal coordinates were imported."));
    }
    Ok(FileData { format: "GML", features, warnings, skipped, source_crs, ..Default::default() }.with_system(system))
}

struct CsvRecord {
    end: usize,
    lines: usize,
    fields: Vec<String>,
    invalid: bool,
}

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

pub(crate) fn csv_records(text: &str, sep: char, warnings: &mut Vec<String>) -> Vec<(usize, Vec<String>)> {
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

const LONGITUDE: &[&str] = &["lon", "lng", "long", "longitude", "longitud", "lengtegraad"];
const LATITUDE: &[&str] = &["lat", "latitude", "latitud", "breedtegraad"];
const EASTING: &[&str] = &["x", "easting", "east", "e", "este", "rechtswert", "xcoord"];
const NORTHING: &[&str] = &["y", "northing", "north", "n", "norte", "hochwert", "ycoord"];

fn words(name: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (i, ch) in name.char_indices() {
        if ch.is_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            spans.push((s, i));
        }
    }
    spans.extend(start.map(|s| (s, name.len())));
    spans
}

fn coordinate_pair(cols: &[String], first: &[&str], second: &[&str]) -> Option<(usize, usize)> {
    let lower: Vec<String> = cols.iter().map(|c| c.to_lowercase()).collect();
    let at = |name: &str| lower.iter().position(|c| c == name);
    let whole = first.iter().find_map(|a| at(a)).zip(second.iter().find_map(|b| at(b)));
    whole.or_else(|| {
        lower.iter().enumerate().find_map(|(i, name)| {
            words(name).into_iter().filter(|(s, e)| first.contains(&&name[*s..*e])).find_map(|(s, e)| {
                second.iter().find_map(|b| at(&format!("{}{b}{}", &name[..s], &name[e..]))).filter(|j| *j != i).map(|j| (i, j))
            })
        })
    }).or_else(|| {
        let mut pairs = lower.iter().enumerate().filter_map(|(i, name)| {
            let prefix = name.strip_suffix('x')?;
            (first.contains(&"x") && prefix.ends_with(|c: char| c.is_ascii_digit())).then_some((i, at(&format!("{prefix}y"))?))
        });
        let pair = pairs.next()?;
        pairs.next().is_none().then_some(pair)
    })
}

fn cell(text: &str) -> Value {
    let t = text.trim();
    let digits = t.trim_start_matches('-');
    if digits.len() > 1 && digits.starts_with('0') && !digits[1..].starts_with(['.', ',']) {
        return Value::String(text.to_owned());
    }
    match t.parse::<i64>() {
        Ok(n) => Value::from(n),
        Err(_) => number(t).and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| Value::String(text.to_owned())),
    }
}

const GEOMETRY: &[&str] = &["geometry", "wkt", "the_geom", "geom", "shape", "geometria", "geometrie", "géométrie"];

fn wkt_column(cols: &[String]) -> Option<usize> {
    cols.iter().position(|c| GEOMETRY.contains(&c.to_lowercase().as_str()))
}

enum Nest {
    At(XY),
    List(Vec<Nest>),
}

struct Wkt<'a> {
    text: &'a [u8],
    at: usize,
}

impl Wkt<'_> {
    fn skip(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn word(&mut self) -> String {
        self.skip();
        let start = self.at;
        while self.text.get(self.at).is_some_and(u8::is_ascii_alphabetic) {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.text[start..self.at]).to_ascii_uppercase()
    }

    fn eat(&mut self, c: u8) -> bool {
        self.skip();
        let found = self.text.get(self.at) == Some(&c);
        self.at += usize::from(found);
        found
    }

    fn nest(&mut self) -> Option<Nest> {
        if self.eat(b'(') {
            let mut items = vec![self.nest()?];
            while self.eat(b',') {
                items.push(self.nest()?);
            }
            return self.eat(b')').then_some(Nest::List(items));
        }
        let mut numbers = Vec::new();
        loop {
            self.skip();
            let start = self.at;
            while self.text.get(self.at).is_some_and(|c| c.is_ascii_digit() || b"+-.eE".contains(c)) {
                self.at += 1;
            }
            if start == self.at {
                break;
            }
            numbers.push(std::str::from_utf8(&self.text[start..self.at]).ok()?.parse::<f64>().ok()?);
        }
        match numbers[..] {
            [x, y, ..] => Some(Nest::At([x, y])),
            _ => None,
        }
    }

    fn geometry(&mut self, f: &mut Feature) -> Option<()> {
        let kind = self.word();
        let mut next = self.word();
        if matches!(next.as_str(), "Z" | "M" | "ZM") {
            next = self.word();
        }
        match next.as_str() {
            "EMPTY" => return Some(()),
            "" => {}
            _ => return None,
        }
        if kind == "GEOMETRYCOLLECTION" {
            self.eat(b'(').then_some(())?;
            self.geometry(f)?;
            while self.eat(b',') {
                self.geometry(f)?;
            }
            return self.eat(b')').then_some(());
        }
        let Nest::List(items) = self.nest()? else { return None };
        let at = |n: &Nest| match n {
            Nest::At(p) => Some(*p),
            Nest::List(l) => match &l[..] {
                [Nest::At(p)] => Some(*p),
                _ => None,
            },
        };
        let path = |n: &Nest| match n {
            Nest::List(l) => l.iter().map(at).collect::<Option<Vec<XY>>>(),
            Nest::At(_) => None,
        };
        let rings = |n: &Nest| match n {
            Nest::List(l) => l.iter().map(path).collect::<Option<Vec<_>>>(),
            Nest::At(_) => None,
        };
        let whole = Nest::List(items);
        let Nest::List(items) = &whole else { return None };
        match kind.as_str() {
            "POINT" => f.points.push(at(&whole)?),
            "MULTIPOINT" => f.points.extend(items.iter().map(at).collect::<Option<Vec<_>>>()?),
            "LINESTRING" => f.lines.push((path(&whole)?, false)),
            "MULTILINESTRING" => f.lines.extend(items.iter().map(path).collect::<Option<Vec<_>>>()?.into_iter().map(|l| (l, false))),
            "POLYGON" => f.push_area(rings(&whole)?),
            "MULTIPOLYGON" => {
                for polygon in items.iter().map(rings).collect::<Option<Vec<_>>>()? {
                    f.push_area(polygon);
                }
            }
            _ => return None,
        }
        f.point_geometry = kind == "POINT";
        Some(())
    }
}

pub(crate) fn wkt(text: &str, f: &mut Feature) -> bool {
    let text = text.trim();
    let text = text.split_once(';').filter(|(srid, _)| srid.to_ascii_uppercase().starts_with("SRID=")).map_or(text, |(_, rest)| rest);
    let mut reader = Wkt { text: text.as_bytes(), at: 0 };
    reader.geometry(f).is_some() && { reader.skip(); reader.at == reader.text.len() } && !(f.points.is_empty() && f.lines.is_empty())
}

pub(crate) fn csv_with_coordinates(header: &str) -> bool {
    let sep = [';', '\t', ','].into_iter().max_by_key(|s| header.matches(*s).count()).unwrap_or(',');
    let cols: Vec<String> = header.split(sep).map(|c| c.trim().trim_start_matches('\u{feff}').trim_matches('"').to_string()).collect();
    let named = |name| cols.iter().any(|column| column.eq_ignore_ascii_case(name));
    let point = coordinate_pair(&cols, EASTING, NORTHING).is_some_and(|(x, y)| {
        !(cols[x].eq_ignore_ascii_case("east") && cols[y].eq_ignore_ascii_case("north") && named("west") && named("south"))
    });
    cols.len() > 1 && (coordinate_pair(&cols, LONGITUDE, LATITUDE).is_some() || point || wkt_column(&cols).is_some())
}

pub(crate) fn csv_columns(x: Option<&str>, y: Option<&str>) -> Result<Option<[String; 2]>, &'static str> {
    match (x, y) {
        (None, None) => Ok(None),
        (Some(x), Some(y)) if !x.is_empty() && !y.is_empty() && !x.eq_ignore_ascii_case(y) => Ok(Some([x.into(), y.into()])),
        _ => Err(crate::lang::tr("Geef twee verschillende CSV-kolommen met X=… Y=…", "Give two different CSV columns with X=… Y=…")),
    }
}

pub fn csv(text: &str) -> Result<FileData, String> {
    csv_preferring(text, false, None)
}

fn csv_table(text: &str, warnings: &mut Vec<String>) -> Result<(Vec<String>, impl Iterator<Item=(usize, Vec<String>)>), String> {
    let head = text.lines().find(|line| !line.trim().is_empty()).ok_or("CSV: empty file")?;
    let sep = [';', '\t', ','].into_iter().max_by_key(|s| head.matches(*s).count()).unwrap_or(',');
    let mut records = csv_records(text, sep, warnings).into_iter();
    let (_, head) = records.next().ok_or("CSV: empty file")?;
    let cols: Vec<String> = head.into_iter().map(|c| c.trim().trim_start_matches('\u{feff}').to_string()).collect();
    Ok((cols, records))
}

pub(crate) struct PointColumns {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<f64>>>,
    pub geographic: Option<(usize, usize)>,
    pub projected: Option<(usize, usize)>,
}

pub(crate) fn point_columns(text: &str) -> Option<PointColumns> {
    let (columns, records) = csv_table(text, &mut vec![]).ok()?;
    if wkt_column(&columns).is_some() { return None; }
    let geographic = coordinate_pair(&columns, LONGITUDE, LATITUDE);
    let projected = coordinate_pair(&columns, EASTING, NORTHING);
    let rows = records.take(100).map(|(_, row)| row.iter().map(|s| number(s).filter(|v| v.is_finite())).collect()).collect();
    Some(PointColumns { columns, rows, geographic, projected })
}

pub fn csv_preferring(text: &str, projected: bool, columns: Option<&[String; 2]>) -> Result<FileData, String> {
    let mut warnings = Vec::new();
    let (cols, records) = csv_table(text, &mut warnings)?;
    let named = |name: &str| {
        let mut found = cols.iter().enumerate().filter(|(_, c)| c.eq_ignore_ascii_case(name));
        match (found.next(), found.next()) {
            (Some((i, _)), None) => Ok(i),
            _ => Err(format!("CSV · «{name}» · {} X=… Y=… · {}", crate::lang::tr("kies een unieke kolom met", "choose a unique column with"), cols.join(", "))),
        }
    };
    let pair = match (columns, coordinate_pair(&cols, LONGITUDE, LATITUDE), coordinate_pair(&cols, EASTING, NORTHING)) {
        (Some([x, y]), _, _) => Some((named(x)?, named(y)?, false)),
        (_, _, Some((x, y))) if projected => Some((x, y, false)),
        (_, Some((x, y)), _) => Some((x, y, true)),
        (_, None, Some((x, y))) => Some((x, y, false)),
        (_, None, None) => None,
    };
    let shape = wkt_column(&cols).filter(|_| columns.is_none());
    if pair.is_none() && shape.is_none() {
        let rows: Vec<_> = records.take(24).collect();
        let examples = cols.iter().enumerate().filter_map(|(i, name)| {
            if !crate::sources::form::DraftColumn::default().selectable(name) {
                return None;
            }
            let values = rows.iter().filter_map(|(_, row)| number(row.get(i)?)).filter(|n| n.is_finite())
                .take(3).map(|v| v.to_string()).collect::<Vec<_>>();
            (!values.is_empty()).then(|| format!("{name} ({})", values.join(", ")))
        }).collect::<Vec<_>>();
        let ask = crate::lang::tr("Dit is een tabel, maar ik kan de coördinaten niet vinden. In welke kolommen staan ze?", "This is a table, but I cannot find its coordinates. Which columns are they?");
        return Err(format!("{ask} {} · X=<{}> Y=<{}> CRS=EPSG:<code>", examples.join(" · "), crate::lang::tr("kolom", "column"), crate::lang::tr("kolom", "column")));
    }
    let geographic = pair.is_some_and(|(_, _, g)| g);
    let mut beyond_degrees = false;
    let mut features = Vec::new();
    let mut without_place = Vec::new();
    let (mut lines, mut lines_without_place) = (Vec::new(), Vec::new());
    for (line_number, vals) in records {
        let row = |used: &[usize]| cols.iter().enumerate().filter(|(i, _)| !used.contains(i)).filter_map(|(i, c)| Some((c.clone(), cell(vals.get(i)?)))).collect();
        let skip = |what: &str| format!("CSV: {} {line_number}: {what}; {}", crate::lang::tr("regel", "line"), crate::lang::tr("rij overgeslagen", "row skipped"));
        let coordinate = |index: usize| {
            vals.get(index).and_then(|v| number(v)).filter(|v| v.is_finite()).ok_or_else(|| skip(&format!("{} {}", crate::lang::tr("ontbrekende of ongeldige coördinaat in kolom", "missing or invalid coordinate in column"), cols[index])))
        };
        let mut f = Feature::default();
        let written = shape.and_then(|i| Some((i, vals.get(i)?.trim()))).filter(|(_, v)| !v.is_empty());
        let used: Vec<usize> = match (written, pair) {
            (Some((i, text)), _) if wkt(text, &mut f) => {
                beyond_degrees |= f.points.iter().chain(f.lines.iter().flat_map(|(l, _)| l)).any(|[x, y]| x.abs() > 180.0 || y.abs() > 90.0);
                vec![i]
            }
            (Some((i, _)), _) => {
                without_place.push(row(&[]));
                lines_without_place.push(line_number);
                warnings.push(skip(&format!("{} {}", crate::lang::tr("onleesbare WKT-geometrie in kolom", "unreadable WKT geometry in column"), cols[i])));
                continue;
            }
            (None, Some((ix, iy, _))) => match coordinate(ix).and_then(|x| coordinate(iy).map(|y| [x, y])) {
                Ok(xy) => {
                    f.points.push(xy);
                    vec![ix, iy]
                }
                Err(error) => { without_place.push(row(&[])); lines_without_place.push(line_number); warnings.push(error); continue; }
            },
            (None, None) => {
                without_place.push(row(&[]));
                lines_without_place.push(line_number);
                warnings.push(skip(crate::lang::tr("geen geometrie", "no geometry")));
                continue;
            }
        };
        f.props = row(&used);
        features.push(f);
        lines.push(line_number);
    }
    lines.append(&mut lines_without_place);
    if geographic && beyond_degrees {
        warnings.push(format!("CSV: {}", crate::lang::tr("de WKT-geometrie ligt buiten lengte- en breedtegraden; het coördinatenstelsel is onbekend", "the WKT geometry lies outside longitude and latitude; the coordinate system is unknown")));
    }
    Ok(FileData { format: "CSV", features, crs: (geographic && !beyond_degrees).then(|| "EPSG:4326".to_string()), warnings, skipped: without_place.len(), without_place, lines, ..Default::default() })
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
        let linked = r##"<gml:OrientableCurve xmlns:xlink="http://www.w3.org/1999/xlink" orientation="-"><gml:baseCurve xlink:href="#base"/></gml:OrientableCurve>"##;
        let text = with_first_gml_line(linked).replace(
            "<gml:Point><gml:pos>2600005 1200005</gml:pos></gml:Point>",
            r#"<gml:LineString gml:id="base"><gml:posList>0 0 10 0 10 10</gml:posList></gml:LineString>"#,
        );
        let data = gml(&text).unwrap();
        assert!(data.warnings.is_empty(), "{:?}", data.warnings);
        assert_eq!(data.features[0].lines[0], (vec![[10.0, 10.0], [10.0, 0.0], [0.0, 0.0]], false));
        assert_eq!(data.features[1].lines[0], (vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], false));
        let shadowed = text.replace("<t:geometry>", "<t:geometry id=\"base\">");
        assert_ne!(shadowed, text);
        assert!(gml(&shadowed).unwrap().warnings.is_empty());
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
        let mut reasons = vec![];
        for srs in ["urn:ogc:def:crs:EPSG::4326", "urn:x:local"] {
            let data = gml(&with_first_gml_line(&arc(srs))).unwrap();
            assert_eq!((data.features.len(), data.skipped), (1, 1), "{srs}");
            assert!(data.features.iter().all(|f| f.lines.is_empty()), "{srs}");
            reasons.push(data.warnings[0].clone());
        }
        let local = gml_in(&with_first_gml_line(&arc("x").replace(" srsName=\"x\"", "")), Source { chosen: Some("LOCAL:1"), fallback: None }).unwrap();
        assert_eq!(local.skipped, 1);
        assert!(local.warnings[0].contains("LOCAL:1"), "{:?}", local.warnings);
        reasons.push(local.warnings[0].clone());
        assert!(reasons[0] != reasons[1] && reasons[0] != reasons[2] && reasons[1] != reasons[2], "{reasons:?}");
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
        db.execute("INSERT INTO gpkg_spatial_ref_sys VALUES (4326,'EPSG',4326)", []).unwrap();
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
