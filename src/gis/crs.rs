use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use proj4rs::proj::Proj;

use super::http::DOWNLOAD_IDLE_LIMIT;
use super::shiftgrid::ShiftGrid;
use super::units::{self, Stated};

use crate::lang::tr;

pub type XY = [f64; 2];

#[derive(Clone, Debug)]
pub struct CrsInfo {
    pub code: String,
    pub name: String,
    pub region: String,
    pub proj4: String,
}

const COMMON: &[(&str, &str, &str)] = &[
    ("EPSG:28992", "Nederland", "Netherlands"),
    ("EPSG:4326", "Wereld", "World"),
    ("EPSG:4258", "Europa", "Europe"),
    ("EPSG:3857", "Wereld (webkaarten)", "World (web maps)"),
    ("EPSG:25831", "Europa (0°–6°O)", "Europe (0°–6°E)"),
    ("EPSG:25832", "Europa (6°–12°O)", "Europe (6°–12°E)"),
    ("EPSG:25833", "Europa (12°–18°O)", "Europe (12°–18°E)"),
    ("EPSG:31370", "België", "Belgium"),
    ("EPSG:3812", "België", "Belgium"),
    ("EPSG:27700", "Verenigd Koninkrijk", "United Kingdom"),
    ("EPSG:2056", "Zwitserland", "Switzerland"),
    ("EPSG:2154", "Frankrijk", "France"),
];

pub const SURVEY_GRADE: f64 = 0.05;

const RD_NEW: &str = "EPSG:28992";
const WGS84_DATUM: &str = "EPSG:6326";
const NAD83_DATUM: &str = "EPSG:6269";
const RDNAP_GRID: &str = "NSGI RDNAPTRANS2018";
const ENSEMBLE_WORTH_SAYING: f64 = 1.0;

static TABLE_GZ: &[u8] = include_bytes!("../../assets/crs/crs.tsv.gz");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Geographic,
    Geocentric,
    Projected,
    Vertical,
    Compound,
}

struct Crs {
    kind: Kind,
    name: &'static str,
    datum: &'static str,
    areas: &'static str,
    proj: &'static str,
    horizontal: &'static str,
    vertical: Option<&'static str>,
    axes: &'static str,
    degrees_per_unit: f64,
    metres_per_height_unit: Option<f64>,
    deprecated: bool,
    three: bool,
}

struct Datum {
    name: &'static str,
    a: f64,
    rf: f64,
    ensemble: Option<f64>,
}

enum Method {
    Helmert { t: [f64; 3], rotation: [[f64; 3]; 3], s: f64, pivot: Option<[f64; 3]> },
    Grid { file: &'static str, inverse: bool },
    Rdnap,
    Identity,
    Offsets { lat: f64, lon: f64 },
    Chain(&'static str),
}

struct Op {
    code: &'static str,
    name: &'static str,
    method: Method,
    source: &'static str,
    target: &'static str,
    accuracy: Option<f64>,
    areas: Vec<u32>,
    superseded: bool,
    has_a_successor: bool,
}

impl Op {
    fn contains(&self, t: &Table, lon: f64, lat: f64) -> bool {
        self.areas.is_empty() || self.areas.iter().any(|&a| t.areas.get(a as usize).is_some_and(|a| a.contains(lon, lat)))
    }
}

struct Area {
    w: f64,
    s: f64,
    e: f64,
    n: f64,
    name: &'static str,
}

impl Area {
    fn contains(&self, lon: f64, lat: f64) -> bool {
        let east = if self.w <= self.e { lon >= self.w && lon <= self.e } else { lon >= self.w || lon <= self.e };
        east && lat >= self.s && lat <= self.n
    }

    fn within_one_width(&self, lon: f64, lat: f64) -> bool {
        let (width, height) = (self.width(), self.n - self.s);
        let eastward = (lon - self.w).rem_euclid(360.0);
        (eastward <= 2.0 * width || eastward >= 360.0 - width) && lat >= self.s - height && lat <= self.n + height
    }

    fn width(&self) -> f64 {
        if self.w <= self.e { self.e - self.w } else { 360.0 - self.w + self.e }
    }

    fn spans(&self) -> Vec<(f64, f64)> {
        if self.w <= self.e { vec![(self.w, self.e)] } else { vec![(self.w, 180.0), (-180.0, self.e)] }
    }

    fn meets(&self, other: &Area) -> bool {
        let lon = self.spans().iter().any(|a| other.spans().iter().any(|b| a.0 <= b.1 && b.0 <= a.1));
        lon && self.s <= other.n && other.s <= self.n
    }

    fn size(&self) -> f64 {
        self.width() * (self.n - self.s)
    }
}

struct Territory {
    grids: &'static str,
    border_within: f64,
    ring: Vec<XY>,
}

struct Ground {
    own: &'static str,
    across: Option<&'static str>,
}

impl Territory {
    fn holds(&self, [lon, lat]: XY) -> bool {
        self.sides().filter(|(a, b)| (a[1] > lat) != (b[1] > lat) && lon < a[0] + (lat - a[1]) / (b[1] - a[1]) * (b[0] - a[0])).count() % 2 == 1
    }

    fn sides(&self) -> impl Iterator<Item = (&XY, &XY)> {
        self.ring.iter().zip(self.ring.iter().cycle().skip(1))
    }

    fn borders_on(&self, ll: XY) -> bool {
        let high = self.border_within / METRES_PER_DEGREE_NORTH;
        let wide = self.border_within / (METRES_PER_DEGREE_EAST * ll[1].to_radians().cos());
        self.sides()
            .filter(|(a, b)| a[1].min(b[1]) - high <= ll[1] && ll[1] <= a[1].max(b[1]) + high && a[0].min(b[0]) - wide <= ll[0] && ll[0] <= a[0].max(b[0]) + wide)
            .any(|(a, b)| {
                let along = [(b[0] - a[0]) / wide, (b[1] - a[1]) / high];
                let away = [(ll[0] - a[0]) / wide, (ll[1] - a[1]) / high];
                let at = ((along[0] * away[0] + along[1] * away[1]) / (along[0].powi(2) + along[1].powi(2)).max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
                (away[0] - at * along[0]).hypot(away[1] - at * along[1]) <= 1.0
            })
    }
}

fn metres_apart(p: XY, q: XY) -> f64 {
    ((p[0] - q[0]) * p[1].to_radians().cos() * METRES_PER_DEGREE_EAST).hypot((p[1] - q[1]) * METRES_PER_DEGREE_NORTH)
}

struct Step {
    op: usize,
    forward: bool,
    to: &'static str,
    version: f64,
}

#[derive(Default)]
struct Table {
    version: &'static str,
    crs: HashMap<&'static str, Crs>,
    datums: HashMap<&'static str, Datum>,
    vertical_datums: HashMap<&'static str, &'static str>,
    ops: Vec<Op>,
    op_index: HashMap<&'static str, usize>,
    by_system: HashMap<&'static str, Vec<usize>>,
    versions: HashMap<&'static str, (&'static str, f64)>,
    areas: Vec<Area>,
    neighbours_of_the_united_states: Vec<Territory>,
    grids: HashMap<&'static str, &'static str>,
    aliases: Vec<(&'static str, &'static str)>,
    preferred: Vec<(&'static str, &'static str, &'static str)>,
}

fn number(text: &str) -> f64 {
    text.parse().unwrap_or(f64::NAN)
}

fn tidy(value: f64) -> f64 {
    let rounded = (value * 1e9).round() / 1e9;
    if (rounded - value).abs() <= 1e-12 { rounded } else { value }
}

fn optional(text: &str) -> Option<f64> {
    text.parse().ok()
}

impl Table {
    fn load() -> Table {
        let mut text = String::new();
        flate2::read::GzDecoder::new(TABLE_GZ).read_to_string(&mut text).expect("the built-in CRS table is valid gzip");
        let text: &'static str = Box::leak(text.into_boxed_str());
        let mut table = Table::default();
        for line in text.lines() {
            let f: Vec<&'static str> = line.split('\t').collect();
            match f.as_slice() {
                [first, version, ..] if first.starts_with("#1") => table.version = version,
                ["D", key, name, a, rf, ensemble, _] => {
                    table.datums.insert(key, Datum { name, a: number(a), rf: number(rf), ensemble: optional(ensemble) });
                }
                ["V", key, name, _, _] => {
                    table.vertical_datums.insert(key, name);
                }
                ["C", key, letter, name, datum, areas, axes, unit, flag, proj] => {
                    let kind = match *letter {
                        "g" | "g3" => Kind::Geographic,
                        "x" => Kind::Geocentric,
                        "v" => Kind::Vertical,
                        _ => Kind::Projected,
                    };
                    let degrees_per_unit = if kind == Kind::Geographic { tidy(number(unit).to_degrees()) } else { 1.0 };
                    let three = *letter == "g3";
                    let metres_per_height_unit = if kind == Kind::Vertical { optional(unit) } else { three.then_some(1.0) };
                    table.crs.insert(key, Crs { kind, name, datum, areas, proj, horizontal: "", vertical: None, axes, degrees_per_unit, metres_per_height_unit, deprecated: *flag == "d", three });
                }
                ["K", key, name, horizontal, vertical, areas, flag] => {
                    let metres_per_height_unit = table.crs.get(vertical).and_then(|v| v.metres_per_height_unit);
                    table.crs.insert(key, Crs { kind: Kind::Compound, name, datum: "", areas, proj: "", horizontal, vertical: Some(vertical), axes: "", degrees_per_unit: 1.0, metres_per_height_unit, deprecated: *flag == "d", three: false });
                }
                ["O", key, kind, name, source, target, accuracy, areas, flag, params] => {
                    let values: Vec<f64> = params.split(' ').filter(|p| !p.is_empty()).map(number).collect();
                    let method = match *kind {
                        "h" | "m" if values.len() >= 7 => Method::Helmert {
                            t: [values[0], values[1], values[2]],
                            rotation: rotation([values[3], values[4], values[5]].map(|arcsec| (arcsec / 3600.0).to_radians()), *kind == "m"),
                            s: values[6] * 1e-6,
                            pivot: (values.len() >= 10).then(|| [values[7], values[8], values[9]]),
                        },
                        "g" => {
                            let (file, inverse) = params.split_once(' ').unwrap_or((params, "0"));
                            Method::Grid { file, inverse: inverse == "1" }
                        }
                        "r" => Method::Rdnap,
                        "i" => Method::Identity,
                        "o" if values.len() == 2 => Method::Offsets { lat: values[0] / 3600.0, lon: values[1] / 3600.0 },
                        "c" => Method::Chain(params),
                        _ => continue,
                    };
                    let areas = areas.split(',').filter_map(|a| a.parse().ok()).collect();
                    table.op_index.insert(key, table.ops.len());
                    table.ops.push(Op { code: key, name, method, source, target, accuracy: optional(accuracy), areas, superseded: *flag == "s", has_a_successor: *flag == "p" });
                }
                ["N", key, alias] => table.aliases.push((alias, key)),
                ["S", system, datum, metres] => {
                    table.versions.insert(datum, (system, number(metres)));
                }
                ["B", grids, border_within, ring] => {
                    let numbers: Vec<f64> = ring.split(' ').map(number).collect();
                    let ring = numbers.chunks_exact(2).map(|at| [at[0], at[1]]).collect();
                    table.neighbours_of_the_united_states.push(Territory { grids, border_within: number(border_within), ring });
                }
                ["P", first, last, steps, _] => table.preferred.push((first, last, steps)),
                ["F", file, url, _] => {
                    table.grids.insert(file, url);
                }
                ["A", _, w, s, e, n, name] => table.areas.push(Area { w: number(w), s: number(s), e: number(e), n: number(n), name }),
                _ => {}
            }
        }
        for i in 0..table.ops.len() {
            let op = &table.ops[i];
            if op.superseded {
                continue;
            }
            for system in std::collections::BTreeSet::from([table.system(op.source), table.system(op.target)]) {
                table.by_system.entry(system).or_default().push(i);
            }
        }
        table
    }

    fn ground(&self, ll: XY) -> Ground {
        let neighbours = &self.neighbours_of_the_united_states;
        let own = neighbours.iter().find(|n| n.holds(ll)).map_or(UNITED_STATES, |n| n.grids);
        let across = neighbours.iter().find(|n| n.borders_on(ll)).map(|n| if own == n.grids { UNITED_STATES } else { n.grids });
        Ground { own, across }
    }

    fn has_its_own_grids(&self, file: &str) -> bool {
        file.starts_with(UNITED_STATES) || self.neighbours_of_the_united_states.iter().any(|n| file.starts_with(n.grids))
    }

    fn system(&self, datum: &'static str) -> &'static str {
        self.versions.get(datum).map_or(datum, |(system, _)| system)
    }

    fn between_versions(&self, a: &'static str, b: &'static str) -> Option<f64> {
        if a == b {
            return Some(0.0);
        }
        (self.system(a) == self.system(b)).then(|| {
            [a, b].iter().filter_map(|d| self.versions.get(d).map(|&(_, metres)| metres)).fold(0.0, f64::max)
        })
    }

    fn ops_around(&self, datum: &'static str) -> &[usize] {
        self.by_system.get(self.system(datum)).map(Vec::as_slice).unwrap_or_default()
    }

    fn step(&self, op: usize, from: &'static str) -> Option<Step> {
        let o = &self.ops[op];
        if o.source == from {
            return Some(Step { op, forward: true, to: o.target, version: 0.0 });
        }
        if o.target == from {
            return Some(Step { op, forward: false, to: o.source, version: 0.0 });
        }
        if self.system(o.source) == self.system(o.target) {
            return None;
        }
        self.between_versions(o.source, from).map(|version| Step { op, forward: true, to: o.target, version })
            .or_else(|| self.between_versions(o.target, from).map(|version| Step { op, forward: false, to: o.source, version }))
    }

    fn crs(&self, key: &str) -> Option<(&'static str, &Crs)> {
        self.crs.get_key_value(key).map(|(k, c)| (*k, c))
    }

    fn horizontal<'a>(&'a self, crs: &'a Crs) -> &'a Crs {
        match crs.kind {
            Kind::Compound => self.crs.get(crs.horizontal).unwrap_or(crs),
            _ => crs,
        }
    }

    fn area_name(&self, crs: &Crs) -> &'static str {
        crs.areas.split(',').find_map(|a| a.parse::<usize>().ok()).and_then(|a| self.areas.get(a)).map_or("", |a| a.name)
    }

    fn primitives(&self, op: usize, forward: bool, out: &mut Vec<Leg>) -> bool {
        let Method::Chain(steps) = &self.ops[op].method else {
            out.push(Leg { op, forward });
            return true;
        };
        let steps: Vec<&str> = if forward { steps.split(' ').collect() } else { steps.split(' ').rev().collect() };
        steps.into_iter().all(|step| {
            let (code, step_forward) = match step.strip_prefix('-') {
                Some(code) => (code, false),
                None => (step, true),
            };
            self.op_index.get(code).is_some_and(|&i| self.primitives(i, step_forward == forward, out))
        })
    }
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(Table::load)
}

pub fn table_version() -> &'static str {
    table().version
}

fn registry() -> &'static Mutex<HashMap<String, (CrsInfo, Option<String>)>> {
    static REG: OnceLock<Mutex<HashMap<String, (CrsInfo, Option<String>)>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register(info: CrsInfo) {
    if find(&info.code).is_none() {
        registry().lock().unwrap().entry(normalize(&info.code)).or_insert((info, None));
    }
}

pub fn register_wkt(wkt: &str) -> Option<String> {
    let (name, proj4) = super::wkt::to_proj4(wkt)?;
    Projection::from_proj4(&proj4, 1.0).ok()?;
    let frame = if proj4.contains("+towgs84=") { None } else { Some(frame_of(wkt)?) };
    let mut hasher = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&(&proj4, frame), &mut hasher);
    let code = format!("{name} [{:08x}]", std::hash::Hasher::finish(&hasher) as u32);
    register(CrsInfo { code: code.clone(), name, region: tr("bestand", "file").into(), proj4 });
    if let Some(frame) = frame {
        register_frame(&code, frame);
    }
    Some(normalize(&code))
}

fn frame_of(wkt: &str) -> Option<&'static str> {
    let t = table();
    let (system, datum) = super::wkt::datum_identity(wkt)?;
    let of_system = |code: &str| t.datums.get(find(code).map(|(_, crs)| t.horizontal(crs).datum)?);
    let datum_code = || datum.as_ref()?.code.as_deref().and_then(|code| t.datums.get(code));
    let system_code = || system.code.as_deref().and_then(of_system);
    let datum_name = || {
        let name = name_key(datum.as_ref()?.name.as_deref()?);
        t.datums.values().find(|d| name_key(d.name) == name)
    };
    let by_system_name = |name: Option<&str>| name.and_then(code_for_name).and_then(|code| of_system(&code));
    let system_name = || by_system_name(system.name.as_deref());
    let datum_as_system = || by_system_name(datum.as_ref()?.name.as_deref());
    datum_code().or_else(system_code).or_else(datum_name).or_else(system_name).or_else(datum_as_system).map(|d| d.name)
}

