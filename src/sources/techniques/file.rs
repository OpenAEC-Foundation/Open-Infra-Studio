use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};

use super::located::Locator;
use super::placemark;
use super::geopackage::{Package, RemoteLayer, Stop, Table};
use crate::gis::{citygml, cityjson};
use crate::gis::crs::{self, Transformer};
use crate::gis::files;
use crate::gis::globe;
use crate::gis::http::{self, Standing};
use crate::gis::shapefile_text::{self, Text};
use crate::gis::vector::Feature;
use crate::lang::{tr, tr_format};
use crate::sources::fetch::{self, megabytes, Answer, Area, Counted, End, Fault, Field, Note, Offered, OutsideRows, Part, RowsOfAFile, Server, Session, Short, Tally, Technique, ToldTwice, flat};
use crate::sources::form::{AxisOrder, Filter, OWN_ID};
use crate::sources::find::{is_not_there_yet, Finder, Found, Patience};
use crate::sources::techniques::listing;
use crate::sources::techniques::zipped::{self, Origin, Taken};
use crate::sources::{city, columns, gml, meaning, people, recognise};
use crate::things::kinds::tokens;

pub struct Reader;

const SUFFIXES: &[&str] = &["geojson", "gpkg", "zip", "kmz", "kml", "gml", "csv", "shp", "gpx", CITYGML, CITYJSON, "jsonl"];
const READABLE: &[&str] = &["geojson", "json", "gpkg", "shp", "kml", "kmz", "gml", "csv", "gpx", CITYGML, CITYJSON];
const CITYGML: &str = "citygml";
const CITYJSON: &str = "cityjson";
const HEAD: usize = 4096;
const GRIDS: &[&str] = &["tif", "tiff", "asc", "xyz"];
const CLOUDS: &[&str] = &["laz", "las"];
const SAID: &[&str] = &["txt", "xml", "md", "html", "htm"];
const READ_WHOLE: u64 = 256 * 1024 * 1024;
pub(super) const FETCHED_UNASKED: u64 = 200 * 1024 * 1024;
const SMALL: u64 = 20 * 1024 * 1024;
const MOST_FILES: usize = 40;
const SAMPLED: usize = crate::sources::forms::SAMPLE as usize;
const ENOUGH_FOR_A_SAMPLE: usize = 10;
pub(super) const COMPANIONS: [&str; 4] = ["dbf", "shx", "prj", "cpg"];
const ABOUT: &str = "about.json";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct About {
    url: String,
    from: String,
    at: String,
    size: u64,
    file: String,
    etag: Option<String>,
    modified: Option<String>,
    content_type: String,
    #[serde(default)]
    companions: BTreeMap<String, Companion>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
enum Companion {
    Here { etag: Option<String>, modified: Option<String> },
    Earlier { etag: Option<String>, modified: Option<String>, says: String },
    Absent,
    Failed(String),
}

impl Companion {
    fn kept(&self) -> Option<(&Option<String>, &Option<String>)> {
        match self {
            Companion::Here { etag, modified } | Companion::Earlier { etag, modified, .. } => Some((etag, modified)),
            Companion::Absent | Companion::Failed(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Copy {
    folder: PathBuf,
    about: About,
    pub(super) fresh: bool,
}

impl Copy {
    pub(super) fn data(&self) -> PathBuf {
        self.folder.join(&self.about.file)
    }

    pub(super) fn is_zip(&self) -> bool {
        self.about.file == "data.zip"
    }

    pub(super) fn origin(&self) -> Origin {
        let About { from, at, etag, modified, size, .. } = self.about.clone();
        Origin { from, at, etag, modified, size }
    }

    fn of_taken(url: String, taken: &Taken) -> Copy {
        let Origin { from, at, etag, modified, size } = taken.origin.clone();
        Copy { folder: PathBuf::new(), about: About { url, from, at, size, etag, modified, ..About::default() }, fresh: taken.fresh }
    }

    fn failed(&self, ending: &str) -> Option<&str> {
        match self.about.companions.get(ending) {
            Some(Companion::Failed(says)) => Some(says),
            _ => None,
        }
    }

    fn readable(&self) -> Result<(), String> {
        let why = match self.about.companions.get("dbf") {
            Some(Companion::Failed(says)) => says.clone(),
            Some(Companion::Absent) => {
                let table = [&self.about.url, &self.about.from].into_iter().find_map(|address| companion(address, "dbf")).unwrap_or_default();
                format!("{} · {}", file_name(&table), tr("de server heeft dit bestand niet", "the server does not have this file"))
            }
            _ => return Ok(()),
        };
        Err(format!("{why} · {}", tr("zonder dit bestand is de shapefile niet te lezen", "the shapefile cannot be read without this file")))
    }

    fn earlier(&self) -> Option<Note> {
        let failures: Vec<&str> = self.about.companions.values().filter_map(|c| if let Companion::Earlier { says, .. } = c { Some(says.as_str()) } else { None }).collect();
        (!failures.is_empty()).then(|| Note::EarlierCompanion { says: format!("{} · {}", failures.join(" · "), tr("de versie van de vorige keer is gebruikt", "the copy of last time was used")) })
    }

    fn note(&self) -> Note {
        Note::Copy { from: self.about.from.clone(), at: self.about.at.clone(), size: self.about.size, fresh: self.fresh }
    }
}

fn path_of(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else { return url.to_owned() };
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    recognise::decoded(path.split(['?', '#']).next().unwrap_or(""))
}

pub(super) fn suffix(name: &str) -> Option<String> {
    let last = name.rsplit('/').next()?;
    let (_, ext) = last.rsplit_once('.')?;
    Some(ext.to_ascii_lowercase())
}

fn kind_of(path: &Path) -> String {
    let ext = suffix(&path.to_string_lossy()).unwrap_or_default();
    if !["xml", "gml", "json", "jsonl"].contains(&ext.as_str()) {
        return ext;
    }
    let mut head = [0u8; HEAD];
    let read = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..read]);
    if city::is_city_xml(&text) {
        return CITYGML.into();
    }
    if city::is_city_json(&text) {
        return CITYJSON.into();
    }
    if ext != "xml" {
        return ext;
    }
    let features = ["FeatureCollection", "SpatialDataSet", "featureMember", ":member>"].iter().any(|t| text.contains(t));
    if text.contains("http://www.opengis.net/gml") && features { "gml".into() } else { ext }
}

pub(super) fn file_name(url: &str) -> String {
    path_of(url).rsplit('/').find(|s| !s.is_empty()).unwrap_or("data").to_owned()
}

fn sniffed(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"PK\x03\x04") {
        return Some("zip");
    }
    if super::geotiff::is_tiff(head) {
        return Some("tif");
    }
    if head.starts_with(b"LASF") {
        const PACKED: u8 = 0x80;
        return Some(if head.get(104).is_some_and(|format| format & PACKED != 0) { "laz" } else { "las" });
    }
    if head.starts_with(b"SQLite format 3") {
        return Some("gpkg");
    }
    let text = String::from_utf8_lossy(&head[..head.len().min(HEAD)]);
    if city::is_city_xml(&text) {
        return Some(CITYGML);
    }
    if city::is_city_json(&text) {
        return Some(CITYJSON);
    }
    let text = text.to_ascii_lowercase();
    if text.contains("<kml") {
        return Some("kml");
    }
    if text.contains("<gpx") {
        return Some("gpx");
    }
    if text.contains("featurecollection") && text.trim_start().starts_with('<') {
        return Some("gml");
    }
    if text.trim_start().starts_with('{') && text.contains("\"type\"") && text.contains("feature") {
        return Some("geojson");
    }
    text.lines().next().filter(|header| files::csv_with_coordinates(header)).map(|_| "csv")
}

pub(super) fn grid_in_words(head: &[u8]) -> Option<&'static str> {
    let text = std::str::from_utf8(head).or_else(|e| std::str::from_utf8(&head[..e.valid_up_to()])).ok()?;
    if text.trim_start().get(..5).is_some_and(|word| word.eq_ignore_ascii_case("ncols")) {
        return Some("asc");
    }
    let whole = if head.len() < HEAD { text } else { &text[..=text.rfind('\n')?] };
    let mut lines = whole.lines().filter(|line| !line.trim().is_empty()).peekable();
    lines.peek()?;
    lines.all(|line| super::cog::point(line).is_some()).then_some("xyz")
}

fn vector_tiles(json: &Json) -> bool {
    let Some(tiles) = json["tiles"].as_array() else { return false };
    json["vector_layers"].is_array() || matches!(json["format"].as_str(), Some("pbf" | "mvt"))
        || tiles.iter().filter_map(Json::as_str).any(|url| matches!(suffix(&path_of(url)).as_deref(), Some("pbf" | "mvt")))
}

fn unreadable(head: &[u8], json: Option<&Json>) -> Option<&'static str> {
    let start = String::from_utf8_lossy(&head[..head.len().min(HEAD)]).to_ascii_lowercase();
    let dump = || {
        start.lines().any(|line| line.trim() == "-- postgresql database dump")
            || start.contains("create table") && (start.contains("addgeometrycolumn(") || start.contains(" geometry(") || start.contains("public.geometry("))
    };
    Some(match head {
        [b'A', b'C', b'1', b'0', b'0'..=b'9', b'0'..=b'9', ..] => "DWG",
        _ if start.starts_with("autocad binary dxf") || start.trim_start_matches('\u{feff}').lines().map(str::trim).skip_while(|line| line.is_empty()).take(2).eq(["0", "section"]) => "DXF",
        _ if start.trim_start().starts_with("iso-10303-21;") && start.contains("ifc") => "IFC",
        _ if head.starts_with(b"\x89PNG\r\n\x1a\n") => "PNG",
        [0xff, 0xd8, 0xff, ..] => "JPEG",
        _ if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") => "GIF",
        _ if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()) => "WebP",
        [b'f', b'g', b'b', _, b'f', b'g', b'b', _, ..] => "FlatGeobuf",
        _ if head.starts_with(b"PGDMP") || dump() => tr("een PostgreSQL/PostGIS-dump", "a PostgreSQL/PostGIS dump"),
        [b'R', b'a', b'r', b'!', ..] => tr("een RAR-archief", "a RAR archive"),
        [b'7', b'z', 0xbc, 0xaf, ..] => tr("een 7z-archief", "a 7z archive"),
        [b'%', b'P', b'D', b'F', ..] => tr("een PDF", "a PDF"),
        _ if start.trim_start().starts_with('{') && json.map_or_else(|| serde_json::from_slice(head).is_ok_and(|j| vector_tiles(&j)), vector_tiles) => tr("vectortegels (TileJSON)", "vector tiles (TileJSON)"),
        _ => return None,
    })
}

pub(in crate::sources) fn refusal(what: &str) -> String {
    if matches!(what, "DWG" | "DXF") {
        return tr_format!("Dit is een {what}-tekening. Open deze rechtstreeks in Open CAD Studio.", "This is a {what} drawing. Open it directly in Open CAD Studio.");
    }
    tr_format!("Gevonden: {what}. Dit formaat kunnen we niet lezen. Zoek bij dezelfde leverancier naar GeoPackage, GeoJSON of een shapefile in een zipbestand.", "Found {what}. We cannot read this format. Look for GeoPackage, GeoJSON or a zipped shapefile from the same supplier.")
}

pub(in crate::sources) fn unsupported(head: &[u8], json: Option<&Json>) -> Option<String> {
    if head.is_empty() {
        return Some(tr("Het bestand is leeg. Kies een bestand met gegevens.", "The file is empty. Choose a file containing data.").into());
    }
    unreadable(head, json).map(refusal)
}

pub(crate) fn short(text: &str) -> String {
    hex::encode(&ring::digest::digest(&ring::digest::SHA256, text.as_bytes()).as_ref()[..12])
}

pub(super) fn folder_for(url: &str) -> PathBuf {
    crate::gis::servers::config_dir().join("downloads").join(short(url))
}

pub(super) fn folder_of(server: &Server, url: &str) -> PathBuf {
    let file = server.caller().filed_under(url);
    crate::sources::draft_copy::folder().map_or_else(|| folder_for(&file), |folder| folder.join(short(&file)))
}

pub(super) fn is_said(name: &str) -> bool {
    suffix(name).is_some_and(|ending| SAID.contains(&ending.as_str()))
}

fn copied(folder: &Path) -> Option<About> {
    std::fs::read(folder.join(ABOUT)).ok().and_then(|b| serde_json::from_slice(&b).ok()).filter(|a: &About| folder.join(&a.file).exists())
}

