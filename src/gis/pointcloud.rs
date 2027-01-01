use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use super::files::Unresolved;
use super::units::Stated;
use super::{copc, downloads, http};
use crate::cores;
use crate::lang::{tr, tr_format};
use crate::sources::techniques::geotiff;

const BASE: &str = "https://fsn1.your-objectstorage.com/hwh-ahn";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Edition {
    Ahn4,
    Ahn5,
}

impl Edition {
    pub const ALL: [Edition; 2] = [Edition::Ahn5, Edition::Ahn4];
    pub fn label(self) -> &'static str {
        match self {
            Edition::Ahn4 => "AHN4 (2020–2022)",
            Edition::Ahn5 => "AHN5 (2023–2025)",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Edition::Ahn4 => "AHN4",
            Edition::Ahn5 => "AHN5",
        }
    }
    pub fn tile_url(self, x: i64, y: i64) -> String {
        let v = self.short();
        format!("{BASE}/{v}_KM/01_LAZ/{v}_C_{x:06}_{y:06}.COPC.LAZ")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Editions(BTreeSet<Edition>);

impl Editions {
    pub fn extend(&mut self, editions: impl IntoIterator<Item = Edition>) {
        self.0.extend(editions);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn name(&self) -> String {
        self.0.iter().map(|edition| edition.short()).collect::<Vec<_>>().join("+")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AskedEdition {
    #[default]
    NewestAvailable,
    Only(Edition),
}

impl AskedEdition {
    pub const ALL: [AskedEdition; 3] = [AskedEdition::NewestAvailable, AskedEdition::Only(Edition::Ahn5), AskedEdition::Only(Edition::Ahn4)];

    pub fn named(name: Option<&str>) -> Result<AskedEdition, String> {
        match name.map(str::to_ascii_uppercase).as_deref() {
            None | Some("NIEUWSTE" | "NEWEST") => Ok(AskedEdition::NewestAvailable),
            Some("AHN5" | "5") => Ok(AskedEdition::Only(Edition::Ahn5)),
            Some("AHN4" | "4") => Ok(AskedEdition::Only(Edition::Ahn4)),
            Some(_) => Err(tr("EDITIE: AHN5, AHN4 of NIEUWSTE (de nieuwste die er is).", "EDITIE: AHN5, AHN4 or NEWEST (the newest available).").into()),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AskedEdition::NewestAvailable => tr("Nieuwste die er is", "Newest available"),
            AskedEdition::Only(edition) => edition.label(),
        }
    }

    fn newest_first(self) -> Vec<Edition> {
        match self {
            AskedEdition::NewestAvailable => Edition::ALL.to_vec(),
            AskedEdition::Only(edition) => vec![edition],
        }
    }

    fn other_choice(self) -> String {
        let others = Edition::ALL.into_iter().filter(|edition| self != AskedEdition::Only(*edition)).map(Edition::short).collect::<Vec<_>>().join("/");
        tr_format!("Kies {others} (EDITIE={others}) of de nieuwste die er is (EDITIE=NIEUWSTE).", "Choose {others} (EDITIE={others}) or the newest available (EDITIE=NEWEST).")
    }
}

type Tile = (i64, i64);
const TILE_M: i64 = 1000;

#[derive(Clone, Debug, Default, PartialEq)]
struct TileAnswer {
    given: Option<Edition>,
    withheld: Vec<(Edition, u16)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileAnswers(BTreeMap<Tile, TileAnswer>);

impl TileAnswers {
    pub fn extend(&mut self, others: TileAnswers) {
        self.0.extend(others.0);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn reach(&mut self, beyond: &mut TileAnswers, asked: AskedEdition, is_asked: &dyn Fn([f64; 4]) -> bool) -> Result<(), String> {
        let reached: Vec<Tile> = beyond.0.keys().copied().filter(|(x, y)| is_asked([*x, *y, x + TILE_M, y + TILE_M].map(|side| side as f64))).collect();
        self.0.extend(reached.iter().filter_map(|tile| beyond.0.remove_entry(tile)));
        let AskedEdition::Only(edition) = asked else { return Ok(()) };
        let withheld = self.withheld(edition, |answer| answer.given.is_none());
        if withheld.tiles.is_empty() {
            return Ok(());
        }
        let (why, other) = (withheld.why(), asked.other_choice());
        Err(tr_format!("Gestopt, er is niets getekend: {why} {other}", "Stopped, nothing was drawn: {why} {other}"))
    }

    pub fn given(&self) -> usize {
        self.0.values().filter(|answer| answer.given.is_some()).count()
    }

    fn withheld(&self, edition: Edition, here: impl Fn(&TileAnswer) -> bool) -> Withheld {
        let tiles = self.0.iter().filter(|(_, answer)| here(answer));
        Withheld { edition: edition.short().into(), tiles: tiles.filter_map(|(tile, answer)| Some((*tile, answer.withheld.iter().find(|(of, _)| *of == edition)?.1))).collect() }
    }

    pub fn older_edition(&self, read: &Editions) -> Option<String> {
        let withheld = self.withheld(Edition::Ahn5, |answer| answer.given == Some(Edition::Ahn4));
        if !read.0.contains(&Edition::Ahn4) || withheld.tiles.is_empty() {
            return None;
        }
        let why = withheld.why();
        Some(if read.0.contains(&Edition::Ahn5) {
            tr_format!("Edities AHN4 en AHN5: {why} Daar komen de punten uit AHN4.", "Editions AHN4 and AHN5: {why} The points there are from AHN4.")
        } else {
            tr_format!("Editie AHN4: {why}", "Edition AHN4: {why}")
        })
    }

    fn given_by_no_edition(&self) -> Vec<Withheld> {
        Edition::ALL.into_iter().map(|edition| self.withheld(edition, |answer| answer.given.is_none())).filter(|withheld| !withheld.tiles.is_empty()).collect()
    }

    pub fn nothing_given(&self) -> Option<String> {
        if self.given() > 0 {
            return None;
        }
        let withheld = self.given_by_no_edition();
        let why = if answered_alike(&withheld) {
            let editions = withheld.iter().map(|withheld| withheld.edition.as_str()).collect::<Vec<_>>().join(tr(" en ", " and "));
            Withheld { edition: editions, tiles: withheld.into_iter().next()?.tiles }.why()
        } else {
            let answers = answers_of(&withheld);
            tr_format!("{answers}. De server antwoordt 403 als hij weigert, maar ook als een tegel er niet is.", "{answers}. The server answers 403 when it refuses, but also when a tile is not there.")
        };
        Some(tr_format!("Geen AHN-punten: {why} Er is niets getekend.", "No AHN points: {why} Nothing was drawn."))
    }

    pub fn left_empty(&self) -> Option<String> {
        let withheld = self.given_by_no_edition();
        (!withheld.is_empty() && self.given() > 0).then(|| {
            let answers = answers_of(&withheld);
            tr_format!("Een deel van het gebied is leeg: geen enkele AHN-editie gaf daar punten ({answers}).", "Part of the area is empty: no AHN edition gave points there ({answers}).")
        })
    }
}

fn answered_alike(editions: &[Withheld]) -> bool {
    editions.windows(2).all(|pair| pair[0].tiles == pair[1].tiles)
}

fn answers_of(editions: &[Withheld]) -> String {
    match editions {
        [first, ..] if answered_alike(editions) => first.answers(),
        _ => editions.iter().map(|withheld| format!("{}: {}", withheld.edition, withheld.answers())).collect::<Vec<_>>().join("; "),
    }
}

struct Withheld {
    edition: String,
    tiles: Vec<(Tile, u16)>,
}

impl Withheld {
    fn answers(&self) -> String {
        const NAMED: usize = 3;
        let by_status = self.tiles.iter().fold(BTreeMap::<u16, Vec<Tile>>::new(), |mut by, (tile, status)| {
            by.entry(*status).or_default().push(*tile);
            by
        });
        by_status.into_iter().map(|(status, tiles)| {
            let names = tiles.iter().take(NAMED).map(|(x, y)| format!("{x:06}_{y:06}")).collect::<Vec<_>>().join(", ");
            let more = tiles.len().saturating_sub(NAMED);
            let names = if more > 0 { tr_format!("{names} en nog {more}", "{names} and {more} more") } else { names };
            tr_format!("HTTP {status} voor tegel {names}", "HTTP {status} for tile {names}")
        }).collect::<Vec<_>>().join("; ")
    }

    fn why(&self) -> String {
        let (edition, answers) = (&self.edition, self.answers());
        if self.tiles.iter().any(|(_, status)| *status == 403) {
            tr_format!("de server weigerde {edition} ({answers}). Zo antwoordt hij ook als een tegel er niet is.", "the server refused {edition} ({answers}). It answers the same when a tile is not there.")
        } else {
            tr_format!("de server heeft {edition} hier niet ({answers}).", "the server does not have {edition} here ({answers}).")
        }
    }
}

pub const CLASSES: &[(u8, &str, [u8; 3])] = &[
    (2, "Maaiveld", [196, 160, 100]),
    (6, "Gebouwen", [214, 86, 64]),
    (9, "Water", [64, 128, 224]),
    (26, "Kunstwerken", [170, 90, 200]),
    (1, "Overig (o.a. begroeiing)", [86, 170, 72]),
    (14, "Hoogspanning", [240, 200, 40]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Colouring {
    #[default]
    Classification,
    Height,
    Rgb,
}

impl Colouring {
    pub const ALL: [Colouring; 3] = [Colouring::Classification, Colouring::Height, Colouring::Rgb];
    pub fn label(self) -> &'static str {
        match self {
            Colouring::Classification => crate::lang::tr("Klasse", "Class"),
            Colouring::Height => crate::lang::tr("Hoogte", "Height"),
            Colouring::Rgb => crate::lang::tr("RGB (luchtfoto)", "RGB (aerial photo)"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub edition: AskedEdition,
    pub spacing: f64,
    pub classes: Option<Vec<u8>>,
    pub include_noise: bool,
    pub colouring: Colouring,
    pub all_points: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { edition: AskedEdition::default(), spacing: 0.25, classes: None, include_noise: false, colouring: Colouring::default(), all_points: false }
    }
}

pub const POINT_LIMIT: u64 = 8_000_000;

fn marked_noise(class: u8) -> bool {
    matches!(class, 7 | 18)
}

impl Options {
    pub fn select_classes(&mut self, value: &str) -> Result<(), &'static str> {
        let all = value.eq_ignore_ascii_case("ALL");
        self.classes = if all {
            None
        } else {
            let classes = value.split([';', ',']).map(|s| s.trim().parse::<u8>()).collect::<Result<Vec<_>, _>>()
                .map_err(|_| crate::lang::tr("KLASSEN: geef klassen zoals 2;9 of ALL voor alle klassen.", "KLASSEN: give classes such as 2;9 or ALL for all classes."))?;
            Some(classes)
        };
        self.include_noise = all;
        Ok(())
    }

    pub fn keeps_class(&self, class: u8) -> bool {
        let noise = marked_noise(class);
        self.classes.as_ref().map_or(!noise, |classes| classes.contains(&class)) || noise && self.include_noise
    }

    pub fn has_selected_classes(&self) -> bool {
        self.include_noise || self.classes.as_ref().is_none_or(|classes| !classes.is_empty())
    }
}

pub struct Cloud {
    pub excluded_noise: u64,
    pub editions: Editions,
    pub xyz: Vec<[f64; 3]>,
    pub class: Vec<u8>,
    pub intensity: Vec<u16>,
    pub rgb: Option<Vec<[u8; 3]>>,
    pub spacing: f64,
    pub answers: TileAnswers,
}

impl Cloud {
    pub fn noise_note(&self) -> Option<String> {
        let n = self.excluded_noise;
        (n > 0).then(|| crate::lang::tr_format!(
            "Er zijn {n} punten overgeslagen die AHN als ruis markeert (klasse 7 of 18). Alle klassen ophalen met GIS_POINT_CLOUD KLASSEN=ALL",
            "Skipped {n} points marked as noise by AHN (class 7 or 18). To include all classes, run GIS_POINT_CLOUD KLASSEN=ALL"
        ))
    }
}

pub(crate) struct RangeReader {
    caller: http::Caller,
    url: String,
    len: u64,
    pos: u64,
    blocks: HashMap<u64, Arc<Vec<u8>>>,
    order: Vec<u64>,
    fetched: Arc<std::sync::atomic::AtomicU64>,
}

const BLOCK: u64 = 1 << 20;
const KEEP_BLOCKS: usize = 48;

impl RangeReader {
    fn open(url: &str, fetched: Arc<std::sync::atomic::AtomicU64>) -> Result<Self, http::Error> {
        let len = http::content_length(url)?;
        Ok(RangeReader::of(http::Caller::ANONYMOUS, url, len, fetched))
    }

    pub(crate) fn of(caller: http::Caller, url: &str, len: u64, fetched: Arc<std::sync::atomic::AtomicU64>) -> Self {
        Self { caller, url: url.to_string(), len, pos: 0, blocks: HashMap::new(), order: Vec::new(), fetched }
    }

    fn block(&mut self, index: u64) -> std::io::Result<Arc<Vec<u8>>> {
        if let Some(b) = self.blocks.get(&index) {
            return Ok(b.clone());
        }
        let start = index * BLOCK;
        let end = (start + BLOCK).min(self.len) - 1;
        let bytes = self.caller.get_range(&self.url, start, end).map_err(std::io::Error::other)?;
        self.fetched.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let b = Arc::new(bytes);
        self.blocks.insert(index, b.clone());
        self.order.push(index);
        if self.order.len() > KEEP_BLOCKS {
            let old = self.order.remove(0);
            self.blocks.remove(&old);
        }
        Ok(b)
    }
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let index = self.pos / BLOCK;
        let block = self.block(index)?;
        let offset = (self.pos - index * BLOCK) as usize;
        let n = buf.len().min(block.len().saturating_sub(offset));
        buf[..n].copy_from_slice(&block[offset..offset + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let next = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.len as i64 + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if next < 0 {
            return Err(std::io::Error::other(crate::lang::tr("sprong voor het begin van het bestand", "seek before the start of the file")));
        }
        self.pos = next as u64;
        Ok(self.pos)
    }
}

pub fn tiles_for(bbox: [f64; 4]) -> Vec<(i64, i64)> {
    let k = |v: f64| (v / 1000.0).floor() as i64 * 1000;
    let mut out = Vec::new();
    let mut y = k(bbox[1]);
    while (y as f64) < bbox[3] {
        let mut x = k(bbox[0]);
        while (x as f64) < bbox[2] {
            out.push((x, y));
            x += 1000;
        }
        y += 1000;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub xyz: [f64; 3],
    pub class: Option<u8>,
    pub rgb: Option<[u8; 3]>,
    pub intensity: u16,
    pub withheld: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Pass {
    pub read: u64,
    pub answers: TileAnswers,
    pub beyond: TileAnswers,
    pub bytes: u64,
    pub stopped: bool,
    pub withheld: bool,
}

impl Pass {
    pub fn what_was_left_out(&self) -> &'static str {
        if self.withheld { tr("De punten die als vervallen (withheld) zijn gemarkeerd, zijn weggelaten.", "The points marked as withheld were left out.") } else { "" }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn stream_ahn(bbox: [f64; 4], is_asked: &dyn Fn([f64; 4]) -> bool, edition: AskedEdition, spacing: f64, max_tiles: usize, progress: &dyn Fn(String), visit: &mut dyn FnMut(Edition, &Sample) -> bool) -> Result<Pass, String> {
    let fetched = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (tiles, answers, beyond) = open_ahn(bbox, is_asked, edition, max_tiles, &fetched, progress)?;
    let pass = stream_open(tiles, answers, bbox, spacing, &fetched, progress, visit)?;
    Ok(Pass { beyond, ..pass })
}

struct OpenTile {
    url: String,
    index: copc::Index,
    edition: Edition,
}

fn open_ahn(bbox: [f64; 4], is_asked: &dyn Fn([f64; 4]) -> bool, asked: AskedEdition, max_tiles: usize, fetched: &Arc<std::sync::atomic::AtomicU64>, progress: &dyn Fn(String)) -> Result<(Vec<OpenTile>, TileAnswers, TileAnswers), String> {
    let tiles = ahn_tiles(bbox, max_tiles)?;
    let mut open = Vec::new();
    let (mut answers, mut beyond) = (TileAnswers::default(), TileAnswers::default());
    for (k, tile) in tiles.iter().enumerate() {
        progress(crate::lang::tr_format!("AHN index tegel {}/{}…", "AHN index tile {}/{}…", k + 1, tiles.len()));
        let (found, answer) = open_tile(asked, *tile, fetched)?;
        beyond.0.insert(*tile, answer);
        open.extend(found);
        answers.reach(&mut beyond, asked, is_asked)?;
    }
    Ok((open, answers, beyond))
}

#[allow(clippy::too_many_arguments)]
fn stream_open(tiles: Vec<OpenTile>, answers: TileAnswers, bbox: [f64; 4], spacing: f64, fetched: &Arc<std::sync::atomic::AtomicU64>, progress: &dyn Fn(String), visit: &mut dyn FnMut(Edition, &Sample) -> bool) -> Result<Pass, String> {
    let n = tiles.len();
    let mut pass = Pass { answers, ..Pass::default() };
    for (k, tile) in tiles.into_iter().enumerate() {
        progress(crate::lang::tr_format!("{} tegel {}/{}…", "{} tile {}/{}…", tile.edition.short(), k + 1, n));
        stream_tile(&tile, (k, n), bbox, spacing, fetched, progress, visit, &mut pass)?;
        if pass.stopped {
            break;
        }
    }
    pass.bytes = fetched.load(std::sync::atomic::Ordering::Relaxed);
    Ok(pass)
}

#[allow(clippy::too_many_arguments)]
fn stream_tile(tile: &OpenTile, at: (usize, usize), bbox: [f64; 4], spacing: f64, fetched: &Arc<std::sync::atomic::AtomicU64>, progress: &dyn Fn(String), visit: &mut dyn FnMut(Edition, &Sample) -> bool, pass: &mut Pass) -> Result<(), String> {
    let area = ahn_bounds(bbox);
    let detail = if spacing > 0.0 { spacing.max(0.05) } else { 0.0 };
    let nodes = tile.index.nodes(levels_for(tile.index.spacing, detail), Some(&area));
    let fetch = || |from: u64, bytes: u64| -> Result<Vec<u8>, String> {
        let part = http::Caller::ANONYMOUS.get_range(&tile.url, from, from + bytes - 1).map_err(|e| e.to_string())?;
        fetched.fetch_add(part.len() as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(part)
    };
    let (mut read, mut withheld) = (pass.read, pass.withheld);
    let whole = read_nodes(&tile.index, &nodes, Some(&area), 1.0, downloads::CONNECTIONS, fetch, |s| {
        read += 1;
        withheld |= s.withheld;
        if !s.withheld && !visit(tile.edition, &s) {
            return false;
        }
        if read.is_multiple_of(250_000) {
            progress(crate::lang::tr_format!(
                "{} tegel {}/{}: {} punten, {:.1} MB opgehaald…", "{} tile {}/{}: {} points, {:.1} MB fetched…",
                tile.edition.short(),
                at.0 + 1,
                at.1,
                crate::lang::grouped(read as f64, 0),
                fetched.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6
            ));
        }
        true
    });
    (pass.read, pass.withheld) = (read, withheld);
    pass.stopped = !whole.map_err(|e| format!("{}: {}: {e}", tile.edition.short(), crate::lang::tr("de puntenwolk kon niet worden gelezen", "the point cloud could not be read")))?;
    Ok(())
}

pub(crate) fn read_nodes<Fetch: FnMut(u64, u64) -> Result<Vec<u8>, String>>(
    index: &copc::Index,
    nodes: &[copc::Node],
    area: Option<&las::Bounds>,
    height_unit: f64,
    workers: usize,
    source: impl Fn() -> Fetch + Sync,
    mut each: impl FnMut(Sample) -> bool,
) -> Result<bool, String> {
    let runs = copc::runs(nodes, BLOCK);
    let failure = std::sync::OnceLock::new();
    let unpack = || {
        let mut fetch = source();
        let (runs, failure) = (&runs, &failure);
        move |run: usize| -> Result<Vec<Sample>, String> {
            if let Some(why) = failure.get() {
                return Err(String::clone(why));
            }
            let nodes = &nodes[runs[run].clone()];
            let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
            let packed = fetch(first.offset, last.offset + last.bytes - first.offset).inspect_err(|why| drop(failure.set(why.clone())))?;
            let mut samples = Vec::new();
            for node in nodes {
                let start = (node.offset - first.offset) as usize;
                let part = packed.get(start..start + node.bytes as usize).ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof).to_string())?;
                let points = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| index.points(node, part, area, |p| las_sample(p, height_unit))));
                samples.extend(points.map_err(|_| crate::lang::tr("de COPC-puntenwolk is onleesbaar", "the COPC point cloud is unreadable"))??);
            }
            Ok(samples)
        }
    };
    let mut result: Result<bool, String> = Ok(true);
    cores::in_order(runs.len(), workers, unpack, |samples: Result<Vec<Sample>, String>| {
        result = samples.map(|samples| samples.into_iter().all(&mut each));
        matches!(result, Ok(true))
    });
    result
}

fn ahn_tiles(bbox: [f64; 4], max_tiles: usize) -> Result<Vec<(i64, i64)>, String> {
    let tiles = tiles_for(bbox);
    if tiles.is_empty() {
        return Err(crate::lang::tr("leeg gebied", "empty area").into());
    }
    if tiles.len() > max_tiles {
        return Err(format!("{} {} {}", crate::lang::tr("het gebied raakt", "the area touches"), tiles.len(), crate::lang::tr("AHN-tegels van 1 km²; kies een kleiner gebied", "AHN tiles of 1 km²; choose a smaller area")));
    }
    Ok(tiles)
}

fn ahn_bounds(bbox: [f64; 4]) -> las::Bounds {
    las::Bounds { min: las::Vector { x: bbox[0], y: bbox[1], z: -200.0 }, max: las::Vector { x: bbox[2], y: bbox[3], z: 2000.0 } }
}

fn open_tile(asked: AskedEdition, (x, y): Tile, fetched: &Arc<std::sync::atomic::AtomicU64>) -> Result<(Option<OpenTile>, TileAnswer), String> {
    let mut answer = TileAnswer::default();
    for edition in asked.newest_first() {
        let url = edition.tile_url(x, y);
        match RangeReader::open(&url, fetched.clone()) {
            Ok(mut r) => {
                let index = copc::Index::read(&mut r).map_err(|e| format!("{}: {e}", edition.short()))?;
                answer.given = Some(edition);
                return Ok((Some(OpenTile { url, index, edition }), answer));
            }
            Err(e) => match e.status {
                Some(status @ (403 | 404)) if !e.firewall => answer.withheld.push((edition, status)),
                _ => return Err(e.into()),
            },
        }
    }
    Ok((None, answer))
}

#[derive(Clone, Debug, PartialEq)]
pub struct TileLevels {
    pub copc_spacing: f64,
    pub per_level: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AhnIndex {
    pub tiles: Vec<TileLevels>,
    pub answers: TileAnswers,
}

impl AhnIndex {
    fn of(tiles: &[OpenTile], answers: TileAnswers, bbox: [f64; 4]) -> Result<AhnIndex, String> {
        answers.nothing_given().map_or(Ok(()), Err)?;
        Ok(AhnIndex { tiles: tiles.iter().map(|tile| levels_of(&tile.index, bbox)).collect(), answers })
    }

    pub fn older_edition(&self) -> Option<String> {
        self.answers.older_edition(&Editions(self.answers.0.values().filter_map(|answer| answer.given).collect()))
    }
}

pub fn tile_levels(bbox: [f64; 4], edition: AskedEdition, progress: &dyn Fn(String)) -> Result<AhnIndex, String> {
    let fetched = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (tiles, answers, _) = open_ahn(bbox, &|_| true, edition, AHN_MAX_TILES, &fetched, progress)?;
    AhnIndex::of(&tiles, answers, bbox)
}

fn levels_of(index: &copc::Index, bbox: [f64; 4]) -> TileLevels {
    let nodes = index.nodes(usize::MAX, Some(&ahn_bounds(bbox)));
    let mut per_level = vec![0; nodes.iter().map(|node| node.level + 1).max().unwrap_or(0)];
    for node in nodes {
        per_level[node.level] += node.points;
    }
    TileLevels { copc_spacing: index.spacing, per_level }
}

pub fn levels_for(copc_spacing: f64, spacing: f64) -> usize {
    if spacing <= 0.0 {
        return usize::MAX;
    }
    1.max((copc_spacing / spacing).log2().ceil() as i32 + 1) as usize
}

pub fn count_at(tiles: &[TileLevels], spacing: f64) -> u64 {
    tiles.iter().map(|t| t.per_level.iter().take(levels_for(t.copc_spacing, spacing)).sum::<u64>()).sum()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub spacing: f64,
    pub points: u64,
    pub requested_points: u64,
    pub requested_spacing: f64,
}

impl Plan {
    pub fn coarsened(&self) -> bool {
        self.spacing != self.requested_spacing
    }
}

pub fn plan(tiles: &[TileLevels], requested: f64, limit: u64, all_points: bool) -> Plan {
    let requested_points = count_at(tiles, requested);
    let mut p = Plan { spacing: requested, points: requested_points, requested_points, requested_spacing: requested };
    if all_points || requested <= 0.0 {
        return p;
    }
    while p.points > limit && tiles.iter().any(|t| levels_for(t.copc_spacing, p.spacing) > 1) {
        p.spacing *= 2.0;
        p.points = count_at(tiles, p.spacing);
    }
    p
}

pub fn ask_first(can_ask: bool, spacing: f64, count: impl FnOnce() -> Result<AhnIndex, String>) -> Option<Plan> {
    if !can_ask {
        return None;
    }
    let p = plan(&count().ok()?.tiles, spacing.max(0.05), POINT_LIMIT, false);
    (p.requested_points > POINT_LIMIT).then_some(p)
}

const AHN_MAX_TILES: usize = 16;

pub fn fetch(bbox: [f64; 4], opt: &Options, progress: &dyn Fn(String)) -> Result<Cloud, String> {
    if !opt.has_selected_classes() {
        return Err(crate::lang::tr("Kies ten minste één puntenwolkklasse.", "Select at least one point cloud class.").into());
    }
    let fetched = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (tiles, answers, _) = open_ahn(bbox, &|_| true, opt.edition, AHN_MAX_TILES, &fetched, progress)?;
    let index = AhnIndex::of(&tiles, answers, bbox)?;
    let p = plan(&index.tiles, opt.spacing.max(0.05), POINT_LIMIT, opt.all_points);
    let read = Editions(tiles.iter().map(|tile| tile.edition).collect());
    let mut cloud = gather(opt, |visit| stream_open(tiles, index.answers, bbox, p.spacing, &fetched, progress, visit))?;
    if cloud.xyz.is_empty() {
        if let Some(note) = cloud.noise_note() {
            return Err(note);
        }
        return Err(crate::lang::tr_format!("{} heeft hier geen punten (buiten Nederland, of andere klassen kiezen)", "{} has no points here (outside the Netherlands, or choose other classes)", read.name()));
    }
    cloud.spacing = p.spacing;
    Ok(cloud)
}

fn gather(opt: &Options, stream: impl FnOnce(&mut dyn FnMut(Edition, &Sample) -> bool) -> Result<Pass, String>) -> Result<Cloud, String> {
    let mut cloud = Cloud { excluded_noise: 0, editions: Editions::default(), xyz: Vec::new(), class: Vec::new(), intensity: Vec::new(), rgb: None, spacing: opt.spacing, answers: TileAnswers::default() };
    let mut rgb: Vec<[u8; 3]> = Vec::new();
    let mut any_rgb = false;
    let pass = stream(&mut |edition, s| {
        let class = s.class.unwrap_or(0);
        if !opt.keeps_class(class) {
            if marked_noise(class) {
                cloud.excluded_noise += 1;
            }
            return true;
        }
        cloud.editions.extend([edition]);
        cloud.xyz.push(s.xyz);
        cloud.class.push(class);
        cloud.intensity.push(s.intensity);
        match s.rgb {
            Some(c) => {
                any_rgb = true;
                rgb.push(c);
            }
            None => rgb.push([0, 0, 0]),
        }
        true
    })?;
    cloud.answers = pass.answers;
    if any_rgb {
        cloud.rgb = Some(rgb);
    }
    Ok(cloud)
}

pub const FILE_EXTENSIONS: &[&str] = &["las", "laz", "e57", "ply", "pts", "xyz"];

pub fn is_point_file(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    FILE_EXTENSIONS.contains(&ext.as_str()) || (ext == "txt" && txt_is_points(path))
}

pub fn txt_is_points(path: &Path) -> bool {
    let Ok(f) = std::fs::File::open(path) else { return false };
    let mut head = String::new();
    let _ = f.take(4096).read_to_string(&mut head);
    let mut lines = head.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("//"));
    let Some(first) = lines.next() else { return false };
    let first = if first.parse::<u64>().is_ok() { lines.next().unwrap_or("") } else { first };
    let fields: Vec<&str> = first.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';').filter(|f| !f.is_empty()).collect();
    fields.len() >= 3 && fields.iter().all(|f| f.parse::<f64>().is_ok())
}

pub fn is_copc(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    (ext == "las" || ext == "laz") && copc_index(path).is_ok()
}

pub fn file_crs(path: &Path) -> Result<Option<String>, Unresolved> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "las" | "laz" => las_projection(path).map_or(Ok(None), |stated| stated.system()),
        "e57" => e57_system(path),
        _ => Ok(None),
    }
}

fn e57_system(path: &Path) -> Result<Option<String>, Unresolved> {
    let Ok(reader) = e57::E57Reader::from_file(path) else { return Ok(None) };
    let Some(said) = reader.coordinate_metadata().map(str::trim).filter(|said| !said.is_empty()) else { return Ok(None) };
    let known = |code: String| super::crs::known(&code).map(|_| super::crs::without_height(&code));
    let numbered = || {
        let digits: String = said.to_ascii_uppercase().split("EPSG").nth(1)?.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
        Some(format!("EPSG:{digits}")).filter(|_| !said.contains('['))
    };
    match super::files::named_system(said) {
        Ok(code) => Ok(code.and_then(known)),
        Err(unknown) => numbered().and_then(known).map(Some).ok_or(unknown),
    }
}

pub(crate) fn height_unit(path: &Path, site: Option<&super::site::Site>, crs: &str) -> super::crs::HeightUnit {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "e57" { return super::crs::HeightUnit::e57(crs); }
    let own = matches!(ext.as_str(), "las" | "laz").then(|| las_projection(path)).flatten().and_then(|stated| stated.height_unit());
    let stated = super::units::known_first(own, || super::files::prj_height_unit(path));
    match site {
        Some(site) => site.height_unit(stated, crs),
        None => super::crs::HeightUnit::in_file(stated, crs),
    }
}

fn las_sample(p: las::Point, height_unit: f64) -> Sample {
    Sample { xyz: [p.x, p.y, p.z * height_unit], class: Some(u8::from(p.classification)), rgb: p.color.map(|c| [(c.red >> 8) as u8, (c.green >> 8) as u8, (c.blue >> 8) as u8]), intensity: p.intensity, withheld: p.is_withheld }
}

const BLOCK_POINTS: u64 = 50_000;
const LARGEST_BLOCK: u64 = 1_000_000;

fn unpacked<T>(read: impl FnOnce() -> las::Result<T>) -> Result<T, String> {
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read));
    read.map_err(|_| crate::lang::tr("onleesbare punten", "unreadable points"))?.map_err(|e| e.to_string())
}

pub(crate) fn open_las(path: &Path) -> Result<las::Reader, String> {
    unpacked(|| las::Reader::from_path(path))
}

fn separate_block(reader: &mut las::Reader) -> Option<u64> {
    if !reader.header().point_format().is_compressed {
        return Some(BLOCK_POINTS);
    }
    let chunks = reader.header().laz_vlr().ok().filter(|v| !v.uses_variable_size_chunks())?;
    let block = u64::from(chunks.chunk_size());
    (1..=LARGEST_BLOCK).contains(&block).then_some(block).filter(|_| unpacked(|| reader.seek(0)).is_ok())
}

fn read_blocks(path: &Path, total: u64, block: u64, height_unit: f64, each: &mut dyn FnMut(Sample) -> bool) -> Result<(), String> {
    let mut result = Ok(());
    let worker = || {
        let mut reader = open_las(path);
        move |n: usize| -> Result<Vec<Sample>, String> {
            let reader = reader.as_mut().map_err(|e| e.clone())?;
            unpacked(|| {
                reader.seek(n as u64 * block)?;
                (0..block).map_while(|_| reader.read_point().transpose()).map(|p| p.map(|p| las_sample(p, height_unit))).collect()
            })
        }
    };
    cores::in_order(total.div_ceil(block) as usize, cores::count(), worker, |samples: Result<Vec<Sample>, String>| match samples {
        Ok(samples) => samples.into_iter().all(&mut *each),
        Err(e) => {
            result = Err(e);
            false
        }
    });
    result
}

fn copc_index(path: &Path) -> Result<copc::Index, String> {
    copc::Index::read(&mut std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?))
}

fn part_of_file(path: &Path) -> impl FnMut(u64, u64) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path);
    move |from, bytes| {
        let mut part = Vec::new();
        let file = file.as_mut().map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(from)).and_then(|_| file.take(bytes).read_to_end(&mut part)).map_err(|e| e.to_string())?;
        Ok(part)
    }
}

