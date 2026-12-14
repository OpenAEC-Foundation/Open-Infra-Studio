//! Terrain deliveries and the one existing ground every tool reads.
//!
//! A delivery is a terrain as it came in: the meshes and outlines of one
//! LandXML surface, one `CIV_TIN`, one AHN download, one CityGML relief.
//! The existing ground is an ordered composite of the current deliveries of
//! status B: at any place the highest delivery that covers it gives the
//! height, the ones under it fill where it does not lie. An overlap is never
//! a reason to refuse; only height references that differ across what a
//! tool actually uses are.
//!
//! - A tool that samples asks [`Ground`] per place; a tool that takes a
//!   whole terrain asks [`surface`] for its scope and gets the composite as
//!   one surface: each lower delivery clipped by the plan cover of the ones
//!   above it, exactly, triangle by triangle.
//! - The order is a number on each delivery (`oi.terrain.v1.order`, higher
//!   lies on top), written when it arrives and changed with
//!   `CIV_TERRAIN_ORDER`. The default place: a measured delivery (from the
//!   designer's file or drawing) lies above a model (fetched from a source
//!   of the catalogue, or a city model); between two of the same kind the
//!   later survey date when both state one, otherwise the later arrival. A
//!   delivery without a number (from before this rule, or from other CAD)
//!   takes its place by its origin and arrival (handle order).
//! - A revision replaces its predecessor ([`Replacement`]): the old delivery
//!   moves to the status V layers of its objects (NLCS "vervallen"), keeps
//!   its data and records its successor, and no tool reads it as ground.
//!
//! Everything is plain DWG data: layers and the object data (XDATA) of the
//! delivery's meshes and outlines.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::XDataValue;

use super::api::handle_text;
use super::heights::{HeightReference, HeightReferences};
use super::terrein::{area_centroid, clip_to_triangle, minus_triangle, surfaces_overlap, terrain_status, Plane, TerrainGroups, Tin, P3};
use crate::bridge;
use crate::gis::crs::XY;
use crate::lang::tr;

macro_rules! t {
    ($nl:literal, $en:literal $(, $a:expr)* $(,)?) => {
        match crate::lang::current() {
            crate::lang::Lang::Nl => format!($nl $(, $a)*),
            crate::lang::Lang::En => format!($en $(, $a)*),
        }
    };
}

/// The successor's name on a superseded delivery, and its ID.
const REPLACED_BY: &str = "vervangen_door";
const REPLACED_BY_ID: &str = "oi.terrain.v1.replaced_by";
/// The predecessor's name on the delivery that replaced it, and its ID.
const REPLACES: &str = "vervangt";
const REPLACES_ID: &str = "oi.terrain.v1.replaces";
/// A delivery's place in the existing ground: higher lies on top.
pub(crate) const ORDER: &str = "oi.terrain.v1.order";
/// Where a delivery's heights come from: `model` or `survey`.
pub(crate) const ORIGIN: &str = "oi.terrain.v1.origin";
/// The survey date a delivery states (ISO 8601, `2025-06-01`).
pub(crate) const DATE: &str = "oi.terrain.v1.date";

/// Heights closer than this (metres) are the same ground.
const SAME_HEIGHT_M: f64 = 0.001;

/// Where a delivery's heights come from, the first rule of the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Fetched from a source of the catalogue (AHN, a worldwide model) or
    /// a city model: it describes an area, not this work.
    Model,
    /// Measured: read from the designer's file or drawing.
    Survey,
}

impl Origin {
    fn read(value: Option<&str>) -> Origin {
        if value == Some("model") { Origin::Model } else { Origin::Survey }
    }

    pub(crate) fn text(self) -> &'static str {
        match self {
            Origin::Model => "model",
            Origin::Survey => "survey",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Origin::Model => tr("model", "model"),
            Origin::Survey => tr("meting", "survey"),
        }
    }

    /// The place of a delivery without an order number: models under
    /// surveys, each by arrival.
    fn base(self) -> f64 {
        match self {
            Origin::Model => 0.0,
            Origin::Survey => (1u64 << 40) as f64,
        }
    }
}

/// Why one delivery lies above another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Kind,
    Date,
    Later,
    Chosen,
    Order,
}

impl Reason {
    fn key(self) -> &'static str {
        match self {
            Reason::Kind => "soort",
            Reason::Date => "datum",
            Reason::Later => "later",
            Reason::Chosen => "gekozen",
            Reason::Order => "volgorde",
        }
    }

    fn text(self, above: bool) -> &'static str {
        match (self, above) {
            (Reason::Kind, true) => tr("een meting ligt boven een model", "a survey lies above a model"),
            (Reason::Kind, false) => tr("een model ligt onder een meting", "a model lies under a survey"),
            (Reason::Date, true) => tr("latere meetdatum", "later survey date"),
            (Reason::Date, false) => tr("eerdere meetdatum", "earlier survey date"),
            (Reason::Later, true) => tr("later ingelezen, geen meetdatum in beide", "arrived later, no survey date in both"),
            (Reason::Later, false) => tr("eerder ingelezen", "arrived earlier"),
            (Reason::Chosen, _) => tr("zo gekozen", "as chosen"),
            (Reason::Order, _) => tr("volgens de volgorde in de tekening", "by the order in the drawing"),
        }
    }
}

/// What decides a delivery's default place.
#[derive(Clone, Debug)]
pub struct Key {
    origin: Origin,
    date: Option<String>,
    /// Arrival: the first handle; a delivery still to be drawn is the last.
    first: u64,
}

impl Key {
    /// A delivery about to arrive.
    pub(crate) fn arriving(origin: Origin, date: Option<String>) -> Key {
        Key { origin, date, first: u64::MAX }
    }

    /// Whether `self` lies above `other` by default, and why.
    fn over(&self, other: &Key) -> (bool, Reason) {
        if self.origin != other.origin {
            return (self.origin > other.origin, Reason::Kind);
        }
        if let (Some(a), Some(b)) = (&self.date, &other.date) {
            if a != b {
                return (a > b, Reason::Date);
            }
        }
        (self.first > other.first, Reason::Later)
    }
}

/// The survey date a file states, as `YYYY-MM-DD`; `None` for anything else.
pub(crate) fn survey_date(text: &str) -> Option<String> {
    let d = text.trim().get(..10)?;
    let ok = d.char_indices().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
    ok.then(|| d.to_owned())
}

/// One terrain delivery in the drawing.
pub(crate) struct Delivery {
    /// The group key of [`TerrainGroups`]: tiles of one delivery share it.
    pub(crate) key: String,
    /// The status of its layers: B, N, or V once superseded.
    pub(crate) status: char,
    pub(crate) name: String,
    pub(crate) source: String,
    pub(crate) id: Option<String>,
    /// Its first mesh or face: the handle a designer can give.
    pub(crate) first: Handle,
    pub(crate) faces: Vec<Handle>,
    pub(crate) replaced_by: Option<String>,
    pub(crate) replaces: Option<String>,
    origin: Origin,
    date: Option<String>,
    order: Option<f64>,
    /// No object data of a delivery at all: 3D faces from other CAD.
    pub(crate) plain: bool,
    pub(crate) tin: Tin,
}