pub(super) fn has_copy(folder: &Path) -> bool {
    copied(folder).is_some()
}

fn fault(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(in crate::sources) fn companion(shapefile: &str, ending: &str) -> Option<String> {
    let path = &shapefile[..shapefile.find(['?', '#']).unwrap_or(shapefile.len())];
    let (stem, written) = path.rsplit_once('.').filter(|(_, written)| written.eq_ignore_ascii_case("shp"))?;
    let ending = if written == "SHP" { ending.to_ascii_uppercase() } else { ending.to_owned() };
    Some(format!("{stem}.{ending}{}", &shapefile[path.len()..]))
}

fn since<'a>(etag: &'a Option<String>, modified: &'a Option<String>) -> Vec<(&'static str, &'a str)> {
    let etag = etag.as_deref().map(|etag| ("If-None-Match", etag));
    etag.into_iter().chain(modified.as_deref().map(|modified| ("If-Modified-Since", modified))).collect()
}

fn fetch_companion(server: &Server, address: &str, known: Option<(&Option<String>, &Option<String>)>, same_shapes: bool, arriving: &Path) -> Result<Companion, Fault> {
    let headers = known.map(|(etag, modified)| since(etag, modified)).unwrap_or_default();
    match server.download(address, &headers, arriving, None) {
        Ok(got) if got.unchanged => Ok(known.map_or(Companion::Absent, |(etag, modified)| Companion::Here { etag: etag.clone(), modified: modified.clone() })),
        Ok(got) => Ok(Companion::Here { etag: got.etag, modified: got.modified }),
        Err(fault @ (Fault::Cancelled | Fault::Large { .. })) => Err(fault),
        Err(Fault::Answered { status: 404 | 410, .. }) => Ok(Companion::Absent),
        Err(fault) => {
            let says = format!("{} · {}", file_name(address), fault.message().trim_end_matches('.'));
            Ok(match known.filter(|_| same_shapes) {
                Some((etag, modified)) => Companion::Earlier { etag: etag.clone(), modified: modified.clone(), says },
                None => Companion::Failed(says),
            })
        }
    }
}

fn beside(folder: &Path, ending: &str) -> PathBuf {
    folder.join(format!("data.{ending}"))
}

fn arriving(folder: &Path, ending: &str) -> PathBuf {
    folder.join(format!("arriving.{ending}"))
}

fn fetch_companions(server: &Server, addresses: [&str; 2], folder: &Path, known: &BTreeMap<String, Companion>, same_shapes: bool) -> Result<BTreeMap<String, Companion>, Fault> {
    let mut companions = BTreeMap::new();
    for ending in COMPANIONS {
        let Some(address) = addresses.into_iter().find_map(|shapefile| companion(shapefile, ending)) else { continue };
        let arriving = arriving(folder, ending);
        let _ = std::fs::remove_file(&arriving);
        let known = known.get(ending).and_then(Companion::kept).filter(|_| beside(folder, ending).exists());
        companions.insert(ending.to_owned(), fetch_companion(server, &address, known, same_shapes, &arriving)?);
    }
    Ok(companions)
}

fn keep(folder: &Path, about: &About) -> Result<(), String> {
    for ending in COMPANIONS {
        let (arriving, beside) = (arriving(folder, ending), beside(folder, ending));
        if about.companions.get(ending).and_then(Companion::kept).is_none() {
            let _ = std::fs::remove_file(beside);
        } else if arriving.exists() {
            std::fs::rename(arriving, beside).map_err(fault)?;
        }
    }
    std::fs::write(folder.join(ABOUT), serde_json::to_vec_pretty(about).map_err(fault)?).map_err(fault)
}

pub(super) fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn ending_named(from: &str, url: &str, packed: bool) -> Option<String> {
    let inner = |address: &str| {
        let path = path_of(address);
        suffix(path.strip_suffix(".gz").filter(|_| packed).unwrap_or(&path))
    };
    [inner(from), inner(url)].into_iter().flatten().find(|e| SUFFIXES.contains(&e.as_str()) || GRIDS.contains(&e.as_str()) || CLOUDS.contains(&e.as_str()) || e == "json")
}

pub(super) fn is_kmz(from: &str, url: &str) -> bool {
    ending_named(from, url, false).as_deref() == Some("kmz")
}

pub(super) fn copy(server: &Server, url: &str) -> Result<Copy, Fault> {
    let url = url.to_owned();
    let folder = folder_of(server, &url);
    std::fs::create_dir_all(&folder).map_err(fault)?;
    let known = copied(&folder);
    let is_the_same = || crate::sources::draft_copy::folder().is_some() || server.has_file(&url) || is_package(&url) && server.standing(&url).is_ok_and(|standing| copy_here(server, &url, &standing).is_some());
    if let Some(about) = known.clone().filter(|_| is_the_same()) {
        server.keep_file(&url);
        return Ok(Copy { folder, about, fresh: false });
    }
    let headers = known.as_ref().map(|about| since(&about.etag, &about.modified)).unwrap_or_default();
    let partial = folder.join("download.part");
    let mut patience = Patience::for_the_file(server.form);
    let got = loop {
        match (server.download(&url, &headers, &partial, is_package(&url).then_some(FETCHED_UNASKED)), &mut patience) {
            (Err(fault), Some(patience)) if is_not_there_yet(&fault) => {
                if !patience.waits(server, fault.come_back())? {
                    return Err(fault);
                }
            }
            (got, _) => break got?,
        }
    };
    let beside_it = |kind: &str, known: Option<&About>| match kind {
        "shp" => fetch_companions(server, [&url, &got.from], &folder, &known.map(|a| a.companions.clone()).unwrap_or_default(), got.unchanged),
        _ => Ok(BTreeMap::new()),
    };
    if let (true, Some(mut about)) = (got.unchanged, known.clone()) {
        let companions = beside_it(&suffix(&about.file).unwrap_or_default(), Some(&about))?;
        let fresh = companions.keys().any(|ending| arriving(&folder, ending).exists());
        if fresh {
            about.at = now();
        }
        if fresh || companions != about.companions {
            about.companions = companions;
            keep(&folder, &about)?;
        }
        server.keep_file(&url);
        return Ok(Copy { folder, about, fresh });
    }
    let mut head = [0u8; HEAD];
    let head_of = |head: &mut [u8]| std::fs::File::open(&partial).and_then(|mut f| f.read(head)).unwrap_or(0);
    let mut read = head_of(&mut head);
    let packed = head[..read].starts_with(&[0x1f, 0x8b]);
    if packed {
        let unpacking = folder.join("download.unpacking");
        let mut from = flate2::read::MultiGzDecoder::new(std::io::BufReader::new(std::fs::File::open(&partial).map_err(fault)?));
        std::io::copy(&mut from, &mut std::fs::File::create(&unpacking).map_err(fault)?).map_err(|e| format!("{} · gzip: {e}", file_name(&url)))?;
        std::fs::rename(&unpacking, &partial).map_err(fault)?;
        read = head_of(&mut head);
    }
    let named = ending_named(&got.from, &url, packed);
    let head = &head[..read];
    if let Some(why) = unsupported(head, None) {
        return Err(format!("{} · {why}", file_name(&url)).into());
    }
    let kind = match (sniffed(head), named) {
        (Some("zip"), Some(named)) if named == "kmz" => named,
        (Some(found), _) => found.to_owned(),
        (None, _) if crate::gis::web::is_page(&String::from_utf8_lossy(head)) => return Err(refusal(tr("een webpagina", "a web page")).into()),
        (None, Some(named)) => named,
        (None, None) if super::super::answers::Shape::of(&String::from_utf8_lossy(head)) == Some(super::super::answers::Shape::Csv) => "csv".into(),
        (None, None) => grid_in_words(head).map(str::to_owned).ok_or_else(|| format!("{} · {}", file_name(&url), tr("geen bestand dat we kunnen lezen", "not a file we can read")))?,
    };
    let companions = beside_it(&kind, known.as_ref())?;
    if let Some(old) = known {
        let _ = std::fs::remove_file(folder.join(&old.file));
    }
    let _ = std::fs::remove_dir_all(folder.join("unpacked"));
    let file = format!("data.{kind}");
    std::fs::rename(&partial, folder.join(&file)).map_err(fault)?;
    let from = if got.from == url { server.caller().to_be_kept(&url) } else { got.from.split(['?', '#']).next().unwrap_or_default().to_owned() };
    let about = About {
        url: server.caller().to_be_kept(&url),
        from,
        at: now(),
        size: got.size,
        file,
        etag: got.etag,
        modified: got.modified,
        content_type: got.content_type,
        companions,
    };
    keep(&folder, &about)?;
    server.keep_file(&url);
    Ok(Copy { folder, about, fresh: true })
}

fn unpacked(server: &Server, copy: &Copy) -> Result<PathBuf, Fault> {
    let to = copy.folder.join("unpacked");
    if to.exists() {
        return Ok(to);
    }
    let partial = copy.folder.join("unpacked.part");
    let _ = std::fs::remove_dir_all(&partial);
    std::fs::create_dir_all(&partial).map_err(fault)?;
    zipped::unpack(server, &copy.data(), &file_name(&copy.about.url), &partial).inspect_err(|_| { let _ = std::fs::remove_dir_all(&partial); })?;
    std::fs::rename(&partial, &to).map_err(fault)?;
    Ok(to)
}

fn walk(root: &Path, at: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(at) else { return };
    let mut entries: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            walk(root, &path, into);
        } else if let Ok(relative) = path.strip_prefix(root) {
            into.push(relative.to_path_buf());
        }
    }
}

struct Layer {
    name: String,
    path: PathBuf,
    table: Option<String>,
}

fn tables(path: &Path) -> Result<Vec<(String, String, i64)>, String> {
    let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("GeoPackage: {e}"))?;
    files::gpkg_tables(&db)
}

fn layers(server: &Server, copy: &Copy) -> Result<(Vec<Layer>, String), Fault> {
    let data = copy.data();
    let kind = suffix(&copy.about.file).unwrap_or_default();
    let mut found = Vec::new();
    let mut said = Vec::new();
    let add = |name: String, path: PathBuf, found: &mut Vec<Layer>| -> Result<(), String> {
        if suffix(&path.to_string_lossy()).as_deref() == Some("gpkg") {
            for (table, _, _) in tables(&path)? {
                let name = if name.is_empty() { table.clone() } else { format!("{name}/{table}") };
                found.push(Layer { name, path: path.clone(), table: Some(table) });
            }
        } else {
            found.push(Layer { name, path, table: None });
        }
        Ok(())
    };
    match kind.as_str() {
        "zip" => {
            let root = unpacked(server, copy)?;
            let mut members = Vec::new();
            walk(&root, &root, &mut members);
            for member in &members {
                let name = member.to_string_lossy().replace('\\', "/");
                let path = root.join(member);
                let ext = kind_of(&path);
                if READABLE.contains(&ext.as_str()) {
                    add(name, path, &mut found)?;
                } else if SAID.contains(&ext.as_str()) && std::fs::metadata(&path).is_ok_and(|m| m.len() < 256 * 1024) {
                    said.push(http::decode_text(std::fs::read(&path).unwrap_or_default()));
                }
            }
            if found.is_empty() {
                let mut head = [0; HEAD];
                let types = members.iter().take(32).filter_map(|member| {
                    let n = std::fs::File::open(root.join(member)).ok()?.read(&mut head).ok()?;
                    unreadable(&head[..n], None)
                }).collect::<std::collections::BTreeSet<_>>();
                if !types.is_empty() {
                    let what = types.into_iter().collect::<Vec<_>>().join(", ");
                    return Err(format!("{} · {}", file_name(&copy.about.url), refusal(&what)).into());
                }
            }
        }
        "gpkg" => add(String::new(), data, &mut found)?,
        _ => found.push(Layer { name: file_name(&copy.about.url), path: data, table: None }),
    }
    if found.is_empty() {
        return Err(format!("{} · {}", file_name(&copy.about.url), tr("bevat geen bestand met objecten dat we kunnen lezen", "holds no file of objects we can read")).into());
    }
    Ok((found, said.join("\n")))
}

fn in_package(name: &str) -> (&str, Option<&str>) {
    const PACKAGE: &str = ".gpkg/";
    let at = name.to_ascii_lowercase().rfind(PACKAGE);
    at.map_or((name, None), |at| (&name[..at + PACKAGE.len() - 1], Some(&name[at + PACKAGE.len()..])))
}