const LARGEST_DESCRIPTION: u64 = 1 << 20;

#[derive(Default)]
pub(crate) struct Projection {
    records: Vec<(u16, Vec<u8>)>,
    is_partly_unread: bool,
}

impl Projection {
    const WKT: u16 = 2112;

    fn is_projection(user_id: &str) -> bool { user_id.trim_end_matches('\0').eq_ignore_ascii_case("LASF_Projection") }

    pub(crate) fn stated_in(header: &las::Header, source: impl Read + Seek) -> Self {
        let records = header.vlrs().iter().filter(|v| Self::is_projection(&v.user_id)).map(|v| (v.record_id, v.data.clone())).collect();
        let mut stated = Self { records, is_partly_unread: false };
        if stated.wkt().is_none() {
            stated.is_partly_unread = stated.add_extended(source).is_none();
        }
        stated
    }

    fn add_extended(&mut self, mut source: impl Read + Seek) -> Option<()> {
        const FIRST_VERSION_WITH_EXTENDED: [u8; 2] = [1, 4];
        const ITS_HEADER: u64 = 375;
        let mut header = Vec::new();
        source.rewind().and_then(|()| source.by_ref().take(ITS_HEADER).read_to_end(&mut header)).ok()?;
        if header.get(24..26)? < FIRST_VERSION_WITH_EXTENDED.as_slice() { return Some(()); }
        let mut at = u64::from_le_bytes(header.get(235..243)?.try_into().ok()?);
        let count = u32::from_le_bytes(header.get(243..247)?.try_into().ok()?);
        for _ in 0..count {
            let mut head = [0u8; 60];
            source.seek(SeekFrom::Start(Some(at).filter(|at| *at >= ITS_HEADER)?)).and_then(|_| source.read_exact(&mut head)).ok()?;
            let id = u16::from_le_bytes([head[18], head[19]]);
            let length = u64::from_le_bytes(head[20..28].try_into().ok()?);
            if Self::is_projection(&String::from_utf8_lossy(&head[2..18])) {
                let mut data = vec![0; usize::try_from(length).ok().filter(|_| length <= LARGEST_DESCRIPTION)?];
                source.read_exact(&mut data).ok()?;
                self.records.push((id, data));
                if self.wkt().is_some() { break; }
            }
            at = at.checked_add(head.len() as u64)?.checked_add(length)?;
        }
        Some(())
    }

