use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::file;
use super::located::{patterned, Locator};
use crate::gis::crs::{self, Transformer};
use crate::gis::http::Standing;
use crate::gis::pointcloud::{self, Projection, RangeReader, Sample};
use crate::gis::site::envelope;
use crate::gis::units::Stated;
use crate::gis::{copc, downloads};
use crate::lang::{tr, tr_format};
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::find::Found;
use crate::sources::heights;

pub struct Reader;

const MOST_FILES: usize = 100;
const EVERY_HEIGHT: f64 = 1e6;

pub struct Sheet {
    pub url: String,
    pub edition: Option<String>,
    pub dated: String,
    pub crs: String,
    pub version: String,
    pub within: [f64; 4],
    pub fetched_whole: u64,
    metres_per_height: f64,
    metres_per_unit: f64,
    pub names_its_unit: bool,
    has_colours: Option<bool>,
    here: Option<file::Copy>,
    held: Held,
}

enum Held {
    InLevels { index: Box<copc::Index>, per_level: Vec<u64> },
    Whole { extent: [f64; 4], points: Option<u64> },
}

pub struct Clouds {
    pub sheets: Vec<Sheet>,
    newest: Option<String>,
    passed_over: Vec<Withheld>,
    missing: Vec<Withheld>,
}

struct Withheld {
    edition: Option<String>,
    refusal: Option<String>,
}

fn is_wanted(name: &str) -> bool {
    file::is_cloud(name) || name.to_ascii_lowercase().ends_with(".zip")
}

fn bounds(b: [f64; 4]) -> las::Bounds {
    las::Bounds { min: las::Vector { x: b[0], y: b[1], z: -EVERY_HEIGHT }, max: las::Vector { x: b[2], y: b[3], z: EVERY_HEIGHT } }
}

fn extent(header: &las::Header) -> [f64; 4] {
    let b = header.bounds();
    [b.min.x, b.min.y, b.max.x, b.max.y]
}

fn surface(b: [f64; 4]) -> f64 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

fn system_of<const N: usize>(projection: Option<&Projection>, otherwise: [&Option<String>; N]) -> Result<String, String> {
    let in_the_form = otherwise.into_iter().flatten().next().cloned();
    match (in_the_form, projection.map_or(Ok(None), Projection::system)) {
        (form, Ok(Some(stated))) => Ok(form.filter(|_| crs::known(&stated).is_none()).unwrap_or(stated)),
        (Some(code), _) => Ok(code),
        (None, Ok(None)) => Err(on_no_ground().to_owned()),
        (None, Err(said)) => Err(match said.explanation() {
            Some(why) => format!("{why} {}", tr("Zet in crs van het formulier het stelsel van de punten.", "Put the system of the points in crs of the form.")),
            None => crate::lang::tr_format!("deze puntenwolk staat in een stelsel dat niet herkend is, «{}»: zet in crs van het formulier het stelsel van de punten", "this point cloud is in a system that is not recognised, «{}»: put the system of the points in crs of the form", said.name),
        }),
    }
}

fn on_no_ground() -> &'static str {
    tr("deze puntenwolk zegt niet in welk stelsel hij staat, en crs in het formulier past er niet bij: zet daar het stelsel van de punten", "this point cloud does not say which system it is in, and crs in the form does not suit it: put the system of the points there")
}