fn tables_called(name: &str, path: &Path, wanted: Option<&str>) -> Result<Vec<Layer>, String> {
    let tables: Vec<String> = tables(path)?.into_iter().map(|(table, _, _)| table).collect();
    let full: Vec<String> = tables.iter().map(|table| if name.is_empty() { table.clone() } else { format!("{name}/{table}") }).collect();
    let chosen = match wanted {
        None if tables.len() == 1 => vec![0],
        None => return Err(format!("{name} · {} {}", tr("noem de laag erbij; dit bestand bevat", "name the layer too; this file holds"), zipped::listed(&full.iter().map(String::as_str).collect::<Vec<_>>()))),
        Some(wanted) => zipped::choose(wanted, &tables.iter().map(String::as_str).collect::<Vec<_>>())?,
    };
    Ok(chosen.into_iter().map(|i| Layer { name: full[i].clone(), path: path.to_owned(), table: Some(tables[i].clone()) }).collect())
}

fn layers_called(server: &Server, url: &str) -> Result<(Copy, Vec<Layer>, String), Fault> {
    let wanted = server.layer.name.as_str();
    if wanted.is_empty() {
        let copy = copy(server, url)?;
        copy.readable()?;
        let (found, said) = layers(server, &copy)?;
        if found.len() > 1 {
            let names: Vec<&str> = found.iter().map(|l| l.name.as_str()).collect();
            return Err(format!("{} · {} {}", file_name(url), tr("noem de laag; dit bestand bevat", "name the layer; this file holds"), zipped::listed(&names)).into());
        }
        return Ok((copy, found, said));
    }
    let (file, table) = in_package(wanted);
    let readable = |name: &str| suffix(name).is_some_and(|ending| if table.is_some() { ending == "gpkg" } else { ending == "xml" || READABLE.contains(&ending.as_str()) });
    match zipped::taken(server, url, file, &readable)? {
        zipped::Source::Zip(taken) => {
            let mut found = Vec::new();
            for (name, path) in &taken.members {
                if suffix(name).as_deref() == Some("gpkg") {
                    found.extend(tables_called(name, path, table)?);
                } else {
                    found.push(Layer { name: name.clone(), path: path.clone(), table: None });
                }
            }
            Ok((Copy::of_taken(server.caller().to_be_kept(url), &taken), found, taken.said))
        }
        zipped::Source::Other(copy) => {
            copy.readable()?;
            let found = if suffix(&copy.about.file).as_deref() == Some("gpkg") {
                tables_called("", &copy.data(), Some(wanted))?
            } else {
                layers(server, &copy)?.0
            };
            Ok((copy, found, String::new()))
        }
    }
}

pub(super) fn pattern(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match (c.is_ascii_digit(), out.ends_with('#')) {
            (true, true) => {}
            (true, false) => out.push('#'),
            (false, _) => out.push(c),
        }
    }
    out
}

fn number(v: f64) -> Json {
    serde_json::Number::from_f64(v).map_or(Json::Null, Json::Number)
}

fn position(p: &[f64]) -> Json {
    Json::Array(p.iter().copied().map(number).collect())
}

fn shape_json(points: Vec<Json>, lines: Vec<Json>, polygons: Vec<Json>) -> Json {
    let count = points.len() + lines.len() + polygons.len();
    let one = |kind: &str, many: &str, mut items: Vec<Json>| {
        if items.len() == 1 { json!({"type": kind, "coordinates": items.remove(0)}) } else { json!({"type": many, "coordinates": items}) }
    };
    match (points.is_empty(), lines.is_empty(), polygons.is_empty()) {
        _ if count == 0 => Json::Null,
        (false, true, true) => one("Point", "MultiPoint", points),
        (true, false, true) => one("LineString", "MultiLineString", lines),
        (true, true, false) => one("Polygon", "MultiPolygon", polygons),
        _ => {
            let mut geometries: Vec<Json> = points.into_iter().map(|c| json!({"type": "Point", "coordinates": c})).collect();
            geometries.extend(lines.into_iter().map(|c| json!({"type": "LineString", "coordinates": c})));
            geometries.extend(polygons.into_iter().map(|c| json!({"type": "Polygon", "coordinates": c})));
            json!({"type": "GeometryCollection", "geometries": geometries})
        }
    }
}

fn feature_json(f: Feature) -> Json {
    let ring = |r: &[[f64; 2]]| Json::Array(r.iter().map(|p| position(p)).collect());
    let in_area: Vec<bool> = (0..f.lines.len()).map(|i| f.areas.iter().any(|a| a.contains(&i))).collect();
    let points = f.points.iter().map(|p| position(p)).collect();
    let lines = f.lines.iter().zip(&in_area).filter(|(_, a)| !**a).map(|((l, _), _)| ring(l)).collect();
    let polygons = f.areas.iter().map(|a| Json::Array(f.lines[a.clone()].iter().map(|(l, _)| ring(l)).collect())).collect();
    json!({"type": "Feature", "properties": Json::Object(f.props), "geometry": shape_json(points, lines, polygons)})
}

pub(in crate::sources) fn shape_in_words(text: &str) -> Option<Json> {
    let mut feature = Feature::default();
    files::wkt(text, &mut feature).then(|| feature_json(feature)["geometry"].take())
}

pub(crate) fn meets(e: Option<[f64; 4]>, b: [f64; 4]) -> bool {
    e.is_some_and(|e| e[0] <= b[2] && e[2] >= b[0] && e[1] <= b[3] && e[3] >= b[1])
}

pub(super) fn overlap(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    meets(Some(a), b).then(|| [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])
}

pub(super) fn around_both(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn extent(coordinates: &Json, into: &mut Option<[f64; 4]>) {
    let Some(items) = coordinates.as_array() else { return };
    if let Some((x, y)) = items.first().and_then(Json::as_f64).zip(items.get(1).and_then(Json::as_f64)) {
        let e = into.get_or_insert([x, y, x, y]);
        *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
        return;
    }
    items.iter().for_each(|item| extent(item, into));
}

fn nearest_to_the_first(sample: &[Json]) -> Vec<&Json> {
    let mut placed: Vec<([f64; 4], &Json)> = sample.iter().filter_map(|feature| Some((bounds(&feature["geometry"])?, &feature["geometry"]))).collect();
    let Some((first, _)) = placed.first().copied() else { return Vec::new() };
    let reach = |b: &[f64; 4]| [first[0] - b[0], first[1] - b[1], b[2] - first[2], b[3] - first[3]].into_iter().fold(0.0, f64::max);
    placed.sort_by(|(a, _), (b, _)| reach(a).total_cmp(&reach(b)));
    placed.into_iter().take(ENOUGH_FOR_A_SAMPLE).map(|(_, geometry)| geometry).collect()
}

struct Extent<'a> {
    code: &'a str,
    north_first: bool,
    plane: Option<[f64; 4]>,
    globe: Option<globe::Around>,
}