    fn record(&self, id: u16) -> Option<&Vec<u8>> { self.records.iter().find(|(its, _)| *its == id).map(|(_, data)| data) }

    fn wkt(&self) -> Option<String> {
        self.records.iter().filter(|(id, _)| *id == Self::WKT)
            .map(|(_, data)| String::from_utf8_lossy(data).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned())
            .find(|wkt| !wkt.is_empty())
    }

    fn geokeys(&self) -> Vec<u64> {
        self.record(geotiff::GEO_KEYS).map(|d| d.chunks_exact(2).map(|b| u64::from(u16::from_le_bytes([b[0], b[1]]))).collect()).unwrap_or_default()
    }

    pub(crate) fn system(&self) -> Result<Option<String>, Unresolved> {
        let wkt = self.wkt();
        let known = |code: String| super::crs::known(&code).map(|_| super::crs::without_height(&code));
        if let Some(code) = wkt.as_deref().and_then(super::files::crs_from_wkt).and_then(known) {
            return Ok(Some(code));
        }
        let texts = self.record(geotiff::GEO_TEXTS).map(|data| String::from_utf8_lossy(data)).unwrap_or_default();
        match (geotiff::stated_system(&self.geokeys(), &texts), wkt.as_deref().and_then(super::files::system_said)) {
            (Ok(None) | Err(_), Some(unknown)) => Err(unknown),
            (Ok(None), None) if self.is_partly_unread => Err(Unresolved::partly_unread()),
            (by_its_keys, _) => by_its_keys,
        }
    }