impl Sheet {
    fn laid(server: &Server, place: &Found, url: String, edition: Option<String>, standing: &Standing, area: &Area) -> Result<Option<Sheet>, Fault> {
        let faulty = |why: String| Fault::Failed(format!("{} · {why}", file::file_name(&url)));
        let version = [Some(server.caller().filed_under(&url)), standing.etag.clone(), standing.modified.clone(), standing.size.map(|size| size.to_string())].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let size = standing.size.unwrap_or_default();
        let mut read = RangeReader::of(server.caller().clone(), &url, size, Arc::new(AtomicU64::new(0)));
        let mut mark = [0u8; 2];
        read.read_exact(&mut mark).and_then(|()| read.rewind()).map_err(|e| faulty(e.to_string()))?;
        let is_zip = mark == *b"PK";
        let header = if is_zip { None } else { Some(las::Header::new(&mut read).map_err(|e| faulty(e.to_string()))?) };
        let projection = header.as_ref().map(|header| Projection::stated_in(header, &mut read));
        let its = system_of(projection.as_ref(), [&place.crs, &server.form.crs]).map_err(&faulty)?;
        crs::ensure(&its)?;
        let stated = projection.as_ref().and_then(Projection::height_unit).and_then(|stated| if let Stated::Metres(metres) = stated { Some(metres) } else { None });
        let metres_per_height = stated.or_else(|| heights::metres_per_height(server.form, server.layer)).unwrap_or(1.0);
        let within = area.within(&its)?;
        let has_colours = header.as_ref().map(|header| header.point_format().has_color);
        let has_levels = header.as_ref().is_some_and(|header| header.all_vlrs().any(|v| v.user_id.eq_ignore_ascii_case("copc") && v.record_id == 1));
        let held = match header {
            Some(header) if crs::is_geographic(&its) && extent(&header).iter().any(|side| side.abs() > 360.0) => return Err(faulty(on_no_ground().into())),
            Some(_) if has_levels => {
                read.rewind().map_err(|e| faulty(e.to_string()))?;
                let index = copc::Index::read(&mut read).map_err(faulty)?;
                let per_level = index.points_per_level(&bounds(within));
                Held::InLevels { index: Box::new(index), per_level }
            }
            Some(header) => Held::Whole { extent: extent(&header), points: Some(header.number_of_points()) },
            None => Held::Whole { extent: place.extent.and_then(|extent| in_its_own(server, extent, &its)).unwrap_or(within), points: None },
        };
        let empty = match &held {
            Held::InLevels { per_level, .. } => per_level.iter().all(|points| *points == 0),
            Held::Whole { extent, .. } => file::overlap(*extent, within).is_none(),
        };
        let here = file::copy_here(server, &url, standing);
        let fetched_whole = if matches!(held, Held::InLevels { .. }) || here.is_some() { 0 } else { size };
        let metres_per_unit = crs::metres_per_unit(&its).unwrap_or(1.0);
        Ok((!empty).then(|| Sheet { url: url.clone(), edition, dated: place.dated().to_owned(), crs: its, version, within, fetched_whole, metres_per_height, metres_per_unit, names_its_unit: stated.is_some(), has_colours, here, held }))
    }

    pub fn is_whole(&self) -> bool {
        matches!(self.held, Held::Whole { .. })
    }

    pub fn ground(&self) -> [f64; 4] {
        match &self.held {
            Held::Whole { extent, .. } => file::overlap(*extent, self.within).unwrap_or(self.within),
            Held::InLevels { index, .. } => file::overlap(extent(index.header()), self.within).unwrap_or(self.within),
        }
    }

    fn levels(&self, index: &copc::Index, spacing: f64) -> usize {
        const ROUNDED: f64 = 1.0 + 1.0e-9;
        pointcloud::levels_for(index.spacing, spacing * ROUNDED / self.metres_per_unit)
    }

    fn stored_step(&self, spacing: f64) -> f64 {
        match &self.held {
            Held::InLevels { index, per_level } if spacing > 0.0 => {
                let taken = self.levels(index, spacing).min(per_level.len()).max(1);
                index.spacing * self.metres_per_unit / 2f64.powi(taken as i32 - 1)
            }
            _ => spacing,
        }
    }

    fn square_metres(&self, part: [f64; 4]) -> f64 {
        surface(part) * self.metres_per_unit.powi(2)
    }