impl<'a> Extent<'a> {
    fn of(code: &'a str, north_first: bool) -> Extent<'a> {
        Extent { code, north_first, plane: None, globe: crs::is_geographic(code).then(globe::Around::default) }
    }

    fn take(&mut self, geometry: &Json) {
        match &mut self.globe {
            Some(globe) => each_point(geometry, &mut |[x, y]| globe.point(if self.north_first { [y, x] } else { [x, y] })),
            None => if let Some(b) = bounds(geometry) {
                self.plane = Some(self.plane.map_or(b, |a| around_both(a, b)));
            },
        }
    }

    fn lonlat(self) -> Option<[f64; 4]> {
        match self.globe {
            Some(globe) => in_degrees(globe.tightest()?, self.code, false),
            None => in_degrees(self.plane?, self.code, self.north_first),
        }
    }
}

fn each_point(geometry: &Json, each: &mut dyn FnMut([f64; 2])) {
    fn within(coordinates: &Json, each: &mut dyn FnMut([f64; 2])) {
        let Some(items) = coordinates.as_array() else { return };
        match items.first().and_then(Json::as_f64).zip(items.get(1).and_then(Json::as_f64)) {
            Some((x, y)) => each([x, y]),
            None => items.iter().for_each(|item| within(item, each)),
        }
    }
    within(&geometry["coordinates"], each);
    for part in geometry["geometries"].as_array().into_iter().flatten() {
        each_point(part, each);
    }
}

pub(crate) fn bounds(geometry: &Json) -> Option<[f64; 4]> {
    let mut e = None;
    extent(&geometry["coordinates"], &mut e);
    for g in geometry["geometries"].as_array().into_iter().flatten() {
        if let Some(b) = bounds(g) {
            let a = e.get_or_insert(b);
            *a = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
        }
    }
    e
}

enum Source {
    City { model: citygml::Wholes, unread_ids: Vec<String>, crs: Option<String>, north_first: bool },
    Package { path: PathBuf, table: String, geometry: String },
    Shapes { path: PathBuf, text: Text },
    Stream { path: PathBuf },
    Whole { features: Vec<Json>, lines: Vec<usize>, unread: u64 },
}

struct Opened {
    source: Source,
    crs: Option<String>,
    north_first: bool,
    city: Option<city::Measurements>,
    other_themes: usize,
    description_withheld: bool,
    descriptions_shortened: usize,
}

fn whole(path: &Path, size: u64) -> Result<String, String> {
    if size > READ_WHOLE {
        return Err(format!("{} · {} MB: {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), size / (1024 * 1024),
            tr("te groot om in één keer te lezen; vraag de leverancier om GeoPackage of GeoJSON", "too large to read at once; ask the supplier for GeoPackage or GeoJSON")));
    }
    Ok(http::decode_text(std::fs::read(path).map_err(fault)?))
}

fn heights_of(stated: &files::Reference) -> Option<String> {
    stated.height.clone().or_else(|| stated.code.clone().filter(|code| crs::is_above_the_ellipsoid(code)))
}

fn open_layer(server: &Server, layer: &Layer) -> Result<Opened, String> {
    let form_crs = server.form.crs.as_deref();
    let ext = kind_of(&layer.path);
    let size = std::fs::metadata(&layer.path).map(|m| m.len()).unwrap_or(0);
    let system = |statement: files::Statement| match form_crs {
        Some(code) => Ok(Some(code.to_owned())),
        None => statement.map_err(|said| files::unread_warning(&layer.name, &said)),
    };
    let plain = |source, crs: Option<String>| Ok(Opened { source, crs, north_first: false, city: None, other_themes: 0, description_withheld: false, descriptions_shortened: 0 });
    match (ext.as_str(), &layer.table) {
        ("gpkg", Some(table)) => {
            let db = rusqlite::Connection::open_with_flags(&layer.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("GeoPackage: {e}"))?;
            let (_, geometry, srs) = files::gpkg_tables(&db)?.into_iter().find(|t| &t.0 == table).ok_or_else(|| format!("GeoPackage: {table}"))?;
            plain(Source::Package { path: layer.path.clone(), table: table.clone(), geometry }, system(files::gpkg_crs(&db, srs))?)
        }
        ("shp", _) => {
            let crs = system(files::prj_beside(&layer.path))?;
            plain(Source::Shapes { path: layer.path.clone(), text: Text::of(&layer.path) }, crs)
        }
        ("geojson" | "json", _) => {
            #[derive(Deserialize)]
            struct Header {
                crs: Option<Json>,
            }
            let file = std::io::BufReader::new(std::fs::File::open(&layer.path).map_err(fault)?);
            let header: Header = serde_json::from_reader(file).map_err(|e| format!("GeoJSON: {e}"))?;
            let stated = match header.crs {
                Some(member) => files::geojson_system(&member),
                None if form_crs.is_some() => Ok(None),
                None => {
                    let mut range = files::GeoJsonRange::default();
                    let mut number = 0;
                    stream(&layer.path, &mut |feature| {
                        number += 1;
                        each_point(&feature["geometry"], &mut |point| range.point(number, point));
                        true
                    })?;
                    range.system(server.area.as_ref().map(|a| (a.crs.as_str(), a.bbox)))
                }
            };
            plain(Source::Stream { path: layer.path.clone() }, system(stated)?)
        }
        (CITYGML | CITYJSON, _) => {
            let text = whole(&layer.path, size)?;
            let mut unread_ids = Vec::new();
            let (mut read, stated) = if ext == CITYGML {
                let stated = citygml::crs_of(&text);
                let as_the_file_says = stated.as_ref().ok().filter(|_| server.form.axis_order == AxisOrder::Auto);
                (citygml::file(&text, as_the_file_says.and_then(citygml::latitude_first), &mut unread_ids)?, stated)
            } else {
                cityjson::file(&text, &mut unread_ids)?
            };
            let north_first = server.north_first(false);
            let datum = stated.as_ref().ok().and_then(heights_of);
            let crs = system(stated.map(|reference| reference.code))?;
            let count = read.objects.len();
            let kind = server.form.meaning(&server.layer.name).and_then(|meaning| meaning.kind.as_deref());
            if kind.map(crate::things::kinds::without_revision) == Some("building") {
                read.objects.retain(|object| object.theme == Some(citygml::Theme::Building));
            }
            let other_themes = count - read.objects.len();
            let city = Some(city::Measurements::from_file(&read, datum));
            let source = Source::City { model: read, unread_ids, crs: crs.clone(), north_first };
            Ok(Opened { source, crs, north_first, city, other_themes, description_withheld: false, descriptions_shortened: 0 })
        }
        ("gml", _) => {
            let text = whole(&layer.path, size)?;
            let stated = files::xml_system(&text, false);
            let north_first = stated.as_ref().is_ok_and(|reference| reference.north);
            let code = system(stated.map(|reference| reference.code))?;
            let metres = { let code = code.clone(); move || code.as_deref().map_or(Ok(true), crs::in_metres) };
            let page = gml::read_columns(&text, &metres, server.shape(), server.repeats())?;
            Ok(Opened { source: Source::Whole { features: page.features, lines: Vec::new(), unread: 0 }, crs: code, north_first, city: None, other_themes: 0, description_withheld: false, descriptions_shortened: 0 })
        }
        _ => {
            let mut data = match ext.as_str() {
                "kmz" => files::kmz(&layer.path)?,
                "kml" => files::kml(&whole(&layer.path, size)?)?,
                "gpx" => files::gpx(&whole(&layer.path, size)?)?,
                "csv" => files::csv_preferring(&whole(&layer.path, size)?, form_crs.is_some_and(|c| !crs::is_geographic(c)), server.form.csv_columns.as_ref())?,
                other => return Err(format!(".{other} · {}", tr("dit soort bestand lezen we niet", "we do not read this kind of file"))),
            };
            let mut description_withheld = false;
            let mut descriptions_shortened = 0;
            if matches!(ext.as_str(), "kml" | "kmz") {
                for feature in &mut data.features {
                    let told = placemark::expand_or_withhold(&mut feature.props);
                    description_withheld |= told == placemark::Told::Nothing;
                    descriptions_shortened += usize::from(told != placemark::Told::AsGiven);
                }
            }
            let crs = data.crs.clone().or(data.source_crs.clone());
            let unread = data.skipped.saturating_sub(data.without_place.len()) as u64;
            let without_place = data.without_place.into_iter().map(|row| json!({"type": "Feature", "properties": row, "geometry": null}));
            let features = data.features.into_iter().map(feature_json).chain(without_place).collect();
            Ok(Opened { description_withheld, descriptions_shortened, ..plain(Source::Whole { features, lines: data.lines, unread }, crs)? })
        }
    }
}

fn scan(path: &Path, each: &mut dyn FnMut(Json) -> bool) -> Result<bool, String> {
    let mut reader = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(path).map_err(fault)?);
    let (mut depth, mut in_string, mut escape, mut in_features, mut found) = (0usize, false, false, false, false);
    let (mut text, mut last, mut key): (Vec<u8>, Option<String>, Option<String>) = (Vec::new(), None, None);
    let mut capture: Option<Vec<u8>> = None;
    let mut buffer = vec![0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buffer).map_err(fault)?;
        if n == 0 {
            break;
        }
        for &b in &buffer[..n] {
            if let Some(bytes) = capture.as_mut() {
                bytes.push(b);
            }
            if in_string {
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == b'"' {
                    in_string = false;
                    if depth == 1 {
                        last = Some(String::from_utf8_lossy(&text).into_owned());
                    }
                } else if depth == 1 {
                    text.push(b);
                }
                continue;
            }
            match b {
                b'"' => {
                    in_string = true;
                    text.clear();
                }
                b':' if depth == 1 => key = last.take(),
                b',' if depth == 1 => key = None,
                b'{' | b'[' => {
                    if depth == 1 && b == b'[' && key.as_deref() == Some("features") {
                        in_features = true;
                        found = true;
                    } else if depth == 2 && in_features && b == b'{' {
                        capture = Some(vec![b]);
                    }
                    depth += 1;
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 1 && in_features && b == b']' {
                        in_features = false;
                    }
                    if let Some(bytes) = capture.take_if(|_| depth == 2) {
                        let value: Json = serde_json::from_slice(&bytes).map_err(|e| format!("GeoJSON: {e}"))?;
                        if !each(value) {
                            return Ok(true);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if depth != 0 || in_string {
        return Err(tr("GeoJSON: het bestand houdt halverwege op", "GeoJSON: the file stops halfway").into());
    }
    Ok(found)
}

fn stream(path: &Path, each: &mut dyn FnMut(Json) -> bool) -> Result<(), String> {
    if !scan(path, each)? {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let value: Json = serde_json::from_str(&whole(path, size)?).map_err(|e| format!("GeoJSON: {e}"))?;
        if value["type"] == "Feature" {
            each(value);
        }
    }
    Ok(())
}

fn sql_value(v: rusqlite::types::ValueRef) -> Option<Json> {
    use rusqlite::types::ValueRef;
    Some(match v {
        ValueRef::Null => Json::Null,
        ValueRef::Integer(x) => Json::from(x),
        ValueRef::Real(x) => number(x),
        ValueRef::Text(t) => Json::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(_) => return None,
    })
}

pub(super) fn package_shape(blob: &[u8]) -> Result<Json, String> {
    let shapes = files::gpkg_shapes(blob)?;
    let place = |([x, y], z): &files::Measured| Json::Array([*x, *y].into_iter().chain(*z).map(number).collect());
    let line = |l: &Vec<files::Measured>| Json::Array(l.iter().map(place).collect());
    Ok(shape_json(
        shapes.points.iter().map(place).collect(),
        shapes.lines.iter().map(line).collect(),
        shapes.polygons.iter().map(|rings| Json::Array(rings.iter().map(line).collect())).collect(),
    ))
}

pub(super) fn index_of(db: &rusqlite::Connection, table: &str, geometry: &str) -> rusqlite::Result<Option<String>> {
    let index = format!("rtree_{table}_{geometry}");
    let known: i64 = db.query_row("SELECT count(*) FROM sqlite_master WHERE name = ?1", [&index], |r| r.get(0))?;
    Ok((known > 0).then_some(index))
}

pub(super) fn package_feature(names: &[String], geometry: &str, row: &rusqlite::Row) -> rusqlite::Result<Json> {
    let mut properties = Map::new();
    let mut shape = Json::Null;
    for (i, name) in names.iter().enumerate() {
        let value = row.get_ref(i)?;
        if name.eq_ignore_ascii_case(geometry) {
            if let rusqlite::types::ValueRef::Blob(blob) = value {
                shape = package_shape(blob).unwrap_or_else(|e| {
                    properties.insert(gml::UNREAD.into(), Json::String(e));
                    Json::Null
                });
            }
        } else if let Some(value) = sql_value(value) {
            properties.insert(name.clone(), value);
        }
    }
    Ok(json!({"type": "Feature", "properties": properties, "geometry": shape}))
}

fn package(path: &Path, table: &str, geometry: &str, area: Option<[f64; 4]>, each: &mut dyn FnMut(Json) -> bool) -> Result<(), String> {
    let err = |e: rusqlite::Error| format!("GeoPackage: {e}");
    let db = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
    let index = index_of(&db, table, geometry).map_err(err)?;
    let mut sql = format!("SELECT * FROM {}", files::sql_name(table));
    if let (Some(_), Some(index)) = (area, &index) {
        let index = files::sql_name(index);
        sql.push_str(&format!(" WHERE rowid IN (SELECT id FROM {index} WHERE maxx >= ?1 AND minx <= ?3 AND maxy >= ?2 AND miny <= ?4) OR rowid NOT IN (SELECT id FROM {index})"));
    }
    let mut statement = db.prepare(&sql).map_err(err)?;
    let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let mut rows = match area.filter(|_| index.is_some()) {
        Some(b) => statement.query(b),
        None => statement.query([]),
    }.map_err(err)?;
    while let Some(row) = rows.next().map_err(err)? {
        if !each(package_feature(&names, geometry, row).map_err(err)?) {
            break;
        }
    }
    Ok(())
}

fn clockwise(ring: &[Json]) -> bool {
    let xy = |p: &Json| (p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0));
    ring.windows(2).map(|w| {
        let ((x0, y0), (x1, y1)) = (xy(&w[0]), xy(&w[1]));
        (x1 - x0) * (y1 + y0)
    }).sum::<f64>() > 0.0
}

fn shapes(path: &Path, text: &Text, each: &mut dyn FnMut(Json) -> bool) -> Result<(), String> {
    use shapefile::Shape;
    let mut reader = shapefile_text::open(path).map_err(|e| format!("Shapefile: {e}"))?;
    for item in reader.iter_shapes_and_records() {
        let (shape, record) = item.map_err(|e| format!("Shapefile: {e}"))?;
        let properties = text.properties(record);
        let xy = |x: f64, y: f64| position(&[x, y]);
        let xyz = |x: f64, y: f64, z: f64| position(&[x, y, z]);
        let polygons = |rings: Vec<Vec<Json>>| {
            let mut out: Vec<Vec<Json>> = Vec::new();
            for ring in rings {
                match out.last_mut() {
                    Some(polygon) if !clockwise(&ring) => polygon.push(Json::Array(ring)),
                    _ => out.push(vec![Json::Array(ring)]),
                }
            }
            out.into_iter().map(Json::Array).collect()
        };
        let geometry = match shape {
            Shape::NullShape | Shape::Multipatch(_) => Json::Null,
            Shape::Point(p) => shape_json(vec![xy(p.x, p.y)], vec![], vec![]),
            Shape::PointM(p) => shape_json(vec![xy(p.x, p.y)], vec![], vec![]),
            Shape::PointZ(p) => shape_json(vec![xyz(p.x, p.y, p.z)], vec![], vec![]),
            Shape::Multipoint(m) => shape_json(m.points().iter().map(|p| xy(p.x, p.y)).collect(), vec![], vec![]),
            Shape::MultipointM(m) => shape_json(m.points().iter().map(|p| xy(p.x, p.y)).collect(), vec![], vec![]),
            Shape::MultipointZ(m) => shape_json(m.points().iter().map(|p| xyz(p.x, p.y, p.z)).collect(), vec![], vec![]),
            Shape::Polyline(l) => shape_json(vec![], l.parts().iter().map(|part| Json::Array(part.iter().map(|p| xy(p.x, p.y)).collect())).collect(), vec![]),
            Shape::PolylineM(l) => shape_json(vec![], l.parts().iter().map(|part| Json::Array(part.iter().map(|p| xy(p.x, p.y)).collect())).collect(), vec![]),
            Shape::PolylineZ(l) => shape_json(vec![], l.parts().iter().map(|part| Json::Array(part.iter().map(|p| xyz(p.x, p.y, p.z)).collect())).collect(), vec![]),
            Shape::Polygon(g) => shape_json(vec![], vec![], polygons(g.rings().iter().map(|r| r.points().iter().map(|p| xy(p.x, p.y)).collect()).collect())),
            Shape::PolygonM(g) => shape_json(vec![], vec![], polygons(g.rings().iter().map(|r| r.points().iter().map(|p| xy(p.x, p.y)).collect()).collect())),
            Shape::PolygonZ(g) => shape_json(vec![], vec![], polygons(g.rings().iter().map(|r| r.points().iter().map(|p| xyz(p.x, p.y, p.z)).collect()).collect())),
        };
        if !each(json!({"type": "Feature", "properties": properties, "geometry": geometry})) {
            break;
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Nowhere {
    rows: u64,
    nameless: u64,
    identifiers: BTreeSet<String>,
    first: Vec<String>,
}

fn named_row(server: &Server, feature: &Json) -> (Option<String>, Json) {
    let mut row = server.flat(feature["properties"].as_object().cloned().unwrap_or_default());
    if let Some(id) = fetch::own_id(feature) {
        row.insert(OWN_ID.into(), Json::String(id));
    }
    let row = json!({"properties": row});
    (meaning::identifier_of(server.form, &server.layer.name, &row), row)
}

fn shown_number(number: &str) -> String {
    people::without_address(number.replace('\u{1f}', "/"))
}

fn called_by_a_column(row: &Json) -> Option<String> {
    const NAMING: &[&str] = &["id", "nummer", "number", "numero", "nr", "no", "code", "naam", "name", "nom"];
    let names_the_row = |field: &str| tokens(field).iter().any(|word| NAMING.iter().any(|naming| word == naming || naming.len() > 3 && word.ends_with(naming)));
    row["properties"].as_object()?.iter()
        .filter(|(field, _)| names_the_row(field) && !columns::private(&Field { name: field.to_string(), ..Field::default() }, std::slice::from_ref(row)))
        .find_map(|(field, value)| Some(format!("{field} {}", meaning::text(value).filter(|value| is_a_code(value))?)))
}

fn is_a_code(value: &str) -> bool {
    const MOST_DIGITS: usize = 8;
    let digits = value.chars().filter(char::is_ascii_digit).count();
    let words = value.split_whitespace().collect::<Vec<_>>();
    let in_letters = words.windows(2).any(|pair| pair[0].ends_with(char::is_alphabetic) && pair[1].starts_with(char::is_alphabetic));
    (1..=MOST_DIGITS).contains(&digits) && value.chars().count() <= 24 && !in_letters
}

pub(super) struct Named {
    identifier: Option<String>,
    called: Option<String>,
}

impl Named {
    fn of(server: &Server, feature: &Json, line: Option<usize>) -> Named {
        let (identifier, row) = named_row(server, feature);
        let called = meaning::shown_name(server.form, &server.layer.name, &row).or_else(|| called_by_a_column(&row)).map(people::quoted).or_else(|| Some(meaning::named_or_row(None, line? - 1)));
        Named { identifier, called }
    }
}

impl Nowhere {
    pub fn see(&mut self, server: &Server, feature: &Json, line: Option<usize>) {
        let Named { identifier, called } = Named::of(server, feature, line);
        self.rows += 1;
        if self.first.len() < meaning::LISTED_AT_MOST {
            self.first.extend(called);
        }
        match identifier {
            Some(identifier) => {
                self.identifiers.insert(identifier);
            }
            None => self.nameless += 1,
        }
    }

    pub fn unread(&mut self, rows: u64) {
        self.rows += rows;
        self.nameless += rows;
    }

    pub fn note(&self) -> Option<Note> {
        (self.rows > 0).then(|| Note::WithoutPosition { rows: self.rows, called: self.first.clone(), identifiers: self.identifiers.clone(), nameless: self.nameless })
    }
}

enum Unused {
    Nowhere,
    Outside,
}

#[derive(Clone)]
enum Row<'a> {
    Feature(Cow<'a, Json>),
    City(&'a citygml::Whole, city::Axes<'a>),
}

impl Row<'_> {
    fn geometry(&self) -> Cow<'_, Json> {
        match self {
            Self::Feature(feature) => Cow::Borrowed(&feature["geometry"]),
            Self::City(object, axes) => Cow::Owned(city::footprint(object, *axes)),
        }
    }

    fn properties(self, server: &Server) -> Map<String, Json> {
        let mut feature = self.feature();
        server.flat(feature["properties"].as_object_mut().map(std::mem::take).unwrap_or_default())
    }

    fn feature(self) -> Json {
        match self {
            Self::Feature(feature) => feature.into_owned(),
            Self::City(object, axes) => {
                let one = citygml::Wholes { objects: vec![object.clone()], ..Default::default() };
                city::features(one, axes).remove(0)
            }
        }
    }
}

fn read(source: &Source, area: Option<[f64; 4]>, cancelled: &dyn Fn() -> bool, unused: &mut dyn FnMut(Unused, &Row, Option<usize>), each: &mut dyn FnMut(Row) -> bool) -> Result<u64, Fault> {
    let stopped = Cell::new(false);
    let mut seen = 0;
    let mut visit = |row: Row| {
        if stopped.get() || cancelled() {
            stopped.set(true);
            return false;
        }
        seen += 1;
        let line = match source {
            Source::Package { .. } => None,
            Source::Whole { lines, .. } => lines.get(seen - 1).copied().or(Some(seen)),
            _ => Some(seen),
        };
        if let Some(area) = area {
            let extent = bounds(&row.geometry());
            if extent.is_none() {
                unused(Unused::Nowhere, &row, line);
                return true;
            }
            if !meets(extent, area) {
                unused(Unused::Outside, &row, line);
                return true;
            }
        }
        each(row)
    };
    let mut streamed = |feature| visit(Row::Feature(Cow::Owned(feature)));
    let read = match source {
        Source::Package { path, table, geometry } => package(path, table, geometry, area, &mut streamed).map(|()| 0),
        Source::Shapes { path, text } => shapes(path, text, &mut streamed).map(|()| 0),
        Source::Stream { path } => stream(path, &mut streamed).map(|()| 0),
        Source::Whole { features, unread, .. } => {
            features.iter().all(|feature| visit(Row::Feature(Cow::Borrowed(feature))));
            Ok(*unread)
        }
        Source::City { model, crs, north_first, .. } => {
            let axes = city::Axes { crs: crs.as_deref(), north_first: *north_first };
            model.objects.iter().all(|object| visit(Row::City(object, axes)));
            Ok(model.unread as u64)
        }
    };
    if stopped.get() {
        return Err(Fault::Cancelled);
    }
    Ok(read?)
}

fn fields(sample: &[Json]) -> Vec<Field> {
    let mut fields: Vec<Field> = Vec::new();
    for feature in sample {
        for (name, value) in flat(feature["properties"].as_object().cloned().unwrap_or_default(), &BTreeSet::new()) {
            let at = match fields.iter().position(|f| f.name == name) {
                Some(at) => at,
                None => {
                    fields.push(Field { name: name.clone(), number: true, ..Field::default() });
                    fields.len() - 1
                }
            };
            if !value.is_null() && !value.is_number() {
                fields[at].number = false;
            }
        }
    }
    fields
}

struct Opening<'a> {
    copy: Copy,
    layer: Layer,
    opened: Opened,
    said: String,
    form_crs: Option<&'a str>,
}

fn openings<'a>(server: &'a Server, url: &str) -> Result<Vec<Opening<'a>>, Fault> {
    let (copy, layers, said) = layers_called(server, url)?;
    let form_crs = server.form.crs.as_deref();
    layers.into_iter().map(|layer| {
        let opened = open_layer(server, &layer)?;
        Ok(Opening { copy: copy.clone(), layer, opened, said: said.clone(), form_crs })
    }).collect()
}

pub(in crate::sources) fn reader_of(name: &str) -> Option<&'static str> {
    let ending = suffix(name.strip_suffix(".gz").unwrap_or(name))?;
    let is_one_of = |known: &[&str]| known.contains(&ending.as_str());
    match () {
        () if is_one_of(CLOUDS) => Some(super::POINTS),
        () if is_one_of(GRIDS) => Some("cog"),
        () if is_one_of(SUFFIXES) => Some("file"),
        () => None,
    }
}

pub(in crate::sources) fn reader_of_the_zip(server: &Server, url: &str) -> Result<Option<&'static str>, Fault> {
    let is_zip = suffix(&path_of(url)).as_deref() == Some("zip");
    let names = if is_zip { zipped::names_fetching_a_small_one(server, url, FETCHED_UNASKED)? } else { None };
    let readers: Vec<&str> = names.iter().flatten().filter_map(|name| reader_of(name)).collect();
    Ok(["points", "cog", "file"].into_iter().find(|reader| readers.contains(reader)))
}