    pub(crate) fn height_unit(&self) -> Option<Stated> {
        match self.wkt() {
            Some(wkt) => super::wkt::height_unit(&wkt),
            None => super::rasterbestand::stated_height_unit(&self.geokeys()),
        }
    }
}

fn las_projection(path: &Path) -> Option<Projection> {
    let reader = open_las(path).ok()?;
    Some(Projection::stated_in(reader.header(), std::io::BufReader::new(std::fs::File::open(path).ok()?)))
}

pub fn stream_file(path: &Path, bbox: Option<[f64; 4]>, spacing: f64, crs: &str, height_unit: f64, progress: &dyn Fn(String), visit: &mut dyn FnMut(&Sample) -> bool) -> Result<Pass, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut pass = Pass::default();
    if ext == "las" || ext == "laz" {
        let damaged = |e: String| crate::lang::tr_format!("{name}: het bestand is beschadigd of niet compleet ({e})", "{name}: the file is damaged or incomplete ({e})");
        let mut reader = open_las(path).map_err(damaged)?;
        let total = reader.header().number_of_points();
        let index = copc_index(path).ok();
        let mut each = |s: Sample| {
            pass.read += 1;
            pass.withheld |= s.withheld;
            pass.stopped = !s.withheld && !visit(&s);
            if !pass.stopped && pass.read.is_multiple_of(1_000_000) {
                progress(match index {
                    Some(_) => format!("{name}: {}…", crate::lang::grouped(pass.read as f64, 0)),
                    None => format!("{name}: {} / {}…", crate::lang::grouped(pass.read as f64, 0), crate::lang::grouped(total as f64, 0)),
                });
            }
            !pass.stopped
        };
        if let Some(index) = &index {
            let area = bbox.map(|b| las::Bounds { min: las::Vector { x: b[0], y: b[1], z: -1.0e6 }, max: las::Vector { x: b[2], y: b[3], z: 1.0e6 } });
            let nodes = index.nodes(levels_for(index.spacing, spacing), area.as_ref());
            read_nodes(index, &nodes, area.as_ref(), height_unit, cores::count(), || part_of_file(path), each).map_err(damaged)?;
            return Ok(pass);
        }
        match separate_block(&mut reader) {
            Some(block) => read_blocks(path, total, block, height_unit, &mut each).map_err(damaged)?,
            None => {
                while let Some(point) = unpacked(|| reader.read_point()).map_err(damaged)? {
                    if !each(las_sample(point, height_unit)) {
                        break;
                    }
                }
            }
        }
        return Ok(pass);
    }
    let known = ["e57", "ply", "pts", "xyz", "txt", "asc", "csv", "ptx", "pcd"];
    if !known.contains(&ext.as_str()) {
        return Err(format!("{name}: {}", crate::lang::tr("geen puntenwolkformaat (LAS, LAZ, E57, PLY, PTS, XYZ)", "not a point cloud format (LAS, LAZ, E57, PLY, PTS, XYZ)")));
    }
    let plan_unit = if ext == "e57" { super::crs::plane_unit_in_metres(crs) } else { 1.0 };
    let mut stop = false;
    let r = pointcloud_core::visit_points(path, &mut |p: pointcloud_core::Point| {
        pass.read += 1;
        let s = Sample { xyz: [p.xyz[0] / plan_unit, p.xyz[1] / plan_unit, p.xyz[2] * height_unit], class: p.classification, rgb: p.rgb, intensity: p.intensity.unwrap_or(0), withheld: false };
        if !visit(&s) {
            stop = true;
            return Err(pointcloud_core::LoadError::Cancelled);
        }
        if pass.read.is_multiple_of(1_000_000) {
            progress(format!("{name}: {}…", crate::lang::grouped(pass.read as f64, 0)));
        }
        Ok(())
    });
    match r {
        Ok(()) => {}
        Err(_) if stop => pass.stopped = true,
        Err(e) => return Err(format!("{name}: {e}")),
    }
    Ok(pass)
}