impl Delivery {
    /// A delivery from its meshes and faces, as [`TerrainGroups`] groups them.
    pub(crate) fn read(key: String, mut parts: Vec<&EntityType>) -> Result<Option<Delivery>, String> {
        // In handle order: where faces of one delivery overlap, the same
        // face gives the height every time.
        parts.sort_by_key(|e| u64::from(e.common().handle));
        let Some(head) = parts.first().copied() else { return Ok(None) };
        let value = |k: &str| crate::object_data::value(head, k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let status = terrain_status(head).unwrap_or('B');
        let faces = parts.iter().map(|e| e.common().handle).collect();
        let Some(tin) = Tin::read(parts.into_iter())? else { return Ok(None) };
        let name = value("terrein").or_else(|| value("corridor")).or_else(|| value("grading"));
        Ok(Some(Delivery {
            key,
            status,
            plain: name.is_none() && value(super::terrein::TERRAIN_ID).is_none() && value("bron").is_none(),
            name: name.unwrap_or_else(|| tr("Terrein", "Terrain").into()),
            source: value("bron").unwrap_or_default(),
            id: value(super::terrein::TERRAIN_ID),
            first: head.common().handle,
            faces,
            replaced_by: value(REPLACED_BY),
            replaces: value(REPLACES),
            origin: Origin::read(value(ORIGIN).as_deref()),
            date: value(DATE).as_deref().and_then(survey_date),
            order: value(ORDER).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()),
            tin,
        }))
    }

    /// How the designer knows it: `'Inmeting R0' (r0.xml, 2A)`.
    pub(crate) fn label(&self) -> String {
        if self.source.is_empty() {
            format!("'{}' ({})", self.name, handle_text(self.first))
        } else {
            format!("'{}' ({}, {})", self.name, self.source, handle_text(self.first))
        }
    }

    pub(crate) fn superseded(&self) -> bool {
        self.status == 'V' && self.replaced_by.is_some()
    }

    /// Its place in the order: the number it carries, else by origin and arrival.
    fn rank(&self) -> f64 {
        self.order.unwrap_or_else(|| self.origin.base() + u64::from(self.first) as f64)
    }

    fn key(&self) -> Key {
        Key { origin: self.origin, date: self.date.clone(), first: u64::from(self.first) }
    }

    /// Whether it lies above `other` in the drawing's order.
    fn over(&self, other: &Delivery) -> bool {
        bottom_up(self, other) == Ordering::Greater
    }
}

/// Bottom first.
fn bottom_up(a: &Delivery, b: &Delivery) -> Ordering {
    a.rank().total_cmp(&b.rank()).then(u64::from(a.first).cmp(&u64::from(b.first)))
}

/// The successor's name when `e` belongs to a superseded delivery.
pub(crate) fn superseded_by(e: &EntityType) -> Option<String> {
    let by = crate::object_data::value(e, REPLACED_BY).map(str::trim).filter(|v| !v.is_empty())?;
    (terrain_status(e) == Some('V') || e.common().layer.starts_with("V-")).then(|| by.to_owned())
}

/// What an export says about the superseded surveys it left out.
pub(crate) fn left_out_note(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| t!(
        "vervangen meting {} niet geëxporteerd (selecteer hem om hem mee te nemen)",
        "superseded survey {} not exported (select it to include it)",
        names.join(", ")
    ))
}

/// Every terrain delivery in a drawing, current and superseded.
pub(crate) struct Deliveries {
    pub(crate) all: Vec<Delivery>,
    groups: TerrainGroups,
}

impl Deliveries {
    pub(crate) fn read(doc: &CadDocument) -> Result<Deliveries, String> {
        Self::read_where(doc, |_| true)
    }

    /// The deliveries of the faces `keep` accepts.
    pub(crate) fn read_where(doc: &CadDocument, keep: impl Fn(&EntityType) -> bool) -> Result<Deliveries, String> {
        let groups = TerrainGroups::new(doc);
        let all = groups.deliveries(doc.model_space_entities().filter(|e| terrain_status(e).is_some() && keep(e)))?;
        Ok(Deliveries { all, groups })
    }

    /// The deliveries of one status that tools read: never a superseded one.
    pub(crate) fn current(&self, status: char) -> impl Iterator<Item = &Delivery> {
        self.all.iter().filter(move |d| d.status == status)
    }

    /// The current deliveries of one status, bottom first.
    pub(crate) fn stack(&self, status: char) -> Vec<&Delivery> {
        let mut out: Vec<&Delivery> = self.current(status).collect();
        out.sort_by(|a, b| bottom_up(a, b));
        out
    }

    /// A delivery by its terrain name (an exact name first), or by the
    /// handle of any of its objects (a mesh or its outline).
    pub(crate) fn find(&self, doc: &CadDocument, what: &str) -> Result<&Delivery, String> {
        let what = what.trim();
        let exact: Vec<&Delivery> = self.all.iter().filter(|d| d.name == what).collect();
        if let [one] = exact.as_slice() {
            return Ok(one);
        }
        if exact.is_empty() {
            if let Ok(h) = super::api::parse_handle(what) {
                if let Some(e) = doc.get_entity(h) {
                    let key = self.groups.key(e);
                    let by_handle = self.all.iter().find(|d| d.faces.contains(&h)).or_else(|| {
                        // An outline: the delivery of its id that it follows in handle order.
                        let id = crate::object_data::value(e, super::terrein::TERRAIN_ID);
                        match id {
                            Some(id) => self.all.iter().filter(|d| d.id.as_deref() == Some(id) && d.first <= h).max_by_key(|d| u64::from(d.first)),
                            None => self.all.iter().find(|d| d.key == key),
                        }
                    });
                    if let Some(d) = by_handle {
                        return Ok(d);
                    }
                }
            }
        }
        let named: Vec<&Delivery> = if exact.is_empty() { self.all.iter().filter(|d| d.name.eq_ignore_ascii_case(what)).collect() } else { exact };
        match named.as_slice() {
            [one] => Ok(one),
            [] => Err(t!("geen terrein '{}' in de tekening", "no terrain '{}' in the drawing", what)),
            many => Err(t!(
                "meer terreinen heten '{}': {}. Geef de handle.",
                "several terrains are called '{}': {}. Give the handle.",
                what,
                many.iter().map(|d| d.label()).collect::<Vec<_>>().join(", ")
            )),
        }
    }
}

/// A point of the drawing in project coordinates, for a message.
fn place(at: XY) -> String {
    let f = unit_factor();
    let p = match bridge::site() {
        Some(s) => s.from_drawing(at, f),
        None => [at[0] / f, at[1] / f],
    };
    format!("X={:.3} Y={:.3}", p[0], p[1])
}

fn unit_factor() -> f64 {
    bridge::target().map(|t| t.unit_factor).unwrap_or(1.0)
}

/// `A boven B boven C`.
fn stacked<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join(tr(" boven ", " over "))
}

/// The ground for a tool that samples: per place, the highest current
/// delivery of the first status (in the order asked) that covers it. Only
/// what is sampled takes part. Call [`Ground::check`] before drawing.
pub struct Ground {
    /// Per status, its deliveries top first.
    sets: Vec<(char, Vec<Delivery>)>,
    used: BTreeSet<(usize, usize)>,
    references: HeightReferences,
}