pub(super) fn is_cloud(name: &str) -> bool {
    suffix(name).is_some_and(|ending| CLOUDS.contains(&ending.as_str()))
}

pub(super) struct CloudFiles {
    pub paths: Vec<PathBuf>,
    unpacked: Option<PathBuf>,
}

impl Drop for CloudFiles {
    fn drop(&mut self) {
        if let Some(folder) = &self.unpacked {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

pub(super) fn clouds(server: &Server, url: &str, here: Option<&Copy>) -> Result<CloudFiles, Fault> {
    let copy = here.map_or_else(|| copy(server, url), |here| Ok(here.clone()))?;
    if !copy.is_zip() {
        return Ok(CloudFiles { paths: vec![copy.data()], unpacked: None });
    }
    let root = unpacked(server, &copy)?;
    let mut members = Vec::new();
    walk(&root, &root, &mut members);
    let names: Vec<String> = members.iter().map(|m| m.to_string_lossy().replace('\\', "/")).collect();
    let paths: Vec<PathBuf> = names.iter().zip(&members).filter(|(name, _)| is_cloud(name)).map(|(_, member)| root.join(member)).collect();
    if paths.is_empty() {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        return Err(format!("{} · {}: {}", file_name(url), tr("bevat geen puntenwolk (.laz of .las); erin zit", "holds no point cloud (.laz or .las); in it is"), zipped::listed(&names)).into());
    }
    Ok(CloudFiles { paths, unpacked: Some(root) })
}

fn is_package(url: &str) -> bool {
    suffix(&path_of(url)).as_deref() == Some("gpkg")
}

pub(super) fn copy_here(server: &Server, url: &str, standing: &Standing) -> Option<Copy> {
    let folder = folder_of(server, url);
    let about = copied(&folder)?;
    let as_kept = Standing { size: Some(about.size), etag: about.etag.clone(), modified: about.modified.clone(), ..Standing::default() };
    standing.is_proven_same_as(&as_kept).then(|| Copy { folder, about, fresh: false })
}

fn in_pieces<'a, T>(server: &'a Server<'a>, url: &str, others: u64, read: impl Fn(Package<'a>) -> Result<T, Stop>) -> Result<Option<T>, Fault> {
    if !is_package(url) || server.has_file(url) {
        return Ok(None);
    }
    let standing = match server.standing(url) {
        Err(Fault::Answered { status: 400 | 405 | 406 | 411 | 416 | 501, .. }) => Standing::default(),
        standing => standing?,
    };
    let room = FETCHED_UNASKED.saturating_sub(others);
    let fits = standing.size.map_or(room > 0, |size| size <= room);
    if fits && standing.size.is_none_or(|size| size <= SMALL) || copy_here(server, url, &standing).is_some() {
        return Ok(None);
    }
    let size = standing.size.unwrap_or(0);
    match Package::read(server, url, standing, fits, read) {
        Ok(read) => Ok(Some(read)),
        Err(Stop::Unfit(_)) if fits => Ok(None),
        Err(Stop::Unfit(why)) => Err(Fault::Failed(format!("{why} · {}{}: {}", megabytes(size),
            if others == 0 { String::new() } else { format!(" {} {}", tr("naast andere bestanden van samen", "besides other files of together"), megabytes(others)) },
            tr("zoveel wordt niet ongevraagd binnengehaald. Download het bestand zelf en open het als eigen bestand.", "that much is not downloaded unasked. Download the file yourself and open it as a file of your own.")))),
        Err(Stop::Fault(fault)) => Err(fault),
    }
}

pub(super) struct GridFile {
    pub name: String,
    pub path: PathBuf,
    pub ending: String,
}

fn grid_ending(name: &str) -> Option<String> {
    suffix(name.strip_suffix(".gz").unwrap_or(name)).filter(|e| GRIDS.contains(&e.as_str()))
}

pub(super) fn names_a_grid(url: &str) -> bool {
    grid_ending(&path_of(url)).is_some()
}

fn is_grid(name: &str) -> bool {
    suffix(name).is_some_and(|ending| GRIDS.contains(&ending.as_str()))
}

fn grid_alone(copy: &Copy, url: &str) -> GridFile {
    let named = [&copy.about.file, &path_of(url), &path_of(&copy.about.from)].into_iter().find_map(|name| grid_ending(name));
    let ending = named.unwrap_or_else(|| suffix(&copy.about.file).unwrap_or_default());
    GridFile { name: file_name(url), path: copy.data(), ending }
}

pub(super) fn grids(server: &Server, url: &str) -> Result<Vec<GridFile>, Fault> {
    let grid = |name: String, path: PathBuf| GridFile { ending: suffix(&name).unwrap_or_default(), name, path };
    if is_grid(&server.layer.name) {
        return Ok(match zipped::taken(server, url, &server.layer.name, &is_grid)? {
            zipped::Source::Zip(taken) => taken.members.into_iter().map(|(name, path)| grid(name, path)).collect(),
            zipped::Source::Other(copy) => vec![grid_alone(&copy, url)],
        });
    }
    let copy = copy(server, url)?;
    if !copy.is_zip() {
        return Ok(vec![grid_alone(&copy, url)]);
    }
    let root = unpacked(server, &copy)?;
    let mut members = Vec::new();
    walk(&root, &root, &mut members);
    let names: Vec<String> = members.iter().map(|m| m.to_string_lossy().replace('\\', "/")).collect();
    let found: Vec<GridFile> = names.iter().zip(&members).filter(|(name, _)| is_grid(name)).map(|(name, member)| grid(name.clone(), root.join(member))).collect();
    if found.is_empty() {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        return Err(format!("{} · {} {}; {} {}", file_name(url), tr("bevat geen hoogteraster; lezen kunnen we", "holds no height grid; we can read"), GRIDS.join(", "), tr("erin zit", "in it is"), zipped::listed(&names)).into());
    }
    Ok(found)
}

pub(super) fn names_no_crs(what: &str, server: &Server) -> String {
    if server.form.personal {
        let names = server.area.as_ref().map(crate::sources::forms::local_systems).unwrap_or_default()
            .iter().map(|code| crate::sources::forms::crs_name(code)).collect::<Vec<_>>().join(", ");
        let ask = tr("Het bestand noemt geen stelsel. Welk coördinatenstelsel gebruikt de leverancier?",
            "The file gives no coordinate system. Which system does the supplier use?");
        let help = tr("Geef bij het opstellen van het formulier de naam of de EPSG-code met CRS=.",
            "When drafting the form, give the name or EPSG code with CRS=.");
        return format!("{what} · {ask} {names} {help}");
    }
    format!("{what} · {}", tr("het bestand zegt niet in welk coördinatenstelsel het staat; zet crs in het formulier met de woorden van de leverancier",
        "the file does not say which coordinate system it is in; set crs in the form with the supplier's words"))
}

impl Opening<'_> {
    fn crs(&self, server: &Server) -> Result<String, Fault> {
        let Some(code) = self.form_crs.map(str::to_owned).or_else(|| self.opened.crs.clone()) else {
            let says = names_no_crs(self.copy.failed("prj").unwrap_or(&self.layer.name), server);
            return Err(Fault::NoSystem { says, places: self.first_places(server)? });
        };
        crs::ensure(&code)?;
        Ok(code)
    }

