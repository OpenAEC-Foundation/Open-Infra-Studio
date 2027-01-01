use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::datum::Datum;
use crate::gis::terrain::Grid;
use crate::gis::crs::{self, Transformer, XY};
use crate::gis::globe;
use crate::gis::site::envelope;
use crate::lang::{tr, tr_format};
use crate::sources::detail::{size, strips, Detail, Unit, Why};
use crate::sources::fetch::{Area, Fault, Heard, Server};
use crate::sources::form::{self, Delivery, Form, Layer, Model};
use crate::sources::{apart, store};

pub(crate) const SIDE: usize = 2000;
const READS: usize = 3;
const EARTH: [f32; 2] = [-11_000.0, 9_000.0];
const SAMPLER_CELLS: f64 = 500.0;
const SAMPLER_EDGE: f64 = 4.0;
const PIT_WALL_METRES: f32 = 50.0;
const PIT_WALL_STEEPNESS: f64 = 10.0;
const DEEPEST_STREET: f32 = -50.0;
const MOST_PIT_SHARE: f64 = 0.05;
const MARKER_CELLS: usize = 4;
const DOUBTFUL_ZERO_SHARE: f64 = 0.01;
const CLOSE: f64 = 0.95;
pub const MOST_CELLS: f64 = 4_500_000.0;
const MANY_CELLS: f64 = 18_000_000.0;
const MOST_CELLS_PICKED_FROM: f64 = 36_000_000.0;
const BYTES_PER_HEIGHT: f64 = 4.0;
const METRES_PER_DEGREE: f64 = 111_320.0;
const PIXELS_BESIDE: f64 = 4.0;
const UNTOLD_GAPS: f64 = 0.005;

fn impossible(z: f32) -> bool {
    z.is_finite() && !(EARTH[0]..=EARTH[1]).contains(&z)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    pub read: u32,
    pub every: u32,
}

#[derive(Clone, Debug, Default)]
pub struct OwnCells {
    pub heights: Vec<[f64; 3]>,
    pub step: [f64; 2],
    pub step_in_metres: [f64; 2],
    pub coarser: Option<Note>,
    pub stretch: f64,
    pub origin: Option<XY>,
}

impl OwnCells {
    pub fn gaps_within(&self, area: [f64; 4]) -> Option<Note> {
        let first = self.heights.first()?;
        let off_the_edge = self.step.map(|step| step * 1e-3);
        let from = |axis: usize| area[axis] + off_the_edge[axis];
        let to = |axis: usize| area[axis + 2] - off_the_edge[axis];
        let places = |axis: usize| {
            let steps = |at: f64| (at - first[axis]) / self.step[axis];
            (steps(to(axis)).floor() - steps(from(axis)).ceil() + 1.0).max(0.0)
        };
        let inside = self.heights.iter().filter(|h| (0..2).all(|axis| h[axis] >= from(axis) && h[axis] <= to(axis))).count();
        let share = 1.0 - inside as f64 / (places(0) * places(1)).max(1.0);
        (share > UNTOLD_GAPS).then_some(Note::Gaps { share })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Lattice {
    pub x0: f64,
    pub y1: f64,
    pub dx: f64,
    pub dy: f64,
    pub w: usize,
    pub h: usize,
}

impl Lattice {
    pub fn bbox(&self) -> [f64; 4] {
        [self.x0, self.y1 - self.h as f64 * self.dy, self.x0 + self.w as f64 * self.dx, self.y1]
    }
}

#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub at: Lattice,
    pub z: Vec<f32>,
    pub names_empty: bool,
}

impl Raw {
    fn doubtful_zeros(&self) -> usize {
        if self.names_empty { 0 } else { self.z.iter().filter(|z| **z == 0.0).count() }
    }

    fn times(mut self, factor: f64) -> Raw {
        if factor != 1.0 {
            self.z.iter_mut().for_each(|z| *z = (f64::from(*z) * factor) as f32);
        }
        self
    }

    pub(super) fn without_voids(mut self, metres_per_height: f64, metres_per_unit: f64) -> Raw {
        let judged = self.clone().times(metres_per_height).without_unnamed_marker().without_voids_at_zero(metres_per_unit);
        self.z.iter_mut().zip(&judged.z).filter(|(_, judged)| judged.is_nan()).for_each(|(z, _)| *z = f32::NAN);
        Raw { names_empty: judged.names_empty, ..self }
    }

    fn without_unnamed_marker(mut self) -> Raw {
        let mut seen: HashMap<u32, usize> = HashMap::new();
        for z in self.z.iter().copied().filter(|z| impossible(*z)) {
            *seen.entry(z.to_bits()).or_default() += 1;
        }
        let markers: Vec<u32> = seen.into_iter().filter(|(_, cells)| *cells >= MARKER_CELLS).map(|(bits, _)| bits).collect();
        if !markers.is_empty() {
            self.z.iter_mut().filter(|z| markers.contains(&z.to_bits())).for_each(|z| *z = f32::NAN);
            self.names_empty = true;
        }
        self
    }

    fn within(&self, [west, south, east, north]: [f64; 4]) -> (f64, f64) {
        let span = |from: f64, to: f64, most: usize| (from.max(0.0).floor() as usize)..(to.max(0.0).ceil() as usize).min(most);
        let share = |cell: usize, from: f64, to: f64| ((cell + 1) as f64).min(to) - (cell as f64).max(from);
        let (left, right) = ((west - self.at.x0) / self.at.dx, (east - self.at.x0) / self.at.dx);
        let (top, bottom) = ((self.at.y1 - north) / self.at.dy, (self.at.y1 - south) / self.at.dy);
        let (mut sum, mut area) = (0.0, 0.0);
        for row in span(top, bottom, self.at.h) {
            for column in span(left, right, self.at.w) {
                let z = f64::from(self.z[row * self.at.w + column]);
                if z.is_finite() {
                    let part = share(row, top, bottom) * share(column, left, right);
                    sum += z * part;
                    area += part;
                }
            }
        }
        (sum * self.at.dx * self.at.dy, area * self.at.dx * self.at.dy)
    }

    fn value(&self, c: i64, r: i64) -> Option<f64> {
        if c < 0 || r < 0 || c as usize >= self.at.w || r as usize >= self.at.h {
            return None;
        }
        let v = self.z[r as usize * self.at.w + c as usize];
        v.is_finite().then_some(f64::from(v))
    }

    fn beside(at: Lattice, cell: usize) -> impl Iterator<Item = usize> {
        let (c, r) = (cell % at.w, cell / at.w);
        (r.saturating_sub(1)..=(r + 1).min(at.h - 1)).flat_map(move |r| (c.saturating_sub(1)..=(c + 1).min(at.w - 1)).map(move |c| r * at.w + c))
    }

    fn wall(&self, metres_per_unit: f64) -> f32 {
        PIT_WALL_METRES.max((PIT_WALL_STEEPNESS * self.at.dx.max(self.at.dy) * metres_per_unit) as f32)
    }

    fn without_voids_at_zero(mut self, metres_per_unit: f64) -> Raw {
        if self.names_empty {
            return self;
        }
        let wall = self.wall(metres_per_unit);
        let mut seen = vec![false; self.z.len()];
        for start in 0..self.z.len() {
            if seen[start] || self.z[start] != 0.0 {
                continue;
            }
            seen[start] = true;
            let mut region = vec![start];
            let (mut at, mut walls, mut slopes) = (0, 0, 0);
            while let Some(&cell) = region.get(at) {
                at += 1;
                for beside in Raw::beside(self.at, cell) {
                    let z = self.z[beside];
                    if z == 0.0 {
                        if !std::mem::replace(&mut seen[beside], true) {
                            region.push(beside);
                        }
                    } else if z.is_finite() {
                        if z.abs() > wall { walls += 1 } else { slopes += 1 }
                    }
                }
            }
            if walls > slopes {
                region.into_iter().for_each(|cell| self.z[cell] = f32::NAN);
            }
        }
        self
    }

    fn may_have_a_pit(&self) -> bool {
        let Lattice { w, h, .. } = self.at;
        let wall = |a: usize, b: usize| (self.z[a] - self.z[b]).abs() > PIT_WALL_METRES;
        self.z.iter().any(|z| impossible(*z)) || (0..h).any(|r| {
            (0..w).any(|c| {
                let cell = r * w + c;
                let (east, south) = (c + 1 < w, r + 1 < h);
                (east && wall(cell, cell + 1)) || (south && wall(cell, cell + w)) || (east && south && (wall(cell, cell + w + 1) || wall(cell + 1, cell + w)))
            })
        })
    }