pub fn register_frame(code: &str, frame: &str) {
    if let Some((_, datum)) = registry().lock().unwrap().get_mut(&normalize(code)) {
        datum.get_or_insert_with(|| frame.to_owned());
    }
}

fn is_crs84(code: &str) -> bool {
    let t = code.trim();
    t.eq_ignore_ascii_case("CRS:84") || t.to_ascii_uppercase().ends_with("CRS84")
}

pub fn normalize(code: &str) -> String {
    let t = code.trim();
    if is_crs84(t) {
        return "EPSG:4326".into();
    }
    let digits: String = t.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
    let authority = if t.to_ascii_uppercase().contains("ESRI") { "ESRI" } else { "EPSG" };
    if digits.len() >= 4 { format!("{authority}:{digits}") } else { t.to_ascii_uppercase() }
}

fn find(code: &str) -> Option<(&'static str, &'static Crs)> {
    let code = normalize(code);
    let t = table();
    t.crs(&code)
        .or_else(|| code.strip_prefix("EPSG:").and_then(|n| t.crs(&format!("ESRI:{n}"))))
        .or_else(|| is_web_mercator(&code).then(|| t.crs("EPSG:3857")).flatten())
}

pub fn explicit_code(value: &str) -> Option<String> {
    let number = match value.split_once(':') {
        Some((_, number)) if is_code(value) => number,
        _ => value,
    };
    (number.len() >= 4 && number.bytes().all(|b| b.is_ascii_digit())).then(|| normalize(value))
}

pub fn is_code(word: &str) -> bool {
    word.split_once(':').is_some_and(|(authority, _)| ["EPSG", "ESRI"].iter().any(|known| known.eq_ignore_ascii_case(authority)))
}

pub(crate) fn is_vertical(code: &str) -> bool {
    find(code).is_some_and(|(_, crs)| crs.kind == Kind::Vertical)
}

pub fn without_height(code: &str) -> String {
    match find(code) {
        Some((_, crs)) if matches!(crs.kind, Kind::Compound) => crs.horizontal.to_owned(),
        _ => normalize(code),
    }
}

pub fn is_above_the_ellipsoid(code: &str) -> bool {
    find(code).is_some_and(|(_, crs)| crs.three)
}

pub fn above_the_ellipsoid(code: &str) -> Option<String> {
    let name = known(code).filter(|_| is_above_the_ellipsoid(code))?.name;
    Some(crate::lang::tr_format!(
        "De hoogten in {name} tellen vanaf de ellipsoïde, niet vanaf zeeniveau. Ze zijn overgenomen zoals ze in het bestand staan en kunnen tientallen meters schelen met NAP of een ander landelijk hoogtestelsel.",
        "The heights in {name} count from the ellipsoid, not from sea level. They were taken as they stand in the file and can be tens of metres off from a national height system."
    ))
}

pub fn builtin_list() -> Vec<CrsInfo> {
    COMMON.iter().filter_map(|(code, ..)| known(code)).collect()
}

pub fn utm_code_for(lon: f64, lat: f64) -> String {
    let mut zone = ((lon + 180.0) / 6.0).floor() as i32 + 1;
    if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&lon) {
        zone = 32;
    }
    if (72.0..84.0).contains(&lat) {
        zone = match lon {
            l if (0.0..9.0).contains(&l) => 31,
            l if (9.0..21.0).contains(&l) => 33,
            l if (21.0..33.0).contains(&l) => 35,
            l if (33.0..42.0).contains(&l) => 37,
            _ => zone,
        };
    }
    let zone = zone.clamp(1, 60);
    format!("EPSG:{}{:02}", if lat >= 0.0 { 326 } else { 327 }, zone)
}

pub fn suggest_for(country: &str, lon: f64, lat: f64) -> String {
    let national = match country {
        "nl" => "EPSG:28992",
        "be" => "EPSG:31370",
        "de" | "dk" => utm_etrs89(lon),
        "ch" | "li" => "EPSG:2056",
        "fr" => "EPSG:2154",
        "" | "gb" => return suggest(lon, lat),
        _ => return utm_code_for(lon, lat),
    };
    if reaches(national, lon, lat) { national.into() } else { suggest(lon, lat) }
}

fn utm_etrs89(lon: f64) -> &'static str {
    if lon < 12.0 { "EPSG:25832" } else { "EPSG:25833" }
}

fn netherlands() -> &'static [[f64; 2]] {
    static OUTLINE: OnceLock<Vec<[f64; 2]>> = OnceLock::new();
    OUTLINE.get_or_init(|| serde_json::from_str(include_str!("../../assets/crs/netherlands.json")).expect("the outline of the Netherlands is built in"))
}

pub fn in_polygon(lon: f64, lat: f64, poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > lat) != (b[1] > lat) && lon < (b[0] - a[0]) * (lat - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn in_netherlands(lon: f64, lat: f64) -> bool {
    in_polygon(lon, lat, netherlands())
}

const NETHERLANDS_OF_V2026_52: &[[f64; 2]] = &[
    [3.36, 51.37], [3.40, 51.56], [3.70, 51.70], [3.85, 51.85], [4.05, 52.00], [4.45, 52.40], [4.62, 52.80], [4.68, 53.05],
    [4.80, 53.25], [5.10, 53.42], [5.60, 53.50], [6.10, 53.55], [6.70, 53.58], [7.00, 53.45], [7.23, 53.25], [7.20, 53.00],
    [7.08, 52.85], [6.72, 52.63], [7.06, 52.60], [7.07, 52.39], [6.98, 52.22], [6.85, 52.12], [6.82, 51.97], [6.50, 51.84],
    [6.25, 51.85], [6.10, 51.845], [6.03, 51.83], [5.96, 51.77], [6.00, 51.70], [6.22, 51.50], [6.23, 51.37], [6.08, 51.18],
    [5.90, 51.05], [6.10, 50.90], [6.03, 50.756], [6.02, 50.7535], [5.70, 50.75], [5.64, 50.85], [5.77, 51.03], [5.85, 51.15], [5.55, 51.27],
    [5.22, 51.26], [5.05, 51.42], [4.80, 51.42], [4.55, 51.43], [4.40, 51.37], [4.25, 51.37], [4.10, 51.27], [3.90, 51.21],
    [3.60, 51.29], [3.38, 51.27],
];

pub fn in_netherlands_of_v2026_52(lon: f64, lat: f64) -> bool {
    in_polygon(lon, lat, NETHERLANDS_OF_V2026_52)
}

pub fn touches_netherlands(lonlat: [f64; 4]) -> bool {
    let border = netherlands();
    in_netherlands(lonlat[0], lonlat[1]) || border.iter().zip(border.iter().cycle().skip(1)).any(|(a, b)| super::vector::span_inside(*a, *b, lonlat).is_some())
}

pub fn in_united_states(lon: f64, lat: f64) -> bool {
    static OUTLINES: OnceLock<Vec<Vec<[f64; 2]>>> = OnceLock::new();
    let outlines = OUTLINES.get_or_init(|| serde_json::from_str(include_str!("../../assets/crs/united-states.json")).expect("the outline of the United States is built in"));
    outlines.iter().any(|outline| in_polygon(lon, lat, outline))
}

fn national_system(lon: f64, lat: f64) -> Option<&'static str> {
    static OUTLINES: OnceLock<BTreeMap<String, Vec<Vec<[f64; 2]>>>> = OnceLock::new();
    let outlines = OUTLINES.get_or_init(|| serde_json::from_str(include_str!("../../assets/crs/national-systems.json")).expect("the outlines of the national systems are built in"));
    let within = |rings: &[Vec<[f64; 2]>]| rings.iter().filter(|ring| in_polygon(lon, lat, ring)).count() % 2 == 1;
    outlines.iter().find(|(_, rings)| within(rings)).map(|(code, _)| code.as_str())
}

pub fn suggest(lon: f64, lat: f64) -> String {
    if in_netherlands(lon, lat) {
        return "EPSG:28992".into();
    }
    match national_system(lon, lat) {
        Some("EPSG:25832") => utm_etrs89(lon).into(),
        Some(code) => code.into(),
        None => utm_code_for(lon, lat),
    }
}

pub fn reaches(code: &str, lon: f64, lat: f64) -> bool {
    any_area(code, |a| a.contains(lon, lat))
}

pub fn comes_near(code: &str, lon: f64, lat: f64) -> bool {
    any_area(code, |a| a.within_one_width(lon, lat))
}

fn areas_of(code: &str) -> impl Iterator<Item = &'static Area> {
    let t = table();
    let ids = find(code).map_or("", |(_, crs)| t.horizontal(crs).areas);
    ids.split(',').filter_map(|a| a.parse::<usize>().ok()).filter_map(|a| t.areas.get(a))
}

pub(crate) fn area_at(code: &str, lon: f64, lat: f64) -> f64 {
    areas_of(code).filter(|a| a.contains(lon, lat)).map(Area::size).fold(f64::INFINITY, f64::min)
}

fn any_area(code: &str, holds: impl Fn(&Area) -> bool) -> bool {
    let mut areas = areas_of(code).peekable();
    areas.peek().is_none() || areas.any(holds)
}

pub fn known(code: &str) -> Option<CrsInfo> {
    let normalized = normalize(code);
    if let Some((key, crs)) = find(&normalized) {
        let t = table();
        let horizontal = t.horizontal(crs);
        let region = COMMON.iter().find(|(c, ..)| *c == key).map_or_else(|| t.area_name(crs), |(_, nl, en)| tr(nl, en)).to_string();
        let proj4 = match horizontal.kind {
            Kind::Geocentric => "+proj=geocent".into(),
            _ => horizontal.proj.to_string(),
        };
        return Some(CrsInfo { code: key.into(), name: crs.name.into(), region, proj4 });
    }
    registry().lock().unwrap().get(&normalized).map(|(info, _)| info.clone())
}

pub fn ensure(code: &str) -> Result<CrsInfo, String> {
    known(code).ok_or_else(|| {
        format!("{} · {}", normalize(code), tr(
            "Dit coördinatenstelsel staat niet in de ingebouwde EPSG- en ESRI-tabel. Kies het stelsel met een EPSG-code.",
            "This coordinate system is not in the built-in EPSG and ESRI table. Choose the system by its EPSG code."))
    })
}

pub fn known_frame(code: &str) -> Option<String> {
    if let Some((_, crs)) = find(code) {
        let t = table();
        let crs = t.horizontal(crs);
        return match crs.kind {
            Kind::Vertical => t.vertical_datums.get(crs.datum).map(|n| n.to_string()),
            _ => t.datums.get(crs.datum).map(|d| d.name.to_string()),
        };
    }
    registry().lock().unwrap().get(&normalize(code)).and_then(|(_, frame)| frame.clone())
}

fn name_key(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("_").to_uppercase()
}

fn state_plane_name(name: &str) -> Option<String> {
    let (zone, suffix) = name.strip_prefix("NAD_1983_StatePlane_")?.split_once("_FIPS_")?;
    let (_, unit) = suffix.split_once('_')?;
    let unit = match unit {
        "Feet" | "Ft_US" => "US Survey Foot",
        "Feet_Intl" | "Ft_Intl" => "International Foot",
        _ => return None,
    };
    Some(format!("NAD83 {} State Plane {unit}", zone.replace('_', " ")))
}

pub(super) const FILE_NAMES: &[(&str, &str)] = &[
    ("LL84", "EPSG:4326"),
    ("WGS84.PseudoMercator", "EPSG:3857"),
    ("Amersfoort.RD-New", RD_NEW),
    ("Belge72.Lambert72", "EPSG:31370"),
    ("BritishNatGrid", "EPSG:27700"),
    ("CH1903Plus.LV95", "EPSG:2056"),
    ("RGF93.Lambert-93", "EPSG:2154"),
    ("BELGE-LAMBERT-72", "EPSG:31370"),
    ("RD-NEW", RD_NEW),
    ("RD", RD_NEW),
    ("Rijksdriehoek", RD_NEW),
    ("Rijksdriehoeksstelsel", RD_NEW),
    ("Netherlands-RDNew", RD_NEW),
    ("RD/NAP", "EPSG:7415"),
    ("RD New + NAP", "EPSG:7415"),
    ("Amersfoort / RD New + NAP", "EPSG:7415"),
    ("Belgian Lambert 72 + TAW", "EPSG:6190"),
];

pub(crate) fn file_key(name: &str) -> String {
    name.split(|c: char| c.is_whitespace() || "-_+/,.".contains(c))
        .filter(|s| !s.eq_ignore_ascii_case("en") && !s.eq_ignore_ascii_case("and"))
        .collect::<String>().to_ascii_uppercase()
}

type NameEntry = (&'static str, &'static str);

fn name_entries(name: &str) -> &'static [NameEntry] {
    static INDEX: OnceLock<HashMap<String, Vec<NameEntry>>> = OnceLock::new();
    let t = table();
    let index = INDEX.get_or_init(|| {
        let mut index: HashMap<String, Vec<NameEntry>> = HashMap::new();
        let names = t.crs.iter().map(|(code, crs)| (crs.name, *code));
        for (name, code) in names.chain(t.aliases.iter().copied()) {
            if !t.crs.contains_key(code) { continue; }
            index.entry(name_key(name)).or_default().push((name, code));
            if let Some(plane) = state_plane_name(name) {
                index.entry(name_key(&plane)).or_default().push((name, code));
            }
        }
        index
    });
    let key = name_key(name);
    let lookup = |key: &str| index.get(key).or_else(|| index.get(key.strip_prefix("GCS_")?));
    lookup(&key).or_else(|| {
        (key.starts_with("NAD83_") && key.contains("_STATE_PLANE_")).then(|| lookup(&key.replace("_ZONE_", "_"))).flatten()
    }).map_or(&[], Vec::as_slice)
}

pub(crate) fn codes_for_name(name: &str) -> Vec<&'static str> {
    let name = name.trim();
    if let Some((label, id)) = name.strip_suffix(')').and_then(|n| n.rsplit_once('(')).filter(|(_, id)| is_code(id.trim())) {
        let Some((code, _)) = explicit_code(id.trim()).as_deref().and_then(find) else { return Vec::new() };
        let named = codes_for_name(label);
        return if named.is_empty() || named.contains(&code) { vec![code] } else { Vec::new() };
    }
    let t = table();
    let entries = name_entries(name);
    static SPELLINGS: OnceLock<HashMap<String, NameEntry>> = OnceLock::new();
    let spellings = SPELLINGS.get_or_init(|| FILE_NAMES.iter().map(|&(alias, code)| (file_key(alias), (alias, code))).collect());
    if let Some(&(alias, code)) = spellings.get(&file_key(name)) {
        if alias.eq_ignore_ascii_case(name) || !entries.iter().any(|(s, _)| s.eq_ignore_ascii_case(name)) {
            return vec![code];
        }
    }
    if entries.is_empty() { return Vec::new(); }
    let rank = |&(spelling, code): &NameEntry| {
        let c = &t.crs[code];
        (c.kind == Kind::Vertical, !spelling.eq_ignore_ascii_case(name), c.deprecated, c.three || c.kind == Kind::Geocentric, !c.name.eq_ignore_ascii_case(name))
    };
    let best = entries.iter().map(rank).min().unwrap();
    let mut codes: Vec<_> = entries.iter().filter(|e| rank(e) == best).map(|e| e.1).collect();
    let first = &t.crs[codes[0]];
    if first.deprecated && first.kind == Kind::Projected {
        codes.extend(entries.iter().filter_map(|&(_, code)| {
            let other = &t.crs[code];
            (!other.deprecated && other.kind == first.kind && other.datum == first.datum && other.proj != first.proj).then_some(code)
        }));
    }
    codes.sort_unstable();
    codes.dedup();
    codes
}

pub fn code_for_name(name: &str) -> Option<String> {
    let upper = name.trim().to_ascii_uppercase();
    for (prefix, base) in [("UTM84-", 32600), ("ETRS89.UTM-", 25800)] {
        if let Some(rest) = upper.strip_prefix(prefix) {
            let south = rest.ends_with('S');
            let zone = rest.strip_suffix(['N', 'S']).unwrap_or(rest).parse::<u32>().ok()?;
            if base == 25800 && (south || !(28..=37).contains(&zone)) { return None; }
            return (1..=60).contains(&zone).then(|| format!("EPSG:{}", base + zone + if south { 100 } else { 0 }));
        }
    }
    match codes_for_name(name).as_slice() {
        [one] => Some(one.to_string()),
        _ => None,
    }
}