impl Ground {
    /// The current deliveries of `statuses`, in that order of preference.
    pub fn read(doc: &CadDocument, statuses: &[char]) -> Result<Ground, String> {
        let deliveries = Deliveries::read_where(doc, |e| terrain_status(e).is_some_and(|s| statuses.contains(&s)))?;
        let mut all = deliveries.all;
        let sets = statuses
            .iter()
            .map(|&s| {
                let (mut mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut all).into_iter().partition(|d| d.status == s);
                all = rest;
                mine.sort_by(|a, b| bottom_up(b, a));
                (s, mine)
            })
            .collect();
        Ok(Ground { sets, used: BTreeSet::new(), references: HeightReferences::default() })
    }

    pub fn is_empty(&self) -> bool {
        self.sets.iter().all(|(_, d)| d.is_empty())
    }

    /// The height (drawing units) at a drawing point and the status that
    /// gave it: the highest delivery there, exactly.
    pub fn sample(&mut self, p: XY) -> Option<(char, f64)> {
        for (s, (status, deliveries)) in self.sets.iter().enumerate() {
            for (i, d) in deliveries.iter().enumerate() {
                let Some(z) = d.tin.height(p) else { continue };
                if self.used.insert((s, i)) {
                    self.references.add(d.tin.reference.clone());
                }
                return Some((*status, z));
            }
        }
        None
    }

    /// Forget what was sampled: the next calculation starts afresh.
    pub fn reset(&mut self) {
        self.used.clear();
        self.references = HeightReferences::default();
    }

    /// The declarations of the deliveries sampled so far.
    pub(crate) fn references(&self) -> &HeightReferences {
        &self.references
    }

    /// What was sampled may be used: one height reference.
    pub fn check(&self) -> Result<HeightReference, String> {
        self.references.for_calculation()
    }

    /// The deliveries sampled so far, top first.
    fn used(&self) -> impl Iterator<Item = &Delivery> {
        self.used.iter().map(|&(s, i)| &self.sets[s].1[i])
    }

    /// The deliveries sampled so far, else all of them.
    fn shown(&self) -> Vec<&Delivery> {
        let shown: Vec<&Delivery> = self.used().collect();
        if shown.is_empty() { self.sets.iter().flat_map(|(_, d)| d).collect() } else { shown }
    }

    /// Their names, top first: `Inmeting R1 boven Terrein 1`.
    pub fn names(&self) -> String {
        stacked(self.shown().iter().map(|d| d.name.as_str()))
    }

    pub fn label(&self) -> String {
        let shown = self.shown();
        let triangles: usize = shown.iter().map(|d| d.tin.triangles.len()).sum();
        if shown.len() > 1 && shown.iter().all(|d| d.status == 'B') {
            t!("bestaand maaiveld: {} (TIN, {} driehoeken)", "existing ground: {} (TIN, {} triangles)", self.names(), triangles)
        } else {
            t!("terrein {} (TIN, {} driehoeken)", "terrain {} (TIN, {} triangles)", self.names(), triangles)
        }
    }

    /// The deliveries of the first status under `footprint` as one
    /// surface (each clipped by the ones above it), for an exact volume.
    /// They take part like samples.
    pub fn surface_under(&mut self, footprint: &Tin) -> Option<Tin> {
        let (_, set) = self.sets.first()?;
        let under: Vec<usize> = (0..set.len()).filter(|&i| surfaces_overlap(footprint, &set[i].tin)).collect();
        let chosen: Vec<&Delivery> = under.iter().map(|&i| &set[i]).collect();
        let (faces, shown) = layered(&chosen);
        for &k in &shown {
            if self.used.insert((0, under[k])) {
                self.references.add(set[under[k]].tin.reference.clone());
            }
        }
        let mut tin = Tin::from_faces(&faces)?;
        tin.reference = self.references.for_calculation().ok()?;
        Some(tin)
    }
}

// ── The composite ───────────────────────────────────────────────────────────

/// Several deliveries, top first, as one surface: each one clipped by the
/// plan cover of those above it, exactly. The faces, and the indices of the
/// deliveries that show.
fn layered(top_first: &[&Delivery]) -> (Vec<[P3; 3]>, Vec<usize>) {
    let mut faces = Vec::new();
    let mut shown = Vec::new();
    for (i, d) in top_first.iter().enumerate() {
        let e = d.tin.extent();
        let above: Vec<&Tin> = top_first[..i].iter().map(|a| &a.tin).filter(|a| boxes_meet(a.extent(), e)).collect();
        let before = faces.len();
        for t in 0..d.tin.triangles.len() {
            uncovered(d.tin.corners(t), &above, &mut faces);
        }
        if faces.len() > before {
            shown.push(i);
        }
    }
    (faces, shown)
}

fn boxes_meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The part of triangle `t` that none of `above` covers, as triangles at
/// the heights of `t`.
fn uncovered(t: [P3; 3], above: &[&Tin], out: &mut Vec<[P3; 3]>) {
    let xy = t.map(|p| [p[0], p[1]]);
    let lo = [xy.iter().map(|p| p[0]).fold(f64::MAX, f64::min), xy.iter().map(|p| p[1]).fold(f64::MAX, f64::min)];
    let hi = [xy.iter().map(|p| p[0]).fold(f64::MIN, f64::max), xy.iter().map(|p| p[1]).fold(f64::MIN, f64::max)];
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-9);
    let (eps, min_area) = (size * 1e-9, size * size * 1e-12);
    let ccw = (xy[1][0] - xy[0][0]) * (xy[2][1] - xy[0][1]) - (xy[2][0] - xy[0][0]) * (xy[1][1] - xy[0][1]) >= 0.0;
    let mut pieces = vec![if ccw { xy.to_vec() } else { vec![xy[0], xy[2], xy[1]] }];
    let mut touched = false;
    for a in above {
        for u in a.triangles_near(lo, hi) {
            let c = a.corners(u).map(|p| [p[0], p[1]]);
            if c.iter().all(|p| p[0] <= lo[0]) || c.iter().all(|p| p[0] >= hi[0]) || c.iter().all(|p| p[1] <= lo[1]) || c.iter().all(|p| p[1] >= hi[1]) {
                continue;
            }
            let mut next = Vec::with_capacity(pieces.len());
            for p in pieces {
                let common = clip_to_triangle(&p, c, eps);
                if common.len() >= 3 && area_centroid(&common).0 > min_area {
                    touched = true;
                    next.extend(minus_triangle(&p, c, eps, min_area));
                } else {
                    next.push(p);
                }
            }
            pieces = next;
            if pieces.is_empty() {
                return;
            }
        }
    }
    if !touched {
        out.push(t);
        return;
    }
    let plane = Plane::of(t);
    for p in pieces {
        for k in 1..p.len().saturating_sub(1) {
            let tri = [p[0], p[k], p[k + 1]];
            if area_centroid(&tri).0.abs() > min_area {
                out.push(tri.map(|q| [q[0], q[1], plane.z(q)]));
            }
        }
    }
}

/// The existing ground of one scope as one surface, and the deliveries
/// that show in it, top first.
pub struct Composite {
    pub tin: Tin,
    pub names: Vec<String>,
}

impl Composite {
    /// For a result: ` (bestaand maaiveld: Inmeting R1 boven AHN)` when
    /// more than one delivery shows.
    pub fn said(&self) -> String {
        said(&self.names)
    }
}

fn said(names: &[String]) -> String {
    if names.len() > 1 {
        t!(" (bestaand maaiveld: {})", " (existing ground: {})", stacked(names.iter().map(String::as_str)))
    } else {
        String::new()
    }
}