    fn pits(&self, metres_per_unit: f64) -> Vec<(usize, f32)> {
        let wall = self.wall(metres_per_unit);
        let walled_in = |cell: usize, z: f32| z < DEEPEST_STREET && Raw::beside(self.at, cell).any(|beside| self.z[beside] - z > wall);
        self.z.iter().copied().enumerate().filter(|&(cell, z)| impossible(z) || walled_in(cell, z)).collect()
    }

    fn without_pits(mut self, metres_per_unit: f64) -> Option<Raw> {
        let known = self.z.iter().filter(|z| z.is_finite()).count();
        let mut open = self.pits(metres_per_unit);
        open.iter().for_each(|&(cell, _)| self.z[cell] = f32::NAN);
        let mut removed = open.len();
        while let Some((cell, depth)) = open.pop() {
            for beside in Raw::beside(self.at, cell) {
                let z = self.z[beside];
                if (z - depth).abs() > PIT_WALL_METRES {
                    self.z[beside] = f32::NAN;
                    open.push((beside, z));
                    removed += 1;
                }
            }
        }
        (removed as f64 <= known as f64 * MOST_PIT_SHARE).then_some(self)
    }

    fn holds(&self, x: f64, y: f64) -> bool {
        let b = self.at.bbox();
        self.at.w > 0 && x >= b[0] && x < b[2] && y > b[1] && y <= b[3]
    }

    pub fn nearest(&self, x: f64, y: f64) -> Option<f64> {
        if !self.holds(x, y) {
            return None;
        }
        self.value(((x - self.at.x0) / self.at.dx).floor() as i64, ((self.at.y1 - y) / self.at.dy).floor() as i64)
    }

    fn bilinear(&self, x: f64, y: f64, beyond: &dyn Fn(f64, f64) -> Option<f64>) -> Option<f64> {
        if !self.holds(x, y) {
            return None;
        }
        let fx = (x - self.at.x0) / self.at.dx - 0.5;
        let fy = (self.at.y1 - y) / self.at.dy - 0.5;
        let (c0, r0) = (fx.floor() as i64, fy.floor() as i64);
        let (tx, ty) = (fx - c0 as f64, fy - r0 as f64);
        let value = |c: i64, r: i64| {
            let inside = (0..self.at.w as i64).contains(&c) && (0..self.at.h as i64).contains(&r);
            if inside { self.value(c, r) } else { beyond(self.at.x0 + (c as f64 + 0.5) * self.at.dx, self.at.y1 - (r as f64 + 0.5) * self.at.dy) }
        };
        match (value(c0, r0), value(c0 + 1, r0), value(c0, r0 + 1), value(c0 + 1, r0 + 1)) {
            (Some(a), Some(b), Some(c), Some(d)) => {
                let top = a + (b - a) * tx;
                Some(top + (c + (d - c) * tx - top) * ty)
            }
            _ => self.nearest(x, y),
        }
    }
}

pub(super) fn height_in(pieces: &[Raw], x: f64, y: f64, joined: bool) -> Option<f64> {
    let beyond = |x: f64, y: f64| if joined { pieces.iter().find_map(|p| p.nearest(x, y)) } else { None };
    pieces.iter().find_map(|p| p.bilinear(x, y, &beyond))
}

fn mean_in(pieces: &[Raw], [x, y]: XY, cell: f64) -> Option<f64> {
    const FINER: f64 = 0.75;
    const NOTHING: f64 = 1e-6;
    let (half, whole) = (cell / 2.0, cell * cell);
    let (mut sum, mut area) = (0.0, 0.0);
    for piece in pieces.iter().filter(|piece| piece.at.dx < FINER * cell) {
        let (more, known) = piece.within([x - half, y - half, x + half, y + half]);
        sum += more;
        area += known;
        if area >= whole * (1.0 - NOTHING) {
            break;
        }
    }
    (area > whole * NOTHING).then(|| sum / area)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Coarser {
    InPlace,
    Averaged,
    Picked,
}

pub trait Grids: Sync {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault>;
}

pub type Tile = (i64, i64);

#[derive(Clone, Copy, Debug)]
pub struct Tiling {
    pub west: f64,
    pub north: f64,
    pub side: f64,
    pub pixel: f64,
    pub across: i64,
}

impl Tiling {
    pub fn range(&self, b: [f64; 4]) -> [i64; 4] {
        let nth = |from_edge: f64| ((from_edge / self.side).floor() as i64).clamp(0, self.across - 1);
        [nth(b[0] - self.west), nth(b[2] - self.west), nth(self.north - b[3]), nth(self.north - b[1])]
    }

    fn around(&self, [x, y]: XY) -> impl Iterator<Item = Tile> {
        let beside = PIXELS_BESIDE * self.pixel;
        let [c0, c1, r0, r1] = self.range([x - beside, y - beside, x + beside, y + beside]);
        (r0..=r1).flat_map(move |row| (c0..=c1).map(move |column| (column, row)))
    }
}

#[derive(Clone, Debug)]
pub struct Wanted {
    pub bbox: [f64; 4],
    pub tiles: BTreeSet<Tile>,
}

pub trait Coverage: Send {
    fn crs(&self) -> String;
    fn cell(&self) -> Option<f64>;
    fn most(&self) -> usize {
        SIDE * SIDE
    }
    fn said(&self) -> String {
        String::new()
    }
    fn extent(&self) -> Option<[f64; 4]> {
        None
    }
    fn missing(&self) -> usize {
        0
    }
    fn on_own_cells(&self, bbox: [f64; 4], cell: f64) -> ([f64; 4], f64) {
        (bbox, cell)
    }
    fn coarser(&self) -> Coarser {
        Coarser::InPlace
    }
    fn tiling(&self, _cell: f64) -> Option<Tiling> {
        None
    }
    fn fetch_ahead(&mut self, _server: &Server, _wanted: &[Wanted], _cell: f64) {}
    fn read(&mut self, server: &Server, bbox: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault>;
    fn read_tiles(&mut self, server: &Server, bbox: [f64; 4], cell: f64, _tiles: &BTreeSet<Tile>) -> Result<Vec<Raw>, Fault> {
        self.read(server, bbox, cell)
    }
}

pub fn stated_cell(form: &Form, crs: &str) -> Option<f64> {
    let cell = form.cell.filter(|c| *c > 0.0)?;
    Some(if crs::is_geographic(crs) { cell } else { cell / crs::metres_per_unit(crs).unwrap_or(1.0) })
}

pub fn band(form: &Form, layer: &Layer) -> u32 {
    form.meaning(&layer.name).and_then(|m| m.properties.get("height")).and_then(|p| p.band).unwrap_or(1)
}

pub fn metres_per_height(form: &Form, layer: &Layer) -> Option<f64> {
    Some(form.meaning(&layer.name)?.properties.get("height")?.unit.as_ref()?.to_si())
}

pub fn nodata(form: &Form) -> Vec<f64> {
    match &form.encoding {
        Some(form::Encoding::Band(b)) => b.nodata.iter().flat_map(|empty| empty.values()).copied().collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "note", rename_all = "kebab-case")]
pub enum Note {
    Kept { of: usize, points: usize, usual: f64, most: f64, at: [f64; 2] },
    Open { square_metres: f64, wider_than: f64 },
    Bridged { square_metres: f64, within: f64 },
    Gaps { share: f64 },
    Zeros { share: f64 },
    Missing { tiles: usize },
    Beside { metres: f64 },
    Unproven { claims: Vec<String> },
    Measured { claims: Vec<String> },
    Coarser { native: f64, used: f64 },
    Empty { pieces: usize, of: usize },
    Beforehand { says: String },
}

pub fn percent(share: f64) -> String {
    match share {
        s if s < 0.005 => tr("Minder dan 1 %", "Less than 1 %").into(),
        s => format!("{:.0} %", s * 100.0),
    }
}

impl Note {
    pub fn says(&self) -> String {
        match self {
            Note::Open { square_metres, wider_than } => tr_format!("Gaten breder dan {} blijven open; samen met wat buiten de dekking valt is {} m² leeg.", "Holes wider than {} stay open; with what lies outside the coverage, {} m² is empty.", size(*wider_than), square_metres.round()),
            Note::Bridged { square_metres, within } => tr_format!("{} m² van het terrein heeft geen eigen hoogte in de bron en is ingevuld vanuit de hoogtes ernaast, hooguit {} daarvandaan.", "{} m² of the ground has no height of its own in the source and was filled in from the heights beside it, at most {} away.", square_metres.round(), size(*within)),
            Note::Kept { of, points, usual, most, at } => tr_format!("Van {} hoogtes zijn er {} getekend, de meeste waar het terrein buigt; 95 % van de hoogtes ligt binnen {} van het oppervlak, de verste op {}, bij {:.1}, {:.1}.", "{} heights were read and {} are drawn, most of them where the ground bends; 95 % of the heights lie within {} of the surface, the farthest at {}, near {:.1}, {:.1}.", of, points, size(*usual), size(*most), at[0], at[1]),
            Note::Gaps { share } => format!("{} {}", percent(*share), tr("van het gebied zonder hoogte (water, gebouwen of buiten de dekking).", "of the area without a height (water, buildings or outside the coverage).")),
            Note::Zeros { share } => tr_format!("{} van de hoogtes is precies 0 m, en de bron zegt niet of dat grond op 0 m is of een plek zonder gegevens. Controleer die plekken.", "{} of the heights are exactly 0 m, and the source does not say whether that is ground at 0 m or a place without data. Check those places.", percent(*share)),
            Note::Missing { tiles } => format!("{}: {tiles}.", tr("Tegels of bestanden die de leverancier niet heeft", "Tiles or files the supplier does not have")),
            Note::Beside { metres } => tr_format!(
                "Voor een gebied van deze maat geeft de leverancier alleen grove cellen: het terrein kan tot {} m naast zijn plaats liggen. Een kleiner gebied ligt goed.",
                "For an area of this size the supplier only gives coarse cells: the terrain can lie up to {} m beside its place. A smaller area lies right.",
                (metres * 10.0).ceil() / 10.0,
            ),
            Note::Unproven { claims } => format!("{} {}", tr("Niet bewezen, dus onbekend:", "Not proven, so unknown:"), claims.join(", ")),
            Note::Measured { claims } => format!("{} {}", tr("Gemeten, niet door de leverancier gezegd:", "Measured, not stated by the supplier:"), claims.join(", ")),
            Note::Coarser { native, used } => tr_format!("De hoogtes zijn geen losse cellen van {}: de dienst heeft ze zelf samengenomen tot {}.", "The heights are not single cells of {}: the service combined them to {} itself.", size(*native), size(*used)),
            Note::Beforehand { says } => says.clone(),
            Note::Empty { pieces, of } => tr_format!("{} van de {} stukken hebben bij de leverancier geen hoogtes en zijn niet getekend.", "{} of the {} pieces have no heights at the supplier and are not drawn.", pieces, of),
        }
    }
}

pub struct Ground {
    form: Form,
    layer: String,
    key: Option<String>,
    coverage: Box<dyn Coverage>,
    pub crs: String,
    pub native: f64,
    factor: f64,
    pub datum: Option<u32>,
    pub model: Option<Model>,
    pub unproven: BTreeSet<String>,
    pub measured: BTreeSet<String>,
    between_cells: bool,
    heights_read: usize,
    doubtful_zeros: usize,
    sheet_order: super::find::SheetOrder,
    beside: Option<f64>,
}

fn in_whole_cells(bbox: [f64; 4], cell: f64) -> [f64; 4] {
    let [west, south, east, north] = bbox.map(|v| v / cell);
    [west.floor(), south.floor(), east.ceil(), north.ceil()].map(|cells| cells * cell)
}

fn never() -> bool {
    false
}

thread_local! { static HEARD_IN_THIS_COMMAND: RefCell<Option<HashMap<String, Heard>>> = const { RefCell::new(None) }; }

pub(crate) fn in_command<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(Option<HashMap<String, Heard>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            HEARD_IN_THIS_COMMAND.set(self.0.take());
        }
    }
    let _restore = Restore(HEARD_IN_THIS_COMMAND.replace(Some(HashMap::new())));
    f()
}

fn told(progress: String) {
    crate::bridge::post_info(&progress);
}

fn heard_in_this_command(source: &Form) -> Option<Heard> {
    HEARD_IN_THIS_COMMAND.with_borrow_mut(|sources| Some(sources.as_mut()?.entry(source.id.clone()).or_default().clone()))
}

impl Ground {
    pub fn open(form: &Form, layer: Option<&str>, key: Option<&str>) -> Result<Ground, String> {
        if form.delivery != Delivery::Heights {
            return Err(format!("{} · {}", form.id, tr("levert geen hoogtes", "delivers no heights")));
        }
        let layer = match layer {
            Some(name) => form.layer(name).ok_or_else(|| format!("{name} · {}", tr("geen laag van deze bron", "not a layer of this source")))?,
            None => form.layers.first().ok_or_else(|| tr("de bron heeft geen laag", "the source has no layer").to_string())?,
        };
        let key = key.map(str::to_owned);
        let coverage = Server::new(form, layer, key.as_deref(), &never).ending_at_silence(heard_in_this_command(form)).coverage()?;
        let crs = form.crs.clone().unwrap_or_else(|| coverage.crs());
        crs::ensure(&crs)?;
        let meaning = form.meaning(&layer.name);
        let unproven = meaning.map(|m| m.withheld(form)).unwrap_or_default();
        let measured = meaning.map(|m| m.evidence.iter().filter(|(c, e)| e.measured.is_some() && !unproven.contains(*c)).map(|(c, _)| c.clone()).collect()).unwrap_or_default();
        let height = meaning.and_then(|m| m.properties.get("height"));
        let unit_known = !unproven.contains("properties.height.unit");
        let factor = match metres_per_height(form, layer) {
            Some(factor) if unit_known => factor,
            _ => return Err(format!("{} · {}", form.id, tr("de eenheid van de hoogtes is niet bewezen: geef properties.height.unit met het bewijs van de leverancier", "the unit of the heights is not proven: give properties.height.unit with the supplier's evidence"))),
        };
        let datum = height.and_then(|h| h.datum.as_deref()).and_then(form::epsg).filter(|_| !unproven.contains("properties.height.datum"));
        let model = meaning.and_then(|m| m.model).filter(|_| !unproven.contains("model"));
        let native = coverage.cell().filter(|c| *c > 0.0).or_else(|| stated_cell(form, &crs)).unwrap_or(if crs::is_geographic(&crs) { 1.0 / METRES_PER_DEGREE } else { 1.0 });
        Ok(Ground { form: form.clone(), layer: layer.name.clone(), key, coverage, crs, native, factor, datum, model, unproven, measured, between_cells: any_form(), beside: None, heights_read: 0, doubtful_zeros: 0, sheet_order: Default::default() })
    }