pub(super) fn matching_projection(name: &str, preferred: String, wkt: &str, unit: Option<f64>) -> Option<String> {
    let stated = super::wkt::projection_for_comparison(wkt, &preferred);
    let Some(written) = stated.and_then(|terms| Projection::from_proj4(&terms, 1.0).ok()) else { return Some(preferred) };
    if displacement_in_metres(&preferred, &written, &preferred).is_none_or(|m| m <= 1.0) {
        return Some(preferred);
    }
    let (_, first) = find(&preferred)?;
    let t = table();
    let mut codes = name_entries(name.trim()).iter().chain(name_entries(first.name))
        .map(|&(_, code)| code)
        .filter(|&code| code != preferred && t.crs[code].kind == Kind::Projected)
        .collect::<Vec<_>>();
    codes.sort_unstable_by_key(|code| (t.crs[code].deprecated, t.crs[code].axes != first.axes, *code));
    codes.dedup();
    codes.into_iter().find(|&code| {
        unit.is_none_or(|m| counts_in(code, m))
            && displacement_in_metres(code, &written, &preferred).is_some_and(|m| m <= 0.01)
            && (t.crs[code].datum == first.datum || Transformer::build(code, "EPSG:4326").is_ok_and(|t| t.planned() != Accuracy::Unknown))
    }).map(str::to_owned)
}

fn displacement_in_metres(code: &str, written: &Projection, fallback_area: &str) -> Option<f64> {
    let named = Projection::from_proj4(&known(code)?.proj4, 1.0).ok()?;
    let region = if areas_of(code).next().is_some() { code } else { fallback_area };
    let mut largest = None;
    for area in areas_of(region) {
        for (x, y) in [(0.5, 0.5), (0.25, 0.25), (0.75, 0.75), (0.25, 0.75), (0.75, 0.25)] {
            let lon = (area.w + x * area.width() + 180.0).rem_euclid(360.0) - 180.0;
            let grid = named.forward([lon, area.s + y * (area.n - area.s)]).ok()?;
            let a = named.inverse(grid).ok()?;
            let distance = match written.inverse(grid) {
                Ok(b) if b.iter().all(|v| v.is_finite()) => metres_apart(a, super::globe::beside(a, b)),
                _ => {
                    let [x, y] = written.forward(a).ok()?;
                    (grid[0] - x).hypot(grid[1] - y) * metres_per_unit(code)?
                }
            };
            if !distance.is_finite() {
                return None;
            }
            largest = Some(distance.max(largest.unwrap_or_default()));
        }
    }
    largest
}

pub(crate) fn same_plane(a: &str, b: &str, points: impl Iterator<Item = XY>) -> bool {
    if a == b { return true; }
    if let (Some((_, a)), Some((_, b))) = (find(a), find(b)) {
        return a.kind == Kind::Projected && b.kind == Kind::Projected && a.datum == b.datum && !a.proj.is_empty() && a.proj == b.proj;
    }
    let unit = plane_unit_in_metres(a);
    if !counts_in(b, unit) || known_frame(a).zip(known_frame(b)).is_none_or(|(x, y)| x != y) { return false; }
    let (Ok(from), Ok(to)) = (Projection::of(a), Projection::of(b)) else { return false };
    let mut points = points.peekable();
    points.peek().is_some() && points.all(|p| {
        from.inverse(p.map(|v| v / unit)).and_then(|ll| to.forward(ll)).is_ok_and(|q| {
            (p[0] - q[0] * unit).hypot(p[1] - q[1] * unit) < 0.001
        })
    })
}

pub(crate) fn covers_metres(code: &str, mut points: impl Iterator<Item = XY>) -> bool {
    let Ok(projection) = Projection::of(code) else { return true };
    let unit = plane_unit_in_metres(code);
    points.all(|p| projection.inverse(p.map(|x| x / unit)).is_ok_and(|[x, y]| reaches(code, x, y)))
}

pub(crate) fn height_code(input: &str) -> Option<String> {
    let name = input.trim();
    let digits = name.split_once(':').filter(|_| is_code(name)).map_or(name, |(_, digits)| digits);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        let code = normalize(name);
        return is_vertical(&code).then_some(code);
    }
    static NAMES: OnceLock<HashMap<String, Option<&'static str>>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let mut names = HashMap::new();
        for (&code, c) in &table().crs {
            if c.kind != Kind::Vertical || c.axes != "u" || c.deprecated || !code.starts_with("EPSG:") { continue; }
            for label in [Some(c.name), c.name.strip_suffix(" height")].into_iter().flatten() {
                names.entry(label.to_lowercase()).and_modify(|entry| *entry = None).or_insert(Some(code));
            }
        }
        names
    });
    names.get(&name.to_lowercase()).copied().flatten().map(str::to_owned)
}

pub(crate) fn height_systems(lon: f64, lat: f64) -> Vec<&'static str> {
    let local = suggest(lon, lat);
    let paired: Vec<_> = table().crs.values().filter(|c| !c.deprecated && c.horizontal == local).filter_map(|c| c.vertical).collect();
    let mut codes = table().crs.iter().filter_map(|(&code, c)| {
        if c.kind != Kind::Vertical || c.axes != "u" || c.deprecated || !code.starts_with("EPSG:") { return None; }
        let area = area_at(code, lon, lat);
        area.is_finite().then_some((code, area))
    }).collect::<Vec<_>>();
    codes.sort_by(|(a, x), (b, y)| paired.contains(b).cmp(&paired.contains(a)).then(x.total_cmp(y)).then(a.cmp(b)));
    codes.into_iter().map(|(code, _)| code).collect()
}

pub(crate) fn planes_on(datum: &str) -> Vec<&'static str> {
    let Some((_, base)) = find(datum) else { return Vec::new() };
    if base.kind != Kind::Geographic { return Vec::new(); }
    let mut codes: Vec<_> = table().crs.iter().filter_map(|(&code, c)| {
        (c.kind == Kind::Projected && !c.deprecated && c.datum == base.datum).then_some(code)
    }).collect();
    codes.sort_unstable();
    codes
}

pub fn is_web_mercator(code: &str) -> bool {
    matches!(normalize(code).as_str(), "EPSG:3857" | "EPSG:900913" | "EPSG:3785" | "EPSG:102100" | "EPSG:102113" | "ESRI:102100" | "ESRI:102113")
}

pub fn supported(code: &str) -> bool {
    Projection::of(&normalize(code)).is_ok()
}

pub fn in_metres(code: &str) -> Result<bool, String> {
    Ok(proj4_in_metres(&ensure(code)?.proj4))
}

fn proj4_in_metres(proj4: &str) -> bool {
    let mut units = None;
    for t in proj4.split_whitespace() {
        if t == "+proj=longlat" || t == "+proj=latlong" || t == "+proj=geocent" || t.starts_with("+to_meter=") {
            return false;
        }
        units = t.strip_prefix("+units=").or(units);
    }
    !proj4.is_empty() && units.is_none_or(|u| u == "m")
}

pub fn northing_first(code: &str) -> bool {
    if is_crs84(code) {
        return false;
    }
    let Some((_, crs)) = find(code) else { return is_geographic(code) };
    let crs = table().horizontal(crs);
    let mut axes = crs.axes.chars();
    matches!(axes.next(), Some('n' | 's')) && matches!(axes.next(), Some('e' | 'w')) && !crs.proj.contains("+axis=")
}

pub fn is_geographic(code: &str) -> bool {
    known(code).is_some_and(|i| i.proj4.contains("+proj=longlat") || i.proj4.contains("+proj=latlong"))
}

pub fn step_in_metres(code: &str, at: [f64; 2], north_first: bool) -> [f64; 2] {
    const RADIUS: f64 = 6_378_137.0;
    const FLATTENED: f64 = 0.006_694_38;
    if !is_geographic(code) {
        return [1.0, 1.0];
    }
    let radians = find(code).map_or(1.0, |(_, crs)| table().horizontal(crs).degrees_per_unit).to_radians();
    let latitude = at[usize::from(!north_first)] * radians;
    let round = 1.0 - FLATTENED * latitude.sin().powi(2);
    let north = radians * RADIUS * (1.0 - FLATTENED) / round.powf(1.5);
    let east = radians * RADIUS / round.sqrt() * latitude.cos();
    if north_first { [north, east] } else { [east, north] }
}

fn half_steps_in_metres(steps: [f64; 2], latitude: f64, code: &str) -> f64 {
    let Some(per_unit) = metres_per_unit(code) else { return 0.0 };
    let across = if is_geographic(code) { latitude.to_radians().cos().abs() } else { 1.0 };
    (steps[0] / 2.0 * per_unit * across).hypot(steps[1] / 2.0 * per_unit)
}

fn step_of(decimals: usize) -> f64 {
    10f64.powi(-(decimals.min(300) as i32))
}

const MOST_DECIMALS: usize = 17;
const LOST_IN_CALCULATION: f64 = 4.0 * f64::EPSILON;

fn written_with(decimals: usize, value: f64) -> bool {
    let scale = 10f64.powi(decimals as i32);
    ((value * scale).round() / scale - value).abs() <= value.abs() * LOST_IN_CALCULATION
}

pub fn decimals_with(so_far: usize, p: XY) -> usize {
    p.into_iter().filter(|v| v.is_finite()).fold(so_far, |found, v| (found..MOST_DECIMALS).find(|decimals| written_with(*decimals, v)).unwrap_or(MOST_DECIMALS))
}

pub fn written_to(decimals: usize, at: XY, code: &str) -> f64 {
    half_steps_in_metres([step_of(decimals); 2], at[1], code)
}

pub fn rounding(points: &[XY], code: &str) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let written = step_of(points.iter().fold(0, |found, p| decimals_with(found, *p)));
    let stored = |axis: usize| {
        let values = || points.iter().map(move |p| p[axis]).filter(|v| v.is_finite());
        let single = values().all(|v| (v as f32).to_string().parse::<f64>() == Ok(v));
        let largest = values().map(|v| (v as f32).abs()).fold(0f32, f32::max);
        if single { (f32::from_bits(largest.to_bits() + 1) - largest) as f64 } else { 0.0 }
    };
    let middle = points.iter().map(|p| p[1]).sum::<f64>() / points.len() as f64;
    half_steps_in_metres([0, 1].map(|axis| written.max(stored(axis))), middle, code)
}

pub fn plane_unit_in_metres(code: &str) -> f64 {
    thread_local! { static LAST_KNOWN: std::cell::RefCell<Option<(String, f64)>> = const { std::cell::RefCell::new(None) }; }
    LAST_KNOWN.with_borrow_mut(|last| match last {
        Some((of, unit)) if of == code => *unit,
        _ => {
            let unit = metres_per_unit(code).filter(|m| *m > 0.0 && !is_geographic(code)).unwrap_or(1.0);
            if known(code).is_some() {
                *last = Some((code.to_string(), unit));
            }
            unit
        }
    })
}

pub(crate) fn vertical_part(code: &str) -> Option<&'static str> {
    find(code)?.1.vertical
}

pub fn stated_height_unit(system: &str) -> Option<f64> {
    find(system)?.1.metres_per_height_unit
}

#[derive(Clone)]
pub struct HeightUnit {
    pub metres: f64,
    guess: Option<Guess>,
}

#[derive(Clone)]
enum Guess {
    E57InFeet,
    NothingStated,
    NotKnown(String),
    MeasuredHeightNotKnown(String),
}

impl HeightUnit {
    pub const METRE: HeightUnit = HeightUnit { metres: 1.0, guess: None };

    pub(crate) fn e57(crs: &str) -> HeightUnit {
        let feet = (plane_unit_in_metres(crs) - 0.3048).abs() < 1e-4;
        HeightUnit { metres: 1.0, guess: feet.then_some(Guess::E57InFeet) }
    }

    pub fn in_file(stated: Option<Stated>, crs: &str) -> HeightUnit {
        const AS_GOOD_AS_A_METRE: f64 = 1e-4;
        let plane = plane_unit_in_metres(crs);
        let plane = if (plane - 1.0).abs() < AS_GOOD_AS_A_METRE { 1.0 } else { plane };
        match units::known_first(stated, || stated_height_unit(crs).map(Stated::Metres)) {
            Some(Stated::Metres(metres)) => HeightUnit { metres, guess: None },
            Some(Stated::Unknown(name)) => HeightUnit { metres: plane, guess: Some(Guess::NotKnown(name)) },
            None => HeightUnit { metres: plane, guess: (plane != 1.0).then_some(Guess::NothingStated) },
        }
    }

    pub fn for_measured_height_in(&self, unknown: &str) -> HeightUnit {
        HeightUnit { metres: self.metres, guess: Some(Guess::MeasuredHeightNotKnown(unknown.to_owned())) }
    }

    pub fn assumption(&self) -> Option<String> {
        let unit = if self.metres == 1.0 {
            tr("meter", "metres").to_owned()
        } else if (self.metres - 0.3048).abs() < 1e-4 {
            tr("voet", "feet").to_owned()
        } else {
            format!("{} {} m", tr("eenheden van", "units of"), (self.metres * 1e4).round() / 1e4)
        };
        Some(match self.guess.as_ref()? {
            Guess::E57InFeet => tr("E57 wordt volgens de norm in meters gelezen, dus exporteer dit bestand opnieuw in meters als het in voet staat.", "E57 is read in metres as the standard specifies, so export this file again in metres if it is in feet.").into(),
            Guess::NothingStated => format!("{} {unit}{}", tr("Het bestand vermeldt geen hoogte-eenheid; gelezen in", "The file does not state its height unit; read in"), tr(", zoals de coördinaten.", ", like its coordinates.")),
            Guess::NotKnown(name) => format!("{} «{name}»{} {unit}.", tr("Onbekende hoogte-eenheid in het bestand:", "Unknown height unit in the file:"), tr("; gelezen in", "; read in")),
            Guess::MeasuredHeightNotKnown(name) => format!("{} «{name}»{} {unit}.", tr("Onbekende eenheid van een gemeten hoogte in het bestand:", "Unknown unit of a measured height in the file:"), tr("; gelezen in", "; read in")),
        })
    }
}

pub(crate) const METRES_PER_DEGREE: f64 = 6_378_137.0 * std::f64::consts::TAU / 360.0;

pub(crate) fn counts_in(code: &str, metres: f64) -> bool {
    const LESS_THAN_BETWEEN_THE_TWO_KINDS_OF_FOOT: f64 = 1.0e-7;
    metres_per_unit(code).is_some_and(|its| (its / metres - 1.0).abs() < LESS_THAN_BETWEEN_THE_TWO_KINDS_OF_FOOT)
}