    fn first_places(&self, server: &Server) -> Result<Vec<[f64; 2]>, Fault> {
        const ENOUGH: usize = 100;
        let mut places = Vec::new();
        read(&self.opened.source, None, &|| server.cancelled(), &mut |_, _, _| {}, &mut |row| {
            places.extend(bounds(&row.geometry()).map(|[x, y, _, _]| [x, y]));
            places.len() < ENOUGH
        })?;
        Ok(places)
    }
}

#[derive(Default)]
struct CountedCityRow {
    extent: OnceCell<Option<[f64; 4]>>,
    properties: OnceCell<Map<String, Json>>,
}

struct Download<'a> {
    server: &'a Server<'a>,
    opening: Opening<'a>,
    crs: String,
    nowhere: Nowhere,
    outside: Option<OutsideRows>,
    counted: OnceCell<Vec<CountedCityRow>>,
}

impl Technique for Reader {
    fn formats(&self) -> &'static [&'static str] {
        SUFFIXES
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let plain = address.split('#').next().unwrap_or(address).to_owned();
        let path = path_of(address);
        if suffix(path.strip_suffix(".gz").unwrap_or(&path)).is_some_and(|e| SUFFIXES.contains(&e.as_str())) {
            return Some((plain, None));
        }
        let answer = answer?;
        let typed = matches!(answer.json["type"].as_str(), Some("FeatureCollection" | "Feature")) && answer.json["links"].is_null();
        (typed || sniffed(answer.text.as_bytes()).is_some()).then_some((plain, None))
    }

    fn offer(&self, server: &Server, here: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let is_one_of_many = !server.form.find.is_empty() && Finder::stated(server.form, "").depends_on_the_area();
        let alone = !server.form.find.is_empty() && !is_one_of_many;
        let first = match listed_here(server, here.filter(|_| server.form.is_a_grid_of_files()))? {
            Some(listed) => Some(first_of(listed)?),
            None if alone || is_one_of_many && server.area.is_some() => found_here(server)?.and_then(|found| found.into_iter().next()),
            None => None,
        };
        let url = first.as_ref().unwrap_or(&server.form.url);
        let size = server.caller().content_length(url).ok();
        let cached = std::fs::read(folder_of(server, url).join(ABOUT)).is_ok();
        if size.is_some_and(|s| s > FETCHED_UNASKED) && !cached && !is_package(url) {
            if let Some(names) = zipped::names(server, url)? {
                let title = |name: &String| if suffix(name).as_deref() == Some("gpkg") { format!("{name}/…") } else { name.clone() };
                return Ok(names.iter().filter(|name| suffix(name).is_some_and(|ending| READABLE.contains(&ending.as_str()))).map(|name| Offered { name: name.clone(), title: title(name), size, ..Offered::default() }).collect());
            }
            let mb = size.unwrap_or(0) / (1024 * 1024);
            return Ok(vec![Offered {
                name: file_name(url),
                title: file_name(url),
                size,
                said: format!("{mb} MB. {}", tr("Pas bij GIS_FORM_DRAFT wordt het binnengehaald; dan blijkt welke lagen erin zitten.", "It is downloaded only by GIS_FORM_DRAFT; that shows which layers it holds.")),
                ..Offered::default()
            }]);
        }
        offered(server, url, |name| if is_one_of_many { pattern(name) } else { name.to_owned() })
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let asked = Some(server.layer.name.clone()).filter(|name| !name.is_empty());
        if let Some(first) = listed_here(server, server.area.as_ref())?.map(first_of).transpose()? {
            return Ok(Offered { count: None, extent: None, ..described(server, &first)? });
        }
        let Some(first) = found_here(server)? else {
            let described = described(server, &server.form.url)?;
            return Ok(Offered { name: asked.unwrap_or_else(|| described.name.clone()), ..described });
        };
        let first = first.first().ok_or_else(|| tr("De index noemt hier geen bestand.", "The index names no file here."))?;
        let described = described(server, first)?;
        Ok(Offered { name: asked.unwrap_or_else(|| pattern(&described.name)), title: pattern(&described.title), count: None, extent: None, ..described })
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        server.objects_only()?;
        let area = server.area.clone().or_else(|| sample_of(server));
        let is_a_grid = server.form.is_a_grid_of_files();
        if is_a_grid || server.form.names_come_from_a_list() {
            let has_a_list = !is_a_grid || server.form.tiles.as_ref().is_some_and(|tiles| tiles.index.is_some());
            let read = || match is_a_grid {
                true => Several::of_a_grid(server, in_the_grid(server, area.as_ref())?),
                false => listed_here(server, area.as_ref())?.ok_or_else(names_no_file).and_then(|listed| Several::of_a_list(server, listed)),
            };
            let first = read();
            let list_is_old = match &first {
                Ok(several) => several.left_out.iter().any(|short| matches!(short, Short::Without { error, .. } if is_gone(error))),
                Err(error) => is_gone(error),
            };
            if has_a_list && list_is_old {
                listing::forget(server);
                return Ok(Box::new(read()?));
            }
            return Ok(Box::new(first?));
        }
        let mut several = several(server, &files_here(server)?)?;
        several.whole = !Finder::stated(server.form, "").depends_on_the_area() && several.parts.iter().all(|part| matches!(part, Delivered::Whole(_)));
        Ok(Box::new(several))
    }

    fn count(&self, server: &Server) -> Option<Result<Counted, Fault>> {
        let counted = || {
            let several = match listed_here(server, server.area.as_ref())? {
                Some(listed) if listed.urls.iter().any(|url| is_package(url)) => Several::of_a_list(server, listed)?,
                Some(_) => return Ok(None),
                None => {
                    let files = files_here(server)?;
                    if !files.iter().any(|url| is_package(url)) {
                        return Ok(None);
                    }
                    several(server, &files)?
                }
            };
            if several.parts.iter().all(|part| matches!(part, Delivered::Whole(_))) {
                return Ok(None);
            }
            let mut all = Counted { objects: Some(0), bytes: Some(0), coming: Some(0), ..Counted::default() };
            for area in server.boxes(&several.crs)? {
                for part in &several.parts {
                    all = all.with(match part {
                        Delivered::Whole(copied) => Counted { objects: copied.count_where(area, &[]), bytes: Some(0), coming: Some(0), ..Counted::default() },
                        Delivered::InPieces(layer) => layer.counted(area)?,
                    });
                }
            }
            Ok(Some(all))
        };
        counted().transpose()
    }
}

fn is_gone(error: &Fault) -> bool {
    matches!(error, Fault::Answered { status: 404 | 410, .. })
}

fn names_no_file() -> Fault {
    tr("De index noemt geen bestand dat dit gebied raakt.", "The index names no file that touches this area.").into()
}

fn not_too_many(files: Vec<String>) -> Result<Vec<String>, Fault> {
    if files.len() > MOST_FILES {
        return Err(format!("{} {} {MOST_FILES}.", files.len(), tr("bestanden van de index raken het gebied; maak het gebied kleiner, tot hoogstens", "files of the index touch the area; make the area smaller, to at most")).into());
    }
    Ok(files)
}

fn files_here(server: &Server) -> Result<Vec<String>, Fault> {
    let files = found_here(server)?.unwrap_or_else(|| vec![server.form.url.clone()]);
    if files.is_empty() {
        return Err(names_no_file());
    }
    not_too_many(files)
}

fn sample_of(server: &Server) -> Option<Area> {
    server.form.check.as_ref().and_then(|c| c.sample.as_ref()).map(|s| Area { crs: s.crs.clone(), bbox: s.area })
}

fn listed_here(server: &Server, area: Option<&Area>) -> Result<Option<listing::Here>, Fault> {
    if server.form.is_a_grid_of_files() {
        let urls = in_the_grid(server, area)?.here.into_iter().map(|file| file.url).collect();
        return Ok(Some(listing::Here { urls, absent: Vec::new() }));
    }
    server.form.names_come_from_a_list().then(|| listing::here(server, area.and_then(Area::lonlat))).transpose()
}

struct Grid {
    files: Locator,
    area: [f64; 4],
    here: Vec<Found>,
}

fn in_the_grid(server: &Server, area: Option<&Area>) -> Result<Grid, Fault> {
    let crs = server.form.crs.as_deref().unwrap_or_default();
    let is_wanted = |name: &str| suffix(name).is_some_and(|ending| SUFFIXES.contains(&ending.as_str()));
    let mut files = Locator::stated(server.form, crs, is_wanted)?.ok_or_else(names_no_file)?;
    let area = area.cloned().or_else(|| sample_of(server)).ok_or_else(|| tr("Deze bestanden liggen per vierkant; geef een gebied.", "These files lie per square; give an area."))?;
    crs::ensure(crs)?;
    let area = area.within(crs)?;
    let here = files.places(server, area)?;
    if here.len() > MOST_FILES {
        return Err(format!("{} {}", here.len(), tr("bestanden is te veel voor één keer", "files is too many at once")).into());
    }
    Ok(Grid { files, area, here })
}

#[derive(Default)]
struct Filed {
    span: f64,
    longest: [f64; 2],
    past_the_lower_left: bool,
    middle_elsewhere: bool,
}

impl Filed {
    fn see_all(&mut self, file: &Download, square: [f64; 4]) -> Result<(), Fault> {
        self.span = square[2] - square[0];
        file.each_place(&mut |bounds| self.see(bounds, square))
    }

    fn see(&mut self, [w, s, e, n]: [f64; 4], square: [f64; 4]) {
        let hardly = (square[2] - square[0]) * 1e-6;
        let holds = |x: f64, y: f64| x >= square[0] - hardly && y >= square[1] - hardly && x <= square[2] + hardly && y <= square[3] + hardly;
        self.longest = [self.longest[0].max(e - w), self.longest[1].max(n - s)];
        self.past_the_lower_left |= !holds(w, s);
        self.middle_elsewhere |= !holds((w + e) / 2.0, (s + n) / 2.0);
    }

    fn is_by_the_lower_left_corner(&self) -> bool {
        self.middle_elsewhere && !self.past_the_lower_left
    }

    fn reach(&self, at_least: f64) -> [f64; 2] {
        self.longest.map(|longest| longest.max(at_least).min(self.span))
    }

    fn around(&self, [w, s, e, n]: [f64; 4], [x, y]: [f64; 2]) -> [f64; 4] {
        if self.is_by_the_lower_left_corner() { [w - x, s - y, e, n] } else { [w - x, s - y, e + x, n + y] }
    }
}