/// Where a tool that takes a whole terrain looks.
pub enum Scope<'a> {
    /// Every current delivery of the status.
    All,
    /// The deliveries with a face among these (a selection).
    Faces(&'a HashSet<Handle>),
    /// The deliveries that reach into this box (drawing units).
    Area([f64; 4]),
    /// The deliveries under these points and those they touch, on and on:
    /// all ground water from there can run over. None under them: all.
    Connected(Vec<XY>),
}

/// The ground of one status as one surface, for a tool that takes a whole
/// terrain: the current deliveries in `scope`, each clipped by the ones
/// above it. Different height references among those that show stop it.
pub fn surface(doc: &CadDocument, status: char, scope: Scope) -> Result<Option<Composite>, String> {
    let deliveries = match &scope {
        Scope::Faces(only) => Deliveries::read_where(doc, |e| only.contains(&e.common().handle))?,
        _ => Deliveries::read_where(doc, |e| terrain_status(e) == Some(status))?,
    };
    let mut chosen: Vec<Delivery> = deliveries.all.into_iter().filter(|d| d.status == status || matches!(scope, Scope::Faces(_))).collect();
    match &scope {
        Scope::Area(b) => chosen.retain(|d| {
            let e = d.tin.extent();
            e[0] <= b[2] && b[0] <= e[2] && e[1] <= b[3] && b[1] <= e[3]
        }),
        Scope::Connected(points) => {
            let mut keep: Vec<bool> = chosen.iter().map(|d| points.iter().any(|p| d.tin.height(*p).is_some())).collect();
            if keep.iter().any(|k| *k) {
                let boxes: Vec<[f64; 4]> = chosen.iter().map(|d| d.tin.extent()).collect();
                let touch = |a: [f64; 4], b: [f64; 4]| a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
                loop {
                    let grow: Vec<usize> = (0..chosen.len()).filter(|&i| !keep[i] && (0..chosen.len()).any(|j| keep[j] && touch(boxes[i], boxes[j]))).collect();
                    if grow.is_empty() {
                        break;
                    }
                    grow.into_iter().for_each(|i| keep[i] = true);
                }
                let mut k = keep.into_iter();
                chosen.retain(|_| k.next().unwrap_or(false));
            }
        }
        _ => {}
    }
    chosen.sort_by(|a, b| bottom_up(b, a));
    compose(chosen)
}

/// Deliveries, top first, as one surface with the reference of those that
/// show.
fn compose(chosen: Vec<Delivery>) -> Result<Option<Composite>, String> {
    if chosen.len() < 2 {
        return Ok(chosen.into_iter().next().map(|d| Composite { names: vec![d.name], tin: d.tin }));
    }
    let refs: Vec<&Delivery> = chosen.iter().collect();
    let (faces, shown) = layered(&refs);
    let mut references = HeightReferences::default();
    for &i in &shown {
        references.add(chosen[i].tin.reference.clone());
    }
    let reference = references.for_calculation()?;
    let Some(mut tin) = Tin::from_faces(&faces) else { return Ok(None) };
    tin.reference = reference;
    Ok(Some(Composite { tin, names: shown.iter().map(|&i| chosen[i].name.clone()).collect() }))
}

/// Of two selected deliveries of the existing ground, whether `a` is the
/// ground under `b`: the superseded one, else the lower in the order.
pub(crate) fn lies_under(a: &Delivery, b: &Delivery) -> bool {
    if a.superseded() != b.superseded() {
        return a.superseded();
    }
    bottom_up(a, b) == Ordering::Less
}

/// The existing ground side of a volume: the deliveries (those that meet
/// `opposite`, when it is given) as one surface, the one on top counting
/// where they overlap; the declarations of those that show, unchecked
/// (checked with the other side's), and what it says about them.
pub(crate) fn ground_side(mut chosen: Vec<Delivery>, opposite: &[&Tin]) -> Result<Option<(Tin, HeightReferences, String)>, String> {
    if !opposite.is_empty() && chosen.len() > 1 {
        chosen.retain(|d| opposite.iter().any(|o| surfaces_overlap(o, &d.tin)));
        if chosen.is_empty() {
            return Err(tr("Het ontwerp overlapt het terrein nergens.", "The design does not overlap the ground.").into());
        }
    }
    chosen.sort_by(|a, b| bottom_up(b, a));
    let mut references = HeightReferences::default();
    if chosen.len() < 2 {
        return Ok(chosen.pop().map(|d| {
            references.add(d.tin.reference.clone());
            (d.tin, references, String::new())
        }));
    }
    let refs: Vec<&Delivery> = chosen.iter().collect();
    let (faces, shown) = layered(&refs);
    for &i in &shown {
        references.add(chosen[i].tin.reference.clone());
    }
    let said = said(&shown.iter().map(|&i| chosen[i].name.clone()).collect::<Vec<_>>());
    Ok(Tin::from_faces(&faces).map(|t| (t, references, said)))
}

/// The largest height difference where two triangulations overlap, and
/// where; `None` when they do not overlap.
fn step(a: &Tin, b: &Tin) -> Option<(f64, XY)> {
    if !boxes_meet(a.extent(), b.extent()) {
        return None;
    }
    let mut found: Option<(f64, XY)> = None;
    super::terrein::overlay(a, b, |piece, ta, tb| {
        let (pa, pb) = (Plane::of(a.corners(ta)), Plane::of(b.corners(tb)));
        for p in piece {
            let d = (pa.z(*p) - pb.z(*p)).abs();
            if found.is_none_or(|(m, _)| d > m) {
                found = Some((d, *p));
            }
        }
    });
    found
}

// ── Placing, replacing and restoring ────────────────────────────────────────

/// The status of a layer name, swapped: `B-XX-OG-TRIANGULATIE-G` and
/// `V-XX-OG-TRIANGULATIE-G`.
fn with_status(layer: &str, status: char) -> String {
    let mut chars = layer.chars();
    chars.next();
    format!("{status}{}", chars.as_str())
}

/// The objects of a delivery: its meshes or faces and its outlines. An
/// outline of a delivery id belongs to the delivery of that id it follows
/// in handle order: a copy is its own delivery.
fn objects<'a>(doc: &'a CadDocument, deliveries: &Deliveries, d: &Delivery) -> Vec<&'a EntityType> {
    let id = d.id.as_deref();
    let owner = |h: Handle| -> bool {
        deliveries.all.iter().filter(|o| o.id.as_deref() == id && o.first <= h).max_by_key(|o| u64::from(o.first)).is_some_and(|o| o.key == d.key)
    };
    doc.model_space_entities()
        .filter(|e| {
            let layer = &e.common().layer;
            let terrain = layer.contains("-OG-TRIANGULATIE-") || layer.contains("-OG-GRENS-");
            terrain && (d.faces.contains(&e.common().handle)
                || (!matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) && match id {
                    Some(id) => crate::object_data::value(e, super::terrein::TERRAIN_ID) == Some(id) && owner(e.common().handle),
                    None => deliveries.groups.key(e) == d.key,
                }))
        })
        .collect()
}

/// Change a record: drop `remove` keys, then add `set` pairs.
fn edit(e: &mut EntityType, remove: &[&str], set: &[(&str, String)]) {
    let data = &mut e.common_mut().extended_data;
    let mut record = data.get_record(bridge::XDATA_APP).cloned().unwrap_or_else(|| super::record(&[]));
    record.values.retain(|v| !matches!(v, XDataValue::String(s) if s.split_once('=').is_some_and(|(k, _)| remove.contains(&k))));
    record.values.extend(super::record(set).values);
    data.upsert_record(record);
}