pub fn metres_per_unit(code: &str) -> Option<f64> {
    let info = known(code)?;
    if info.proj4.contains("+proj=longlat") || info.proj4.contains("+proj=latlong") {
        let degrees = find(code).map_or(1.0, |(_, crs)| table().horizontal(crs).degrees_per_unit);
        return Some(METRES_PER_DEGREE * degrees);
    }
    let param = |key: &str| info.proj4.split_whitespace().find_map(|p| p.strip_prefix(key));
    if let Some(factor) = param("+to_meter=") {
        let factor = match factor.split_once('/') {
            Some((a, b)) => a.parse::<f64>().ok()? / b.parse::<f64>().ok()?,
            None => factor.parse().ok()?,
        };
        return (factor.is_finite() && factor > 0.0).then_some(factor);
    }
    Some(match param("+units=").unwrap_or("m") {
        "m" => 1.0,
        "km" => 1000.0,
        "dm" => 0.1,
        "cm" => 0.01,
        "mm" => 0.001,
        "ft" => 0.3048,
        "us-ft" => 1200.0 / 3937.0,
        "yd" => 0.9144,
        "us-yd" => 3600.0 / 3937.0,
        "ch" => 20.1168,
        "us-ch" => 79200.0 / 3937.0,
        "link" => 0.201168,
        "mi" => 1609.344,
        "us-mi" => 6336000.0 / 3937.0,
        "in" => 0.0254,
        "us-in" => 100.0 / 3937.0,
        "fath" => 1.8288,
        "kmi" => 1852.0,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Accuracy {
    Exact,
    Within(f64),
    Unknown,
}

impl Accuracy {
    fn of(metres: Option<f64>) -> Self {
        match metres {
            Some(m) if m <= 0.0 => Accuracy::Exact,
            Some(m) if m.is_finite() => Accuracy::Within(m),
            _ => Accuracy::Unknown,
        }
    }

    pub fn metres(self) -> f64 {
        match self {
            Accuracy::Exact => 0.0,
            Accuracy::Within(m) => m,
            Accuracy::Unknown => f64::INFINITY,
        }
    }

    fn at_least(self, metres: f64) -> Accuracy {
        if metres > self.metres() { Accuracy::of(Some(metres)) } else { self }
    }

    fn plus(self, other: Accuracy) -> Accuracy {
        Accuracy::of(Some(self.metres() + other.metres()))
    }

    pub fn describe(self) -> String {
        match self {
            Accuracy::Exact => tr("exact", "exact").into(),
            Accuracy::Within(m) => format!("{} {}", tr("binnen ongeveer", "within about"), length(m)),
            Accuracy::Unknown => tr("nauwkeurigheid onbekend", "accuracy unknown").into(),
        }
    }
}

fn length(m: f64) -> String {
    let trim = |v: f64| format!("{v:.1}").trim_end_matches(".0").to_string();
    if m >= 1.0 {
        format!("{} m", trim(m))
    } else if m >= 0.01 {
        format!("{} cm", trim(m * 100.0))
    } else {
        format!("{} mm", trim(m * 1000.0).max("1".into()))
    }
}

pub(super) enum Projection {
    Geographic { degrees_per_unit: f64 },
    Rd,
    Proj { proj: Proj, geographic: Proj, degrees_per_unit: Option<f64> },
}

fn ellipsoid_of(proj: &str) -> String {
    proj.split_whitespace()
        .filter(|t| ["+ellps=", "+a=", "+b=", "+rf=", "+f=", "+R=", "+es=", "+e="].iter().any(|k| t.starts_with(k)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn without_datum(proj: &str) -> String {
    proj.split_whitespace()
        .filter(|t| !["+towgs84=", "+nadgrids=", "+datum=", "+no_defs", "+type="].iter().any(|k| t.starts_with(k)))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Projection {
    pub(super) fn of(code: &str) -> Result<Projection, String> {
        let unsupported = |e: String| format!("{code} · {} · {e}", tr("Deze projectie kan nog niet worden omgerekend", "This projection cannot be converted yet"));
        let proj4 = match find(code) {
            Some((key, crs)) => {
                let t = table();
                let horizontal = t.horizontal(crs);
                match horizontal.kind {
                    Kind::Geocentric => return Err(format!("{code} · {}", tr(
                        "Een geocentrisch stelsel (X, Y, Z vanaf het middelpunt van de aarde) geeft geen ligging met twee coördinaten. Vraag de punten aan in lengte- en breedtegraad of in het projectstelsel.",
                        "A geocentric CRS (X, Y, Z from the centre of the earth) gives no position with two coordinates. Ask for the points in longitude and latitude or in the project CRS."))),
                    Kind::Vertical => return Err(format!("{code} · {}", tr(
                        "Een hoogtestelsel geeft alleen hoogten, geen ligging.",
                        "A vertical CRS gives heights only, no position."))),
                    _ => {}
                }
                if key == RD_NEW || horizontal.proj == t.crs.get(RD_NEW).map_or("", |c| c.proj) {
                    return Ok(Projection::Rd);
                }
                if horizontal.proj.is_empty() {
                    return Err(unsupported(tr("geen definitie", "no definition").into()));
                }
                return Projection::from_proj4(horizontal.proj, horizontal.degrees_per_unit).map_err(unsupported);
            }
            None => ensure(code)?.proj4,
        };
        Projection::from_proj4(&proj4, 1.0).map_err(unsupported)
    }

    fn from_proj4(proj4: &str, degrees_per_unit: f64) -> Result<Projection, String> {
        let proj4 = without_datum(proj4);
        let latlong = proj4.contains("+proj=longlat") || proj4.contains("+proj=latlong");
        if !(degrees_per_unit.is_finite() && degrees_per_unit > 0.0) {
            return Err(tr("onbekende hoekeenheid", "unknown angular unit").into());
        }
        if latlong && !proj4.contains("+pm=") && !proj4.contains("+axis=") {
            return Ok(Projection::Geographic { degrees_per_unit });
        }
        if proj4.contains("+proj=eqc") && !proj4.contains("+R=") {
            return Err(tr("de rechthoekige projectie op een ellipsoïde", "the equidistant cylindrical projection on an ellipsoid").into());
        }
        let proj = Proj::from_proj_string(&proj4).map_err(|e| e.to_string())?;
        if !proj.has_inverse() || !proj.has_forward() {
            return Err(tr("geen omkering", "no inverse").into());
        }
        let geographic = Proj::from_proj_string(&format!("+proj=longlat {}", ellipsoid_of(&proj4))).map_err(|e| e.to_string())?;
        Ok(Projection::Proj { proj, geographic, degrees_per_unit: latlong.then_some(degrees_per_unit) })
    }

    pub(super) fn inverse(&self, p: XY) -> Result<XY, String> {
        match self {
            Projection::Geographic { degrees_per_unit } => Ok(p.map(|v| v * degrees_per_unit)),
            Projection::Rd => {
                let (lat, lon) = super::rdnap::rd_to_bessel(p[0], p[1]);
                Ok([lon, lat])
            }
            Projection::Proj { proj, geographic, degrees_per_unit } => {
                let mut pt = match degrees_per_unit {
                    Some(d) => ((p[0] * d).to_radians(), (p[1] * d).to_radians(), 0.0),
                    None => (p[0], p[1], 0.0),
                };
                proj4rs::transform::transform(proj, geographic, &mut pt).map_err(|e| e.to_string())?;
                Ok([pt.0.to_degrees(), pt.1.to_degrees()])
            }
        }
    }

    pub(super) fn forward(&self, ll: XY) -> Result<XY, String> {
        match self {
            Projection::Geographic { degrees_per_unit } => Ok(ll.map(|v| v / degrees_per_unit)),
            Projection::Rd => Ok(super::rdnap::bessel_to_rd(ll[1], ll[0])),
            Projection::Proj { proj, geographic, degrees_per_unit } => {
                let mut pt = (ll[0].to_radians(), ll[1].to_radians(), 0.0);
                proj4rs::transform::transform(geographic, proj, &mut pt).map_err(|e| e.to_string())?;
                Ok(match degrees_per_unit {
                    Some(d) => [pt.0.to_degrees() / d, pt.1.to_degrees() / d],
                    None => [pt.0, pt.1],
                })
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Leg {
    op: usize,
    forward: bool,
}

struct Path {
    legs: Vec<Leg>,
    named: Vec<usize>,
    accuracy: Accuracy,
    size: f64,
    grids: Vec<&'static str>,
}

impl Path {
    fn contains(&self, t: &Table, lon: f64, lat: f64) -> bool {
        self.named.iter().all(|&op| t.ops[op].contains(t, lon, lat))
    }

    fn official_in(&self, t: &Table, territory: &str) -> bool {
        self.grids.iter().all(|file| file.starts_with(territory) || !t.has_its_own_grids(file))
    }

    fn run(&self, t: &Table, ll: XY) -> Result<XY, String> {
        self.legs.iter().try_fold(ll, |ll, &leg| run(t, leg, ll))
    }

    fn follows_grids_of(&self, territory: &str) -> bool {
        self.grids.iter().any(|file| file.starts_with(territory))
    }

    fn admitted_outside_its_grids(&self, t: &Table) -> f64 {
        self.legs.iter().map(|leg| &t.ops[leg.op]).filter(|op| !matches!(op.method, Method::Grid { .. })).map(|op| Accuracy::of(op.accuracy).metres()).sum()
    }

    fn steps(&self, t: &Table) -> usize {
        self.legs.iter().filter(|l| match t.ops[l.op].method {
            Method::Identity => false,
            Method::Helmert { t, rotation: m, s, .. } => t != [0.0; 3] || m != rotation([0.0; 3], false) || s != 0.0,
            _ => true,
        }).count()
    }

    fn old_grids(&self, t: &Table) -> usize {
        self.legs.iter().filter(|leg| t.ops[leg.op].has_a_successor).count()
    }

    fn name(&self, t: &Table) -> Vec<&'static str> {
        self.named.iter().map(|&op| t.ops[op].name).collect()
    }
}

fn geocentric(lon: f64, lat: f64, a: f64, rf: f64) -> [f64; 3] {
    let f = if rf == 0.0 { 0.0 } else { 1.0 / rf };
    let e2 = f * (2.0 - f);
    let (lam, phi) = (lon.to_radians(), lat.to_radians());
    let n = a / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    [n * phi.cos() * lam.cos(), n * phi.cos() * lam.sin(), n * (1.0 - e2) * phi.sin()]
}

fn geodetic(p: [f64; 3], a: f64, rf: f64) -> XY {
    let f = if rf == 0.0 { 0.0 } else { 1.0 / rf };
    let (e2, b) = (f * (2.0 - f), a * (1.0 - f));
    let ep2 = if b > 0.0 { (a * a - b * b) / (b * b) } else { 0.0 };
    let r = p[0].hypot(p[1]);
    let theta = (p[2] * a).atan2(r * b);
    let lat = (p[2] + ep2 * b * theta.sin().powi(3)).atan2(r - e2 * a * theta.cos().powi(3));
    [p[1].atan2(p[0]).to_degrees(), lat.to_degrees()]
}

fn rotation([x, y, z]: [f64; 3], full: bool) -> [[f64; 3]; 3] {
    if !full {
        return [[1.0, -z, y], [z, 1.0, -x], [-y, x, 1.0]];
    }
    let [(sx, cx), (sy, cy), (sz, cz)] = [x, y, z].map(f64::sin_cos);
    [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ]
}

fn helmert(p: [f64; 3], t: [f64; 3], m: [[f64; 3]; 3], s: f64, pivot: [f64; 3], forward: bool) -> [f64; 3] {
    let k = 1.0 + s;
    if forward {
        let q = [p[0] - pivot[0], p[1] - pivot[1], p[2] - pivot[2]];
        std::array::from_fn(|i| t[i] + pivot[i] + k * (m[i][0] * q[0] + m[i][1] * q[1] + m[i][2] * q[2]))
    } else {
        let q = [p[0] - t[0] - pivot[0], p[1] - t[1] - pivot[1], p[2] - t[2] - pivot[2]];
        std::array::from_fn(|i| pivot[i] + (m[0][i] * q[0] + m[1][i] * q[1] + m[2][i] * q[2]) / k)
    }
}

fn run(t: &Table, leg: Leg, ll: XY) -> Result<XY, String> {
    let op = &t.ops[leg.op];
    let (from, to) = if leg.forward { (op.source, op.target) } else { (op.target, op.source) };
    match &op.method {
        Method::Helmert { t: shift, rotation, s, pivot } => {
            let (Some(a), Some(b)) = (t.datums.get(from), t.datums.get(to)) else { return Err(format!("{}: datum", op.code)) };
            let p = geocentric(ll[0], ll[1], a.a, a.rf);
            Ok(geodetic(helmert(p, *shift, *rotation, *s, pivot.unwrap_or_default(), leg.forward), b.a, b.rf))
        }
        Method::Grid { file, inverse } => {
            let grid = loaded_grid(file).ok_or_else(|| format!("{file}: {}", tr("correctiegrid niet geladen", "correction grid not loaded")))?;
            let shifted = if leg.forward != *inverse { grid.forward(ll) } else { grid.inverse(ll) };
            shifted.ok_or_else(|| format!("{file}: {}", tr("punt buiten het correctiegrid", "point outside the correction grid")))
        }
        Method::Rdnap => {
            if leg.forward {
                let (lat, lon) = super::rdnap::bessel_to_etrs89(ll[1], ll[0]);
                Ok([lon, lat])
            } else {
                let (lat, lon) = super::rdnap::etrs89_to_bessel(ll[1], ll[0]);
                Ok([lon, lat])
            }
        }
        Method::Identity => Ok(ll),
        Method::Offsets { lat, lon } => {
            let sign = if leg.forward { 1.0 } else { -1.0 };
            Ok([ll[0] + sign * lon, ll[1] + sign * lat])
        }
        Method::Chain(_) => Err(format!("{}: chain", op.code)),
    }
}

fn without_extension(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(name, _)| name)
}

fn grid_dir() -> PathBuf {
    super::servers::config_dir().join("proj-grids")
}

enum Download {
    Running(Arc<Progress>),
    Failed { error: String, at: Instant },
}

struct Progress {
    bytes: AtomicU64,
    total: AtomicU64,
    moved: Mutex<Instant>,
}

impl Progress {
    fn new() -> Arc<Progress> {
        Arc::new(Progress { bytes: AtomicU64::new(0), total: AtomicU64::new(0), moved: Mutex::new(Instant::now()) })
    }

    fn moved(&self, bytes: u64, total: Option<u64>) {
        self.bytes.store(bytes, Ordering::Relaxed);
        self.total.store(total.unwrap_or(0), Ordering::Relaxed);
        *self.moved.lock().unwrap() = Instant::now();
    }

    fn stalled(&self) -> bool {
        self.moved.lock().unwrap().elapsed() > DOWNLOAD_IDLE_LIMIT
    }

    fn describe(&self) -> String {
        let (bytes, total) = (self.bytes.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed));
        let mb = |b: u64| format!("{:.1}", b as f64 / 1e6);
        if total > 0 { format!("{} / {} MB", mb(bytes), mb(total)) } else { format!("{} MB", mb(bytes)) }
    }
}

enum GridNews {
    Arrived,
    Running,
    Failed(String),
}

fn shift_grids() -> &'static Mutex<HashMap<&'static str, Arc<ShiftGrid>>> {
    static GRIDS: OnceLock<Mutex<HashMap<&'static str, Arc<ShiftGrid>>>> = OnceLock::new();
    GRIDS.get_or_init(Default::default)
}

fn downloads() -> &'static Mutex<HashMap<&'static str, Download>> {
    static DOWNLOADS: OnceLock<Mutex<HashMap<&'static str, Download>>> = OnceLock::new();
    DOWNLOADS.get_or_init(Default::default)
}

fn loaded_grid(file: &str) -> Option<Arc<ShiftGrid>> {
    shift_grids().lock().unwrap().get(file).cloned()
}

fn read_grid(file: &'static str, path: &std::path::Path) -> Result<ShiftGrid, String> {
    std::panic::catch_unwind(|| ShiftGrid::open(file, path))
        .unwrap_or_else(|_| Err(tr("onleesbaar", "unreadable").to_string()))
        .map_err(|e| format!("{file}: {e}"))
}

fn grid_available(file: &'static str) -> bool {
    if file == RDNAP_GRID {
        return super::rdnap::grids().is_some();
    }
    if loaded_grid(file).is_some() {
        return true;
    }
    match (!cfg!(test)).then(|| read_grid(file, &grid_dir().join(file)).ok()).flatten() {
        Some(grid) => {
            shift_grids().lock().unwrap().insert(file, Arc::new(grid));
            true
        }
        None => false,
    }
}

enum Fetched {
    File(ShiftGrid),
    Rdnap(super::rdnap::Package),
}

impl Fetched {
    fn install(self, file: &'static str) -> Result<(), String> {
        match self {
            Fetched::Rdnap(package) => package.install(),
            Fetched::File(grid) => {
                let grid = grid.install(grid_dir().join(file))?;
                shift_grids().lock().unwrap().insert(file, Arc::new(grid));
                Ok(())
            }
        }
    }

    fn discard(self) {
        if let Fetched::File(grid) = self {
            grid.discard();
        }
    }
}

fn is_current(downloads: &HashMap<&'static str, Download>, file: &'static str, attempt: &Arc<Progress>) -> bool {
    matches!(downloads.get(file), Some(Download::Running(running)) if Arc::ptr_eq(running, attempt))
}

fn start_download(file: &'static str, since: Option<Instant>) -> Result<Option<Arc<Progress>>, String> {
    let mut downloads = downloads().lock().unwrap();
    if grid_available(file) {
        return Ok(None);
    }
    match downloads.get(file) {
        Some(Download::Running(running)) if !running.stalled() => return Ok(Some(running.clone())),
        Some(Download::Failed { error, at }) if since.is_none_or(|start| *at >= start) => return Err(error.clone()),
        _ => {}
    }
    let attempt = Progress::new();
    downloads.insert(file, Download::Running(attempt.clone()));
    let running = attempt.clone();
    std::thread::spawn(move || download_grid(file, &running));
    Ok(Some(attempt))
}

fn download_grid(file: &'static str, attempt: &Arc<Progress>) {
    let wanted = |bytes, total| {
        attempt.moved(bytes, total);
        is_current(&downloads().lock().unwrap(), file, attempt)
    };
    let fetched = fetch(file, &wanted);
    let mut downloads = downloads().lock().unwrap();
    if !is_current(&downloads, file, attempt) {
        if let Ok(grid) = fetched {
            grid.discard();
        }
        return;
    }
    match fetched.and_then(|fetched| fetched.install(file)) {
        Ok(()) => downloads.remove(file),
        Err(error) => downloads.insert(file, Download::Failed { error, at: Instant::now() }),
    };
}

fn fetch(file: &'static str, wanted: &dyn Fn(u64, Option<u64>) -> bool) -> Result<Fetched, String> {
    if file == RDNAP_GRID {
        return super::rdnap::download_package(wanted).map(Fetched::Rdnap);
    }
    static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    let url = table().grids.get(file).map_or_else(|| format!("https://cdn.proj.org/{file}"), |url| url.to_string());
    let body = super::http::download(&url, wanted)?;
    std::fs::create_dir_all(grid_dir()).map_err(|e| e.to_string())?;
    let part = grid_dir().join(format!("{file}.{}-{}.part", std::process::id(), ATTEMPTS.fetch_add(1, Ordering::Relaxed)));
    let saved = std::fs::write(&part, body).map_err(|e| e.to_string());
    saved.and_then(|_| read_grid(file, &part)).map(Fetched::File).inspect_err(|_| {
        let _ = std::fs::remove_file(part);
    })
}

fn prefetch_grid(file: &'static str, since: Option<Instant>) {
    if !cfg!(test) {
        let _ = start_download(file, since);
    }
}

fn announce(started: Vec<Arc<Progress>>) {
    const SIZES_ARRIVE_WITHIN: Duration = Duration::from_secs(5);
    if cfg!(test) || started.is_empty() {
        return;
    }
    let asked = Instant::now();
    let sizes = || started.iter().map(|p| p.total.load(Ordering::Relaxed)).collect::<Vec<_>>();
    while sizes().contains(&0) && asked.elapsed() < SIZES_ARRIVE_WITHIN {
        std::thread::sleep(Duration::from_millis(50));
    }
    let sizes = sizes();
    let size = if sizes.contains(&0) { String::new() } else { format!(" ({:.1} MB)", sizes.iter().sum::<u64>() as f64 / 1e6) };
    crate::bridge::push_info(&format!("{}{size}. {}",
        tr("Voor de juiste plek in dit project wordt een officieel correctiegrid opgehaald", "The right position in this project needs an official correction grid, which is being downloaded"),
        tr("Dat gebeurt één keer; het blijft op deze computer staan.", "This happens once; it stays on this computer.")));
}

fn await_grid(file: &'static str, since: Option<Instant>) -> Result<(), String> {
    if cfg!(test) {
        return grid_available(file).then_some(()).ok_or_else(|| file.to_string());
    }
    let Some(attempt) = start_download(file, since)? else { return Ok(()) };
    let name = without_extension(file);
    let mut told = Instant::now();
    crate::bridge::push_info(&format!("{} {name} …", tr("Correctiegrid ophalen:", "Downloading correction grid:")));
    loop {
        {
            let mut downloads = downloads().lock().unwrap();
            match downloads.get(file) {
                Some(Download::Failed { error, .. }) => return Err(error.clone()),
                None => return grid_available(file).then_some(()).ok_or_else(|| format!("{file}: {}", tr("onleesbaar", "unreadable"))),
                Some(Download::Running(running)) if !Arc::ptr_eq(running, &attempt) || running.stalled() => {
                    let error = format!("{} {} s", tr("geen gegevens meer ontvangen in", "no data received for"), DOWNLOAD_IDLE_LIMIT.as_secs());
                    if Arc::ptr_eq(running, &attempt) {
                        downloads.insert(file, Download::Failed { error: error.clone(), at: Instant::now() });
                    }
                    return Err(error);
                }
                _ => {}
            }
        }
        if told.elapsed() >= Duration::from_secs(5) {
            told = Instant::now();
            crate::bridge::push_info(&format!("{} {name}: {}", tr("Correctiegrid ophalen:", "Downloading correction grid:"), attempt.describe()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) fn height_grid(file: &'static str, since: Option<Instant>) -> Result<Arc<ShiftGrid>, String> {
    if let Some(grid) = loaded_grid(file) {
        return Ok(grid);
    }
    await_grid(file, since)?;
    loaded_grid(file).ok_or_else(|| file.to_string())
}

#[cfg(test)]
pub(crate) fn keep_grid(file: &'static str, path: &std::path::Path) {
    shift_grids().lock().unwrap().insert(file, Arc::new(read_grid(file, path).unwrap()));
}

fn grid_news(file: &'static str) -> GridNews {
    if grid_available(file) {
        return GridNews::Arrived;
    }
    match downloads().lock().unwrap().get(file) {
        Some(Download::Failed { error, .. }) => GridNews::Failed(error.clone()),
        _ => GridNews::Running,
    }
}

#[derive(Clone, Copy)]
struct Towgs84 {
    a: f64,
    rf: f64,
    t: [f64; 3],
    r: [f64; 3],
    s: f64,
}

impl Towgs84 {
    fn of(proj4: &str) -> Option<Towgs84> {
        let values: Vec<f64> = proj4.split_whitespace().find_map(|t| t.strip_prefix("+towgs84="))?
            .split(',').map(|v| v.trim().parse().ok()).collect::<Option<_>>()?;
        if values.len() != 3 && values.len() != 7 {
            return None;
        }
        let (a, b) = Proj::from_proj_string(&format!("+proj=longlat {}", ellipsoid_of(proj4))).ok()?.ellipse_parameters();
        let v = |i: usize| values.get(i).copied().unwrap_or(0.0);
        Some(Towgs84 {
            a,
            rf: if a == b { 0.0 } else { a / (a - b) },
            t: [v(0), v(1), v(2)],
            r: [v(3), v(4), v(5)].map(|arcsec| (arcsec / 3600.0).to_radians()),
            s: v(6) * 1e-6,
        })
    }

    fn apply(&self, ll: XY, to_wgs84: bool) -> XY {
        let wgs84 = table().datums.get(WGS84_DATUM).map_or((6_378_137.0, 298.257_223_563), |d| (d.a, d.rf));
        let ((a, rf), (b, brf)) = if to_wgs84 { ((self.a, self.rf), wgs84) } else { (wgs84, (self.a, self.rf)) };
        geodetic(helmert(geocentric(ll[0], ll[1], a, rf), self.t, rotation(self.r, false), self.s, [0.0; 3], to_wgs84), b, brf)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Applied,
    Undone,
}

struct SupplierOperation {
    op: usize,
    legs: Vec<Leg>,
    grids: Vec<&'static str>,
}

fn publishing_legs(how: &Publishing, delivered_in: &str, kept_in: &str, way: Way) -> Result<Option<SupplierOperation>, String> {
    let Publishing::Operation(code) = how else {
        return Ok(None);
    };
    let t = table();
    let datum = |code: &str| find(code).map(|(_, crs)| t.horizontal(crs).datum).filter(|d| !d.is_empty());
    let op = *t.op_index.get(code.as_str()).ok_or_else(|| code.clone())?;
    let kept_to_delivered = match (datum(kept_in), datum(delivered_in)) {
        (Some(k), Some(d)) if t.ops[op].source == k && t.ops[op].target == d => true,
        (Some(k), Some(d)) if t.ops[op].target == k && t.ops[op].source == d => false,
        _ => return Err(format!("{code} · {} {delivered_in} {} {kept_in}", tr("leidt niet van", "does not lead from"), tr("naar", "to"))),
    };
    let mut legs = Vec::new();
    if !t.primitives(op, kept_to_delivered == (way == Way::Applied), &mut legs) {
        return Err(code.clone());
    }
    let grids = legs.iter().filter_map(|l| match &t.ops[l.op].method {
        Method::Grid { file, .. } => Some(*file),
        _ => None,
    }).collect();
    Ok(Some(SupplierOperation { op, legs, grids }))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Publishing {
    Copied,
    Operation(String),
}

impl Publishing {
    pub fn parse(text: &str) -> Result<Publishing, String> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("none") {
            return Ok(Publishing::Copied);
        }
        let code = text.to_ascii_uppercase().replace("::", ":");
        match table().op_index.get(code.as_str()) {
            Some(_) => Ok(Publishing::Operation(code)),
            None => Err(format!("{text} · {}", tr("geen bekende omzetting; geef een EPSG- of Esri-code, of none als de getallen zonder verschuiving zijn overgenomen", "no known operation; give an EPSG or Esri code, or none when the numbers were copied without a shift"))),
        }
    }

    fn says(&self, kept_in: &str) -> String {
        match self {
            Publishing::Copied => format!("{} {kept_in} {}", tr("de getallen uit", "the numbers from"), tr("zijn zonder verschuiving overgenomen", "were copied without a shift")),
            Publishing::Operation(code) => {
                let name = table().op_index.get(code.as_str()).map_or("", |&i| table().ops[i].name);
                format!("{} {code} {name} {} {kept_in}", tr("teruggerekend door", "taken back by undoing"), tr("die de publicatie van de leverancier toepaste op", "that the supplier's publishing applied to"))
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Placement(Arc<Decisions>, Option<Arc<Publication>>);

struct Publication {
    site: String,
    kept_in: String,
    how: Publishing,
}

#[derive(Default)]
struct Decisions {
    since: Option<Instant>,
    waits: bool,
    grids: Arc<Mutex<HashMap<&'static str, Arc<Answer>>>>,
    unreachable: Arc<AtomicBool>,
    warned_unshifted: Arc<AtomicBool>,
    tallies: Mutex<Vec<Arc<Tally>>>,
    in_objects: AtomicBool,
}

#[derive(Default)]
struct Answer {
    seen: OnceLock<bool>,
    asked: OnceLock<bool>,
}

thread_local! { static COMMAND_PLACEMENT: std::cell::RefCell<Option<Placement>> = const { std::cell::RefCell::new(None) }; }

impl Placement {
    pub fn start() -> Self {
        match COMMAND_PLACEMENT.with(|p| p.borrow().clone()) {
            Some(Self(command, publishing)) => Self(Arc::new(Decisions {
                since: command.since,
                waits: command.waits,
                grids: command.grids.clone(),
                unreachable: command.unreachable.clone(),
                warned_unshifted: command.warned_unshifted.clone(),
                ..Decisions::default()
            }), publishing),
            None => Self::waiting(),
        }
    }

    fn waiting() -> Self {
        Self(Arc::new(Decisions { since: Some(Instant::now()), waits: true, ..Decisions::default() }), None)
    }

    fn without_waiting() -> Self {
        Self(Arc::new(Decisions { since: Some(Instant::now()), ..Decisions::default() }), None)
    }

    pub fn for_command<R>(f: impl FnOnce() -> R) -> R {
        Self::scope(Self::waiting, f)
    }

    pub fn for_interactive_step<R>(f: impl FnOnce() -> R) -> R {
        Self::scope(Self::without_waiting, f)
    }

    fn scope<R>(new: fn() -> Self, f: impl FnOnce() -> R) -> R {
        if COMMAND_PLACEMENT.with(|p| p.borrow().is_some()) {
            return f();
        }
        struct End;
        impl Drop for End {
            fn drop(&mut self) {
                COMMAND_PLACEMENT.with(|p| p.borrow_mut().take());
            }
        }
        COMMAND_PLACEMENT.with(|p| *p.borrow_mut() = Some(new()));
        let _end = End;
        f()
    }

    pub fn current() -> Self {
        COMMAND_PLACEMENT.with(|p| p.borrow().clone()).unwrap_or_default()
    }

    pub fn transformer(&self, from: &str, to: &str) -> Result<Transformer, String> {
        let (from, to) = (normalize(from), normalize(to));
        let built = match self.1.as_deref() {
            Some(p) if to == p.site && from != p.site => Transformer::published(&from, &p.kept_in, &p.how, &to)?,
            Some(p) if from == p.site && to != p.site => Transformer::as_published(&from, &p.kept_in, &p.how, &to)?,
            _ => Transformer::build(&from, &to)?,
        };
        Ok(built.placed(self))
    }

    pub fn unexplained(&self, served: Served, to: &str) -> Result<Transformer, String> {
        let mut built = Transformer::build(served.crs, to)?;
        let delivered = datum_of(&built.from);
        let published_worldwide = is_geographic(&built.from) || is_web_mercator(&built.from);
        let by_us = if published_worldwide { datum_step(delivered, datum_of(&built.to)) } else { None };
        let by_the_server = datum_step(delivered, served.stored.and_then(|code| datum_of(&normalize(code))));
        built.unstated = by_us.into_iter().chain(by_the_server).collect();
        Ok(built.placed(self))
    }

    pub fn with_positions_kept_in(&self, site: &str, kept_in: &str, how: Publishing) -> Self {
        Self(self.0.clone(), Some(Arc::new(Publication { site: normalize(site), kept_in: normalize(kept_in), how })))
    }

    pub fn published<'a>(&self, served: impl Into<Served<'a>>, kept_in: &str, how: &Publishing, to: &str) -> Result<Transformer, String> {
        let served = served.into();
        let mut built = Transformer::published(served.crs, kept_in, how, to)?;
        let [delivered, stored, kept_in] = [Some(served.crs), served.stored, Some(kept_in)].map(|code| code.and_then(|code| datum_of(&normalize(code))));
        built.unstated = datum_step(delivered, stored).filter(|_| datum_step(stored, kept_in).is_some()).into_iter().collect();
        Ok(built.placed(self))
    }

    fn answer(&self, file: &'static str) -> Arc<Answer> {
        self.0.grids.lock().unwrap().entry(file).or_default().clone()
    }

    fn has(&self, file: &'static str) -> bool {
        let answer = self.answer(file);
        answer.asked.get().copied().unwrap_or_else(|| *answer.seen.get_or_init(|| grid_available(file)))
    }

    fn ask_all(&self, files: &[&'static str]) {
        if self.0.waits && !self.0.unreachable.load(Ordering::Relaxed) {
            announce(files.iter().filter(|file| self.answer(file).asked.get().is_none()).filter_map(|file| start_download(file, self.0.since).ok().flatten()).collect());
        }
        files.iter().for_each(|file| self.ask(file));
    }

    fn ask(&self, file: &'static str) {
        let answer = self.answer(file);
        answer.asked.get_or_init(|| {
            if self.0.waits && !self.0.unreachable.load(Ordering::Relaxed) {
                let arrived = await_grid(file, self.0.since).is_ok();
                if !arrived {
                    self.0.unreachable.store(true, Ordering::Relaxed);
                }
                arrived
            } else {
                prefetch_grid(file, self.0.since);
                *answer.seen.get_or_init(|| grid_available(file))
            }
        });
    }

    pub fn end_object(&self, placed: bool) {
        self.0.in_objects.store(true, Ordering::Relaxed);
        self.0.tallies.lock().unwrap().iter().for_each(|tally| tally.end_object(placed));
    }

    pub fn shortfall(&self, site_crs: &str) -> Option<String> {
        let missed_a_grid = self.0.tallies.lock().unwrap().iter().any(|t| t.waiting.load(Ordering::Relaxed) != usize::MAX);
        missed_a_grid.then(|| self.note(site_crs)).flatten()
    }

    pub fn routes(&self) -> BTreeSet<String> {
        let tallies = self.0.tallies.lock().unwrap();
        tallies.iter()
            .flat_map(|t| t.routes.iter().zip(&t.points).filter(|(_, n)| n.load(Ordering::Relaxed) > 0).map(|(route, _)| format!("{} {} {} {}", t.from, t.to, route.accuracy.metres(), route.grids.join(" "))))
            .collect()
    }

    pub fn note(&self, site_crs: &str) -> Option<String> {
        self.told(&self.source(site_crs)?, site_crs).filter(|told| told.worth_a_warning).map(|told| told.text)
    }

    pub fn position(&self, from: &str, site_crs: &str) -> Position {
        let (from, to) = [from, site_crs].map(|code| normalize(&without_height(code))).into();
        let told = self.told(&from, site_crs);
        if let Some(warning) = told.as_ref().filter(|t| t.before_drawing) {
            if !self.0.warned_unshifted.swap(true, Ordering::Relaxed) {
                crate::bridge::push_info(&warning.text);
            }
        }
        Position(Some(if from == to {
            told.filter(|told| told.worth_a_warning).map_or_else(|| crate::lang::tr_format!(
                "Geleverd in {to}, het stelsel van de tekening; niet omgerekend.",
                "Delivered in {to}, the drawing's own system; not converted."
            ), |told| told.text)
        } else {
            told.map_or_else(|| format!("{} {from} → {to}: {}.", tr("Omgerekend", "Converted"), Accuracy::Unknown.describe()), |told| told.text)
        }))
    }

    pub fn position_of_a_map(&self, site_crs: &str) -> Position {
        self.position(self.source(site_crs).as_deref().unwrap_or(site_crs), site_crs)
    }

    pub fn position_of_a_file(&self, known: bool, read_as: &str, site_crs: &str) -> Position {
        let position = self.position(read_as, site_crs);
        if known {
            return position;
        }
        let read_as = normalize(read_as);
        let unknown = crate::lang::tr_format!("Het coördinatenstelsel van het bestand is niet bekend; gelezen als {read_as}.", "The coordinate system of the file is not known; read as {read_as}.");
        Position(Some(match position.0 {
            Some(converted) if read_as != normalize(site_crs) => format!("{unknown} {converted}"),
            _ => unknown,
        }))
    }

    fn source(&self, site_crs: &str) -> Option<String> {
        let to = normalize(site_crs);
        let all = self.0.tallies.lock().unwrap();
        all.iter()
            .filter(|t| t.points.iter().any(|n| n.load(Ordering::Relaxed) > 0))
            .find_map(|t| if t.to == to && t.from != to { Some(t.from.clone()) } else if t.from == to && t.to != to { Some(t.to.clone()) } else { None })
            .or_else(|| all.iter().any(|t| t.from == to && t.to == to && t.doubt.load(Ordering::Relaxed) > 0).then(|| to.clone()))
    }

    fn told(&self, from: &str, site_crs: &str) -> Option<Told> {
        let (from, to) = (normalize(from), normalize(site_crs));
        let ends = [&from, &to].map(|code| without_height(code));
        let tallies: Vec<Arc<Tally>> = self.0.tallies.lock().unwrap().iter()
            .filter(|t| {
                let [a, b] = [&t.from, &t.to].map(|code| without_height(code));
                [&a, &b] == [&ends[0], &ends[1]] || [&b, &a] == [&ends[0], &ends[1]]
            })
            .cloned()
            .collect();
        let objects = self.0.in_objects.load(Ordering::Relaxed);
        let mut used: Vec<(&Route, usize)> = Vec::new();
        for t in &tallies {
            for (route, n) in t.routes.iter().zip(if objects { &t.objects } else { &t.points }) {
                let n = n.load(Ordering::Relaxed);
                match used.iter_mut().find(|(r, _)| *r == route) {
                    _ if n == 0 => {}
                    Some((_, m)) => *m += n,
                    None => used.push((route, n)),
                }
            }
        }
        let mut levels: Vec<(Accuracy, usize)> = Vec::new();
        for (route, n) in &used {
            match levels.iter_mut().find(|(a, _)| *a == route.accuracy) {
                Some((_, m)) => *m += n,
                None => levels.push((route.accuracy, *n)),
            }
        }
        levels.sort_by(|a, b| b.0.metres().total_cmp(&a.0.metres()));
        let &(routed, worst_count) = levels.first()?;
        let doubt = tallies.iter().map(|t| f64::from_bits(t.doubt.load(Ordering::Relaxed))).fold(0.0, f64::max);
        let border = tallies.iter().map(|t| f64::from_bits(t.border.load(Ordering::Relaxed))).fold(0.0, f64::max);
        let rounded = tallies.iter().map(|t| f64::from_bits(t.rounded.load(Ordering::Relaxed))).fold(0.0, f64::max);
        let worst = [doubt, border, rounded].into_iter().fold(routed, Accuracy::at_least);
        let mut text = if from == to {
            format!("{} {to}: {}", tr("Geplaatst zoals geleverd in", "Placed as delivered in"), worst.describe())
        } else {
            format!("{} {from} → {to}: {}", tr("Omgerekend", "Converted"), worst.describe())
        };
        let before_drawing = used.iter().any(|(route, _)| route.unshifted);
        if before_drawing {
            let known = tallies.iter().any(|t| t.routes.len() > 1);
            text = format!("{from} → {to}. {} {}", if known {
                tr("Er is hier geen bruikbare datumtransformatie.", "No usable datum conversion is available here.")
            } else {
                tr("Voor deze datums is geen omzetting bekend.", "No conversion is known between these datums.")
            }, tr("Zonder die verschuiving kan de ligging honderden meters afwijken", "Without that shift the position may be hundreds of metres off"));
        }
        for code in used.iter().filter_map(|(route, _)| route.fallback).collect::<BTreeSet<_>>() {
            text += &crate::lang::tr_format!(
                "; het correctiegrid ontbreekt, daarom is de eerdere omzetting {code} gebruikt",
                "; the correction grid is missing, so the earlier operation {code} was used"
            );
        }
        if let Some(published) = tallies.iter().find_map(|t| t.published.clone()) {
            text += &format!("; {published}");
        }
        if doubt > routed.metres() {
            text += &format!("; {} {from}; {} {}", tr("de leverancier zegt niet hoe zijn publicatie van zijn eigen stelsel naar", "the supplier does not say how its publishing got from its own system to"), tr("de mogelijke omzettingen verschillen hier tot", "the possible operations differ here by up to"), length(doubt));
        }
        if border > routed.metres() {
            text += &format!("; {} {}", tr("aan de landsgrens, waar de correctiegrids van beide landen gelden,", "at the national border, where the correction grids of both countries apply,"), if border.is_finite() {
                format!("{} {}", tr("verschillen die tot", "they differ by up to"), length(border))
            } else {
                tr("is dat van het andere land er nog niet om mee te vergelijken", "that of the other country is not here yet to compare with").to_string()
            });
        }
        if rounded > routed.metres().max(doubt).max(border) {
            text += &format!("; {} {}", tr("de leverancier geeft de coördinaten afgerond, tot op", "the supplier gives the coordinates rounded, to within"), length(rounded));
        }
        if let Some(&(next, _)) = levels.get(1) {
            let rest = if levels.len() > 2 { format!("{} {}", next.describe(), tr("of beter", "or better")) } else { next.describe() };
            text += &if objects {
                let total: usize = levels.iter().map(|(_, n)| n).sum();
                format!(" {} {worst_count} {} {total} {}, {} {rest}", tr("voor", "for"), tr("van", "of"), tr("objecten", "objects"), tr("de andere", "the others"))
            } else {
                format!(" {}, {} {rest}", tr("in een deel van het gebied", "in part of the area"), tr("elders", "elsewhere"))
            };
        }
        let ensemble = tallies.iter().find_map(|t| t.ensemble.clone());
        if let Some(note) = ensemble.as_ref().filter(|_| !before_drawing) {
            text += &format!("; {note}");
        }
        let named = |mut grids: Vec<&str>| {
            grids.sort_unstable();
            grids.dedup();
            grids.iter().map(|g| without_extension(g)).collect::<Vec<_>>().join(", ")
        };
        let grids: Vec<&str> = used.iter().flat_map(|(r, _)| r.grids.iter().copied()).collect();
        if !grids.is_empty() {
            text += &format!("; {} {}", tr("met correctiegrid", "with correction grid"), named(grids));
        }
        let later = tallies.iter().filter_map(|t| t.routes.get(t.waiting.load(Ordering::Relaxed)))
            .filter(|r| r.accuracy.metres() < worst.metres())
            .min_by(|a, b| a.accuracy.metres().total_cmp(&b.accuracy.metres()));
        if let Some(route) = later {
            let arriving: Vec<&str> = route.grids.iter().copied().filter(|g| !matches!(grid_news(g), GridNews::Arrived)).collect();
            let news = route.grids.iter().map(|g| grid_news(g)).fold(GridNews::Arrived, |held, news| match (held, news) {
                (GridNews::Failed(e), _) | (_, GridNews::Failed(e)) => GridNews::Failed(e),
                (GridNews::Running, _) | (_, GridNews::Running) => GridNews::Running,
                _ => GridNews::Arrived,
            });
            text += &format!("; {} {} {}", tr("het correctiegrid", "the correction grid"), named(if arriving.is_empty() { route.grids.clone() } else { arriving }), match news {
                GridNews::Arrived => tr("is inmiddels opgehaald", "has arrived meanwhile").to_string(),
                GridNews::Running => tr("wordt opgehaald", "is being downloaded").to_string(),
                GridNews::Failed(e) => format!("{} ({e}); {}", tr("kon niet worden opgehaald", "could not be downloaded"), tr("een volgende import probeert het opnieuw", "a next import tries again")),
            });
            text += &format!("; {} {}", tr("bij een volgende import", "with a next import"), route.accuracy.describe());
            if worst.metres().is_finite() {
                text += &format!(", {} {} {}", tr("tot ongeveer", "up to about"), length(worst.metres()), tr("naast wat nu is geplaatst", "away from what is placed now"));
            }
        }
        let published = tallies.iter().any(|t| t.published.is_some());
        Some(Told { text: format!("{text}."), before_drawing, worth_a_warning: worst != Accuracy::Exact || ensemble.is_some() || later.is_some() || published })
    }
}

struct Told {
    text: String,
    before_drawing: bool,
    worth_a_warning: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Position(Option<String>);

impl Position {
    pub fn made_in_the_drawing() -> Self {
        Self(None)
    }

    pub fn after(from: Option<&str>, to: &str, conversions: &[&Transformer]) -> Self {
        let tallies = Mutex::new(conversions.iter().map(|conversion| conversion.tally.clone()).collect());
        let warned_unshifted = Placement::current().0.warned_unshifted.clone();
        Placement(Arc::new(Decisions { tallies, warned_unshifted, ..Decisions::default() }), None).position_of_a_file(from.is_some(), from.unwrap_or(to), to)
    }

    pub fn of_objects(self, count: usize) -> Self {
        let objects = if count == 1 { tr("1 object", "1 object").to_owned() } else { format!("{count} {}", tr("objecten", "objects")) };
        Self(self.0.map(|said| format!("{objects}: {said}")))
    }

    pub fn not_known() -> Self {
        Self(Some(tr("Het coördinatenstelsel van het bestand is niet bekend.", "The coordinate system of the file is not known.").into()))
    }

    pub fn said(text: String) -> Self {
        Self(Some(text))
    }

    pub fn followed_by(self, way_out: &str) -> Self {
        Self(self.0.map(|said| crate::import::followed_by(said, way_out)))
    }

    pub fn include(&mut self, other: Position) {
        match (&mut self.0, other.0) {
            (Some(said), Some(more)) if !said.contains(&more) => *said = format!("{said} {more}"),
            (said @ None, more) => *said = more,
            _ => {}
        }
    }

    pub fn follow(&self, message: String) -> String {
        match &self.0 {
            Some(said) => format!("{message} {said}"),
            None => message,
        }
    }
}

pub fn position(from: &str, site_crs: &str) -> Position {
    Placement::current().position(from, site_crs)
}

#[derive(PartialEq)]
struct Route {
    accuracy: Accuracy,
    grids: Vec<&'static str>,
    unshifted: bool,
    fallback: Option<&'static str>,
}

#[derive(Default)]
struct Tally {
    from: String,
    to: String,
    routes: Vec<Route>,
    ensemble: Option<String>,
    published: Option<String>,
    doubt: AtomicU64,
    border: AtomicU64,
    rounded: AtomicU64,
    points: Vec<AtomicUsize>,
    objects: Vec<AtomicUsize>,
    open: AtomicUsize,
    waiting: AtomicUsize,
}

impl Tally {
    fn of(t: &Transformer) -> Self {
        let custom = t.custom();
        let mut routes: Vec<Route> = t.paths.iter()
            .map(|p| Route {
                accuracy: if custom { Accuracy::Unknown } else { p.accuracy },
                grids: p.grids.clone(),
                unshifted: false,
                fallback: p.legs.iter().map(|leg| &table().ops[leg.op])
                    .find(|op| op.has_a_successor && matches!(op.method, Method::Helmert { .. })).map(|op| op.code),
            })
            .collect();
        let unshifted = !custom && t.paths.iter().all(|p| !p.grids.is_empty()) && !(earth_centred(&t.from) && earth_centred(&t.to));
        routes.push(Route { accuracy: Accuracy::Unknown, grids: vec![], unshifted, fallback: None });
        let counters = || routes.iter().map(|_| AtomicUsize::new(0)).collect::<Vec<_>>();
        Tally {
            from: t.from.clone(),
            to: t.to.clone(),
            ensemble: t.ensemble_note(),
            published: t.published.clone(),
            doubt: AtomicU64::new(0),
            border: AtomicU64::new(0),
            rounded: AtomicU64::new(0),
            points: counters(),
            objects: counters(),
            routes,
            open: AtomicUsize::new(0),
            waiting: AtomicUsize::new(usize::MAX),
        }
    }

    fn count(&self, route: usize) {
        self.points[route].fetch_add(1, Ordering::Relaxed);
        let metres = |i: usize| self.routes[i].accuracy.metres();
        let _ = self.open.try_update(Ordering::Relaxed, Ordering::Relaxed, |held| {
            (held == 0 || metres(route) > metres(held - 1)).then_some(route + 1)
        });
    }

    fn end_object(&self, placed: bool) {
        if let Some(route) = self.open.swap(0, Ordering::Relaxed).checked_sub(1).filter(|_| placed) {
            self.objects[route].fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Served<'a> {
    pub crs: &'a str,
    pub stored: Option<&'a str>,
}

impl<'a> From<&'a str> for Served<'a> {
    fn from(crs: &'a str) -> Self {
        Served { crs, stored: None }
    }
}

const UNSEEN_IN_A_DRAWING: f64 = 0.0005;
const UNITED_STATES: &str = "us_";
const METRES_PER_DEGREE_EAST: f64 = 111_320.0;
const METRES_PER_DEGREE_NORTH: f64 = 110_574.0;

fn datum_of(code: &str) -> Option<&'static str> {
    let t = table();
    match find(code) {
        Some((_, crs)) => Some(t.horizontal(crs).datum).filter(|d| !d.is_empty()),
        None => {
            let frame = registry().lock().unwrap().get(code).and_then(|(_, f)| f.clone())?;
            t.datums.iter().find(|(_, d)| d.name == frame).map(|(k, _)| *k)
        }
    }
}

fn datum_step(a: Option<&'static str>, b: Option<&'static str>) -> Option<(&'static str, &'static str)> {
    a.zip(b).filter(|(a, b)| table().between_versions(a, b).is_none())
}

pub struct Transformer {
    from: String,
    to: String,
    src: Projection,
    dst: Projection,
    route: String,
    shifts: [Option<Towgs84>; 2],
    paths: Vec<Path>,
    by_state: bool,
    needed: Option<f64>,
    ensemble: Option<(&'static str, f64)>,
    unstated: Vec<(&'static str, &'static str)>,
    published: Option<String>,
    doubt: OnceLock<f64>,
    placement: Placement,
    tally: Arc<Tally>,
}

impl Transformer {
    pub fn new(from: &str, to: &str) -> Result<Self, String> {
        Placement::current().transformer(from, to)
    }

    pub fn within(from: &str, to: &str, metres: f64) -> Result<Self, String> {
        let placement = Placement::start();
        let mut t = Self::build(from, to)?;
        t.needed = Some(metres);
        let (best, custom, spread) = (t.planned(), t.custom(), t.spread());
        t.paths.retain(|p| p.accuracy.metres() + spread <= metres && !custom);
        if t.paths.is_empty() {
            let ensemble = t.ensemble_note().map(|note| format!(" {} {note}", tr("en", "and"))).unwrap_or_default();
            return Err(format!("{} · {} {}{ensemble}; {} {}. {}", t.route,
                tr("de beste omzetting is", "the best conversion is"), best.describe(),
                tr("nodig is", "required is"), Accuracy::of(Some(metres)).describe(),
                tr("Vraag de punten aan in het projectstelsel, of kies het stelsel waarin ze werkelijk zijn gemeten.",
                   "Ask for the points in the project CRS, or choose the CRS they were actually measured in.")));
        }
        let mut failures = Vec::new();
        t.paths.retain(|p| p.grids.iter().all(|g| match await_grid(g, placement.0.since) {
            Ok(()) => true,
            Err(e) => {
                failures.push(format!("{g}: {e}"));
                false
            }
        }));
        if t.paths.is_empty() {
            return Err(format!("{} · {} {}", t.route, tr(
                "Het correctiegrid voor deze omzetting ontbreekt en kan nu niet worden opgehaald. Maak verbinding met internet, of vraag de punten aan in het projectstelsel.",
                "The correction grid for this conversion is missing and cannot be downloaded now. Connect to the internet, or ask for the points in the project CRS."), failures.join("; ")));
        }
        Ok(t.placed(&placement))
    }

    fn placed(mut self, placement: &Placement) -> Self {
        self.placement = placement.clone();
        self.tally = Arc::new(Tally::of(&self));
        placement.0.tallies.lock().unwrap().push(self.tally.clone());
        self
    }

    fn build(from: &str, to: &str) -> Result<Self, String> {
        let (from, to) = (normalize(from), normalize(to));
        let src = Projection::of(&from)?;
        let dst = Projection::of(&to)?;
        let t = table();
        let (a, b) = (datum_of(&from), datum_of(&to));
        let shift = |code: &str, datum: Option<&str>| match datum {
            Some(_) => None,
            None => registry().lock().unwrap().get(code).and_then(|(info, _)| Towgs84::of(&info.proj4)),
        };
        let shifts = [shift(&from, a), shift(&to, b)];
        let named = |code: &str, d: Option<&str>| match d.and_then(|d| t.datums.get(d)) {
            Some(d) => format!("{code} ({})", d.name),
            None => code.to_string(),
        };
        let route = format!("{} → {}", named(&from, a), named(&to, b));
        let (a, b) = (a.or(shifts[0].map(|_| WGS84_DATUM)), b.or(shifts[1].map(|_| WGS84_DATUM)));
        let authorities: Vec<&str> = [a, b].into_iter().flatten().map(|d| d.split(':').next().unwrap_or("")).collect();
        let paths = match (a, b) {
            _ if from == to => vec![Path { legs: vec![], named: vec![], accuracy: Accuracy::Exact, size: 0.0, grids: vec![] }],
            (Some(a), Some(b)) if a == b => vec![Path { legs: vec![], named: vec![], accuracy: Accuracy::Exact, size: 0.0, grids: vec![] }],
            (Some(a), Some(b)) => paths_between(t, a, b, &authorities),
            _ => vec![],
        };
        let by_state = matches!((a, b), (Some(NAD83_DATUM), Some(WGS84_DATUM)) | (Some(WGS84_DATUM), Some(NAD83_DATUM)));
        let ensemble = [a, b].into_iter().flatten().filter(|_| a != b).filter_map(|d| t.datums.get(d).map(|datum| (d, datum))).filter_map(|(d, datum)| datum.ensemble.map(|e| (if d == WGS84_DATUM { "WGS 84" } else { datum.name.trim_end_matches(" ensemble") }, e))).filter(|(_, e)| *e >= ENSEMBLE_WORTH_SAYING).max_by(|x, y| x.1.total_cmp(&y.1));
        let unstated = if is_geographic(&from) { datum_step(a, b).into_iter().collect() } else { Vec::new() };
        Ok(Self { from, to, route, shifts, src, dst, paths, by_state, needed: None, ensemble, unstated, published: None, doubt: OnceLock::new(), placement: Placement::default(), tally: Arc::default() })
    }

    fn published(from: &str, kept_in: &str, how: &Publishing, to: &str) -> Result<Self, String> {
        let from = normalize(from);
        if from == normalize(kept_in) {
            let mut built = Self::build(&from, to)?;
            built.unstated.clear();
            return Ok(built);
        }
        let mut built = Self::build(kept_in, to)?;
        if let Some(publishing) = publishing_legs(how, &from, &built.from, Way::Undone)? {
            for path in &mut built.paths {
                path.legs.splice(0..0, publishing.legs.iter().copied());
                path.named.insert(0, publishing.op);
                path.grids.splice(0..0, publishing.grids.iter().copied());
            }
        }
        built.published = Some(how.says(&built.from));
        built.route = format!("{from} → {} → {}", built.from, built.to);
        built.src = Projection::of(&from)?;
        built.shifts[0] = None;
        built.from = from;
        built.unstated.clear();
        Ok(built)
    }

    fn as_published(from: &str, kept_in: &str, how: &Publishing, to: &str) -> Result<Self, String> {
        let to = normalize(to);
        if to == normalize(kept_in) {
            let mut built = Self::build(from, &to)?;
            built.unstated.clear();
            return Ok(built);
        }
        let mut built = Self::build(from, kept_in)?;
        if let Some(publishing) = publishing_legs(how, &to, &built.to, Way::Applied)? {
            for path in &mut built.paths {
                path.legs.extend(publishing.legs.iter().copied());
                path.named.push(publishing.op);
                path.grids.extend(publishing.grids.iter().copied());
            }
        }
        built.published = Some(how.says(&built.to));
        built.route = format!("{} → {} → {to}", built.from, built.to);
        built.dst = Projection::of(&to)?;
        built.shifts[1] = None;
        built.to = to;
        built.unstated.clear();
        Ok(built)
    }

    fn doubt_at(&self, ll: XY) -> f64 {
        let widest = self.unstated.iter().map(|&(a, b)| self.spread_between(a, b, ll)).fold(0.0, f64::max);
        if widest < UNSEEN_IN_A_DRAWING { 0.0 } else { widest }
    }

    fn spread_between(&self, a: &'static str, b: &'static str, ll: XY) -> f64 {
        let t = table();
        let ground = t.ground(ll);
        let mut outs = Vec::new();
        for step in t.ops_around(a).iter().filter_map(|&op| t.step(op, a)).filter(|step| t.between_versions(step.to, b).is_some()) {
            let Some(path) = path(t, &[(step.op, step.forward)]) else { continue };
            if !path.contains(t, ll[0], ll[1]) || !path.official_in(t, ground.own) || !path.grids.iter().all(|g| loaded_grid(g).is_some()) {
                continue;
            }
            outs.extend(path.run(t, ll).ok());
        }
        outs.iter().flat_map(|p| outs.iter().map(move |q| metres_apart(*p, *q))).fold(0.0, f64::max)
    }

    pub fn doubt_near(&self, p: XY) -> f64 {
        self.src.inverse(p).map_or(0.0, |ll| self.doubt_at(ll))
    }

    fn custom(&self) -> bool {
        self.shifts.iter().any(Option::is_some)
    }

    fn spread(&self) -> f64 {
        self.ensemble.map_or(0.0, |(_, spread)| spread)
    }

    fn ensemble_note(&self) -> Option<String> {
        self.ensemble.map(|(name, spread)| format!("{name} {} {}", tr("is zelf maar bepaald tot op", "itself is only defined to"), length(spread)))
    }

    pub fn certainty(&self) -> Accuracy {
        self.planned().plus(Accuracy::of(Some(self.spread())))
    }

    fn planned(&self) -> Accuracy {
        match self.paths.first() {
            Some(p) if !self.custom() => p.accuracy,
            _ => Accuracy::Unknown,
        }
    }

    pub fn accuracy(&self) -> Accuracy {
        let used = self.tally.points.iter().zip(&self.tally.routes)
            .filter(|(n, _)| n.load(Ordering::Relaxed) > 0)
            .map(|(_, route)| route.accuracy)
            .max_by(|a, b| a.metres().total_cmp(&b.metres()));
        let routed = match used {
            Some(accuracy) => accuracy,
            None if self.custom() => Accuracy::Unknown,
            None => self.paths.iter().find(|p| self.ready(p)).map_or(Accuracy::Unknown, |p| p.accuracy),
        };
        let [border, rounded] = [&self.tally.border, &self.tally.rounded].map(|m| f64::from_bits(m.load(Ordering::Relaxed)));
        [self.doubt.get().copied().unwrap_or(0.0), border, rounded].into_iter().fold(routed, Accuracy::at_least)
    }

    pub fn rounded_to(&self, metres: f64) {
        if metres >= UNSEEN_IN_A_DRAWING {
            self.tally.rounded.fetch_max(metres.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn apply(&self, p: XY) -> Result<XY, String> {
        let (out, route) = self.convert(p)?;
        self.tally.count(route);
        Ok(out)
    }

    pub fn probe(&self, p: XY) -> Result<XY, String> {
        self.convert(p).map(|(out, _)| out)
    }

    fn convert(&self, p: XY) -> Result<(XY, usize), String> {
        if !p[0].is_finite() || !p[1].is_finite() {
            return Err("coordinate is not a number".into());
        }
        if self.from == self.to && self.unstated.is_empty() {
            return Ok((p, 0));
        }
        let ll = self.src.inverse(p)?;
        let ll = self.shifts[0].map_or(ll, |s| s.apply(ll, true));
        if !self.unstated.is_empty() && self.doubt.get().is_none() {
            let doubt = *self.doubt.get_or_init(|| self.doubt_at(ll));
            self.tally.doubt.fetch_max(doubt.to_bits(), Ordering::Relaxed);
        }
        if self.from == self.to {
            return Ok((p, 0));
        }
        let t = table();
        let mut within: Vec<(usize, &Path)> = self.paths.iter().enumerate().filter(|(_, path)| path.contains(t, ll[0], ll[1])).collect();
        if self.by_state {
            own_state_first(&mut within, ll);
        }
        let (found, apart) = if within.iter().any(|(_, path)| path.grids.iter().any(|file| t.has_its_own_grids(file))) {
            let ground = t.ground(ll);
            let own = self.first_ready(within.iter().filter(|(_, path)| path.official_in(t, ground.own)), ll);
            match ground.across {
                Some(neighbour) => self.weigh_the_other_side(&within, own, ground.own, neighbour, ll),
                None => (own, 0.0),
            }
        } else {
            (self.first_ready(within.iter(), ll), 0.0)
        };
        self.tally.border.fetch_max(apart.to_bits(), Ordering::Relaxed);
        let (out, route) = match found {
            Some(hit) if self.needed.is_none_or(|needed| apart <= needed) => hit,
            _ if self.needed.is_some() => {
                return Err(format!("{} · {:.5} {:.5} · {}", self.route, ll[0], ll[1], tr(
                    "Dit punt ligt buiten het gebied waarvoor deze omzetting nauwkeurig genoeg is.",
                    "This point lies outside the area where this conversion is accurate enough.")));
            }
            Some(hit) => hit,
            None => match self.paths.iter().find(|path| path.grids.is_empty()) {
                Some(path) if path.legs.iter().all(|leg| {
                    let op = &t.ops[leg.op];
                    !matches!(op.method, Method::Offsets { lat: 0.0, .. }) || op.contains(t, ll[0], ll[1])
                }) => (path.run(t, ll)?, self.paths.len()),
                _ => (ll, self.paths.len()),
            },
        };
        Ok((self.dst.forward(self.shifts[1].map_or(out, |s| s.apply(out, false)))?, route))
    }

    fn first_ready<'p>(&self, mut candidates: impl Iterator<Item = &'p (usize, &'p Path)>, ll: XY) -> Option<(XY, usize)> {
        let mut missing = false;
        candidates.find_map(|&(i, path)| {
            if !self.ready(path) && !missing {
                self.placement.ask_all(&path.grids);
            }
            if !self.ready(path) {
                missing = true;
                self.tally.waiting.fetch_min(i, Ordering::Relaxed);
                return None;
            }
            path.run(table(), ll).ok().map(|out| (out, i))
        })
    }

    fn weigh_the_other_side(&self, within: &[(usize, &Path)], own: Option<(XY, usize)>, territory: &str, neighbour: &str, ll: XY) -> (Option<(XY, usize)>, f64) {
        let t = table();
        let there = || within.iter().filter(|(_, path)| path.official_in(t, neighbour));
        let Some((planned, path)) = there().next().filter(|(_, path)| path.follows_grids_of(neighbour)) else { return (own, 0.0) };
        let other = self.first_ready(there(), ll).filter(|(_, route)| route == planned);
        let own_by_grid = own.filter(|(_, route)| self.paths[*route].follows_grids_of(territory));
        let apart = match (own_by_grid, other) {
            (Some((here, _)), Some((there, _))) => metres_apart(here, there),
            (Some(_), None) => f64::INFINITY,
            (None, _) => return (other.or(own), 0.0),
        };
        (own, if apart > path.admitted_outside_its_grids(t).max(UNSEEN_IN_A_DRAWING) { apart } else { 0.0 })
    }

    fn ready(&self, path: &Path) -> bool {
        path.grids.iter().all(|&g| self.placement.has(g))
    }
}

fn path(t: &Table, ops: &[(usize, bool)]) -> Option<Path> {
    let mut legs = Vec::new();
    if !ops.iter().all(|&(op, forward)| t.primitives(op, forward, &mut legs)) {
        return None;
    }
    let areas = |op: usize| t.ops[op].areas.iter().filter_map(|&a| t.areas.get(a as usize)).collect::<Vec<_>>();
    let overlap = ops.windows(2).all(|pair| {
        let (first, second) = (areas(pair[0].0), areas(pair[1].0));
        first.is_empty() || second.is_empty() || first.iter().any(|a| second.iter().any(|b| a.meets(b)))
    });
    if !overlap {
        return None;
    }
    let grids = legs.iter().filter_map(|l| match &t.ops[l.op].method {
        Method::Grid { file, .. } => Some(*file),
        Method::Rdnap => Some(RDNAP_GRID),
        _ => None,
    }).collect();
    let accuracy = ops.iter().fold(Accuracy::Exact, |acc, &(op, _)| acc.plus(Accuracy::of(t.ops[op].accuracy)));
    let size = ops.iter().map(|&(op, _)| {
        t.ops[op].areas.iter().filter_map(|&a| t.areas.get(a as usize)).map(Area::size).fold(0.0, f64::max)
    }).fold(0.0, f64::max);
    Some(Path { legs, named: ops.iter().map(|&(op, _)| op).collect(), accuracy, size, grids })
}

fn state_zones() -> &'static HashMap<usize, Vec<&'static Area>> {
    static ZONES: OnceLock<HashMap<usize, Vec<&'static Area>>> = OnceLock::new();
    ZONES.get_or_init(|| {
        let t = table();
        let states: Vec<(usize, &Area)> = t.ops_around(NAD83_DATUM).iter()
            .filter(|&&op| matches!(&t.ops[op].method, Method::Grid { file, .. } if file.starts_with("us_noaa_")) && [t.ops[op].source, t.ops[op].target].contains(&WGS84_DATUM))
            .flat_map(|&op| t.ops[op].areas.iter().filter_map(move |&a| Some((op, t.areas.get(a as usize)?)))).collect();
        let mut zones: HashMap<usize, Vec<&Area>> = HashMap::new();
        for crs in t.crs.values().filter(|c| c.kind == Kind::Projected && c.datum == NAD83_DATUM) {
            let Some(zone) = crs.areas.parse::<usize>().ok().and_then(|i| t.areas.get(i)) else { continue };
            let mut holding = states.iter().filter(|(_, state)| state.contains(zone.w, zone.s) && state.contains(zone.e, zone.n));
            if let (Some((op, _)), None) = (holding.next(), holding.next()) {
                zones.entry(*op).or_default().push(zone);
            }
        }
        zones
    })
}

fn smallest_zone(path: &Path, ll: XY) -> Option<f64> {
    let [op] = path.named.as_slice() else { return None };
    let zones = state_zones().get(op)?;
    Some(zones.iter().filter(|z| z.contains(ll[0], ll[1])).map(|z| z.size()).fold(f64::INFINITY, f64::min))
}

fn own_state_first(within: &mut [(usize, &Path)], ll: XY) {
    let zones: Vec<Option<f64>> = within.iter().map(|(_, path)| smallest_zone(path, ll)).collect();
    let Some(first) = zones.iter().position(Option::is_some) else { return };
    let nearest = (first..within.len()).filter(|&i| within[i].1.accuracy == within[first].1.accuracy)
        .filter_map(|i| Some((i, zones[i]?))).min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((nearest, _)) = nearest {
        within[first..=nearest].rotate_right(1);
    }
}

fn paths_between(t: &Table, a: &'static str, b: &'static str, authorities: &[&str]) -> Vec<Path> {
    let allowed = |op: usize| match t.ops[op].code.split(':').next() {
        Some("PROJ") => authorities.contains(&"EPSG"),
        authority => authorities.iter().any(|a| authority == Some(*a)),
    };
    let reached = |mut path: Path, steps: &[&Step], end: &'static str| -> Option<Path> {
        let versions = steps.iter().map(|s| s.version).sum::<f64>() + t.between_versions(end, b)?;
        path.accuracy = path.accuracy.plus(Accuracy::of(Some(versions)));
        Some(path)
    };
    let mut direct: Vec<Path> = Vec::new();
    let mut pivots = Vec::new();
    for first in t.ops_around(a).iter().filter(|&&op| allowed(op)).filter_map(|&op| t.step(op, a)) {
        if t.between_versions(first.to, b).is_some() {
            direct.extend(path(t, &[(first.op, first.forward)]).and_then(|p| reached(p, &[&first], first.to)));
            continue;
        }
        for second in t.ops_around(first.to).iter().filter(|&&op| allowed(op) && op != first.op).filter_map(|&op| t.step(op, first.to)) {
            if t.between_versions(second.to, b).is_some() {
                pivots.extend(path(t, &[(first.op, first.forward), (second.op, second.forward)]).and_then(|p| reached(p, &[&first, &second], second.to)));
            }
        }
    }
    let preferred = t.preferred.iter().find_map(|&(first, last, steps)| {
        let steps: Vec<usize> = steps.split(' ').map(|code| t.op_index.get(code).copied()).collect::<Option<_>>()?;
        let steps: Vec<usize> = match (first, last) {
            _ if (first, last) == (a, b) => steps,
            _ if (first, last) == (b, a) => steps.into_iter().rev().collect(),
            _ => return None,
        };
        let mut at = a;
        let legs = steps.into_iter().map(|op| {
            let step = t.step(op, at)?;
            at = step.to;
            Some((op, step.forward))
        }).collect::<Option<Vec<_>>>()?;
        path(t, &legs).filter(|_| at == b)
    });
    for paths in [&mut direct, &mut pivots] {
        paths.sort_by(|p, q| {
            p.accuracy.metres().total_cmp(&q.accuracy.metres())
                .then(p.old_grids(t).cmp(&q.old_grids(t)))
                .then(q.size.total_cmp(&p.size))
                .then(p.steps(t).cmp(&q.steps(t)))
                .then_with(|| q.name(t).cmp(&p.name(t)))
        });
    }
    if let Some(metres) = t.between_versions(a, b) {
        direct.push(Path { legs: vec![], named: vec![], accuracy: Accuracy::Within(metres), size: 0.0, grids: vec![] });
    }
    direct.extend(pivots);
    match preferred {
        Some(route) => std::iter::once(route).chain(direct).collect(),
        None => direct,
    }
}

pub fn transform(from: &str, to: &str, p: XY) -> Result<XY, String> {
    Transformer::new(from, to)?.apply(p)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShiftLeftOut {
    NoConversionKnown,
    GridMissing,
    SavedWithoutShift,
}

pub fn datum_shift_left_out(lon_lat: XY, code: &str, placed: XY) -> Option<ShiftLeftOut> {
    const STORED_ROUNDING: f64 = 0.0006;
    const SAME_PLACE_IN_METRES: f64 = 0.01;
    let mut t = Transformer::build("EPSG:4326", code).ok()?;
    if t.custom() || earth_centred(&t.to) {
        return None;
    }
    let unshifted = t.dst.forward(lon_lat).ok()?;
    let tolerance = STORED_ROUNDING.max(SAME_PLACE_IN_METRES / metres_per_unit(&t.to)?);
    let matches_origin = |xy: XY| (0..2).all(|axis| (xy[axis] - placed[axis]).abs() <= tolerance);
    if !matches_origin(unshifted) {
        return None;
    }
    let covers = |p: &Path| p.contains(table(), lon_lat[0], lon_lat[1]);
    let covered = t.paths.iter().any(covers);
    t.paths.retain(|p| p.grids.is_empty() || covers(p) && p.grids.iter().all(|file| grid_available(file)));
    if !t.paths.is_empty() {
        return (!matches_origin(t.probe(lon_lat).ok()?)).then_some(ShiftLeftOut::SavedWithoutShift);
    }
    Some(if covered { ShiftLeftOut::GridMissing } else { ShiftLeftOut::NoConversionKnown })
}

fn earth_centred(code: &str) -> bool {
    const GRS80_AND_WGS84_FLATTENING: std::ops::Range<f64> = 298.2571..298.2573;
    let t = table();
    match find(code) {
        Some((_, crs)) => t.datums.get(t.horizontal(crs).datum).is_some_and(|d| GRS80_AND_WGS84_FLATTENING.contains(&d.rf)),
        None => known(code).is_some_and(|i| ["+ellps=GRS80", "+ellps=WGS84", "+rf=298.25722"].iter().any(|shape| i.proj4.contains(shape))),
    }
}

pub fn within_degrees(code: &str, p: XY) -> bool {
    let to_degrees = find(code).map_or(1.0, |(_, crs)| table().horizontal(crs).degrees_per_unit);
    (p[0] * to_degrees).abs() <= 360.0 && (p[1] * to_degrees).abs() <= 90.0
}

pub fn best(from: &str, to: &str) -> Option<Accuracy> {
    static BEST: OnceLock<Mutex<HashMap<(String, String), Option<Accuracy>>>> = OnceLock::new();
    let key = (normalize(from), normalize(to));
    let cache = BEST.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap().get(&key) {
        return *found;
    }
    let found = Transformer::build(&key.0, &key.1).ok().map(|t| t.planned());
    cache.lock().unwrap().insert(key, found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rd_roundtrip_amersfoort() {
        let ll = transform("EPSG:28992", "EPSG:4326", [155000.0, 463000.0]).unwrap();
        assert!((ll[0] - 5.38720621).abs() < 1.5e-5, "lon {}", ll[0]);
        assert!((ll[1] - 52.15517440).abs() < 1e-5, "lat {}", ll[1]);
        let rd = transform("EPSG:4326", "EPSG:28992", ll).unwrap();
        assert!((rd[0] - 155000.0).abs() < 0.01 && (rd[1] - 463000.0).abs() < 0.01);
    }

    #[test]
    fn utm_zones() {
        assert_eq!(utm_code_for(36.82, -1.28), "EPSG:32737");
        assert_eq!(utm_code_for(5.0, 60.0), "EPSG:32632");
        assert_eq!(suggest_for("de", 6.08, 50.78), "EPSG:25832");
        assert_eq!(suggest_for("ke", 36.82, -1.28), "EPSG:32737");
        let nairobi = transform("EPSG:4326", "EPSG:32737", [36.82017, -1.2851625]).unwrap();
        assert!((nairobi[0] - 257441.2).abs() < 1.0 && (nairobi[1] - 9857847.2).abs() < 1.0, "{nairobi:?}");
    }

    #[test]
    fn units_in_metres() {
        assert_eq!(metres_per_unit("EPSG:28992"), Some(1.0));
        assert_eq!(metres_per_unit("EPSG:2263"), Some(1200.0 / 3937.0));
        assert_eq!(metres_per_unit("EPSG:2236"), Some(1200.0 / 3937.0));
        assert!((metres_per_unit("EPSG:4326").unwrap() - 111_319.49).abs() < 0.01);
    }

    #[test]
    fn metres_are_confirmed_from_the_definition_and_unknown_is_no_answer() {
        assert_eq!(in_metres("EPSG:28992"), Ok(true));
        assert_eq!(in_metres("urn:ogc:def:crs:EPSG::32631"), Ok(true));
        assert_eq!(in_metres("EPSG:4326"), Ok(false));
        assert_eq!(in_metres("EPSG:2263"), Ok(false));
        assert_eq!(in_metres("EPSG:4978"), Ok(false));
        assert!(in_metres("LOCAL:1").is_err());
    }

    #[test]
    fn agrees_with_proj_on_every_continent_and_says_how_accurate() {
        let w = Accuracy::Within;
        let cases: &[(&str, &str, XY, XY, Accuracy)] = &[
            ("EPSG:4326", "EPSG:28992", [4.9, 52.37], [121819.3652, 487013.7615], w(1.0)),
            ("EPSG:4326", "EPSG:31370", [4.35, 50.85], [148679.4474, 171066.8103], w(1.0)),
            ("EPSG:4326", "EPSG:27700", [-0.12, 51.5], [530591.1664, 179571.0654], w(7.413)),
            ("EPSG:4326", "EPSG:5514", [14.42, 50.08], [-743011.7235, -1043823.1814], w(9.828)),
            ("EPSG:4326", "EPSG:2065", [14.42, 50.08], [1043823.1814, 743011.7235], w(1.0)),
            ("EPSG:4326", "EPSG:2263", [-73.98, 40.75], [989791.4573, 212522.5192], w(4.0)),
            ("EPSG:4326", "EPSG:31983", [-46.63, -23.55], [333624.1812, 7394647.5221], w(1.0)),
            ("EPSG:4326", "EPSG:7856", [151.21, -33.87], [334435.7061, 6250816.3979], w(3.0)),
            ("EPSG:4326", "EPSG:6677", [139.69, 35.69], [-12972.5577, -34383.4945], w(1.0)),
            ("EPSG:4326", "EPSG:4547", [114.06, 22.54], [506171.9992, 2493598.0441], Accuracy::Unknown),
            ("EPSG:4326", "EPSG:2048", [18.42, -33.92], [53633.7035, 3754939.1989], w(1.0)),
            ("EPSG:4326", "EPSG:3413", [-45.0, 72.0], [0.0, -1965440.6648], Accuracy::Exact),
            ("EPSG:2263", "EPSG:26918", [987000.0, 212000.0], [585258.8449, 4511336.7403], Accuracy::Exact),
            ("ESRI:102100", "EPSG:28992", [545000.0, 6868000.0], [121537.4539, 487439.9811], w(1.0)),
        ];
        for &(from, to, p, expected, accuracy) in cases {
            let t = Transformer::new(from, to).unwrap();
            let got = t.apply(p).unwrap();
            assert!((got[0] - expected[0]).abs() < 0.002 && (got[1] - expected[1]).abs() < 0.002, "{from} → {to}: {got:?}, PROJ {expected:?}");
            assert!(t.accuracy() == accuracy || (t.accuracy().metres() - accuracy.metres()).abs() < 0.01, "{from} → {to}: {:?}", t.accuracy());
            let back = Transformer::new(to, from).unwrap().apply(got).unwrap();
            let tolerance = if is_geographic(from) { 1e-7 } else { 0.002 };
            assert!((back[0] - p[0]).abs() < tolerance && (back[1] - p[1]).abs() < tolerance, "{to} → {from}: {back:?}");
        }
        let pivot = Transformer::new("EPSG:27700", "EPSG:4258").unwrap();
        let ll = pivot.apply([530000.0, 180000.0]).unwrap();
        assert!((ll[0] + 0.128353940).abs() < 1e-8 && (ll[1] - 51.503990829).abs() < 1e-8, "{ll:?}");
        assert_eq!(pivot.accuracy(), Accuracy::Within(3.0));
    }

    #[test]
    fn prizren_and_pristina_agree_with_proj_using_epsg_6206_and_9486() {
        let mgi = "EPSG:6316";
        for (target, source, projected, reversed) in [
            ("EPSG:32634", [7478534.5001, 4674057.0101], [478101.8078, 4673162.8501], [7478534.5025, 4674056.9946]),
            ("EPSG:9141", [7513115.3669, 4724013.0052], [7512676.8210, 4724518.7283], [7513115.3650, 4724012.9949]),
        ] {
            for (from, to, p, expected) in [(mgi, target, source, projected), (target, mgi, projected, reversed)] {
                let t = Transformer::new(from, to).unwrap();
                let got = t.apply(p).unwrap();
                assert!((got[0] - expected[0]).hypot(got[1] - expected[1]) < 0.002, "{from} → {to}: {got:?}, PROJ {expected:?}");
                assert_eq!(t.accuracy(), Accuracy::Within(2.0));
            }
        }
    }

    #[test]
    #[ignore]
    fn wgs84_lands_in_rd_where_the_pdok_wfs_puts_it() {
        assert!(super::super::rdnap::grids().is_some(), "set NSGI_GRIDS");
        let rd = [176045.786, 318008.648];
        for (from, p) in [("EPSG:4326", [5.686040075060925, 50.851524740811286]), ("EPSG:3857", [632967.0857859292, 6595072.072622891])] {
            let t = Transformer::new(from, "EPSG:28992").unwrap();
            let got = t.apply(p).unwrap();
            assert!((got[0] - rd[0]).abs() < 0.002 && (got[1] - rd[1]).abs() < 0.002, "{from}: {got:?}, PDOK {rd:?}");
            assert_eq!(t.accuracy(), Accuracy::Within(1.0), "{from}");
        }
    }

    #[test]
    fn a_system_defined_by_hand_keeps_its_datum_shift() {
        register(CrsInfo {
            code: "USER:RD-OUD".into(),
            name: "RD van epsg.io".into(),
            region: "tekening".into(),
            proj4: "+proj=sterea +lat_0=52.15616055555555 +lon_0=5.38763888888889 +k=0.9999079 +x_0=155000 +y_0=463000 +ellps=bessel +towgs84=565.417,50.3319,465.552,-0.398957,0.343988,-1.8774,4.0725 +units=m +no_defs".into(),
        });
        let prj = r#"PROJCS["Bauvorhaben Nord",GEOGCS["GCS_Bauvorhaben",DATUM["D_Bauvorhaben",SPHEROID["Bessel_1841",6377397.155,299.1528128],TOWGS84[598.1,73.7,418.2,0.202,0.045,-2.455,6.7]],PRIMEM["Greenwich",0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",3500000],PARAMETER["False_Northing",0],PARAMETER["Central_Meridian",9],PARAMETER["Scale_Factor",1],PARAMETER["Latitude_Of_Origin",0],UNIT["Meter",1]]"#;
        let file = register_wkt(prj).unwrap();
        for (code, p, proj) in [("USER:RD-OUD", [121000.0, 487000.0], [4.8879707652683635, 52.36982620830612]), (file.as_str(), [3456000.0, 5427000.0], [8.397899112299335, 48.97876149565276])] {
            let t = Transformer::new(code, "EPSG:4326").unwrap();
            let ll = t.apply(p).unwrap();
            assert!((ll[0] - proj[0]).abs() < 1e-8 && (ll[1] - proj[1]).abs() < 1e-8, "{code}: {ll:?}, PROJ {proj:?}");
            assert_eq!(t.accuracy(), Accuracy::Unknown, "{code}");
            let back = Transformer::new("EPSG:4326", code).unwrap().apply(ll).unwrap();
            assert!((back[0] - p[0]).abs() < 0.001 && (back[1] - p[1]).abs() < 0.001, "{code}: {back:?}");
            assert!(Transformer::within(code, "EPSG:4326", SURVEY_GRADE).is_err());
        }
    }

    #[test]
    fn a_survey_asks_for_its_accuracy_and_is_told_what_there_is() {
        assert!(Transformer::within("EPSG:4258", "EPSG:25831", SURVEY_GRADE).is_ok());
        let refused = Transformer::within("EPSG:4326", "EPSG:28992", SURVEY_GRADE).err().unwrap();
        assert!(refused.contains("1 m") && refused.contains("5 cm"), "{refused}");
        assert!(Transformer::within("EPSG:4978", "EPSG:28992", SURVEY_GRADE).is_err());
    }

    #[test]
    fn normalizes_codes() {
        assert_eq!(normalize("urn:ogc:def:crs:EPSG::28992"), "EPSG:28992");
        assert_eq!(normalize("CRS:84"), "EPSG:4326");
        assert_eq!(normalize("3857"), "EPSG:3857");
        assert_eq!(normalize("urn:ogc:def:crs:ESRI::102100"), "ESRI:102100");
    }

    #[test]
    fn undoing_the_suppliers_publishing_gives_its_own_numbers_back() {
        let portal = [-73.849148338591, 40.580771566388];
        let city_model = [1026153.44931757, 150900.256648481];
        let metres_off = |p: XY| (p[0] - city_model[0]).hypot(p[1] - city_model[1]) * 1200.0 / 3937.0;
        let undone = Placement::default().published("EPSG:4326", "EPSG:2263", &Publishing::parse("esri:108190").unwrap(), "EPSG:2263").unwrap();
        assert!(metres_off(undone.apply(portal).unwrap()) < 0.001);
        let unstated = Transformer::new("EPSG:4326", "EPSG:2263").unwrap();
        let guessed = unstated.apply(portal).unwrap();
        assert!(metres_off(guessed) > 0.5 && unstated.accuracy().metres() >= metres_off(guessed), "{:?}", unstated.accuracy());
    }

    #[test]
    fn coordinates_stored_in_single_precision_are_only_good_to_decimetres() {
        let edmonton = [[-113.67725, 53.527775], [-113.67795, 53.52809], [-113.67901, 53.52841], [-113.679695, 53.52856], [-113.68048, 53.52867], [-113.681244, 53.528725]];
        let rounded = rounding(&edmonton, "EPSG:4326");
        assert!((0.3..0.4).contains(&rounded), "{rounded}");
        let new_york = [[-73.849148338591, 40.580771566388], [-73.849126020105, 40.580735621426], [-73.849197358238, 40.58071080565]];
        assert!(rounding(&new_york, "EPSG:4326") < 0.001);
        let t = Placement::default().published("EPSG:4326", "EPSG:3776", &Publishing::parse("none").unwrap(), "EPSG:3776").unwrap();
        t.apply(edmonton[0]).unwrap();
        t.rounded_to(rounded);
        assert_eq!(t.accuracy(), Accuracy::Within(rounded));
    }

    #[test]
    fn official_grids_are_found_through_versions_chains_and_grids_nobody_can_download() {
        for (from, to, published) in [("EPSG:32189", "EPSG:2951", 0.2), ("EPSG:2926", "EPSG:6596", 0.1), ("EPSG:23030", "EPSG:25830", 0.2), ("EPSG:27391", "EPSG:25832", 0.2), ("EPSG:2392", "EPSG:3067", 0.1)] {
            let accuracy = best(from, to).unwrap().metres();
            assert!(accuracy <= published + 1e-9, "{from} → {to}: {accuracy} m");
        }
    }

    #[test]
    fn each_country_uses_its_own_correction_grids() {
        for (place, ll, own, across) in [
            ("Thunder Bay", [-89.25, 48.38], "ca_", None),
            ("Duluth", [-92.1, 46.79], "us_", None),
            ("Vancouver", [-123.12, 49.28], "ca_", None),
            ("Point Roberts", [-123.06, 48.985], "us_", None),
            ("Juneau", [-134.42, 58.30], "us_", None),
            ("Whitehorse", [-135.05, 60.72], "ca_", None),
            ("the Peace Bridge", [-78.9056, 42.9069], "us_", Some("ca_")),
            ("Halifax", [-63.57, 44.65], "ca_", None),
            ("Monterrey", [-100.31, 25.67], "mx_", None),
            ("San Diego", [-117.16, 32.72], "us_", None),
        ] {
            let ground = table().ground(ll);
            assert_eq!((ground.own, ground.across), (own, across), "{place}");
        }
    }

    #[test]
    fn a_hundred_in_a_file_is_a_hundred_of_the_unit_it_states_or_else_of_its_coordinates() {
        for (stated, crs, metres, said) in [
            ("", "EPSG:8767", 30.48006, false),
            ("", "EPSG:2263", 30.48006, true),
            ("", "EPSG:2223", 30.48, true),
            ("", "EPSG:28992", 100.0, false),
            ("", "EPSG:4326", 100.0, false),
            ("meters", "EPSG:2263", 100.0, false),
            ("urn:ogc:def:uom:EPSG::9001", "EPSG:2263", 100.0, false),
            ("US survey foot", "EPSG:28992", 30.48006, false),
            ("foot_survey_us", "EPSG:28992", 30.48006, false),
            ("Feet (US)", "EPSG:28992", 30.48006, false),
            ("feet", "EPSG:28992", 30.48, false),
            ("furlong", "EPSG:2263", 30.48006, true),
            ("furlong", "EPSG:28992", 100.0, true),
            ("furlong", "EPSG:8767", 30.48006, false),
        ] {
            let unit = HeightUnit::in_file(super::super::units::stated(stated), crs);
            assert!((100.0 * unit.metres - metres).abs() < 1e-5, "{stated} {crs}: {}", unit.metres);
            assert_eq!(unit.assumption().is_some(), said, "{stated} {crs}");
            assert_eq!(unit.assumption().is_some_and(|s| s.contains(stated)), said, "{stated} {crs}");
        }
    }
}