fn first_of(listed: listing::Here) -> Result<String, Fault> {
    listed.urls.into_iter().next().ok_or_else(names_no_file)
}

fn in_degrees(b: [f64; 4], code: &str, north_first: bool) -> Option<[f64; 4]> {
    let t = Transformer::new(code, "EPSG:4326").ok()?;
    let flip = |p: [f64; 2]| if north_first { [p[1], p[0]] } else { p };
    let mut around = globe::Around::default();
    for corner in [[b[0], b[1]], [b[2], b[1]], [b[0], b[3]], [b[2], b[3]]] {
        around.point(t.probe(flip(corner)).ok()?);
    }
    around.tightest()
}

fn listed(table: &Table, size: u64) -> Offered {
    Offered {
        name: table.name.clone(),
        title: table.name.clone(),
        crs: table.crs.iter().cloned().collect(),
        storage: table.crs.clone(),
        extent: table.extent.zip(table.crs.as_deref()).and_then(|(b, crs)| in_degrees(b, crs, false)),
        size: Some(size),
        said: table.said.clone(),
        ..Offered::default()
    }
}

pub(super) fn offered(server: &Server, url: &str, named: impl Fn(&str) -> String) -> Result<Vec<Offered>, Fault> {
    let tables = in_pieces(server, url, 0, |package| Ok((package.tables()?, package.size())))?;
    if let Some((tables, size)) = tables {
        return Ok(tables.iter().map(|table| listed(table, size)).map(|o| Offered { title: named(&o.name), name: named(&o.name), ..o }).collect());
    }
    let copy = copy(server, url)?;
    let (found, said) = layers(server, &copy)?;
    Ok(found.into_iter().map(|l| Offered { title: named(&l.name), name: named(&l.name), size: Some(copy.about.size), said: said.clone(), ..Offered::default() }).collect())
}

fn found_here(server: &Server) -> Result<Option<Vec<String>>, Fault> {
    if server.form.find.is_empty() {
        return Ok(None);
    }
    let area = server.area.clone().or_else(|| sample_of(server));
    let mut finder = Finder::stated(server.form, area.as_ref().map_or("", |area| &area.crs));
    if area.is_none() && finder.depends_on_the_area() {
        return Err(tr("Een index van bestanden levert per gebied; geef een gebied.", "An index of files delivers per area; give an area.").into());
    }
    finder.touching(server, area.map_or([0.0; 4], |area| area.bbox)).map(|found| Some(found.into_iter().map(|one| one.url).collect()))
}

enum Delivered<'a> {
    Whole(Download<'a>),
    InPieces(RemoteLayer<'a>),
}

impl<'a> Delivered<'a> {
    fn session(&self) -> &(dyn Session + 'a) {
        match self {
            Delivered::Whole(copied) => copied,
            Delivered::InPieces(layer) => layer,
        }
    }

    fn just_downloaded(&self) -> u64 {
        match self {
            Delivered::Whole(copied) if copied.opening.copy.fresh => copied.opening.copy.about.size,
            _ => 0,
        }
    }

    fn called(&self) -> String {
        file_name(match self {
            Delivered::Whole(copied) => &copied.opening.copy.about.from,
            Delivered::InPieces(layer) => &layer.url,
        })
    }

    fn session_mut(&mut self) -> &mut (dyn Session + 'a) {
        match self {
            Delivered::Whole(copied) => copied,
            Delivered::InPieces(layer) => layer,
        }
    }
}

struct Told {
    file: usize,
    shape: u64,
    stands: Option<[f64; 4]>,
}

fn mostly_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    let size = |e: [f64; 4]| (e[2] - e[0]).max(0.0) * (e[3] - e[1]).max(0.0);
    size([a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]) > size(a).min(size(b)) / 2.0
}

pub(super) struct Several<'a> {
    parts: Vec<Delivered<'a>>,
    crs: String,
    whole: bool,
    server: &'a Server<'a>,
    listed: bool,
    left_out: Vec<Short>,
    told: HashMap<String, Vec<Told>>,
    two_shapes: BTreeSet<String>,
    told_twice: BTreeMap<String, String>,
    dropped: usize,
    beside: Option<Note>,
    not_listed: Vec<String>,
}

#[derive(Default)]
struct Gathered<'a> {
    parts: Vec<Delivered<'a>>,
    left_out: Vec<Short>,
    downloaded: u64,
}

fn delivered<'a>(server: &'a Server<'a>, url: &str, others: u64) -> Result<Vec<Delivered<'a>>, Fault> {
    if let Some(layers) = in_pieces(server, url, others, |package| package.layers(&server.layer.name))? {
        return Ok(layers.into_iter().map(Delivered::InPieces).collect());
    }
    openings(server, url)?.into_iter().map(|opening| {
        let crs = opening.crs(server)?;
        Ok(Delivered::Whole(Download { server, opening, crs, nowhere: Nowhere::default(), outside: None, counted: OnceCell::new() }))
    }).collect()
}

pub(super) fn several<'a>(server: &'a Server<'a>, urls: &[String]) -> Result<Several<'a>, Fault> {
    let mut parts = Vec::new();
    for url in urls {
        parts.extend(delivered(server, url, 0)?);
    }
    together(server, parts)
}

fn together<'a>(server: &'a Server<'a>, parts: Vec<Delivered<'a>>) -> Result<Several<'a>, Fault> {
    let crs = parts.first().map(|p| p.session().crs().to_owned()).ok_or_else(|| tr("geen bestand dat we kunnen lezen", "not a file we can read"))?;
    if let Some(other) = parts.iter().map(|p| p.session().crs()).find(|c| crs::normalize(c) != crs::normalize(&crs)) {
        return Err(format!("{crs} · {other} · {}", tr("de bestanden in dit gebied staan in verschillende stelsels; zet crs in het formulier", "the files in this area are in different systems; set crs in the form")).into());
    }
    if parts.iter().any(|p| p.session().north_first() != parts[0].session().north_first()) {
        return Err(tr("de bestanden in dit gebied hebben hun assen niet allemaal in dezelfde volgorde", "the files in this area do not all have their axes in the same order").into());
    }
    Ok(Several { parts, crs, whole: false, server, listed: false, left_out: Vec::new(), told: HashMap::new(), two_shapes: BTreeSet::new(), told_twice: BTreeMap::new(), dropped: 0, beside: None, not_listed: Vec::new() })
}

impl<'a> Gathered<'a> {
    fn file(&mut self, server: &'a Server<'a>, url: &str) -> Result<bool, Fault> {
        match delivered(server, url, self.downloaded) {
            Ok(read) => {
                self.downloaded += read.iter().map(Delivered::just_downloaded).max().unwrap_or(0);
                self.parts.extend(read);
                Ok(false)
            }
            Err(Fault::Cancelled) => Err(Fault::Cancelled),
            Err(error) => {
                let gone = is_gone(&error);
                self.left_out.push(Short::Without { file: file_name(url), error });
                Ok(gone)
            }
        }
    }

    fn together(mut self, server: &'a Server<'a>) -> Result<Several<'a>, Fault> {
        self.parts.sort_by_key(Delivered::called);
        if self.parts.is_empty() {
            return Err(self.left_out.into_iter().next().map_or_else(names_no_file, |short| match short {
                Short::Without { file, error } => error.told(|says| if says.contains(&file) { says.to_owned() } else { format!("{file} · {says}") }),
                other => other.says().into(),
            }));
        }
        Ok(Several { listed: true, left_out: self.left_out, ..together(server, self.parts)? })
    }
}

impl<'a> Several<'a> {
    fn of_a_list(server: &'a Server<'a>, listed: listing::Here) -> Result<Several<'a>, Fault> {
        let absent = |called: String| Short::Without { file: called, error: tr("de lijst van de leverancier noemt het bestand niet", "the supplier's list does not name the file").into() };
        let mut read = Gathered { left_out: listed.absent.into_iter().map(absent).collect(), ..Gathered::default() };
        for url in not_too_many(listed.urls)? {
            read.file(server, &url)?;
        }
        read.together(server)
    }

    fn of_a_grid(server: &'a Server<'a>, mut grid: Grid) -> Result<Several<'a>, Fault> {
        const LONGER_IS_RARE_METRES: f64 = 100.0;
        let metres = crs::metres_per_unit(server.form.crs.as_deref().unwrap_or_default()).unwrap_or(1.0);
        let mut read = Gathered::default();
        let mut filed = Filed::default();
        let mut asked: BTreeSet<String> = BTreeSet::new();
        let mut absent = Vec::new();
        let mut files = std::mem::take(&mut grid.here);
        let not_listed = grid.files.not_listed();
        loop {
            let is_here = asked.is_empty();
            for Found { url, square, .. } in files.into_iter().filter(|file| asked.insert(file.url.clone())).collect::<Vec<_>>() {
                let before = read.parts.len();
                let gone = read.file(server, &url)?;
                if gone && !is_here {
                    read.left_out.pop();
                    absent.push(file_name(&url));
                }
                for part in &read.parts[before..] {
                    if let (Delivered::Whole(file), Some(square)) = (part, square) {
                        filed.see_all(file, square)?;
                    }
                }
            }
            if read.parts.is_empty() {
                return Ok(Several { not_listed, ..read.together(server)? });
            }
            let reach = filed.reach(LONGER_IS_RARE_METRES / metres);
            files = grid.files.places(server, filed.around(grid.area, reach))?.into_iter().filter(|file| !asked.contains(&file.url)).collect();
            let too_many = asked.len() + files.len() > MOST_FILES;
            if files.is_empty() || too_many {
                let beside = Some(Note::FiledInOneSquare { looked_metres: reach[0].max(reach[1]) * metres, absent, too_many, older: grid.files.older_editions() });
                return Ok(Several { beside, not_listed, ..read.together(server)? });
            }
        }
    }

    fn is_told_elsewhere(&mut self, file: usize, feature: &Json) -> bool {
        let Some(number) = self.server.number_of(feature) else { return false };
        let body = &feature[city::BODY];
        let mut shape = DefaultHasher::new();
        feature["geometry"].to_string().hash(&mut shape);
        body.to_string().hash(&mut shape);
        let now = Told { file, shape: shape.finish(), stands: bounds(&feature["geometry"]).filter(|_| !body.is_null()) };
        let told = self.told.entry(number.clone()).or_default();
        let elsewhere = || told.iter().filter(|other| other.file != file);
        if elsewhere().any(|other| other.shape == now.shape) {
            self.dropped += 1;
            return true;
        }
        if let Some(other) = elsewhere().find(|other| other.stands.zip(now.stands).is_some_and(|(a, b)| mostly_overlap(a, b))) {
            self.told_twice.insert(number, self.parts[other.file].called());
            return true;
        }
        if elsewhere().next().is_some() && !self.server.numbers_by_own_id() {
            self.two_shapes.insert(number);
        }
        told.push(now);
        false
    }

    fn without_what_others_told(&mut self, file: usize, got: Part) -> Part {
        let before = got.features.len();
        let features: Vec<Json> = got.features.into_iter().filter(|feature| !self.is_told_elsewhere(file, feature)).collect();
        let dropped = (before - features.len()) as u64;
        Part { matched: got.matched.map(|n| n.saturating_sub(dropped)), features, ..got }
    }
}