/// Write changed objects of earlier imports in one undo step. Their own
/// layers and those they move to are unlocked for the change; only a layer
/// that was locked is locked again, and a layer they move to when the one
/// they came from was.
fn update(label: &str, changed: Vec<EntityType>, from: &[String]) -> Result<usize, String> {
    let mut targets: Vec<String> = changed.iter().map(|e| e.common().layer.clone()).collect();
    for name in &targets {
        if let Some(spec) = crate::nlcs::layer_named(name) {
            bridge::ensure_nlcs_layer(&spec);
        }
    }
    targets.extend(from.iter().cloned());
    targets.sort();
    targets.dedup();
    bridge::with_import_layers(label, None, |layers| {
        layers.unlock(targets.iter().cloned())?;
        for e in &changed {
            let to = &e.common().layer;
            if from.iter().any(|f| layers.was_locked(f) && with_status(f, to.chars().next().unwrap_or('B')) == *to) {
                layers.relock(to);
            }
        }
        bridge::update_entities(label, changed)
    })
}

/// Its new order number on every object of `d`.
fn ordered(doc: &CadDocument, deliveries: &Deliveries, d: &Delivery, rank: f64, changed: &mut Vec<EntityType>, from: &mut Vec<String>) {
    for e in objects(doc, deliveries, d) {
        let mut e = e.clone();
        from.push(e.common().layer.clone());
        edit(&mut e, &[ORDER], &[(ORDER, format!("{rank}"))]);
        changed.push(e);
    }
}

/// The ranks around the default place of `key` in `stack` (bottom first,
/// without it): directly under the lowest delivery that lies above it by
/// default, else on top.
fn default_slot(stack: &[&Delivery], key: &Key) -> (Option<f64>, Option<f64>) {
    match stack.iter().position(|d| d.key().over(key).0) {
        Some(i) => (i.checked_sub(1).map(|j| stack[j].rank()), Some(stack[i].rank())),
        None => (stack.last().map(|d| d.rank()), None),
    }
}

/// The ranks directly above (or under) `d` in `stack` (bottom first).
fn beside(stack: &[&Delivery], d: &Delivery, above: bool) -> (Option<f64>, Option<f64>) {
    let i = stack.iter().position(|s| s.key == d.key).unwrap_or(0);
    if above {
        (Some(d.rank()), stack.get(i + 1).map(|s| s.rank()))
    } else {
        (i.checked_sub(1).map(|j| stack[j].rank()), Some(d.rank()))
    }
}

/// `n` ranks between `lo` and `hi`, in order.
fn spread(lo: Option<f64>, hi: Option<f64>, n: usize, origin: Origin) -> Vec<f64> {
    (1..=n)
        .map(|i| {
            let i = i as f64;
            match (lo, hi) {
                (Some(a), Some(b)) => a + (b - a) * i / (n as f64 + 1.0),
                (Some(a), None) => a + i,
                (None, Some(b)) => b - (n as f64 + 1.0 - i),
                (None, None) => origin.base() + i,
            }
        })
        .collect()
}

fn current_existing(d: &Delivery) -> Result<(), String> {
    if d.superseded() {
        return Err(t!("{} is vervangen door '{}'.", "{} has been replaced by '{}'.", d.label(), d.replaced_by.as_deref().unwrap_or_default()));
    }
    if d.status != 'B' {
        return Err(t!("{} is geen bestaand terrein (B).", "{} is not existing ground (B).", d.label()));
    }
    Ok(())
}

/// Where a new delivery goes: `VERVANGT=`, `BOVEN=`, `ONDER=` or the
/// default order.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Default,
    Above(String),
    Below(String),
    Replaces(String),
}

impl Choice {
    /// At most one of `VERVANGT=`, `BOVEN=` and `ONDER=`. `VERVANGT=GEEN`
    /// (or NEE, NONE, NO) is the default order.
    pub fn from_args(replaces: Option<&str>, above: Option<&str>, below: Option<&str>) -> Result<Choice, String> {
        let given = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let replaces = given(replaces).filter(|v| !["GEEN", "NEE", "NONE", "NO"].iter().any(|n| v.eq_ignore_ascii_case(n)));
        match (replaces, given(above), given(below)) {
            (None, None, None) => Ok(Choice::Default),
            (Some(r), None, None) => Ok(Choice::Replaces(r)),
            (None, Some(a), None) => Ok(Choice::Above(a)),
            (None, None, Some(b)) => Ok(Choice::Below(b)),
            _ => Err(tr("geef één van VERVANGT=, BOVEN= of ONDER=", "give one of VERVANGT=, BOVEN= or ONDER=").into()),
        }
    }
}

/// A new delivery's place, decided before anything is drawn: its order
/// number goes into its object data as it is drawn.
pub(crate) struct Placement {
    origin: Origin,
    date: Option<String>,
    /// Per new surface of existing ground, in the order they are drawn.
    ranks: Vec<f64>,
    replacement: Option<Replacement>,
    chosen: bool,
}

impl Placement {
    /// `new`: the new surfaces that become existing ground, in drawing
    /// coordinates. A design (status N) has no place in the order.
    pub(crate) fn plan(choice: &Choice, status: crate::nlcs::Status, origin: Origin, date: Option<String>, new: &[&Tin]) -> Result<Placement, String> {
        let mut placement = Placement { origin, date, ranks: Vec::new(), replacement: None, chosen: matches!(choice, Choice::Above(_) | Choice::Below(_)) };
        if status != crate::nlcs::Status::B || new.is_empty() {
            if *choice != Choice::Default {
                return Err(if new.is_empty() {
                    tr("VERVANGT, BOVEN en ONDER: er komt geen bestaand terrein bij", "VERVANGT, BOVEN and ONDER: no existing ground arrives").into()
                } else {
                    tr("VERVANGT, BOVEN en ONDER gelden alleen voor bestaand terrein (STATUS=B)", "VERVANGT, BOVEN and ONDER apply to existing ground only (STATUS=B)").into()
                });
            }
            return Ok(placement);
        }
        let doc = super::document(&["tin"], &[])?;
        let deliveries = Deliveries::read(&doc)?;
        let stack = deliveries.stack('B');
        let key = Key::arriving(origin, placement.date.clone());
        let (lo, hi) = match choice {
            Choice::Above(x) | Choice::Below(x) => {
                let d = deliveries.find(&doc, x)?;
                current_existing(d)?;
                beside(&stack, d, matches!(choice, Choice::Above(_)))
            }
            Choice::Replaces(what) => {
                placement.replacement = Some(Replacement::plan(&doc, &deliveries, what, new)?);
                default_slot(&stack, &key)
            }
            Choice::Default => default_slot(&stack, &key),
        };
        placement.ranks = spread(lo, hi, new.len(), origin);
        Ok(placement)
    }

    /// The object data that puts new surface `i` (of existing ground) in
    /// its place, and what it records about its origin.
    pub(crate) fn stamp(&self, i: usize) -> Vec<(&'static str, String)> {
        let mut out = vec![(ORIGIN, self.origin.text().to_owned())];
        if let Some(d) = &self.date {
            out.push((DATE, d.clone()));
        }
        if let Some(r) = self.ranks.get(i) {
            out.push((ORDER, format!("{r}")));
        }
        out
    }