    pub fn form(&self) -> &Form {
        &self.form
    }

    pub fn layer(&self) -> &str {
        &self.layer
    }

    pub fn said(&self) -> String {
        self.coverage.said()
    }

    pub fn declared_cell(&self) -> Option<f64> {
        self.coverage.cell()
    }

    pub fn reference(&self) -> String {
        format!("{}@{}", self.form.id, self.form.revision)
    }

    pub fn name(&self) -> String {
        form_name(&self.form)
    }

    pub fn attribution(&self) -> String {
        self.form.credit()
    }

    pub fn datum_name(&self) -> Option<String> {
        self.datum.map(|d| datum_name(d).unwrap_or_else(|| format!("EPSG:{d}")))
    }

    fn lies_outside(&self, [west, south, east, north]: [f64; 4]) -> bool {
        self.coverage.extent().is_some_and(|[w, s, e, n]| east <= w || west >= e || north <= s || south >= n)
    }

    fn in_metres(&self, pieces: Vec<Raw>) -> Result<Vec<Raw>, String> {
        if self.form.personal && self.form.encoding.is_none() {
            if let Some((value, count)) = pieces.iter().flat_map(|raw| crate::gis::terrain::likely_empty(&raw.z)).find(|(z, _)| *z != 0.0) {
                return Err(format!("{} · {value} ×{count}. {} {}",
                    self.form.id, tr("Is dit een teken voor een ontbrekende hoogte? Geef dan in het formulier", "Does this mean no height was measured? If so, put in the form"),
                    serde_json::json!({"encoding":{"band":{"index":1,"scale":1,"offset":0,"nodata":[value]}}})));
            }
        }
        Ok(pieces.into_iter().map(|piece| piece.times(self.factor).without_unnamed_marker()).collect())
    }

    fn fetch_ahead(&mut self, wanted: &[Wanted], cell: f64) {
        let layer = self.form.layer(&self.layer).cloned().unwrap_or_default();
        let server = Server::new(&self.form, &layer, self.key.as_deref(), &never).ending_at_silence(heard_in_this_command(&self.form));
        let step = wanted.first().map_or(cell, |first| self.step(first.bbox, cell));
        self.coverage.fetch_ahead(&server, wanted, step);
    }