impl Session for Several<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn north_first(&self) -> bool {
        self.parts.first().is_some_and(|p| p.session().north_first())
    }

    fn divisible(&self) -> bool {
        self.parts.iter().all(|part| part.session().divisible())
    }

    fn updated(&self) -> Option<String> {
        self.parts.iter().filter_map(|part| part.session().updated()).min()
    }

    fn has_the_whole_layer(&self) -> bool {
        self.whole
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        self.fetch_where(bbox, room, &[])
    }

    fn fetch_where(&mut self, bbox: [f64; 4], room: u64, filters: &[&Filter]) -> Part {
        let mut whole = Part { features: Vec::new(), matched: Some(0), end: End::All };
        let mut told_by: Vec<usize> = Vec::new();
        let mut answered = 0;
        for i in 0..self.parts.len() {
            let mut got = self.parts[i].session_mut().fetch_where(bbox, room.saturating_sub(whole.features.len() as u64), filters);
            if self.listed {
                if let (End::Failed(error), true) = (&got.end, answered > 0 || i + 1 < self.parts.len()) {
                    let left_out = Short::Without { file: self.parts[i].called(), error: error.clone() };
                    if !self.left_out.contains(&left_out) {
                        self.left_out.push(left_out);
                    }
                    continue;
                }
                got = self.without_what_others_told(i, got);
            }
            answered += 1;
            whole.matched = whole.matched.zip(got.matched).map(|(a, b)| a + b);
            told_by.extend(got.features.iter().map(|_| i));
            whole.features.extend(got.features);
            if got.end != End::All {
                whole.end = got.end;
                if matches!(whole.end, End::Failed(_) | End::Cancelled) {
                    break;
                }
            }
        }
        for (feature, file) in whole.features.iter_mut().zip(told_by).filter(|_| !self.two_shapes.is_empty()) {
            if self.server.number_of(feature).is_some_and(|number| self.two_shapes.contains(&number)) {
                feature["id"] = json!(self.parts[file].called());
            }
        }
        whole
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        if !self.whole {
            return None;
        }
        self.parts.iter().map(|part| part.session().count_where(bbox, filters)).sum()
    }

    fn tally(&self, fields: &[&str], filters: &[&Filter], most: u64) -> Option<Result<Tally, Fault>> {
        if !self.whole {
            return None;
        }
        let mut groups: BTreeMap<String, (Map<String, Json>, u64)> = BTreeMap::new();
        let mut add = |properties: Map<String, Json>| {
            let row: Map<String, Json> = fields.iter().map(|f| ((*f).to_owned(), properties.get(*f).cloned().unwrap_or_default())).collect();
            groups.entry(Json::Object(row.clone()).to_string()).or_insert((row, 0)).1 += 1;
        };
        let copied = self.parts.iter().filter_map(|part| if let Delivered::Whole(copied) = part { Some(copied) } else { None });
        if let Err(error) = copied.into_iter().try_for_each(|part| part.each_passing(None, filters, &mut add)) {
            return Some(Err(error));
        }
        let mut rows: Vec<_> = groups.into_values().map(|(row, n)| (row, Some(n))).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        let whole = rows.len() as u64 <= most;
        rows.truncate(usize::try_from(most).unwrap_or(usize::MAX));
        Some(Ok(Tally { rows, whole }))
    }

    fn left_out(&self) -> Vec<Short> {
        self.left_out.clone()
    }

    fn outside(&self) -> Option<OutsideRows> {
        self.parts.iter().map(|part| part.session().outside()).reduce(|all, part| Some(all?.and(part?))).flatten()
    }

    fn notes(&self) -> Vec<Note> {
        let mut notes: Vec<Note> = self.beside.iter().cloned().collect();
        if self.dropped > 0 {
            notes.push(Note::Duplicates { dropped: self.dropped });
        }
        if !self.two_shapes.is_empty() {
            notes.push(Note::TwoShapes { objects: self.two_shapes.iter().map(|number| shown_number(number)).collect() });
        }
        if !self.told_twice.is_empty() {
            notes.push(Note::ToldTwice { objects: self.told_twice.iter().map(|(number, file)| ToldTwice { number: shown_number(number), taken_from: file.clone() }).collect() });
        }
        if !self.not_listed.is_empty() {
            notes.push(Note::NotListed { files: self.not_listed.clone() });
        }
        let mut read: Option<(Vec<String>, u64)> = None;
        for note in self.parts.iter().flat_map(|part| part.session().notes()) {
            if let Note::ReadParts { release, bytes } = note {
                let (releases, total) = read.get_or_insert_default();
                releases.extend(release);
                *total += bytes;
                continue;
            }
            if matches!(note, Note::WithoutPosition { .. } | Note::Interiors { .. }) || !notes.contains(&note) {
                notes.push(note);
            }
        }
        notes.extend(read.map(|(releases, bytes)| Note::ReadParts { release: (!releases.is_empty()).then(|| releases.join(", ")), bytes }));
        notes
    }
}

pub(super) fn described(server: &Server, url: &str) -> Result<Offered, Fault> {
    let layers = in_pieces(server, url, 0, |package| Ok((package.layers(&server.layer.name)?, package.size())))?;
    if let Some((layer, size)) = layers.and_then(|(layers, size)| Some((layers.into_iter().next()?, size))) {
        let crs = layer.crs().to_owned();
        return Ok(Offered { fields: layer.fields()?, count: layer.count(), crs: vec![crs.clone()], storage: Some(crs), ..listed(&layer.table, size) });
    }
    let opening = openings(server, url)?.into_iter().next().ok_or_else(|| tr("geen bestand dat we kunnen lezen", "not a file we can read"))?;
    let code = opening.crs(server)?;
    let mut whole = Extent::of(&code, opening.opened.north_first);
    let (mut sample, mut count) = (Vec::new(), 0u64);
    read(&opening.opened.source, None, &|| server.cancelled(), &mut |_, _, _| {}, &mut |row| {
        count += 1;
        if sample.len() < SAMPLED {
            let feature = row.feature();
            whole.take(&feature["geometry"]);
            sample.push(feature);
        } else {
            whole.take(&row.geometry());
        }
        true
    })?;
    let extent = whole.lonlat();
    let mut near = Extent::of(&code, opening.opened.north_first);
    nearest_to_the_first(&sample).into_iter().for_each(|geometry| near.take(geometry));
    let mut fields = fields(&sample);
    if opening.opened.description_withheld {
        let personal = Some(tr("eigenaar of contactgegevens", "owner or contact details").to_owned());
        match fields.iter_mut().find(|field| field.name == "description") {
            Some(field) => field.description = personal,
            None => fields.push(Field { name: "description".into(), description: personal, ..Field::default() }),
        }
    }
    Ok(Offered {
        name: opening.layer.name.clone(),
        title: opening.layer.name.clone(),
        extent,
        objects_in: near.lonlat(),
        crs: vec![code.clone()],
        storage: Some(code),
        city: opening.opened.city,
        fields,
        count: Some(count),
        size: Some(opening.copy.about.size),
        said: opening.said.clone(),
        ..Offered::default()
    })
}

impl Download<'_> {
    fn each_place(&self, each: &mut dyn FnMut([f64; 4])) -> Result<(), Fault> {
        read(&self.opening.opened.source, None, &|| self.server.cancelled(), &mut |_, _, _| {}, &mut |row| {
            if let Some([a, b, c, d]) = bounds(&row.geometry()) {
                each(if self.opening.opened.north_first { [b, a, d, c] } else { [a, b, c, d] });
            }
            true
        }).map(drop)
    }

    fn each_passing(&self, bbox: Option<[f64; 4]>, filters: &[&Filter], each: &mut dyn FnMut(Map<String, Json>)) -> Result<(), Fault> {
        read(&self.opening.opened.source, bbox, &|| self.server.cancelled(), &mut |_, _, _| {}, &mut |row| {
            let properties = row.properties(self.server);
            if filters.iter().all(|f| fetch::passes(f, properties.get(&f.field).unwrap_or(&Json::Null))) {
                each(properties);
            }
            true
        }).map(drop)
    }
}

impl Session for Download<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn north_first(&self) -> bool {
        self.opening.opened.north_first
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        self.fetch_where(bbox, room, &[])
    }

    fn fetch_where(&mut self, bbox: [f64; 4], room: u64, filters: &[&Filter]) -> Part {
        let bbox = if self.opening.opened.north_first { [bbox[1], bbox[0], bbox[3], bbox[2]] } else { bbox };
        let (mut features, mut matched, mut nowhere, mut outside) = (Vec::new(), 0u64, Nowhere::default(), RowsOfAFile::default());
        let read = read(&self.opening.opened.source, Some(bbox), &|| self.server.cancelled(), &mut |unused, row, line| match unused {
            Unused::Nowhere => nowhere.see(self.server, &row.clone().feature(), line),
            Unused::Outside => outside.see(line.unwrap_or_default(), || Named::of(self.server, &row.clone().feature(), line).called),
        }, &mut |row| {
            let mut feature = row.feature();
            if !filters.is_empty() {
                let properties = self.server.flat(feature["properties"].as_object_mut().map(std::mem::take).unwrap_or_default());
                if !filters.iter().all(|f| fetch::passes(f, properties.get(&f.field).unwrap_or(&Json::Null))) {
                    return true;
                }
                feature["properties"] = properties.into();
            }
            matched += 1;
            if (features.len() as u64) < room {
                features.push(feature);
            }
            true
        });
        match read {
            Err(fault) => Part { features, matched: None, end: fault.into() },
            Ok(mut unread) => {
                if let Source::City { unread_ids, .. } = &self.opening.opened.source {
                    let room = meaning::LISTED_AT_MOST.saturating_sub(nowhere.first.len());
                    nowhere.first.extend(unread_ids.iter().filter(|id| !columns::contains_address(&Json::from(id.as_str()))).take(room).cloned());
                    if self.server.form.meaning(&self.server.layer.name).is_some_and(|m| m.identifier == [OWN_ID]) {
                        nowhere.identifiers.extend(unread_ids.iter().cloned());
                        nowhere.rows += unread_ids.len() as u64;
                        unread -= unread_ids.len() as u64;
                    }
                }
                nowhere.unread(unread);
                self.nowhere = nowhere;
                self.outside = (!matches!(self.opening.opened.source, Source::Package { .. })).then(|| outside.of(format!("{} {}", self.opening.copy.data().display(), self.opening.layer.name)));
                Part { features, matched: Some(matched), end: if matched > room { End::Capped } else { End::All } }
            }
        }
    }

    fn count_where(&self, bbox: [f64; 4], filters: &[&Filter]) -> Option<u64> {
        let bbox = if self.opening.opened.north_first { [bbox[1], bbox[0], bbox[3], bbox[2]] } else { bbox };
        let mut counted = 0;
        if let Source::City { model, crs, north_first, .. } = &self.opening.opened.source {
            let axes = city::Axes { crs: crs.as_deref(), north_first: *north_first };
            let rows = self.counted.get_or_init(|| model.objects.iter().map(|_| CountedCityRow::default()).collect());
            for (object, values) in model.objects.iter().zip(rows) {
                if self.server.cancelled() { return None; }
                let row = Row::City(object, axes);
                let extent = values.extent.get_or_init(|| bounds(&row.geometry()));
                if !meets(*extent, bbox) { continue; }
                if !filters.is_empty() {
                    let properties = values.properties.get_or_init(|| row.properties(self.server));
                    if !filters.iter().all(|f| fetch::passes(f, properties.get(&f.field).unwrap_or(&Json::Null))) { continue; }
                }
                counted += 1;
            }
        } else if filters.is_empty() {
            read(&self.opening.opened.source, Some(bbox), &|| self.server.cancelled(), &mut |_, _, _| {}, &mut |_| {
                counted += 1;
                true
            }).ok()?;
        } else {
            self.each_passing(Some(bbox), filters, &mut |_| counted += 1).ok()?;
        }
        Some(counted)
    }

    fn outside(&self) -> Option<OutsideRows> {
        self.outside.clone()
    }

    fn notes(&self) -> Vec<Note> {
        let copy = &self.opening.copy;
        let assumed = match &self.opening.opened.source {
            Source::Shapes { text, .. } => text.assumed.as_ref().map(|says| copy.failed("cpg").into_iter().chain([says.as_str()]).collect::<Vec<_>>().join(" · ")),
            _ => None,
        };
        let nowhere = self.nowhere.note();
        let disagree = self.opening.opened.city.as_ref().and_then(|c| c.datum.as_ref()).and_then(|file| {
            let form = self.server.height_systems().into_iter().find(|form| crs::known_frame(form).zip(crs::known_frame(file)).is_some_and(|(form, file)| form != file))?;
            Some(Note::HeightsDisagree { form, file: file.clone() })
        });
        let interiors = match &self.opening.opened.source {
            Source::City { model, .. } if model.interiors > 0 => Some(Note::Interiors { objects: model.interiors, called: model.interior_names.clone() }),
            _ => None,
        };
        let dropped = self.opening.opened.other_themes;
        let other_themes = (dropped > 0).then(|| Note::FilteredHere { field: "CityObject type".into(), dropped });
        let objects = self.opening.opened.descriptions_shortened;
        let reads_the_description = || self.server.form.meaning(&self.server.layer.name).is_some_and(|meaning| meaning.fields_read().contains("description"));
        let personal = (objects > 0 && reads_the_description()).then_some(Note::PersonalDescriptions { objects });
        std::iter::once(copy.note()).chain(other_themes).chain(interiors).chain(personal).chain(disagree).chain(copy.earlier()).chain(assumed.map(|says| Note::CodePageAssumed { says })).chain(nowhere).collect()
    }
}