    /// After the new meshes are written, in the import's undo step: the
    /// replacement, if one was asked.
    pub(crate) fn apply(&self, label: &str, new: &[Handle]) -> Result<Option<String>, String> {
        self.replacement.as_ref().map(|r| r.apply(label, new)).transpose()
    }

    /// The end of an import's message: what it replaced, and for every
    /// current delivery the new one overlaps, which lies on top, why, and
    /// how to change it.
    pub(crate) fn report(&self, replaced: Option<String>, new: &[Handle]) -> String {
        replaced.into_iter().chain(order_note(new, self.chosen)).map(|n| format!(" {n}")).collect()
    }
}

/// For each new delivery of existing ground, the current ones it overlaps
/// and which lies on top.
fn order_note(new: &[Handle], chosen: bool) -> Option<String> {
    let doc = super::document_without_selection(&["tin"], new).ok()?;
    let deliveries = Deliveries::read(&doc).ok()?;
    let mine: Vec<&Delivery> = deliveries.current('B').filter(|d| d.faces.iter().any(|h| new.contains(h))).collect();
    let mut lines = Vec::new();
    let mut found = Vec::new();
    for n in &mine {
        for o in deliveries.stack('B').into_iter().rev().filter(|o| !mine.iter().any(|m| m.key == o.key)) {
            if !surfaces_overlap(&n.tin, &o.tin) {
                continue;
            }
            let above = n.over(o);
            let reason = if chosen {
                Reason::Chosen
            } else {
                match n.key().over(&o.key()) {
                    (by_default, why) if by_default == above => why,
                    _ => Reason::Order,
                }
            };
            found.push(serde_json::json!({
                "terrein": n.name, "handle": handle_text(n.first), "overlapt": o.name, "overlapt_handle": handle_text(o.first),
                "boven": above, "reden": reason.key(),
            }));
            lines.push(t!(
                "{} overlapt {} en ligt {} ({}). Anders: CIV_TERRAIN_ORDER TERREIN={} {}={}; is het een revisie, dan VERVANGT={}.",
                "{} overlaps {} and lies {} ({}). Otherwise: CIV_TERRAIN_ORDER TERREIN={} {}={}; if it is a revision, VERVANGT={}.",
                n.label(),
                o.label(),
                if above { tr("erboven", "above it") } else { tr("eronder", "under it") },
                reason.text(above),
                handle_text(n.first),
                if above { "ONDER" } else { "BOVEN" },
                handle_text(o.first),
                handle_text(o.first)
            ));
        }
    }
    if found.is_empty() {
        return None;
    }
    super::api::note("volgorde", found);
    Some(lines.join(" "))
}

/// What a designer asked to be replaced, checked before anything is drawn.
pub(crate) struct Replacement {
    /// The group key and name of each delivery it replaces.
    old: Vec<(String, String)>,
}

impl Replacement {
    /// `<name or handle>[;…]`: current deliveries of status B, each lying
    /// under at least part of `new`.
    fn plan(doc: &CadDocument, deliveries: &Deliveries, what: &str, new: &[&Tin]) -> Result<Replacement, String> {
        let mut old = Vec::new();
        for part in what.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let d = deliveries.find(doc, part)?;
            current_existing(d)?;
            if !new.iter().any(|t| surfaces_overlap(t, &d.tin)) {
                return Err(t!(
                    "{} ligt nergens onder het nieuwe terrein: vervangen zou daar alleen maaiveld weghalen. Laat VERVANGT= weg; het nieuwe terrein ligt er dan naast.",
                    "{} lies nowhere under the new terrain: replacing it would only take ground away there. Leave out VERVANGT=; the new terrain then lies beside it.",
                    d.label()
                ));
            }
            old.push((d.key.clone(), d.name.clone()));
        }
        if old.is_empty() {
            return Err(tr("VERVANGT: geef het terrein dat wordt vervangen (naam of handle)", "VERVANGT: give the terrain being replaced (name or handle)").into());
        }
        Ok(Replacement { old })
    }

    /// Mark the delivery of `new` (any of its handles) as the revision,
    /// inside the caller's undo step, and say what that leaves.
    fn apply(&self, label: &str, new: &[Handle]) -> Result<String, String> {
        let doc = super::document_without_selection(&["tin", "as"], new)?;
        let deliveries = Deliveries::read(&doc)?;
        let olds: Vec<&Delivery> = self
            .old
            .iter()
            .map(|(key, name)| deliveries.all.iter().find(|d| &d.key == key).ok_or_else(|| t!("het terrein '{}' is niet meer in de tekening", "the terrain '{}' is no longer in the drawing", name)))
            .collect::<Result<_, _>>()?;
        // The successor: the first new delivery that lies over what it replaces.
        let mine: Vec<&Delivery> = deliveries.all.iter().filter(|d| d.faces.iter().any(|h| new.contains(h))).collect();
        let successor = *mine
            .iter()
            .find(|m| olds.iter().any(|o| surfaces_overlap(&m.tin, &o.tin)))
            .or(mine.first())
            .ok_or(tr("het nieuwe terrein is niet gevonden", "the new terrain was not found"))?;
        if olds.iter().any(|d| d.key == successor.key) {
            return Err(tr("een terrein kan zichzelf niet vervangen", "a terrain cannot replace itself").into());
        }
        let successor_id = successor.id.clone().unwrap_or_else(|| handle_text(successor.first));
        let mut changed = Vec::new();
        let mut from = Vec::new();
        for d in &olds {
            for e in objects(&doc, &deliveries, d) {
                let mut e = e.clone();
                from.push(e.common().layer.clone());
                e.common_mut().layer = with_status(&e.common().layer, 'V');
                edit(&mut e, &[REPLACED_BY, REPLACED_BY_ID], &[(REPLACED_BY, successor.name.clone()), (REPLACED_BY_ID, successor_id.clone())]);
                changed.push(e);
            }
        }
        let names: Vec<String> = olds.iter().map(|d| d.name.clone()).collect();
        let ids: Vec<String> = olds.iter().map(|d| d.id.clone().unwrap_or_else(|| handle_text(d.first))).collect();
        for e in objects(&doc, &deliveries, successor) {
            let mut e = e.clone();
            from.push(e.common().layer.clone());
            edit(&mut e, &[REPLACES, REPLACES_ID], &[(REPLACES, names.join("; ")), (REPLACES_ID, ids.join("; "))]);
            changed.push(e);
        }
        update(label, changed, &from)?;
        let old_labels = olds.iter().map(|d| d.label()).collect::<Vec<_>>().join(", ");
        super::api::note("vervangen", olds.iter().map(|d| d.label()).collect::<Vec<_>>());
        if mine.len() > 1 {
            super::api::note("opvolger", successor.label());
        }
        let mut text = t!(
            "{} vervangt {}; de oude meting staat op de V-lagen en telt niet meer mee.",
            "{} replaces {}; the old survey is on the V layers and no longer counts.",
            successor.label(),
            old_labels
        );
        // The ground the old surveys gave that nothing current gives now.
        let covers: Vec<&Tin> = deliveries.current('B').filter(|d| !olds.iter().any(|o| o.key == d.key)).map(|d| &d.tin).collect();
        let mut bare = Vec::new();
        for d in &olds {
            let near: Vec<&Tin> = covers.iter().copied().filter(|t| boxes_meet(t.extent(), d.tin.extent())).collect();
            for t in 0..d.tin.triangles.len() {
                uncovered(d.tin.corners(t), &near, &mut bare);
            }
        }
        let f = unit_factor();
        let left: f64 = bare.iter().map(|t| area_centroid(&t.map(|p| [p[0], p[1]])).0.abs()).sum::<f64>() / (f * f);
        super::api::note("zonder_maaiveld_m2", left);
        if left > 0.5 {
            text.push_str(&t!(
                " Van {} ligt {:.0} m² nu zonder maaiveld. Om dat te houden: lees het nieuwe terrein in met BOVEN= in plaats van VERVANGT=, of zet de oude terug (CIV_TERRAIN_ORDER HERSTEL={}).",
                " {:.0} m² of {} now has no ground. To keep it: read the new terrain with BOVEN= instead of VERVANGT=, or restore the old one (CIV_TERRAIN_ORDER HERSTEL={}).",
                old_labels,
                left,
                olds.iter().map(|d| handle_text(d.first)).collect::<Vec<_>>().join(";")
            ));
        }
        // What was drawn on the old ground: the profiles in the graph whose
        // axis comes within 100 m of it, and the commands for the rest.
        let reach = 100.0 * f;
        let products: Vec<String> = super::graaf::read()
            .into_iter()
            .filter(|p| {
                let axis = super::api::parse_handle(&p.as_handle).ok().and_then(|h| doc.get_entity(h)).and_then(super::as_profiel::Alignment::from_entity);
                axis.is_some_and(|al| {
                    let b = al.bbox();
                    olds.iter().any(|d| boxes_meet([b[0] - reach, b[1] - reach, b[2] + reach, b[3] + reach], d.tin.extent()))
                })
            })
            .map(|p| format!("{} {}", p.soort, p.as_handle))
            .collect();
        if !products.is_empty() {
            super::api::note("opnieuw", products.clone());
            text.push_str(&t!(
                " Op de oude meting getekend, nu verouderd: {} (CIV_PROFILES_UPDATE).",
                " Drawn on the old survey, now out of date: {} (CIV_PROFILES_UPDATE).",
                products.join(", ")
            ));
        }
        text.push_str(tr(
            " Ook op de oude meting getekend? Maak het opnieuw: hoogtelijnen (CIV_CONTOURS), labels (CIV_LABELS_UPDATE), riolering (CIV_SEWER_UPDATE), corridors (CIV_CORRIDOR).",
            " Anything else drawn on the old survey? Make it again: contours (CIV_CONTOURS), labels (CIV_LABELS_UPDATE), sewers (CIV_SEWER_UPDATE), corridors (CIV_CORRIDOR).",
        ));
        Ok(text)
    }
}