    fn read_tiles(&mut self, bbox: [f64; 4], cell: f64, tiles: &BTreeSet<Tile>) -> Result<Vec<Raw>, String> {
        let layer = self.form.layer(&self.layer).cloned().unwrap_or_default();
        let server = Server::new(&self.form, &layer, self.key.as_deref(), &never).ending_at_silence(heard_in_this_command(&self.form));
        let step = self.step(bbox, cell);
        let pieces = server.heights_on(tiles, self.coverage.as_mut(), bbox, step)?;
        self.sheet_order = self.sheet_order.max(server.sheet_order.get());
        self.in_metres(pieces)
    }

    fn step(&self, [west, south, east, north]: [f64; 4], cell: f64) -> f64 {
        let Some(own) = self.coverage.cell().filter(|own| *own > 0.0 && cell > own * 1.01) else { return cell };
        let pairs = cell / (2.0 * own);
        let (finer, sides) = match self.coverage.coarser() {
            Coarser::InPlace => return cell,
            Coarser::Averaged if (pairs - pairs.round()).abs() < 1e-6 => (2.0 * own, 1),
            Coarser::Averaged => (own, 1),
            Coarser::Picked => (own, 2),
        };
        let most = (sides * SIDE).pow(2) as f64;
        if (east - west) * (north - south) <= most * finer * finer { finer } else { cell }
    }

    fn read(&mut self, bbox: [f64; 4], cell: f64, cancelled: &dyn Fn() -> bool) -> Result<Vec<Raw>, String> {
        let before = self.coverage.coarser();
        match self.read_in_steps(bbox, cell, cancelled) {
            Err(_) if self.coverage.coarser() != before => self.read_in_steps(bbox, cell, cancelled),
            answered => answered,
        }
    }

    fn read_in_steps(&mut self, bbox: [f64; 4], cell: f64, cancelled: &dyn Fn() -> bool) -> Result<Vec<Raw>, String> {
        let step = self.step(bbox, cell);
        if step == cell {
            let pieces = self.read_once(bbox, cell, cancelled)?;
            let picked = self.coverage.coarser() == Coarser::Picked && self.coverage.cell().is_some_and(|own| cell > own * 1.01);
            self.beside = self.beside.or(picked.then_some(cell / 2.0 * crs::metres_per_unit(&self.crs).unwrap_or(1.0)));
            return Ok(pieces);
        }
        let side = (self.coverage.most() as f64).sqrt().floor().min(SIDE as f64) * step;
        let along = |from: f64, to: f64| {
            let parts = ((to - from) / side - 1e-6).ceil().max(1.0) as usize;
            (0..parts).map(move |n| (from + n as f64 * side, (from + (n + 1) as f64 * side).min(to)))
        };
        let mut pieces = Vec::new();
        for (south, north) in along(bbox[1], bbox[3]) {
            for (west, east) in along(bbox[0], bbox[2]) {
                pieces.extend(self.read_once([west, south, east, north], step, cancelled)?);
            }
        }
        Ok(pieces)
    }

    fn read_once(&mut self, bbox: [f64; 4], cell: f64, cancelled: &dyn Fn() -> bool) -> Result<Vec<Raw>, String> {
        let layer = self.form.layer(&self.layer).cloned().unwrap_or_default();
        let server = Server::new(&self.form, &layer, self.key.as_deref(), cancelled).ending_at_silence(heard_in_this_command(&self.form)).telling(&told);
        let metres_per_unit = crs::metres_per_unit(&self.crs).unwrap_or(f64::INFINITY);
        let mut left = READS;
        loop {
            left -= 1;
            let pieces = server.heights(self.coverage.as_mut(), bbox, cell)?;
            self.sheet_order = self.sheet_order.max(server.sheet_order.get());
            let pieces: Vec<Raw> = self.in_metres(pieces)?.into_iter().map(|p| p.without_voids_at_zero(metres_per_unit)).collect();
            let (known, zeros) = pieces.iter().fold((0, 0), |(known, zeros), p| (known + p.z.iter().filter(|z| z.is_finite()).count(), zeros + p.doubtful_zeros()));
            let wrong = pieces.iter().find_map(|p| p.pits(metres_per_unit).first().copied());
            if wrong.is_none() || left == 0 {
                self.heights_read += known;
                self.doubtful_zeros += zeros;
            }
            let Some((_, wrong)) = wrong else { return Ok(pieces) };
            if left == 0 {
                return pieces.into_iter().map(|p| p.without_pits(metres_per_unit)).collect::<Option<_>>().ok_or_else(|| {
                    format!("{} · {} {wrong} m", self.form.id, tr("de leverancier stuurde steeds een onmogelijke hoogte, zoals", "the supplier kept sending an impossible height, such as"))
                });
            }
        }
    }

    fn cells_around(&mut self, place: XY) -> Result<Vec<Option<f64>>, String> {
        let cell = self.native_in_crs();
        if cell <= 0.0 {
            return Err(tr("de dienst zegt niet hoe groot zijn cellen zijn; zet cell in de beschrijving van de bron", "the service does not say how large its cells are; set cell in the source's description").into());
        }
        let reach = (apart::AROUND + 2) as f64 * cell;
        let pieces = self.read(in_whole_cells([place[0] - reach, place[1] - reach, place[0] + reach, place[1] + reach], cell), cell, &never)?;
        let Some(at) = pieces.iter().find(|p| p.holds(place[0], place[1])).map(|p| p.at) else { return Ok(Vec::new()) };
        let middle = |v: f64, from: f64, step: f64| ((v - from) / step).floor() + 0.5;
        let (c, r) = (middle(place[0], at.x0, at.dx), middle(at.y1, place[1], at.dy));
        let along = || (-apart::AROUND..apart::AROUND).map(|n| n as f64);
        Ok(along().flat_map(|dr| along().map(move |dc| [dc, dr])).map(|[dc, dr]| {
            let (x, y) = (at.x0 + (c + dc) * at.dx, at.y1 - (r + dr) * at.dy);
            pieces.iter().find_map(|p| p.nearest(x, y))
        }).collect())
    }