pub fn colours(cloud: &Cloud, scheme: Colouring) -> Vec<[u8; 3]> {
    let by_class = |c: u8| CLASSES.iter().find(|k| k.0 == c).map(|k| k.2).unwrap_or([160, 160, 160]);
    match scheme {
        Colouring::Rgb if cloud.rgb.is_some() => cloud.rgb.clone().unwrap_or_default(),
        Colouring::Height => by_height(&cloud.xyz),
        _ => cloud.class.iter().map(|c| by_class(*c)).collect(),
    }
}

pub fn by_height(xyz: &[[f64; 3]]) -> Vec<[u8; 3]> {
    let mut z: Vec<f64> = xyz.iter().map(|p| p[2]).collect();
    z.sort_unstable_by(f64::total_cmp);
    let lo = z[z.len() * 2 / 100];
    let hi = z[(z.len() * 98 / 100).min(z.len() - 1)].max(lo + 0.1);
    xyz.iter().map(|p| ramp(((p[2] - lo) / (hi - lo)).clamp(0.0, 1.0))).collect()
}

fn ramp(t: f64) -> [u8; 3] {
    let stops = [[40.0, 70.0, 200.0], [40.0, 190.0, 220.0], [70.0, 190.0, 80.0], [240.0, 220.0, 60.0], [220.0, 60.0, 50.0]];
    let f = t * (stops.len() - 1) as f64;
    let i = (f.floor() as usize).min(stops.len() - 2);
    let u = f - i as f64;
    let mix = |k: usize| (stops[i][k] + (stops[i + 1][k] - stops[i][k]) * u).round() as u8;
    [mix(0), mix(1), mix(2)]
}

const NODE_EDGE: f64 = 200.0;
const NODE_RECORD: usize = 368;
const POINT_RECORD: usize = 20;
const HEADER: usize = 0x200;