/// `CIV_TERRAIN_ORDER TERREIN=<new> VERVANGT=<old>[;…]`: mark a terrain as
/// the revision of others, in one undo step.
pub fn revise(terrain: &str, replaces: &str) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let new = deliveries.find(&doc, terrain)?;
    current_existing(new)?;
    let plan = Replacement::plan(&doc, &deliveries, replaces, &[&new.tin])?;
    let first = new.first;
    let label = tr("Terreinrevisie", "Terrain revision");
    bridge::with_import_undo(label, || plan.apply(label, &[first]))
}

/// `CIV_TERRAIN_ORDER TERREIN=<a> BOVEN=<b>` (or `ONDER=`): put a terrain
/// directly above (or under) another, in one undo step.
pub fn reorder(terrain: &str, other: &str, above: bool) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let d = deliveries.find(&doc, terrain)?;
    let o = deliveries.find(&doc, other)?;
    current_existing(d)?;
    current_existing(o)?;
    if d.key == o.key {
        return Err(tr("een terrein ligt niet boven of onder zichzelf", "a terrain does not lie above or under itself").into());
    }
    let stack: Vec<&Delivery> = deliveries.stack('B').into_iter().filter(|s| s.key != d.key).collect();
    let (lo, hi) = beside(&stack, o, above);
    let rank = spread(lo, hi, 1, d.origin)[0];
    let (mut changed, mut from) = (Vec::new(), Vec::new());
    ordered(&doc, &deliveries, d, rank, &mut changed, &mut from);
    let label = tr("Terreinvolgorde", "Terrain order");
    bridge::with_import_undo(label, || update(label, changed, &from))?;
    let mut names: Vec<&str> = stack.iter().rev().map(|s| s.name.as_str()).collect();
    let at = names.iter().position(|n| *n == o.name).map(|i| if above { i } else { i + 1 }).unwrap_or(0);
    names.insert(at, &d.name);
    super::api::note("volgorde", names.clone());
    Ok(t!(
        "{} ligt nu {} {}. Bestaand maaiveld van boven naar onder: {}.",
        "{} now lies {} {}. Existing ground from top to bottom: {}.",
        d.label(),
        if above { tr("boven", "above") } else { tr("onder", "under") },
        o.label(),
        names.join(", ")
    ))
}

/// `CIV_TERRAIN_ORDER HERSTEL=<old>`: a superseded terrain is current again
/// at its default place, and its successor no longer records it. One undo
/// step.
pub fn restore(terrain: &str) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let old = deliveries.find(&doc, terrain)?;
    if !old.superseded() {
        return Err(t!("{} is niet vervangen.", "{} has not been replaced.", old.label()));
    }
    let stack = deliveries.stack('B');
    let (lo, hi) = default_slot(&stack, &old.key());
    let rank = spread(lo, hi, 1, old.origin)[0];
    let old_id = old.id.clone().unwrap_or_else(|| handle_text(old.first));
    let mut changed = Vec::new();
    let mut from = Vec::new();
    for e in objects(&doc, &deliveries, old) {
        let mut e = e.clone();
        from.push(e.common().layer.clone());
        e.common_mut().layer = with_status(&e.common().layer, 'B');
        edit(&mut e, &[REPLACED_BY, REPLACED_BY_ID, ORDER], &[(ORDER, format!("{rank}"))]);
        changed.push(e);
    }
    // The successor keeps any other predecessor it replaces.
    let successor = deliveries.all.iter().find(|d| {
        let ids = d.faces.first().and_then(|h| doc.get_entity(*h)).and_then(|e| crate::object_data::value(e, REPLACES_ID)).unwrap_or_default();
        ids.split(';').any(|i| i.trim() == old_id)
    });
    if let Some(s) = successor {
        let head = doc.get_entity(s.first);
        let list = |k: &str| head.and_then(|e| crate::object_data::value(e, k)).unwrap_or_default().split(';').map(|v| v.trim().to_owned()).collect::<Vec<_>>();
        let (names, ids) = (list(REPLACES), list(REPLACES_ID));
        let keep: Vec<usize> = (0..ids.len()).filter(|&i| ids[i] != old_id).collect();
        let pick = |v: &[String]| keep.iter().filter_map(|&i| v.get(i).cloned()).collect::<Vec<_>>().join("; ");
        let set = if keep.is_empty() { Vec::new() } else { vec![(REPLACES, pick(&names)), (REPLACES_ID, pick(&ids))] };
        for e in objects(&doc, &deliveries, s) {
            let mut e = e.clone();
            from.push(e.common().layer.clone());
            edit(&mut e, &[REPLACES, REPLACES_ID], &set);
            changed.push(e);
        }
    }
    let label = tr("Terrein weer actueel", "Terrain current again");
    bridge::with_import_undo(label, || update(label, changed, &from))?;
    // What lies above and under it now, where they overlap.
    let near: Vec<&&Delivery> = stack.iter().rev().filter(|d| surfaces_overlap(&d.tin, &old.tin)).collect();
    let above: Vec<String> = near.iter().filter(|d| d.rank() > rank).map(|d| d.name.clone()).collect();
    let below: Vec<String> = near.iter().filter(|d| d.rank() < rank).map(|d| d.name.clone()).collect();
    super::api::note("boven", above.clone());
    super::api::note("onder", below.clone());
    let none = || tr("niets", "nothing").to_owned();
    Ok(t!(
        "{} is weer actueel, op zijn plaats in de volgorde: eronder {}, erboven {}.",
        "{} is current again, at its place in the order: under it {}, above it {}.",
        old.label(),
        if below.is_empty() { none() } else { below.join(", ") },
        if above.is_empty() { none() } else { above.join(", ") }
    ))
}