    pub fn grid(&mut self, bbox: [f64; 4], cell: f64, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<Grid, String> {
        self.beside = None;
        let cell = cell.max(self.native);
        let [x0, y0, x1, y1] = in_whole_cells(bbox, cell);
        let (w, h) = (((x1 - x0) / cell).round() as usize, ((y1 - y0) / cell).round() as usize);
        if w == 0 || h == 0 || !bbox.iter().all(|v| v.is_finite()) {
            return Err(tr("leeg gebied", "empty area").into());
        }
        if w * h > 36_000_000 {
            return Err(format!("{w} × {h} {}", tr("cellen is te veel; kies een grovere celgrootte of een kleiner gebied", "cells is too many; choose a coarser cell or a smaller area")));
        }
        let mut grid = Grid::blank(x0, y1, cell, w, h);
        let around = if self.between_cells { 2 } else { 0 };
        let side = ((self.coverage.most() as f64).sqrt().floor() as usize).saturating_sub(2 * around).max(1);
        let (whole, read_cell) = self.coverage.on_own_cells([x0, y0, x1, y1], cell);
        let (step, margin) = (side as f64 * read_cell, around as f64 * read_cell);
        let (nx, ny) = (((whole[2] - whole[0]) / step - 1e-6).ceil() as usize, ((whole[3] - whole[1]) / step - 1e-6).ceil() as usize);
        let first_centre_from = |edge: f64| (edge / cell - 0.5 - 1e-6).ceil().max(0.0) as usize;
        let name = self.name();
        for ty in 0..ny {
            for tx in 0..nx {
                if cancelled() {
                    return Err(tr("Afgebroken.", "Cancelled.").into());
                }
                progress(format!("{name}: {} {}/{}…", tr("tegel", "tile"), ty * nx + tx + 1, nx * ny));
                let b = [whole[0] + tx as f64 * step, whole[1] + ty as f64 * step, (whole[0] + (tx + 1) as f64 * step).min(whole[2]), (whole[1] + (ty + 1) as f64 * step).min(whole[3])];
                let pieces = self.read([b[0] - margin, b[1] - margin, b[2] + margin, b[3] + margin], read_cell, cancelled)?;
                let (c0, c1) = (first_centre_from(b[0] - x0), first_centre_from(b[2] - x0));
                let (r0, r1) = (first_centre_from(y1 - b[3]), first_centre_from(y1 - b[1]));
                for r in r0..r1.min(h) {
                    for c in c0..c1.min(w) {
                        let [x, y] = grid.centre(c, r);
                        let height = mean_in(&pieces, [x, y], cell).or_else(|| if self.between_cells { height_in(&pieces, x, y, true) } else { pieces.iter().find_map(|p| p.nearest(x, y)) });
                        if let Some(v) = height {
                            grid.z[r * w + c] = v as f32;
                        }
                    }
                }
            }
        }
        grid.beside = self.beside;
        Ok(grid)
    }

    pub fn cell_in_crs(&self) -> f64 {
        self.native
    }

    fn side(&self) -> usize {
        ((self.coverage.most() as f64).sqrt().floor() as usize).max(1)
    }

    pub fn own_cells(&mut self, bbox: [f64; 4], reading: Reading, counted_from: Option<XY>, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<OwnCells, String> {
        (self.heights_read, self.doubtful_zeros, self.beside) = (0, 0, None);
        let cell = self.cell_in_crs() * f64::from(reading.read);
        let whole = [(bbox[0] / cell).floor() * cell, (bbox[1] / cell).floor() * cell, (bbox[2] / cell).ceil() * cell, (bbox[3] / cell).ceil() * cell];
        let (whole, cell) = self.coverage.on_own_cells(whole, cell);
        let step = self.side() as f64 * cell;
        let parts = |from: f64, to: f64| ((to - from) / step - 1e-6).ceil().max(1.0) as usize;
        let (nx, ny) = (parts(whole[0], whole[2]), parts(whole[1], whole[3]));
        let name = self.name();
        let mut out = OwnCells { step: [cell * f64::from(reading.every); 2], origin: counted_from, ..Default::default() };
        let mut widest: f64 = 0.0;
        for part in 0..nx * ny {
            if cancelled() {
                return Err(tr("Afgebroken.", "Cancelled.").into());
            }
            progress(format!("{name}: {} {}/{}…", tr("deel", "part"), part + 1, nx * ny));
            let (tx, ty) = ((part % nx) as f64, (part / nx) as f64);
            let b = [whole[0] + tx * step, whole[1] + ty * step, (whole[0] + (tx + 1.0) * step).min(whole[2]), (whole[1] + (ty + 1.0) * step).min(whole[3])];
            let pieces = self.read(b, cell, cancelled)?;
            for (i, piece) in pieces.iter().enumerate() {
                let at = &piece.at;
                widest = widest.max(at.dy);
                let every = |pitch: f64| ((f64::from(reading.every) * cell / pitch).round() as i64).max(1);
                let (across, down) = (every(at.dx), every(at.dy));
                if out.heights.is_empty() {
                    out.step = [across as f64 * at.dx, down as f64 * at.dy];
                }
                let origin = *out.origin.get_or_insert([at.x0, at.y1]);
                let column = ((at.x0 - origin[0]) / at.dx).round() as i64;
                let row = ((origin[1] - at.y1) / at.dy).round() as i64;
                for r in (0..at.h).filter(|r| (row + *r as i64).rem_euclid(down) == down / 2) {
                    for c in (0..at.w).filter(|c| (column + *c as i64).rem_euclid(across) == across / 2) {
                        let (x, y) = (at.x0 + (c as f64 + 0.5) * at.dx, at.y1 - (r as f64 + 0.5) * at.dy);
                        let Some(z) = piece.value(c as i64, r as i64) else { continue };
                        if x >= b[0] && x < b[2] && y >= b[1] && y < b[3] && !pieces[..i].iter().any(|p| p.nearest(x, y).is_some()) {
                            out.heights.push([x, y, z]);
                        }
                    }
                }
            }
        }
        let metres = if crs::is_geographic(&self.crs) {
            [METRES_PER_DEGREE * ((whole[1] + whole[3]) / 2.0).to_radians().cos().abs(), METRES_PER_DEGREE]
        } else {
            [crs::metres_per_unit(&self.crs).unwrap_or(1.0); 2]
        };
        out.step_in_metres = [out.step[0] * metres[0], out.step[1] * metres[1]];
        let expected = cell * f64::from(reading.every) * metres[0].min(metres[1]);
        out.stretch = (out.step_in_metres[0].max(out.step_in_metres[1]) / expected).max(1.0);
        let own = self.cell_in_crs();
        let combined = (widest > own * 1.01).then(|| Note::Coarser { native: own * metres[1], used: widest * metres[1] });
        out.coarser = self.beside.map(|metres| Note::Beside { metres }).or(combined);
        Ok(out)
    }

    pub fn reading(&self, bbox: [f64; 4], native: f64, asked: Option<f64>) -> (Reading, Detail) {
        let cell = self.cell_in_crs();
        let [w, h] = [(bbox[2] - bbox[0]) / cell + 2.0, (bbox[3] - bbox[1]) / cell + 2.0];
        let needed = (w * h / MOST_CELLS).sqrt().ceil().max(1.0);
        let steps = |metres: f64| (metres / native * (1.0 + 1e-6)).floor().max(1.0);
        let finest = self.form.finest.map_or(1.0, steps);
        let wished = asked.map_or(finest, steps).max(finest);
        let split = asked.is_some() && needed > wished;
        let reading = match needed {
            _ if split => Reading { read: 1, every: wished as u32 },
            needed if needed <= finest => Reading { read: finest as u32, every: (wished / finest) as u32 },
            _ if asked.is_some() => {
                let coarse_enough = (w * h / MOST_CELLS_PICKED_FROM).sqrt().max(1.0);
                let (finest, wished) = (finest as u32, wished as u32);
                let read = (finest..=wished).find(|read| wished % read == 0 && f64::from(*read) >= coarse_enough).unwrap_or(wished);
                Reading { read, every: wished / read }
            }
            _ => Reading { read: wished.max(needed) as u32, every: 1 },
        };
        let used = native * f64::from(reading.read * reading.every);
        let why = match asked {
            None if needed > wished => Why::LargeArea,
            None if self.form.finest.is_some_and(|finest| used >= finest * 0.999) => Why::FinestOfSource,
            None => Why::AsDelivered,
            Some(a) if a < native * finest * CLOSE => Why::SourceHasNoFiner,
            Some(_) => Why::Asked,
        };
        let read = cell * f64::from(reading.read);
        let part = self.side() as f64 * read;
        let fetched = self.step([0.0, 0.0, part.min(w * cell), part.min(h * cell)], read);
        let side = if fetched < read { self.side().min(SIDE) } else { self.side() } as f64;
        let [columns, rows] = [w, h].map(|n| (n * cell / fetched).ceil());
        let detail = Detail {
            finest: self.form.finest.map(|finest| finest.max(native)),
            asked,
            used,
            why,
            unit: Unit::Heights,
            count: ((w / f64::from(reading.read * reading.every)).ceil() * (h / f64::from(reading.read * reading.every)).ceil()) as u64,
            requests: ((columns / side).ceil() * (rows / side).ceil()) as u64,
            megabytes: columns * rows * BYTES_PER_HEIGHT / 1e6,
            megabytes_kept: 0.0,
            parts: if split { ((needed / wished).ceil() as u64).pow(2) } else { 1 },
            lighter: (split && w * h > MANY_CELLS).then_some(native * needed),
            finest_up_to: None,
            fetches_much: false,
            most_here: None,
            lacks_colours: false,
            square_metres: None,
        };
        (reading, detail)
    }

    pub fn grid_in(&mut self, target: &str, bbox: [f64; 4], cell: f64, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<Grid, String> {
        (self.heights_read, self.doubtful_zeros) = (0, 0);
        if crs::normalize(target) == crs::normalize(&self.crs) {
            return self.grid(bbox, cell, cancelled, progress);
        }
        self.beside = None;
        crs::ensure(target)?;
        let to_native = Transformer::new(target, &self.crs)?;
        let [x0, y0, x1, y1] = in_whole_cells(bbox, cell);
        let (w, h) = (((x1 - x0) / cell).round() as usize, ((y1 - y0) / cell).round() as usize);
        if w == 0 || h == 0 {
            return Err(tr("leeg gebied", "empty area").into());
        }
        if w * h > 36_000_000 {
            return Err(format!("{w} × {h} {}", tr("cellen is te veel; kies een grovere celgrootte of een kleiner gebied", "cells is too many; choose a coarser cell or a smaller area")));
        }
        let native_box = envelope([x0, y0, x1, y1], &to_native)?;
        let middle = [(x0 + x1) / 2.0, (y0 + y1) / 2.0];
        let scale = {
            let a = to_native.apply(middle)?;
            let b = to_native.apply([middle[0] + cell, middle[1]])?;
            let c = to_native.apply([middle[0], middle[1] + cell])?;
            ((b[0] - a[0]).hypot(b[1] - a[1]).min((c[0] - a[0]).hypot(c[1] - a[1]))) / cell
        };
        let own = self.native_in_crs();
        let native_cell = if own > 0.0 { (cell * scale / own).round().max(1.0) * own } else { cell * scale };
        let margin = 2.0 * native_cell;
        let around = in_whole_cells([native_box[0] - margin, native_box[1] - margin, native_box[2] + margin, native_box[3] + margin], native_cell);
        let (native_box, native_cell) = self.coverage.on_own_cells(around, native_cell);
        let side = ((self.coverage.most() as f64).sqrt().floor() as usize).max(1) as f64 * native_cell;
        let (nx, ny) = (((native_box[2] - native_box[0]) / side - 1e-6).ceil().max(1.0) as usize, ((native_box[3] - native_box[1]) / side - 1e-6).ceil().max(1.0) as usize);
        let name = self.name();
        let mut pieces = Vec::new();
        for ty in 0..ny {
            for tx in 0..nx {
                if cancelled() {
                    return Err(tr("Afgebroken.", "Cancelled.").into());
                }
                progress(format!("{name}: {} {}/{}…", tr("tegel", "tile"), ty * nx + tx + 1, nx * ny));
                let b = [native_box[0] + tx as f64 * side, native_box[1] + ty as f64 * side, (native_box[0] + (tx + 1) as f64 * side).min(native_box[2]), (native_box[1] + (ty + 1) as f64 * side).min(native_box[3])];
                pieces.extend(self.read(b, native_cell, cancelled)?);
            }
        }
        progress(tr("Hoogtes herbemonsteren…", "Resampling heights…").into());
        let mut grid = Grid::blank(x0, y1, cell, w, h);
        for r in 0..h {
            for c in 0..w {
                if let Ok([x, y]) = to_native.apply(grid.centre(c, r)) {
                    if let Some(v) = mean_in(&pieces, [x, y], native_cell).or_else(|| height_in(&pieces, x, y, self.between_cells)) {
                        grid.z[r * w + c] = v as f32;
                    }
                }
            }
        }
        grid.beside = self.beside;
        Ok(grid)
    }

    fn native_in_crs(&self) -> f64 {
        match self.coverage.cell() {
            Some(c) => c,
            None if crs::in_metres(&self.crs).unwrap_or(false) => self.native,
            None => 0.0,
        }
    }

    pub fn notes(&self, grid: &Grid) -> Vec<Note> {
        let mut notes = self.gaps(grid);
        notes.extend(self.claims_said());
        notes
    }

    pub fn gaps(&self, grid: &Grid) -> Vec<Note> {
        let mut notes = Vec::new();
        notes.extend(grid.beside.map(|metres| Note::Beside { metres }));
        let gaps = 1.0 - grid.coverage();
        if gaps > if self.between_cells { 0.0 } else { UNTOLD_GAPS } {
            notes.push(Note::Gaps { share: gaps });
            if self.between_cells && self.coverage.missing() > 0 {
                notes.push(Note::Missing { tiles: self.coverage.missing() });
            }
        }
        notes
    }

    pub fn claims_said(&self) -> Vec<Note> {
        let mut notes = Vec::new();
        let share = self.doubtful_zeros as f64 / self.heights_read.max(1) as f64;
        if share >= DOUBTFUL_ZERO_SHARE {
            notes.push(Note::Zeros { share });
        }
        if !self.unproven.is_empty() {
            notes.push(Note::Unproven { claims: self.unproven.iter().cloned().collect() });
        }
        if !self.measured.is_empty() {
            notes.push(Note::Measured { claims: self.measured.iter().cloned().collect() });
        }
        notes.extend(self.sheet_order.note().map(|says| Note::Beforehand { says }));
        notes.extend(self.form.reading_note().map(|note| Note::Beforehand { says: note.to_owned() }));
        notes
    }
}

struct Block {
    tiles: BTreeSet<Tile>,
    whole: bool,
    failed: bool,
    pieces: Vec<Raw>,
}

pub struct Sampler {
    ground: Arc<Mutex<Ground>>,
    to_native: Option<Transformer>,
    cell: f64,
    tiling: Option<Tiling>,
    blocks: HashMap<(i64, i64), Block>,
    joined: bool,
    pub error: Option<String>,
}

impl Sampler {
    pub fn new(ground: Arc<Mutex<Ground>>, crs: &str, cell: f64) -> Result<Sampler, String> {
        crs::ensure(crs)?;
        let (to_native, cell, tiling, joined) = {
            let g = ground.lock().unwrap();
            let to_native = (crs::normalize(crs) != crs::normalize(&g.crs)).then(|| Transformer::new(crs, &g.crs)).transpose()?;
            let cell = if to_native.is_none() { cell.max(g.native) } else { g.native_in_crs().max(f64::MIN_POSITIVE) };
            let block = (SAMPLER_CELLS + 2.0 * SAMPLER_EDGE) * cell;
            (to_native, cell, g.coverage.tiling(g.step([0.0, 0.0, block, block], cell)), g.between_cells)
        };
        Ok(Sampler { ground, to_native, cell, tiling, blocks: HashMap::new(), joined, error: None })
    }

    pub fn error(&self) -> Option<String> {
        self.error.clone()
    }

    fn in_native(&self, x: f64, y: f64) -> Option<XY> {
        match &self.to_native {
            Some(t) => t.apply([x, y]).ok(),
            None => Some([x, y]),
        }
    }

    fn key(&self, [x, y]: XY) -> (i64, i64) {
        let span = SAMPLER_CELLS * self.cell;
        ((x / span).floor() as i64, (y / span).floor() as i64)
    }

    fn area(&self, key: (i64, i64)) -> [f64; 4] {
        let (span, m) = (SAMPLER_CELLS * self.cell, SAMPLER_EDGE * self.cell);
        [key.0 as f64 * span - m, key.1 as f64 * span - m, (key.0 + 1) as f64 * span + m, (key.1 + 1) as f64 * span + m]
    }

    fn is_read(&self, at: XY) -> bool {
        self.blocks.get(&self.key(at)).is_some_and(|block| block.whole || self.tiling.is_some_and(|tiling| tiling.around(at).all(|tile| block.tiles.contains(&tile))))
    }

    pub fn load(&mut self, points: impl IntoIterator<Item = XY>) {
        let points: Vec<XY> = points.into_iter().filter_map(|[x, y]| self.in_native(x, y)).collect();
        self.read_around(&points);
    }

    fn read_around(&mut self, points: &[XY]) {
        let mut wanted: BTreeMap<(i64, i64), Wanted> = BTreeMap::new();
        for at in points.iter().copied().filter(|at| !self.is_read(*at)) {
            let key = self.key(at);
            let block = wanted.entry(key).or_insert_with(|| Wanted { bbox: self.area(key), tiles: self.blocks.get(&key).map(|b| b.tiles.clone()).unwrap_or_default() });
            block.tiles.extend(self.tiling.iter().flat_map(|tiling| tiling.around(at)));
        }
        let shared = self.ground.clone();
        let mut ground = shared.lock().unwrap();
        if wanted.len() > 1 {
            ground.fetch_ahead(&wanted.values().cloned().collect::<Vec<_>>(), self.cell);
        }
        for (key, Wanted { bbox, tiles }) in wanted {
            let block = self.read_block(&mut ground, bbox, tiles);
            self.blocks.insert(key, block);
        }
    }

    fn read_block(&mut self, ground: &mut Ground, bbox: [f64; 4], tiles: BTreeSet<Tile>) -> Block {
        let part = self.tiling.map(|_| ground.read_tiles(bbox, self.cell, &tiles));
        let read = match part {
            Some(Ok(pieces)) if !pieces.iter().any(Raw::may_have_a_pit) => return Block { tiles, whole: false, failed: false, pieces },
            Some(Err(e)) => Err(e),
            Some(Ok(_)) | None => ground.read(bbox, self.cell, &never),
        };
        let (failed, pieces) = match read {
            Ok(pieces) => (false, pieces),
            Err(_) if ground.lies_outside(bbox) => (false, Vec::new()),
            Err(e) => {
                self.error.get_or_insert(e);
                (true, Vec::new())
            }
        };
        Block { tiles, whole: true, failed, pieces }
    }

    pub fn height(&mut self, x: f64, y: f64) -> Option<f64> {
        let at = self.in_native(x, y)?;
        if !self.is_read(at) {
            self.read_around(&[at]);
        }
        height_in(&self.blocks.get(&self.key(at))?.pieces, at[0], at[1], self.joined)
    }

    pub(crate) fn could_not_read(&self, x: f64, y: f64) -> bool {
        self.in_native(x, y).is_some_and(|at| self.blocks.get(&self.key(at)).is_some_and(|block| block.failed))
    }

    fn cells_around(&self, [x, y]: XY) -> Result<Vec<Option<f64>>, String> {
        let place = match &self.to_native {
            Some(t) => t.apply([x, y])?,
            None => [x, y],
        };
        self.ground.lock().unwrap().cells_around(place)
    }
}

pub fn form_name(form: &Form) -> String {
    let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
    form.called(language).to_owned()
}

pub fn name_of(id: &str) -> Option<String> {
    forms().iter().find(|f| f.id == id).map(form_name)
}

pub fn datum_name(code: u32) -> Option<String> {
    let datum = Datum::known(code);
    Some(datum.name()).filter(|name| *name != datum.to_string())
}

pub fn delivers(name: &str) -> bool {
    named(name).is_ok_and(|f| f.is_some())
}

pub(crate) fn place(target: crate::bridge::Target, site: Option<crate::gis::site::Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args, added: Option<super::window::Added>) {
    use crate::civiel::levering::Choice;
    let Some(site) = site else {
        return crate::bridge::with_command_context(target, None, reply, || {
            crate::bridge::error(tr("Stel eerst de projectlocatie in (GIS_SITE): de hoogtes worden naar het stelsel van de tekening omgezet.", "Set the project location first (GIS_SITE): the heights are transformed to the drawing's CRS."))
        });
    };
    let Some(placing) = crate::things::placing() else {
        return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it.")));
    };
    let asked = (|| -> Result<_, String> {
        let form = named(a.str("FORM").unwrap_or_default())?.ok_or_else(|| tr("geen hoogtebron", "no height source").to_string())?;
        let area = crate::things::area(a, &site)?;
        let choice = Choice::from_args(a.str("VERVANGT").or(a.str("REPLACES")), a.str("BOVEN").or(a.str("ABOVE")), a.str("ONDER").or(a.str("BELOW")))?;
        let resolution = crate::sources::image::resolution(a)?;
        Ok((Wish { form, layer: a.str("LAYER").map(str::to_owned), area, resolution, large: crate::sources::image::large(a) }, choice))
    })();
    let (wish, choice) = match asked {
        Ok(asked) => asked,
        Err(e) => {
            drop(placing);
            return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(&e));
        }
    };
    let estimate = crate::things::estimate(a);
    std::thread::spawn(move || {
        crate::bridge::with_command_context(target, Some(site.clone()), reply, || {
            if added.is_some() { crate::bridge::require_current_project(); }
            let outcome = if estimate { seen(&wish, &site) } else { lay(&site, wish, &choice) };
            drop(placing);
            match outcome {
                Ok(_) if added.is_some() => crate::bridge::info(&added.unwrap().drawn(None, &[])),
                Err(_) if added.is_some() => crate::bridge::error(&super::window::failed_drawing(None)),
                Ok(says) => crate::bridge::info(&says),
                Err(e) => crate::bridge::error(&e),
            }
        });
    });
}

fn seen(wish: &Wish, site: &crate::gis::site::Site) -> Result<String, String> {
    let detail = wish.detail(site)?;
    crate::civiel::api::note("detail", serde_json::json!(detail));
    Ok(detail.says())
}

pub struct Wish {
    pub form: Form,
    pub layer: Option<String>,
    pub area: Area,
    pub resolution: Option<f64>,
    pub large: bool,
}

impl Wish {
    pub fn detail(&self, site: &crate::gis::site::Site) -> Result<Detail, String> {
        detail(&self.form, self.layer.as_deref(), site, &self.area, self.resolution)
    }
}

pub fn lay(site: &crate::gis::site::Site, wish: Wish, choice: &crate::civiel::levering::Choice) -> Result<String, String> {
    lay_with(&crate::civiel::CivielOptions::default(), site, wish, choice, &|m| crate::bridge::post_info(&m))
}

pub(crate) fn lay_with(opt: &crate::civiel::CivielOptions, site: &crate::gis::site::Site, wish: Wish, choice: &crate::civiel::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::civiel::terrein;
    let bbox = wish.area.within(&site.crs)?;
    let [w, s, e, n] = bbox;
    let of = Area { crs: site.crs.clone(), bbox };
    let detail = wish.detail(site)?.confirmed(wish.large, false)?;
    let side = (detail.parts as f64).sqrt();
    let columns = strips(w, e, (e - w) / side);
    let pieces = strips(s, n, (n - s) / side).into_iter().flat_map(|[bottom, top]| columns.iter().map(move |[left, right]| [*left, bottom, *right, top]));
    let pieces = pieces.map(|piece| terrein::Heights { area: Some(piece), of: Some(of.clone()), form: wish.form.clone(), layer: wish.layer.clone(), resolution: wish.resolution }).collect();
    terrein::create_adjoining(opt, pieces, detail, choice, progress)
}

pub fn detail(form: &Form, layer: Option<&str>, site: &crate::gis::site::Site, area: &Area, asked: Option<f64>) -> Result<Detail, String> {
    let source = crate::gis::terrain::Source::of_form(form, layer, site)?;
    Ok(source.reading(site, area.within(&site.crs)?, asked)?.1)
}

pub fn any_form() -> bool {
    crate::settings::things()
}

pub fn named(name: &str) -> Result<Option<Form>, String> {
    let file = std::path::Path::new(name);
    if file.is_file() && any_form() {
        let form = crate::sources::store::from_file(file)?;
        return Ok((form.delivery == Delivery::Heights).then_some(form));
    }
    Ok(forms().into_iter().find(|f| f.id == name))
}

pub fn forms() -> Vec<Form> {
    store::delivering(Delivery::Heights)
}

#[derive(Clone, Debug, Serialize)]
pub struct Offer {
    pub form: String,
    pub layer: String,
    pub name: String,
    pub cell: Option<f64>,
    pub model: Option<Model>,
    pub datum: Option<String>,
    pub covers: bool,
    pub own: bool,
}

pub fn covering(lonlat: [f64; 4], model: Option<Model>) -> Vec<(Form, Offer)> {
    let own: BTreeSet<String> = store::list().into_iter().filter(|k| k.own && k.finished()).map(|k| k.id).collect();
    let mut found: Vec<(Form, Offer)> = Vec::new();
    for form in forms() {
        let covers = match &form.coverage {
            Some(c) => globe::holds(c.bbox, lonlat),
            None => false,
        };
        if form.coverage.as_ref().is_some_and(|c| !globe::meet(c.bbox, lonlat)) {
            continue;
        }
        if form.countries == ["NL"] && !own.contains(&form.id) && !crs::touches_netherlands(lonlat) {
            continue;
        }
        for layer in &form.layers {
            let meaning = form.meaning(&layer.name);
            let layer_model = meaning.and_then(|m| m.model);
            if model.is_some() && layer_model.is_some() && layer_model != model {
                continue;
            }
            let datum = meaning.and_then(|m| m.properties.get("height")).and_then(|h| h.datum.clone());
            let name = form.called("en").to_owned();
            let cell = form.cell.map(|c| if form.crs.as_deref().is_some_and(crs::is_geographic) { c * METRES_PER_DEGREE * ((lonlat[1] + lonlat[3]) / 2.0).to_radians().cos().abs() } else { c });
            found.push((form.clone(), Offer { form: form.id.clone(), layer: layer.name.clone(), name, cell, model: layer_model, datum, covers, own: own.contains(&form.id) }));
        }
    }
    found.sort_by(|a, b| {
        let rank = |o: &Offer| (!o.covers, o.model.is_none(), o.cell.unwrap_or(f64::MAX));
        let (ra, rb) = (rank(&a.1), rank(&b.1));
        ra.0.cmp(&rb.0).then(ra.1.cmp(&rb.1)).then(ra.2.total_cmp(&rb.2)).then(b.1.own.cmp(&a.1.own))
    });
    found
}

pub fn chosen(lonlat: [f64; 4], model: Model) -> Vec<(Form, String)> {
    covering(lonlat, Some(model)).into_iter().map(|(f, o)| (f, o.layer)).collect()
}

#[derive(Debug, Serialize)]
pub struct Verdict {
    pub green: bool,
    pub lines: Vec<String>,
    pub failures: Vec<String>,
    pub cells: usize,
    pub known: usize,
    pub range: Option<(f64, f64)>,
    pub values: Vec<serde_json::Value>,
    pub seen: Vec<String>,
}

fn point_of(id: &str) -> Option<XY> {
    let parts: Vec<f64> = id.split([' ', ',', ';']).filter(|p| !p.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    match parts[..] {
        [x, y] => Some([x, y]),
        _ => None,
    }
}

pub(super) fn said(height: Option<f64>) -> String {
    height.map_or_else(|| tr("geen hoogte", "no height").to_owned(), |height| format!("{} m", (height * 1000.0).round() / 1000.0))
}

pub fn verdict(form: &Form, area: [f64; 4], area_crs: &str, key: Option<&str>, apart: bool) -> Verdict {
    let mut v = Verdict { green: false, lines: Vec::new(), failures: Vec::new(), cells: 0, known: 0, range: None, values: Vec::new(), seen: Vec::new() };
    let mut failures = Vec::new();
    for layer in &form.layers {
        let mut ground = match Ground::open(form, Some(&layer.name), key) {
            Ok(g) => g,
            Err(e) => {
                failures.push(format!("{} · {e}", layer.name));
                continue;
            }
        };
        if let (Some(said), Some(form_cell)) = (ground.declared_cell(), form.cell) {
            if (said - form_cell).abs() > form_cell * 0.01 && crs::in_metres(&ground.crs).unwrap_or(false) {
                failures.push(format!("cell · {} {said}; {} {form_cell}", tr("de dienst zegt", "the service says"), tr("het formulier", "the form")));
            }
        }
        let span = (area[2] - area[0]).max(area[3] - area[1]);
        let cell = (span / 200.0).max(ground.native.min(span / 4.0));
        let grid = match ground.grid_in(area_crs, area, cell, &never, &|_| {}) {
            Ok(g) => g,
            Err(e) => {
                failures.push(format!("{} · {e}", layer.name));
                continue;
            }
        };
        v.cells += grid.w * grid.h;
        v.known += grid.z.iter().filter(|z| z.is_finite()).count();
        v.range = grid.range();
        if let Some((lowest, _)) = v.range.filter(|(lowest, highest)| lowest == highest && v.known > 1) {
            failures.push(format!("{} · {} {lowest}: {}", layer.name, tr("elke hoogte in het voorbeeldgebied is", "every height in the sample area is"), tr("dat kan een teken voor leeg zijn. Kies een gebied met reliëf, of noem het in nodata.", "that may be a sign for empty. Choose an area with relief, or name it in nodata.")));
        }
        for note in ground.notes(&grid) {
            v.lines.push(note.says());
        }
        let datum = ground.datum;
        let expected: Vec<&form::Expected> = form.check.iter().flat_map(|c| &c.expect.values).filter(|e| e.layer.as_deref().is_none_or(|l| l == layer.name)).collect();
        let Ok(mut sampler) = Sampler::new(Arc::new(Mutex::new(ground)), area_crs, 0.0) else { continue };
        for e in expected {
            let Some([x, y]) = point_of(&e.id) else {
                failures.push(format!("check.expect · id «{}» · {}", e.id, tr("geef de plek als \"x y\" in het stelsel van check.sample", "give the place as \"x y\" in the CRS of check.sample")));
                continue;
            };
            let found = sampler.height(x, y);
            if apart {
                match sampler.cells_around([x, y]) {
                    Ok(cells) if cells.iter().all(|z| *z == cells[0]) => failures.push(format!("{} {} · {}", tr("hoogte bij", "height at"), e.id, tr("rondom deze plek is elke cel gelijk; kies een andere plek", "every cell around this place is the same; choose another place"))),
                    Ok(cells) => v.seen.push(apart::line(&layer.name, e, serde_json::json!(found), serde_json::json!(cells))),
                    Err(why) => failures.push(why),
                }
            }
            let wanted = match &e.equals {
                None => continue,
                Some(form::Expectation::Number(n)) => Some(*n),
                Some(_) => None,
            };
            let datum_ok = e.datum.as_deref().and_then(form::epsg).is_none_or(|d| Some(d) == datum);
            let ok = match (found, wanted) {
                (Some(f), Some(w)) => (f - w).abs() <= e.tolerance && datum_ok,
                (None, None) => true,
                _ => false,
            };
            v.values.push(serde_json::json!({"layer": layer.name, "at": [x, y], "expected": wanted, "found": found, "tolerance": e.tolerance, "datum": datum, "ok": ok}));
            if !ok {
                failures.push(format!("{} {} · {} {}, {} {} ± {}{}", tr("hoogte bij", "height at"), e.id, tr("gelezen", "read"), said(found), tr("verwacht", "expected"), said(wanted), e.tolerance, if datum_ok { String::new() } else { format!(" ({} {})", tr("ander peil:", "other datum:"), datum.map_or_else(|| tr("onbekend", "unknown").to_owned(), |code| format!("EPSG:{code}"))) }));
            }
        }
        if let Some(e) = sampler.error.take() {
            failures.push(e);
        }
    }
    if v.known == 0 && failures.is_empty() {
        failures.push(tr("Geen enkele hoogte in het voorbeeldgebied.", "Not one height in the sample area.").into());
    }
    v.green = failures.is_empty();
    if v.green {
        v.lines.insert(0, format!("✓ {} {} {}", v.known, tr("hoogtes gelezen met dezelfde stappen als later in de tekening, van", "heights read with the same steps as later in the drawing, of"), v.cells));
    }
    v.failures = failures;
    v
}

const REREAD: f64 = 0.01;

pub fn reread(form: &Form, layer: &str, m: &form::Measurement, key: Option<&str>) -> Result<String, String> {
    if m.rows.is_empty() {
        return Ok(String::new());
    }
    let ground = Ground::open(form, Some(layer), key)?;
    let mut sampler = Sampler::new(Arc::new(Mutex::new(ground)), &m.sample.crs, 0.0)?;
    let mut worst: (f64, &str) = (0.0, "");
    for row in &m.rows {
        let Some([x, y]) = point_of(&row.id) else {
            return Err(format!("{} «{}» · {}", m.by, row.id, tr("geef de plek als \"x y\" in het stelsel van sample", "give the place as \"x y\" in the CRS of sample")));
        };
        let Some(read) = sampler.height(x, y) else {
            return Err(format!("{} {} · {}", m.by, row.id, sampler.error.clone().unwrap_or_else(|| tr("hier geeft het formulier geen hoogte", "the form gives no height here").into())));
        };
        let off = (read - row.value).abs();
        if off > worst.0 {
            worst = (off, &row.id);
        }
    }
    if worst.0 > REREAD {
        return Err(format!("{}: {} {} {:.3} m {} {REREAD} m", m.by, tr("de rij bij", "the row at"), worst.1, worst.0, tr("verschilt van wat het formulier daar leest; de rijen moeten de waarden van deze bron zijn, binnen", "differs from what the form reads there; the rows must be this source's values, within")));
    }
    Ok(format!("{}: {} {} {:.3} m", m.by, m.rows.len(), tr("rijen opnieuw gelezen uit het formulier, grootste verschil", "rows read again from the form, largest difference"), worst.0))
}

impl From<Verdict> for crate::sources::forms::Verdict {
    fn from(v: Verdict) -> Self {
        use ocs_plugin_api::dialog::TextStyle;
        let mut lines: Vec<(TextStyle, String)> = v.lines.into_iter().map(|l| (if l.starts_with('✓') { TextStyle::Success } else { TextStyle::Warning }, l)).collect();
        lines.extend(v.failures.into_iter().map(|f| (TextStyle::Danger, f)));
        if let Some((lo, hi)) = v.range {
            lines.push((TextStyle::Muted, format!("{} {lo:.2} … {hi:.2} m", tr("Hoogtes", "Heights"))));
        }
        crate::sources::forms::Verdict { green: v.green, lines, things: v.values, seen: v.seen, count: v.cells, known: std::collections::BTreeMap::from([("height".to_owned(), v.known)]) }
    }
}




#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ground_at_0_m_stays_where_the_supplier_names_another_value_as_empty() {
        let zero_between_hills = |names_empty| {
            let mut z = vec![60.0; 25];
            z[12] = 0.0;
            Raw { at: Lattice { x0: 0.0, y1: 2.5, dx: 0.5, dy: 0.5, w: 5, h: 5 }, z, names_empty }.without_voids(1.0, 1.0)
        };
        assert_eq!(zero_between_hills(true).z[12], 0.0);
        assert!(zero_between_hills(false).z[12].is_nan());
    }
}