pub fn write_rcs(dir: &Path, stem: &str, xyz: &[[f64; 3]], colours: &[[u8; 3]], intensity: &[u16]) -> Result<std::path::PathBuf, String> {
    if xyz.is_empty() {
        return Err(crate::lang::tr("geen punten", "no points").into());
    }
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for p in xyz {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let key = |p: &[f64; 3]| -> (i64, i64, i64) {
        (((p[0] - lo[0]) / NODE_EDGE).floor() as i64, ((p[1] - lo[1]) / NODE_EDGE).floor() as i64, ((p[2] - lo[2]) / NODE_EDGE).floor() as i64)
    };
    let mut nodes: HashMap<(i64, i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in xyz.iter().enumerate() {
        nodes.entry(key(p)).or_default().push(i);
    }
    let mut keys: Vec<_> = nodes.keys().copied().collect();
    keys.sort();

    let mut directory: Vec<u8> = Vec::with_capacity(8 + keys.len() * NODE_RECORD);
    directory.extend_from_slice(&(keys.len() as u64).to_le_bytes());
    let corner = |k: &(i64, i64, i64)| [lo[0] + k.0 as f64 * NODE_EDGE, lo[1] + k.1 as f64 * NODE_EDGE, lo[2] + k.2 as f64 * NODE_EDGE];
    let packed_points = |n: usize| {
        let members = &nodes[&keys[n]];
        let cube = corner(&keys[n]);
        let mut data: Vec<u8> = Vec::with_capacity(members.len() * POINT_RECORD);
        for i in 0..members.len() as u32 {
            data.extend_from_slice(&i.to_le_bytes());
        }
        for &i in members {
            let p = xyz[i];
            let q = |v: f64, o: f64| (((v - o) * 1000.0).round().clamp(0.0, 262_143.0)) as u64;
            let packed = q(p[0], cube[0]) | q(p[1], cube[1]) << 18 | q(p[2], cube[2]) << 36;
            data.extend_from_slice(&packed.to_le_bytes());
            data.push((intensity.get(i).copied().unwrap_or(0) >> 8) as u8);
            let c = colours.get(i).copied().unwrap_or([200, 200, 200]);
            data.extend_from_slice(&[c[2], c[1], c[0]]);
            data.extend_from_slice(&u16::MAX.to_le_bytes());
            data.extend_from_slice(&[0, 0]);
        }
        data
    };
    for k in &keys {
        let members = &nodes[k];
        let mut record = vec![0u8; NODE_RECORD];
        for (j, v) in corner(k).iter().enumerate() {
            record[j * 8..j * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        record[96..100].copy_from_slice(&1u32.to_le_bytes());
        record[100..104].copy_from_slice(&(members.len() as u32).to_le_bytes());
        record[104..108].copy_from_slice(&((members.len() * POINT_RECORD) as u32).to_le_bytes());
        record[236..240].copy_from_slice(&(members.len() as u32).to_le_bytes());
        directory.extend_from_slice(&record);
    }

    let mut header = vec![0u8; HEADER];
    header[0..5].copy_from_slice(b"ADOCT");
    header[5] = 3;
    let put3 = |h: &mut Vec<u8>, at: usize, v: [f64; 3]| {
        for (j, x) in v.iter().enumerate() {
            h[at + j * 8..at + j * 8 + 8].copy_from_slice(&x.to_le_bytes());
        }
    };
    put3(&mut header, 0x10, [0.0; 3]);
    put3(&mut header, 0x28, [0.0; 3]);
    put3(&mut header, 0x40, [1.0; 3]);
    put3(&mut header, 0xA0, lo);
    put3(&mut header, 0xB8, hi);
    header[0xE0] = 1;
    header[0xE1] = 0;
    header[0xE2] = 1;
    let id = scan_id(xyz.len(), lo);
    header[0xE3..0xE3 + id.len()].copy_from_slice(id.as_bytes());
    let data_at = HEADER as u64;
    let data_size = (xyz.len() * POINT_RECORD) as u64;
    let dir_at = data_at + data_size;
    header[0x129..0x12D].copy_from_slice(&2u32.to_le_bytes());
    let entry = |h: &mut Vec<u8>, at: usize, kind: u64, offset: u64, size: u64| {
        h[at..at + 8].copy_from_slice(&kind.to_le_bytes());
        h[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
        h[at + 16..at + 24].copy_from_slice(&size.to_le_bytes());
    };
    entry(&mut header, 0x12D, 1, data_at, data_size);
    entry(&mut header, 0x12D + 24, 2, dir_at, directory.len() as u64);

    write_scan(dir, stem, |f| {
        f.write_all(&header)?;
        let mut written = Ok(());
        cores::in_order(keys.len(), cores::count(), || packed_points, |data| {
            written = f.write_all(&data);
            written.is_ok()
        });
        written?;
        f.write_all(&directory)
    })
}

const MAX_NAME: usize = 200;

fn scan_name(stem: &str, stamp: &str, suffix: &str) -> String {
    let tail = format!("_{stamp}-{suffix}.rcs");
    let mut clean: String = stem.to_lowercase().chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    if clean.is_empty() {
        clean = "puntenwolk".into();
    }
    clean.truncate(MAX_NAME.saturating_sub(tail.len()));
    clean + &tail
}

fn create_scan(dir: &Path, stem: &str, stamp: &str, taken: &[String], suffix: &mut dyn FnMut() -> String) -> Result<(crate::output::Output, std::path::PathBuf), String> {
    let taken: Vec<String> = taken.iter().map(|t| t.to_lowercase()).collect();
    for _ in 0..64 {
        let name = scan_name(stem, stamp, &suffix());
        if taken.contains(&name) {
            continue;
        }
        let path = dir.join(&name);
        match crate::output::create_new(&path) {
            Ok(f) => return Ok((f, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("{}: {}", dir.display(), crate::lang::tr("geen vrije bestandsnaam voor de puntenwolk", "no free file name for the point cloud")))
}

fn write_scan(dir: &Path, stem: &str, write: impl FnOnce(&mut crate::output::Output) -> std::io::Result<()>) -> Result<std::path::PathBuf, String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let taken: Vec<String> = std::fs::read_dir(dir).map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    let (mut f, path) = create_scan(dir, stem, &stamp, &taken, &mut || format!("{:08x}", random_u64() as u32))?;
    if let Err(e) = write(&mut f) {
        return Err(if f.abandon() {
            crate::lang::tr_format!("{}: {e}. Het lege bestand kan weg.", "{}: {e}. The empty file can be removed.", path.display())
        } else {
            format!("{}: {e}", path.display())
        });
    }
    f.finish()
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.write_u32(std::process::id());
    h.finish()
}

fn scan_id(n: usize, lo: [f64; 3]) -> String {
    let a = (lo[0] * 100.0) as u64 ^ (n as u64).rotate_left(17);
    let b = (lo[1] * 100.0) as u64 ^ (lo[2] * 100.0) as u64;
    format!("{{{:08X}-{:04X}-{:04X}-{:04X}-{:012X}}}", a as u32, (a >> 32) as u16, (b >> 48) as u16, b as u16, (b >> 16) & 0xFFFF_FFFF_FFFF)
}

#[cfg(test)]
#[test]
fn empty_class_selection_stays_empty_until_a_class_is_selected() {
    let mut opt = Options::default();
    assert!(opt.has_selected_classes());
    assert!(opt.keeps_class(2) && opt.keeps_class(6));

    opt.classes = Some(vec![2]);
    assert!(opt.keeps_class(2) && !opt.keeps_class(6));
    opt.classes.as_mut().unwrap().clear();
    assert!(!opt.has_selected_classes());
    assert!(!opt.keeps_class(2) && !opt.keeps_class(6));
    let result = fetch([104000.0, 425000.0, 105000.0, 426000.0], &opt, &|_| {
        panic!("an empty class selection started a fetch");
    });
    assert_eq!(
        result.err().as_deref(),
        Some(crate::lang::tr("Kies ten minste één puntenwolkklasse.", "Select at least one point cloud class.")),
    );

    opt.classes.as_mut().unwrap().push(6);
    assert!(opt.has_selected_classes());
    assert!(!opt.keeps_class(2) && opt.keeps_class(6));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_cover_the_box() {
        assert_eq!(tiles_for([104735.0, 425195.0, 105035.0, 425445.0]), vec![(104000, 425000), (105000, 425000)]);
        assert_eq!(Edition::Ahn5.tile_url(104000, 425000), "https://fsn1.your-objectstorage.com/hwh-ahn/AHN5_KM/01_LAZ/AHN5_C_104000_425000.COPC.LAZ");
    }

    fn system_of_a_cloud_that_says(wkt: &str) -> Result<Option<String>, Unresolved> {
        let mut cloud = las::Builder::from((1, 4));
        cloud.vlrs.push(las::Vlr { user_id: "LASF_Projection".into(), record_id: 2112, description: String::new(), data: wkt.bytes().chain([0]).collect() });
        let file = std::env::temp_dir().join(format!("stated-system-{}-{}.las", std::process::id(), wkt.len()));
        las::Writer::from_path(&file, cloud.into_header().unwrap()).unwrap().close().unwrap();
        let said = file_crs(&file);
        std::fs::remove_file(&file).unwrap();
        said
    }

    #[test]
    fn only_a_cloud_that_says_nothing_about_its_system_takes_that_of_the_project() {
        assert_eq!(system_of_a_cloud_that_says(""), Ok(None));
        for unresolved in [r#"PROJCS[""]"#, r#"GEOGCRS[" "]"#, r#"LOCAL_CS["Site"]"#, "ask the surveyor"] {
            assert!(system_of_a_cloud_that_says(unresolved).is_err(), "{unresolved}");
        }
        let line_for = |wkt: &str| system_of_a_cloud_that_says(wkt).unwrap_err().if_it_is_the_project(Some("GIS_RASTER_IMPORT \"a site.laz\""), "EPSG:28992");
        assert!(line_for(r#"LOCAL_CS["Site",UNIT["metre",1]]"#).ends_with(r#" GIS_RASTER_IMPORT "a site.laz" EPSG:28992"#));
        assert_eq!(line_for(r#"LOCAL_CS["Site",UNIT["foot",0.3048]]"#), "");
        assert_eq!(line_for(r#"GEOGCS[""]"#), "");
    }

    #[test]
    fn a_cloud_with_its_system_in_the_newer_notation_lies_in_that_system() {
        const RD_WITH_NAP: &str = r#"COMPOUNDCRS["Amersfoort / RD New + NAP height",PROJCRS["Amersfoort / RD New",BASEGEOGCRS["Amersfoort",DATUM["Amersfoort",ELLIPSOID["Bessel 1841",6377397.155,299.1528128,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4289]],CONVERSION["RD New",METHOD["Oblique Stereographic",ID["EPSG",9809]],PARAMETER["Latitude of natural origin",52.1561605555556,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",5.38763888888889,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9999079,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",155000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",463000,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["easting (X)",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["northing (Y)",north,ORDER[2],LENGTHUNIT["metre",1]]],VERTCRS["NAP height",VDATUM["Normaal Amsterdams Peil"],CS[vertical,1],AXIS["gravity-related height (H)",up,LENGTHUNIT["metre",1]]],ID["EPSG",7415]]"#;
        assert_eq!(system_of_a_cloud_that_says(RD_WITH_NAP), Ok(Some("EPSG:28992".into())));
    }

    fn tile() -> TileLevels {
        TileLevels { copc_spacing: 8.0, per_level: vec![1_000, 4_000, 16_000, 64_000, 256_000, 1_024_000] }
    }

    #[test]
    fn levels_follow_the_copc_reader() {
        assert_eq!(levels_for(8.0, 0.25), 6);
        assert_eq!(levels_for(8.0, 0.5), 5);
        assert_eq!(levels_for(8.0, 0.3), 6);
        assert_eq!(levels_for(8.0, 8.0), 1);
        assert_eq!(levels_for(8.0, 100.0), 1);
    }

    #[test]
    fn count_sums_the_levels_the_spacing_reads() {
        let t = [tile(), tile()];
        assert_eq!(count_at(&t, 0.25), 2 * 1_365_000);
        assert_eq!(count_at(&t, 0.5), 2 * 341_000);
        assert_eq!(count_at(&t, 8.0), 2 * 1_000);
    }

    #[test]
    fn within_the_limit_the_chosen_spacing_stays() {
        let p = plan(&[tile()], 0.25, POINT_LIMIT, false);
        assert_eq!(p.spacing, 0.25);
        assert_eq!(p.points, 1_365_000);
        assert!(!p.coarsened());
    }

    #[test]
    fn over_the_limit_the_spacing_doubles_until_it_fits() {
        let t = vec![tile(); 6];
        assert!(count_at(&t, 0.25) > POINT_LIMIT);
        let p = plan(&t, 0.25, POINT_LIMIT, false);
        assert_eq!(p.spacing, 0.5);
        assert_eq!(p.points, 6 * 341_000);
        assert_eq!(p.requested_points, 6 * 1_365_000);
        assert!(p.coarsened());
        let p = plan(&t, 0.25, 100_000, false);
        assert_eq!(p.spacing, 4.0);
        assert_eq!(p.points, 6 * 5_000);
    }

    #[test]
    fn confirmed_all_points_keep_the_chosen_spacing() {
        let t = vec![tile(); 6];
        let p = plan(&t, 0.25, POINT_LIMIT, true);
        assert_eq!(p.spacing, 0.25);
        assert_eq!(p.points, 6 * 1_365_000);
        assert!(!p.coarsened());
    }

    #[test]
    fn only_an_interactive_import_over_the_limit_asks_first() {
        let index = |n| AhnIndex { tiles: vec![tile(); n], answers: TileAnswers::default() };
        assert_eq!(ask_first(true, 0.25, || Ok(index(5))), None);
        let p = ask_first(true, 0.25, || Ok(index(6))).unwrap();
        assert_eq!((p.requested_spacing, p.requested_points), (0.25, 6 * 1_365_000));
        assert_eq!((p.spacing, p.points), (0.5, 6 * 341_000));
        assert_eq!(ask_first(true, 0.0, || Ok(index(6))).map(|p| p.requested_spacing), Some(0.05));
        let mut counted = false;
        assert_eq!(ask_first(false, 0.25, || { counted = true; Ok(index(6)) }), None);
        assert!(!counted);
        assert_eq!(ask_first(true, 0.25, || Err("netwerk".into())), None);
    }

    #[test]
    fn coarsening_stops_at_the_root_level() {
        let t = [TileLevels { copc_spacing: 8.0, per_level: vec![500, 2_000] }];
        let p = plan(&t, 0.25, 100, false);
        assert_eq!(levels_for(8.0, p.spacing), 1);
        assert_eq!(p.points, 500);
    }

    #[test]
    fn gather_keeps_every_point_of_the_area() {
        let opt = Options { classes: Some(vec![2, 6]), ..Options::default() };
        let cloud = gather(&opt, |visit| {
            let mut pass = Pass::default();
            for i in 0..10 {
                pass.read += 1;
                let s = Sample { xyz: [i as f64 * 100.0, 0.0, 1.0], class: Some(if i % 2 == 0 { 2 } else { 6 }), rgb: None, intensity: 0, withheld: false };
                if !visit(Edition::Ahn5, &s) {
                    pass.stopped = true;
                    break;
                }
            }
            let other = Sample { xyz: [0.0, 0.0, 0.0], class: Some(1), rgb: None, intensity: 0, withheld: false };
            assert!(visit(Edition::Ahn4, &other), "a skipped class must not stop the stream");
            Ok(pass)
        })
        .unwrap();
        assert_eq!(cloud.xyz.len(), 10);
        assert_eq!(cloud.xyz.last().unwrap()[0], 900.0);
    }

    #[test]
    fn scan_names_are_lowercase_stamped_and_capped() {
        assert_eq!(scan_name("Meeting", "20261128-120000", "0a1b2c3d"), "meeting_20261128-120000-0a1b2c3d.rcs");
        assert_eq!(scan_name("Brug Zuid/é", "20261128-120000", "00000000"), "brug_zuid___20261128-120000-00000000.rcs");
        assert_eq!(scan_name("", "20261128-120000", "00000000"), "puntenwolk_20261128-120000-00000000.rcs");
        let long = "A".repeat(224);
        let name = scan_name(&long, "20261128-120000", "0a1b2c3d");
        assert!(name.len() <= 200, "{}", name.len());
        assert!(name.starts_with("aaaa") && name.ends_with("_20261128-120000-0a1b2c3d.rcs"));
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oi-rcs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_name_equal_in_any_case_to_an_existing_file_is_skipped() {
        let dir = scratch("case");
        let taken = vec!["MEETING_20261128-120000-AAAA0000.RCS".to_string()];
        let mut next = ["aaaa0000", "bbbb0000"].into_iter().map(String::from);
        let (_, path) = create_scan(&dir, "meeting", "20261128-120000", &taken, &mut || next.next().unwrap()).unwrap();
        assert_eq!(path, dir.join("meeting_20261128-120000-bbbb0000.rcs"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_taken_after_the_listing_takes_another_suffix() {
        let dir = scratch("exists");
        std::fs::write(dir.join("meeting_20261128-120000-aaaa0000.rcs"), b"keep").unwrap();
        let mut next = ["aaaa0000", "bbbb0000"].into_iter().map(String::from);
        let (_, path) = create_scan(&dir, "meeting", "20261128-120000", &[], &mut || next.next().unwrap()).unwrap();
        assert_eq!(path, dir.join("meeting_20261128-120000-bbbb0000.rcs"));
        assert_eq!(std::fs::read(dir.join("meeting_20261128-120000-aaaa0000.rcs")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_imports_of_the_same_name_get_their_own_files() {
        let dir = scratch("threads");
        let pts: Vec<[f64; 3]> = (0..100).map(|i| [104000.0 + i as f64, 425000.0, 1.0]).collect();
        let paths: Vec<std::path::PathBuf> = std::thread::scope(|s| {
            let a = s.spawn(|| write_rcs(&dir, "Meeting", &pts, &[], &[]).unwrap());
            let b = s.spawn(|| write_rcs(&dir, "meeting", &pts, &[], &[]).unwrap());
            vec![a.join().unwrap(), b.join().unwrap()]
        });
        let lower: Vec<String> = paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_lowercase()).collect();
        assert_ne!(lower[0], lower[1]);
        for p in &paths {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(name, name.to_lowercase());
            assert!(std::fs::metadata(p).unwrap().len() > 0);
        }
        assert_eq!(files_in(&dir).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_error_empties_only_its_own_file() {
        let dir = scratch("fail");
        std::fs::write(dir.join("scan.rcs"), b"keep").unwrap();
        let err = write_scan(&dir, "scan", |f| {
            f.write_all(b"half")?;
            Err(std::io::Error::other("disk full"))
        })
        .unwrap_err();
        let files = files_in(&dir);
        assert_eq!(files.len(), 2);
        let new = files.iter().find(|f| *f != "scan.rcs").unwrap();
        assert!(err.contains(new.as_str()), "{err}");
        assert_eq!(std::fs::metadata(dir.join(new)).unwrap().len(), 0);
        assert_eq!(std::fs::read(dir.join("scan.rcs")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_edition_is_named_and_no_tile_at_all_is_not_a_count_of_zero() {
        let answers = |given: &[Option<Edition>]| TileAnswers(given.iter().enumerate().map(|(x, given)| {
            let newer = Edition::ALL.into_iter().take_while(|edition| Some(*edition) != *given);
            ((x as i64, 0), TileAnswer { given: *given, withheld: newer.map(|edition| (edition, 403)).collect() })
        }).collect());
        let index = |given: &[Option<Edition>]| AhnIndex::of(&[], answers(given), [0.0; 4]);
        let nothing = index(&[None]).unwrap_err();
        assert!(["AHN5", "AHN4", "403", "000000_000000"].iter().all(|said| nothing.contains(said)), "{nothing}");
        assert_eq!(index(&[Some(Edition::Ahn5)]).unwrap().older_edition(), None);
        let older = index(&[Some(Edition::Ahn5), Some(Edition::Ahn4)]).unwrap().older_edition().unwrap();
        assert!(older.contains("403") && older.contains("000001_000000") && !older.contains("000000_000000"), "{older}");
        assert!(answers(&[Some(Edition::Ahn4), None]).left_empty().unwrap().contains("000001_000000"));
    }

    #[test]
    fn rcs_never_replaces_an_existing_file() {
        let dir = std::env::temp_dir().join(format!("oi-rcs-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pts = |n: usize| -> Vec<[f64; 3]> { (0..n).map(|i| [104000.0 + i as f64, 425000.0, 1.0]).collect() };
        let first = write_rcs(&dir, "ahn5_104000_425000_637x677", &pts(1000), &[], &[]).unwrap();
        let before = std::fs::read(&first).unwrap();
        let second = write_rcs(&dir, "ahn5_104000_425000_637x677", &pts(10), &[], &[]).unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), before);
        assert!(std::fs::read(&second).unwrap().len() < before.len());
        let foreign = dir.join("scan.rcs");
        std::fs::write(&foreign, b"keep").unwrap();
        let third = write_rcs(&dir, "scan", &pts(10), &[], &[]).unwrap();
        assert_ne!(third, foreign);
        assert_eq!(std::fs::read(&foreign).unwrap(), b"keep");
        for p in [&first, &second, &third] {
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("rcs"));
            assert_eq!(p.parent(), Some(dir.as_path()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rcs_layout_matches_the_reader() {
        let pts: Vec<[f64; 3]> = (0..1000).map(|i| [104000.0 + i as f64 * 0.37, 425000.0 + (i % 50) as f64, 2.0 + (i % 7) as f64]).collect();
        let cols: Vec<[u8; 3]> = (0..1000).map(|i| [i as u8, 0, 255]).collect();
        let dir = std::env::temp_dir().join(format!("oi-rcs-layout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_rcs(&dir, "open-infra-test", &pts, &cols, &vec![65535; 1000]).unwrap();
        let b = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(&b[0..5], b"ADOCT");
        let u64_at = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let f64_at = |at: usize| f64::from_bits(u64_at(at));
        assert_eq!(u32_at(0x129), 2);
        let (data, dir) = (u64_at(0x12D + 8) as usize, u64_at(0x12D + 24 + 8) as usize);
        let nodes = u64_at(dir) as usize;
        let mut block = data;
        let mut read = Vec::new();
        for n in 0..nodes {
            let rec = dir + 8 + n * NODE_RECORD;
            let cube = [f64_at(rec), f64_at(rec + 8), f64_at(rec + 16)];
            let points = u32_at(rec + 100) as usize;
            let size = u32_at(rec + 104) as usize;
            let mut entries = points;
            for level in 0..32 {
                entries += u32_at(rec + 108 + level * 4) as usize;
            }
            assert_eq!(entries * 4 + points * 16, size);
            for r in b[block + entries * 4..block + size].as_chunks::<16>().0 {
                let v = u64::from_le_bytes(r[0..8].try_into().unwrap());
                let q = |s: u32| ((v >> s) & 0x3FFFF) as f64 * 1e-3;
                read.push(([cube[0] + q(0), cube[1] + q(18), cube[2] + q(36)], [r[11], r[10], r[9]]));
            }
            block += size;
        }
        assert_eq!(read.len(), 1000);
        for (p, c) in &read {
            let i = pts.iter().position(|q| (q[0] - p[0]).abs() < 0.001 && (q[1] - p[1]).abs() < 0.001 && (q[2] - p[2]).abs() < 0.001).expect("point back");
            assert_eq!(*c, cols[i]);
        }
    }

    #[test]
    fn a_return_marked_withheld_gives_no_height() {
        let file = std::env::temp_dir().join(format!("open-infra-withheld-{}.las", std::process::id()));
        let mut cloud = las::Writer::from_path(&file, las::Builder::from((1, 4)).into_header().unwrap()).unwrap();
        for (z, is_withheld) in [(1.0, false), (9.0, true)] {
            cloud.write_point(las::Point { z, is_withheld, ..Default::default() }).unwrap();
        }
        cloud.close().unwrap();
        let heights: Vec<f64> = collect(&file).iter().map(|s| s.xyz[2]).collect();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(heights, [1.0]);
    }

    fn collect(path: &Path) -> Vec<Sample> {
        let mut v = Vec::new();
        stream_file(path, None, 0.0, "", 1.0, &|_| {}, &mut |s| {
            v.push(*s);
            true
        })
        .unwrap();
        v
    }

    #[test]
    fn point_files_stream() {
        let dir = std::env::temp_dir().join(format!("oi-wolk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xyz = dir.join("a.xyz");
        std::fs::write(&xyz, "105000.5 425000.25 1.5 200 255 0 0\n105001.5 425001.25 2.5 100 0 255 0\n").unwrap();
        let pts = dir.join("b.pts");
        std::fs::write(&pts, "2\n1 2 3 -500 10 20 30\n4 5 6 0 40 50 60\n").unwrap();
        let ply = dir.join("c.ply");
        std::fs::write(&ply, "ply\nformat ascii 1.0\nelement vertex 3\nproperty double x\nproperty double y\nproperty double z\nend_header\n1 2 3\n4 5 6\n7 8 9\n").unwrap();
        let txt = dir.join("d.txt");
        std::fs::write(&txt, "10 20 30\n11 21 31\n").unwrap();
        let csv = dir.join("e.txt");
        std::fs::write(&csv, "x;y;naam\n1;2;a\n").unwrap();
        let a = collect(&xyz);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].xyz, [105000.5, 425000.25, 1.5]);
        assert_eq!(a[0].rgb, Some([255, 0, 0]));
        assert_eq!(collect(&pts).len(), 2);
        let c = collect(&ply);
        assert_eq!(c.iter().map(|s| s.xyz[2]).collect::<Vec<_>>(), vec![3.0, 6.0, 9.0]);
        assert!(c.iter().all(|s| s.class.is_none()));
        assert!(is_point_file(&xyz) && is_point_file(&ply) && is_point_file(&txt) && !is_point_file(&csv));
        assert_eq!(collect(&txt).len(), 2);
        let mut n = 0;
        let pass = stream_file(&ply, None, 0.0, "", 1.0, &|_| {}, &mut |_| {
            n += 1;
            n < 2
        })
        .unwrap();
        assert!(pass.stopped && n == 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_test_clouds_read() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/puntenwolk");
        let las = collect(&data.join("onbewerkt.las"));
        assert_eq!(las.len(), 30_950);
        assert!(las.iter().all(|s| s.class == Some(1)));
        assert!(las.iter().all(|s| s.xyz[0] >= 105_400.0 && s.xyz[0] <= 105_480.5));
        assert!(!is_copc(&data.join("onbewerkt.las")));
        assert_eq!(file_crs(&data.join("onbewerkt.las")), Ok(None));
        let ply = collect(&data.join("brug.ply"));
        assert_eq!(ply.len(), 20_648);
        assert!(ply.iter().all(|s| s.xyz[2] >= 0.0 && s.xyz[2] <= 4.6 + 1e-9));
    }

    #[test]
    fn a_compressed_grid_keeps_every_point_in_its_place() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/puntenwolk");
        let place = |i: usize, side: usize| {
            let (column, row) = ((i % side) as f64, (i / side) as f64);
            [150_000.0 + column, 440_000.0 + row, 0.25 * column - 0.5 * row]
        };
        let laz: Vec<[f64; 3]> = collect(&data.join("raster-twee-blokken.laz")).iter().map(|s| s.xyz).collect();
        assert_eq!(laz, (0..224 * 224).map(|i| place(i, 224)).collect::<Vec<_>>());

        let copc = data.join("raster.copc.laz");
        assert!(is_copc(&copc));
        let read = |area: Option<[f64; 4]>, spacing: f64| {
            let mut found = Vec::new();
            stream_file(&copc, area, spacing, "", 1.0, &|_| {}, &mut |s| {
                found.push(s.xyz);
                true
            })
            .unwrap();
            found.sort_by(|a, b| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
            found
        };
        let all: Vec<[f64; 3]> = (0..64 * 64).map(|i| place(i, 64)).collect();
        let inside = |p: &&[f64; 3]| (150_010.0..=150_020.0).contains(&p[0]) && (440_030.0..=440_035.0).contains(&p[1]);
        assert_eq!(read(None, 0.0), all);
        assert_eq!(read(Some([150_010.0, 440_030.0, 150_020.0, 440_035.0]), 0.0), all.iter().filter(inside).copied().collect::<Vec<_>>());
        let coarse = read(None, 1000.0);
        assert!(!coarse.is_empty() && coarse.len() < all.len() && coarse.iter().all(|p| all.contains(p)));
    }

    #[test]
    #[ignore]
    fn reads_ahn5_copc() {
        let opt = Options { spacing: 1.0, ..Options::default() };
        let c = fetch([104880.0, 425300.0, 104920.0, 425340.0], &opt, &|m| println!("{m}")).unwrap();
        let mut classes: HashMap<u8, usize> = HashMap::new();
        for k in &c.class {
            *classes.entry(*k).or_default() += 1;
        }
        let zmax = c.xyz.iter().map(|p| p[2]).fold(f64::MIN, f64::max);
        println!("{} points, classes {classes:?}, rgb {}, z max {zmax:.1}", c.xyz.len(), c.rgb.is_some());
        assert!(c.xyz.len() > 100);
    }

    #[test]
    #[ignore]
    fn ahn_index_count_bounds_the_stream() {
        let b = [104880.0, 425300.0, 104920.0, 425340.0];
        let tiles = tile_levels(b, AskedEdition::Only(Edition::Ahn5), &|m| println!("{m}")).unwrap();
        let estimate = count_at(&tiles.tiles, 1.0);
        let pass = stream_ahn(b, &|_| true, AskedEdition::Only(Edition::Ahn5), 1.0, 16, &|_| {}, &mut |_, _| true).unwrap();
        println!("index {estimate}, streamed {}", pass.read);
        assert!(pass.read > 100 && pass.read <= estimate);
    }
}