    fn count(&self, spacing: f64) -> u64 {
        match &self.held {
            Held::InLevels { index, per_level } => per_level.iter().take(self.levels(index, spacing)).sum(),
            Held::Whole { extent, points } => {
                let ground = surface(self.ground());
                let there = points.map(|points| points as f64 * (ground / surface(*extent).max(f64::MIN_POSITIVE)).min(1.0));
                let cells = (spacing > 0.0).then(|| self.square_metres(self.ground()) / (spacing * spacing));
                there.into_iter().chain(cells).reduce(f64::min).unwrap_or_default() as u64
            }
        }
    }

    fn bytes(&self, spacing: f64) -> u64 {
        match &self.held {
            Held::InLevels { index, .. } => index.nodes(self.levels(index, spacing), Some(&bounds(self.within))).iter().map(|node| node.bytes).sum(),
            Held::Whole { .. } => self.fetched_whole,
        }
    }

    pub fn read(&self, server: &Server, spacing: f64, progress: &dyn Fn(String), each: &mut dyn FnMut(&Sample) -> bool) -> Result<bool, Fault> {
        let faulty = |why: String| Fault::Failed(format!("{} · {why}", file::file_name(&self.url)));
        match &self.held {
            Held::InLevels { index, .. } => {
                let within = bounds(self.within);
                let nodes = index.nodes(self.levels(index, spacing), Some(&within));
                let connections = if server.gap().is_zero() { downloads::CONNECTIONS } else { 1 };
                let (caller, url, gap) = (server.caller(), self.url.as_str(), server.gap());
                let source = || {
                    let mut asked: Option<Instant> = None;
                    move |from: u64, bytes: u64| {
                        std::thread::sleep(asked.map_or(Duration::ZERO, |last| gap.saturating_sub(last.elapsed())));
                        asked = Some(Instant::now());
                        caller.get_range(url, from, from + bytes - 1).map_err(|e| e.to_string())
                    }
                };
                pointcloud::read_nodes(index, &nodes, Some(&within), self.metres_per_height, connections, source, |sample| each(&sample)).map_err(faulty)
            }
            Held::Whole { .. } => {
                let [w, s, e, n] = self.within;
                let files = file::clouds(server, &self.url, self.here.as_ref())?;
                for path in &files.paths {
                    let within = &mut |sample: &Sample| {
                        let [x, y, _] = sample.xyz;
                        !(w..=e).contains(&x) || !(s..=n).contains(&y) || each(sample)
                    };
                    if pointcloud::stream_file(path, None, 0.0, &self.crs, self.metres_per_height, progress, within)?.stopped {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
        }
    }
}

fn is_an_older_edition(place: &Found, newer: &Found) -> bool {
    const SAME: f64 = 0.01;
    let same_sheet = place.extent.zip(newer.extent).is_some_and(|(a, b)| {
        let within = [SAME * (a[2] - a[0]), SAME * (a[3] - a[1])];
        (0..4).all(|side| (a[side] - b[side]).abs() <= within[side % 2])
    });
    same_sheet && place.dated() < newer.dated()
}

fn in_its_own(server: &Server, extent: [f64; 4], its: &str) -> Option<[f64; 4]> {
    let from = server.form.crs.as_deref()?;
    crs::ensure(from).ok()?;
    envelope(extent, &Transformer::new(from, its).ok()?).ok()
}

enum Looked {
    There(Standing),
    Missing,
    Refused(String),
}

fn look(server: &Server, url: &str, a_missing_one_may_be_refused: bool) -> Result<Looked, Fault> {
    let standing = if a_missing_one_may_be_refused { server.standing_by_its_first_byte(url) } else { server.standing(url) };
    match standing {
        Ok(standing) => Ok(Looked::There(standing)),
        Err(Fault::Answered { status: 404 | 410, .. }) => Ok(Looked::Missing),
        Err(Fault::Locked(says) | Fault::Answered { status: 403, says, .. }) if a_missing_one_may_be_refused => Ok(Looked::Refused(crate::sources::people::without_contacts(&says))),
        Err(fault) => Err(fault),
    }
}

impl Clouds {
    pub fn open(server: &Server, area: &Area) -> Result<Clouds, Fault> {
        let form = server.form;
        let own = form.crs.clone().unwrap_or_default();
        let mut locator = Locator::stated(form, &own, is_wanted)?.unwrap_or_else(|| Locator::File(form.url.clone()));
        let asked = if own.is_empty() { area.bbox } else { crs::ensure(&own).map_err(Fault::from).and_then(|_| Ok(area.within(&own)?))? };
        let places = locator.places(server, asked)?;
        if places.len() > MOST_FILES {
            return Err(tr_format!("dit gebied raakt {} bestanden met punten, meer dan {MOST_FILES}; kies een kleiner gebied", "this area touches {} files of points, more than {MOST_FILES}; choose a smaller area", places.len()).into());
        }
        let is_tiled = matches!(locator, Locator::Pattern { .. });
        let mut clouds = Clouds { sheets: Vec::new(), newest: form.tiles.as_ref().and_then(|tiles| tiles.edition.clone()), passed_over: Vec::new(), missing: Vec::new() };
        let mut newer: Vec<&Found> = Vec::new();
        for (n, place) in places.iter().enumerate() {
            if newer.iter().any(|newer| is_an_older_edition(place, newer)) {
                continue;
            }
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            if places.len() > 1 {
                server.tell(tr_format!("{}: bestand {}/{} bekijken…", "{}: looking at file {}/{}…", form.called(crate::sources::draft::language()), n + 1, places.len()));
            }
            let editions = std::iter::once((clouds.newest.clone(), place.url.clone())).chain(place.otherwise.iter().map(|(name, url)| (Some(name.clone()), url.clone())));
            let mut there = None;
            let mut withheld = Vec::new();
            for (edition, url) in editions {
                let refusal = match look(server, &url, is_tiled)? {
                    Looked::There(standing) => {
                        there = Some((edition, url, standing));
                        break;
                    }
                    Looked::Missing => None,
                    Looked::Refused(says) => Some(says),
                };
                withheld.push(Withheld { edition, refusal });
            }
            match there {
                Some((edition, url, standing)) => {
                    newer.push(place);
                    clouds.passed_over.extend(withheld);
                    clouds.sheets.extend(Sheet::laid(server, place, url, edition, &standing, area)?);
                }
                None => clouds.missing.extend(withheld),
            }
        }
        Ok(clouds)
    }

    pub fn count(&self, spacing: f64) -> u64 {
        self.sheets.iter().map(|sheet| sheet.count(spacing)).sum()
    }

    pub fn bytes(&self, spacing: f64) -> u64 {
        self.sheets.iter().map(|sheet| sheet.bytes(spacing)).sum()
    }

    pub fn stored_step(&self, spacing: f64) -> f64 {
        self.sheets.iter().map(|sheet| sheet.stored_step(spacing)).fold(0.0, f64::max)
    }

    pub fn square_metres(&self) -> Option<f64> {
        let area = self.sheets.iter().map(|sheet| sheet.square_metres(sheet.within)).reduce(f64::max)?;
        Some(self.sheets.iter().map(|sheet| sheet.square_metres(sheet.ground())).sum::<f64>().min(area))
    }

    pub fn lacks_colours(&self) -> bool {
        self.sheets.iter().all(|sheet| sheet.has_colours == Some(false))
    }

    pub fn fetched_whole(&self) -> u64 {
        self.sheets.iter().map(|sheet| sheet.fetched_whole).sum()
    }

    pub fn versions(&self) -> String {
        let mut all: Vec<&str> = self.sheets.iter().map(|sheet| sheet.version.as_str()).collect();
        all.sort_unstable();
        file::short(&all.join("\n"))
    }

    fn why(withheld: &[Withheld]) -> String {
        let (refused, absent): (Vec<&Withheld>, Vec<&Withheld>) = withheld.iter().partition(|one| withheld.iter().any(|other| other.edition == one.edition && other.refusal.is_some()));
        let named = |withheld: &[&Withheld]| {
            let editions: BTreeSet<&str> = withheld.iter().filter_map(|withheld| withheld.edition.as_deref()).collect();
            if editions.is_empty() { tr("het bestand", "the file").to_owned() } else { editions.into_iter().rev().collect::<Vec<_>>().join(tr(" en ", " and ")) }
        };
        let Some(refusal) = refused.iter().find_map(|withheld| withheld.refusal.as_deref()) else {
            let what = named(&absent);
            return tr_format!("de leverancier heeft {what} hier niet.", "the supplier does not have {what} here.");
        };
        let refusal = refusal.split(['·', '—']).next().unwrap_or(refusal).trim();
        let what = named(&refused);
        let refused = if absent.is_empty() {
            tr_format!("de leverancier weigerde {what} ({refusal}).", "the supplier refused {what} ({refusal}).")
        } else {
            let absent = named(&absent);
            tr_format!("de leverancier heeft {absent} hier niet en weigerde {what} ({refusal}).", "the supplier does not have {absent} here and refused {what} ({refusal}).")
        };
        format!("{refused} {}", tr("Zo antwoordt hij ook als een bestand er niet is.", "It may answer the same when a file is not there."))
    }

    pub fn nothing_here(&self) -> Option<String> {
        self.sheets.is_empty().then(|| match self.missing.as_slice() {
            [] => tr("De leverancier heeft hier geen punten.", "The supplier has no points here.").into(),
            missing => {
                let why = Self::why(missing);
                tr_format!("Geen punten: {why}", "No points: {why}")
            }
        })
    }

    pub fn left_empty(&self) -> Option<String> {
        (!self.missing.is_empty()).then(|| {
            let why = Self::why(&self.missing);
            tr_format!("Een deel van het gebied is leeg: {why}", "Part of the area is empty: {why}")
        })
    }

    pub fn older_edition(&self) -> Option<String> {
        let read: Vec<&str> = self.editions().into_iter().map(|(edition, _)| edition).collect();
        let newest = self.newest.as_deref()?;
        if read.is_empty() || read == [newest] {
            return None;
        }
        let (read, why) = (read.join(" + "), Self::why(&self.passed_over));
        Some(tr_format!("Uitgave {read}: {why}", "Edition {read}: {why}"))
    }

    pub fn editions(&self) -> Vec<(&str, usize)> {
        self.sheets.iter().filter_map(|sheet| sheet.edition.as_deref()).fold(BTreeMap::new(), |mut seen, edition| {
            *seen.entry(edition).or_default() += 1;
            seen
        }).into_iter().collect()
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("points · {}", tr("levert een puntenwolk, geen objecten; zet delivery op points", "delivers a point cloud, not objects; set delivery to points")).into())
    }

    fn formats(&self) -> &'static [&'static str] {
        &["laz", "las", "copc"]
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let named = file::is_cloud(address.split(['?', '#']).next().unwrap_or(address));
        (named || answer.is_some_and(|a| a.text.starts_with("LASF"))).then(|| (address.to_owned(), Some("file".to_owned())))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        Ok(vec![self.describe(server)?])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let url = &server.form.url;
        let mut offered = Offered { name: "file".into(), title: file::file_name(url), crs: server.form.crs.iter().cloned().collect(), storage: server.form.crs.clone(), ..Offered::default() };
        if !patterned(url) && server.form.find.is_empty() && file::is_cloud(url) {
            let size = server.standing(url)?.size.unwrap_or_default();
            let mut read = RangeReader::of(server.caller().clone(), url, size, Arc::new(AtomicU64::new(0)));
            let header = las::Header::new(&mut read).map_err(|e| Fault::Failed(e.to_string()))?;
            if let Ok(its) = system_of(Some(&Projection::stated_in(&header, &mut read)), [&server.form.crs]) {
                crs::ensure(&its)?;
                offered.sheet = Some(extent(&header));
                offered.extent = Transformer::new(&its, "EPSG:4326").and_then(|t| envelope(extent(&header), &t)).ok();
                (offered.crs, offered.storage) = (vec![its.clone()], Some(its));
            }
        }
        Ok(offered)
    }
}