/// `CIV_TERRAIN_ORDER` without arguments: the existing ground from top to
/// bottom, the superseded surveys, and every overlap with its largest step.
pub fn listing() -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let (list, overlaps) = info(&doc);
    let current: Vec<String> = list.iter().filter(|d| d["status"] == "actueel").map(|d| d["label"].as_str().unwrap_or_default().to_owned()).collect();
    let superseded: Vec<String> = list
        .iter()
        .filter(|d| d["status"] == "vervangen")
        .map(|d| t!("{} door '{}'", "{} by '{}'", d["label"].as_str().unwrap_or_default(), d["vervangen_door"].as_str().unwrap_or_default()))
        .collect();
    let mut text = if current.is_empty() {
        tr("Geen bestaand terrein (B) in de tekening.", "No existing ground (B) in the drawing.").to_owned()
    } else {
        t!("Bestaand maaiveld van boven naar onder: {}.", "Existing ground from top to bottom: {}.", current.join(", "))
    };
    if !superseded.is_empty() {
        text.push_str(&t!(" Vervangen: {}.", " Superseded: {}.", superseded.join(", ")));
    }
    text.push_str(&overlap_text(&overlaps));
    super::api::note("volgorde", list.iter().filter(|d| d["status"] == "actueel").cloned().collect::<Vec<_>>());
    super::api::note("vervangen", list.iter().filter(|d| d["status"] == "vervangen").cloned().collect::<Vec<_>>());
    super::api::note("overlappingen", overlaps);
    Ok(text)
}

/// The overlaps of [`info`] in a sentence each.
pub(crate) fn overlap_text(overlaps: &[serde_json::Value]) -> String {
    overlaps
        .iter()
        .map(|o| {
            let d = format!("{:.2}", o["grootste_verschil_m"].as_f64().unwrap_or_default());
            t!(
                " Overlap: {} boven {}, grootste hoogteverschil {} m bij {}.",
                " Overlap: {} over {}, largest height difference {} m at {}.",
                o["boven"].as_str().unwrap_or_default(),
                o["onder"].as_str().unwrap_or_default(),
                if crate::lang::current() == crate::lang::Lang::Nl { d.replace('.', ",") } else { d },
                o["bij"].as_str().unwrap_or_default()
            )
        })
        .collect()
}

/// For an import dialog: the current deliveries of status B that the
/// new surfaces overlap, with whether name and extent match (a likely
/// revision) and whether the new one would lie above it by default.
/// Surfaces in drawing coordinates.
pub(crate) fn candidates(doc: &CadDocument, new: &[(String, Tin)], key: &Key) -> Vec<(Handle, String, bool, bool)> {
    let Ok(deliveries) = Deliveries::read(doc) else { return Vec::new() };
    let stack = deliveries.stack('B');
    let rank = spread(default_slot(&stack, key).0, default_slot(&stack, key).1, 1, key.origin)[0];
    let mut out = Vec::new();
    for d in stack.iter().rev() {
        let hits: Vec<&(String, Tin)> = new.iter().filter(|(_, t)| surfaces_overlap(t, &d.tin)).collect();
        if hits.is_empty() {
            continue;
        }
        let alike = hits.iter().any(|(name, t)| same_name(name, &d.name) && same_extent(t.extent(), d.tin.extent()));
        out.push((d.first, d.label(), alike, rank > d.rank()));
    }
    out
}

/// Names that differ only in a revision mark: `Inmeting R0` and
/// `Inmeting R1`, `survey` and `survey v2`.
fn same_name(a: &str, b: &str) -> bool {
    fn stem(s: &str) -> String {
        let mut s = s.trim().to_lowercase();
        loop {
            let t = s.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, ' ' | '_' | '-' | '.' | '(' | ')'));
            let t = t.strip_suffix("rev").or_else(|| t.strip_suffix('r')).or_else(|| t.strip_suffix('v')).unwrap_or(t);
            if t.len() == s.len() {
                return s;
            }
            s = t.trim_end().to_owned();
        }
    }
    let (x, y) = (stem(a), stem(b));
    !x.is_empty() && x == y
}

/// Plan extents that cover each other for the most part.
fn same_extent(a: [f64; 4], b: [f64; 4]) -> bool {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let area = |e: [f64; 4]| (e[2] - e[0]) * (e[3] - e[1]);
    let common = w * h;
    common > 0.0 && common >= 0.8 * area(a).max(area(b))
}

/// For `CIV_INFO` and `CIV_TERRAIN_ORDER`: the current deliveries of the
/// existing ground from top to bottom, then the superseded ones; and for
/// every two current ones that overlap, the higher, the lower and the
/// largest height difference where they overlap.
pub(crate) fn info(doc: &CadDocument) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let Ok(deliveries) = Deliveries::read(doc) else { return (Vec::new(), Vec::new()) };
    let f = unit_factor();
    let stack: Vec<&Delivery> = deliveries.stack('B').into_iter().rev().collect();
    let describe = |d: &Delivery, status: &str| {
        let mut v = serde_json::json!({
            "naam": d.name, "bron": d.source, "handle": handle_text(d.first), "label": d.label(),
            "status": status, "herkomst": d.origin.name(), "driehoeken": d.tin.triangles.len(),
        });
        if let Some(date) = &d.date {
            v["datum"] = date.clone().into();
        }
        if d.plain {
            v["zonder_leveringsgegevens"] = true.into();
        }
        if let Some(n) = &d.replaced_by {
            v["vervangen_door"] = n.clone().into();
        }
        if let Some(n) = &d.replaces {
            v["vervangt"] = n.clone().into();
        }
        v
    };
    let mut list: Vec<serde_json::Value> = stack.iter().map(|d| describe(d, "actueel")).collect();
    list.extend(deliveries.all.iter().filter(|d| d.superseded()).map(|d| describe(d, "vervangen")));
    let mut overlaps = Vec::new();
    for (i, a) in stack.iter().enumerate() {
        for b in &stack[i + 1..] {
            if !surfaces_overlap(&a.tin, &b.tin) {
                continue;
            }
            let (d, at) = step(&a.tin, &b.tin).unwrap_or((0.0, [0.0, 0.0]));
            let d = d / f;
            overlaps.push(serde_json::json!({
                "boven": a.label(), "onder": b.label(),
                "grootste_verschil_m": if d < SAME_HEIGHT_M { 0.0 } else { (d * 1000.0).round() / 1000.0 },
                "bij": place(at),
            }));
        }
    }
    (list, overlaps)
}
