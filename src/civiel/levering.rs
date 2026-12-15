//! Terrain deliveries and the one existing ground every tool reads.
//!
//! A delivery is a terrain as it came in: the meshes and outlines of one
//! LandXML surface, one `CIV_TIN`, one AHN download, one CityGML relief.
//! The existing ground is an ordered composite of the current deliveries of
//! status B: at any place the highest delivery that covers it gives the
//! height, the ones under it fill where it does not lie. An overlap is never
//! a reason to refuse; only height references that differ across the ground
//! a tool actually reads are.
//!
//! - A tool that samples asks [`Ground`] per place; a tool that takes a
//!   whole terrain asks [`surface`] for its scope and gets the composite as
//!   one surface ([`Composite`]): each lower delivery clipped by the plan
//!   cover of the ones above it, exactly, triangle by triangle. Every
//!   triangle knows the delivery it comes from, so the tool checks the
//!   height references of what shows where it works: at its points, on
//!   the triangles it ran over, under its design, or all of it.
//! - The order is a number on each delivery (`oi.terrain.v1.order`, higher
//!   lies on top), written when it arrives and changed with
//!   `CIV_TERRAIN_ORDER`; after every change the current deliveries have
//!   distinct numbers in the order shown. The default place: a measured
//!   delivery (from the designer's file or drawing) lies above a model
//!   (fetched from a source of the catalogue, or a city model); between two
//!   of the same kind the later survey date, else the later file date,
//!   else the later arrival. A delivery without a number (from before this
//!   rule, or from other CAD) takes its place by its origin and arrival
//!   (handle order).
//! - A revision replaces its predecessor ([`Replacement`]): the old delivery
//!   moves to the status V layers of its objects (NLCS "vervallen"), keeps
//!   its data and records its successor by the successor's identity
//!   (`oi.id`, [`crate::identity`]), and no tool reads it as ground. What a
//!   delivery replaces is read from the deliveries that point at it.
//!
//! Everything is plain DWG data: layers and the object data (XDATA) of the
//! delivery's meshes and outlines.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};
use uuid::Uuid;

use super::api::handle_text;
use super::heights::{HeightReference, HeightReferences};
use super::terrein::{area_centroid, clip_half, clip_to_triangle, minus_triangle, surfaces_overlap, terrain_status, Plane, TerrainGroups, Tin, P3};
use crate::bridge;
use crate::gis::crs::XY;
use crate::identity::{self, Identities, Identity, State};
use crate::lang::tr;

macro_rules! t {
    ($nl:literal, $en:literal $(, $a:expr)* $(,)?) => {
        match crate::lang::current() {
            crate::lang::Lang::Nl => format!($nl $(, $a)*),
            crate::lang::Lang::En => format!($en $(, $a)*),
        }
    };
}

/// On a superseded delivery: its successor's name, and its successor's
/// identity (`oi.id`: on every tile, so it outlives erasing one; a copy has
/// its own).
const REPLACED_BY: &str = "vervangen_door";
const REPLACED_BY_ID: &str = "oi.terrain.v1.replaced_by";
/// A delivery's place in the existing ground: higher lies on top.
pub(crate) const ORDER: &str = "oi.terrain.v1.order";
/// Where a delivery's heights come from: `model` or `survey`.
pub(crate) const ORIGIN: &str = "oi.terrain.v1.origin";
/// The survey date a delivery states (ISO 8601, `2025-06-01`).
pub(crate) const DATE: &str = "oi.terrain.v1.date";
/// The date the file it came in was written, when that is all it states:
/// the survey was before it.
pub(crate) const DELIVERED: &str = "oi.terrain.v1.delivered";

/// Whether the object data of a terrain face hold only what placing it
/// wrote (its order, its successor), or nothing: 3D faces from other CAD.
pub(crate) fn placed_only(e: &EntityType) -> bool {
    e.common().extended_data.get_record(bridge::XDATA_APP).is_none_or(|r| {
        r.values.iter().all(|v| match v {
            XDataValue::String(s) => s.split_once('=').is_some_and(|(k, _)| [ORDER, REPLACED_BY, REPLACED_BY_ID].contains(&k)),
            _ => true,
        })
    })
}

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
    /// As recorded; a terrain drawn before the origin was recorded is a
    /// model when its source names what was fetched from the catalogue or
    /// read from a city model.
    fn read(value: Option<&str>, source: &str) -> Origin {
        match value {
            Some("model") => Origin::Model,
            Some(_) => Origin::Survey,
            None if super::Hoogtebron::fetched(source) => Origin::Model,
            None => Origin::Survey,
        }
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
    /// One states a survey date, the other only the date of its file.
    Dated,
    Delivered,
    Later,
    Chosen,
    Order,
}

impl Reason {
    fn key(self) -> &'static str {
        match self {
            Reason::Kind => "soort",
            Reason::Date => "datum",
            Reason::Dated => "meetdatum",
            Reason::Delivered => "leverdatum",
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
            (Reason::Dated, true) => tr("een meetdatum, de andere alleen de datum van zijn bestand", "a survey date, the other only the date of its file"),
            (Reason::Dated, false) => tr("alleen de datum van het bestand, de andere een meetdatum", "only the date of its file, the other a survey date"),
            (Reason::Delivered, true) => tr("later geschreven bestand, geen meetdatum in beide", "file written later, no survey date in both"),
            (Reason::Delivered, false) => tr("eerder geschreven bestand", "file written earlier"),
            (Reason::Later, true) => tr("later ingelezen, geen datum die beslist", "arrived later, no date decides"),
            (Reason::Later, false) => tr("eerder ingelezen", "arrived earlier"),
            (Reason::Chosen, _) => tr("zo gekozen", "as chosen"),
            (Reason::Order, _) => tr("volgens de volgorde in de tekening", "by the order in the drawing"),
        }
    }
}

/// The dates a delivery states: when it was measured, and when the file
/// it came in was written (`YYYY-MM-DD`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dates {
    pub survey: Option<String>,
    pub delivered: Option<String>,
}

/// What decides a delivery's default place.
#[derive(Clone, Debug)]
pub struct Key {
    origin: Origin,
    dates: Dates,
    /// Arrival: the first handle; a delivery still to be drawn is the last.
    first: u64,
}

impl Key {
    /// Whether `self` lies above `other` by default, and why. A survey date
    /// decides between two that state one, and lies above a delivery that
    /// states only the date its file was written: a file can be written long
    /// after its survey (an export, a copy). Between two that state only
    /// the date of their file, the later file lies on top; otherwise the
    /// later arrival.
    fn over(&self, other: &Key) -> (bool, Reason) {
        if self.origin != other.origin {
            return (self.origin > other.origin, Reason::Kind);
        }
        let (a, b) = (&self.dates, &other.dates);
        match (&a.survey, &b.survey) {
            (Some(x), Some(y)) if x != y => return (x > y, Reason::Date),
            (Some(_), None) if b.delivered.is_some() => return (true, Reason::Dated),
            (None, Some(_)) if a.delivered.is_some() => return (false, Reason::Dated),
            (None, None) => {
                if let (Some(x), Some(y)) = (&a.delivered, &b.delivered) {
                    if x != y {
                        return (x > y, Reason::Delivered);
                    }
                }
            }
            _ => {}
        }
        (self.first > other.first, Reason::Later)
    }
}

/// A date a file states, as `YYYY-MM-DD`; `None` for anything else.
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
    /// On a superseded delivery: its successor's name as recorded.
    pub(crate) replaced_by: Option<String>,
    /// And its successor's identity.
    replaced_by_id: Option<String>,
    /// Its own identity (`oi.id` on its faces, as the first instance of it),
    /// when a link may name it; see [`Deliveries::identify`].
    instance: Option<Uuid>,
    origin: Origin,
    dates: Dates,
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
        let source = value("bron").unwrap_or_default();
        Ok(Some(Delivery {
            key,
            status,
            plain: name.is_none() && value(super::terrein::TERRAIN_ID).is_none() && value("bron").is_none(),
            name: name.unwrap_or_else(|| tr("Terrein", "Terrain").into()),
            origin: Origin::read(value(ORIGIN).as_deref(), &source),
            source,
            id: value(super::terrein::TERRAIN_ID),
            first: head.common().handle,
            faces,
            replaced_by: value(REPLACED_BY),
            replaced_by_id: value(REPLACED_BY_ID),
            instance: None,
            dates: Dates { survey: value(DATE).as_deref().and_then(survey_date), delivered: value(DELIVERED).as_deref().and_then(survey_date) },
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
        self.status == 'V' && (self.replaced_by.is_some() || self.replaced_by_id.is_some())
    }

    /// Its place in the order: the number it carries, else by origin and arrival.
    fn rank(&self) -> f64 {
        self.order.unwrap_or_else(|| self.origin.base() + u64::from(self.first) as f64)
    }

    fn key(&self) -> Key {
        Key { origin: self.origin, dates: self.dates.clone(), first: u64::from(self.first) }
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

/// The identity a delivery's faces store as their own: the first instance
/// of an `oi.id`. A copy that no link names has none of its own.
fn instance(ids: &Identities, d: &Delivery) -> Option<Uuid> {
    d.faces.iter().map(|h| ids.get(*h)).find(|i| i.state == State::Stored).map(|i| i.object)
}

/// The identity a link names `s` by, and the records that give it to the
/// objects of `s` when it stores none of its own yet: a copy (it carries its
/// original's `oi.id`) and a terrain from before `oi.id` get the identity
/// an export would issue them, plain 3D faces a new one.
fn own_identity(doc: &CadDocument, deliveries: &Deliveries, ids: &Identities, s: &Delivery) -> (Uuid, HashMap<Handle, ExtendedDataRecord>) {
    if let Some(id) = instance(ids, s) {
        return (id, HashMap::new());
    }
    let first = ids.get(s.first);
    // A copy from before `oi.id` reads as its original: the later one is the copy.
    let original = deliveries.all.iter().filter(|o| o.faces.iter().any(|h| ids.get(*h).object == first.object)).map(|o| u64::from(o.first)).min();
    let (object, state) = match first.state {
        State::Copy(from) => (first.object, State::Copy(from)),
        State::Legacy if original == Some(u64::from(s.first)) => (first.object, State::Legacy),
        State::Legacy => (identity::derive(first.object, &handle_text(s.first)), State::Copy(first.object)),
        _ => (Uuid::new_v4(), State::Stored),
    };
    let mut objects: Vec<Handle> = objects(doc, deliveries, s).iter().map(|e| e.common().handle).collect();
    objects.sort_by_key(|h| u64::from(*h));
    let records = objects
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let part = if state == State::Stored { i as u32 } else { ids.get(*h).part };
            (*h, Identity { object, part, state }.record())
        })
        .collect();
    (object, records)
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

    /// The deliveries of the faces on terrain layers that `keep` accepts.
    pub(crate) fn read_where(doc: &CadDocument, keep: impl Fn(&EntityType) -> bool) -> Result<Deliveries, String> {
        let groups = TerrainGroups::new(doc);
        let all = groups.deliveries(doc.model_space_entities().filter(|e| terrain_status(e).is_some() && keep(e)))?;
        Ok(Deliveries { all, groups }.identify(doc))
    }

    /// The deliveries of the faces among `only`, on any layer: a selection.
    fn read_faces(doc: &CadDocument, only: &HashSet<Handle>) -> Result<Deliveries, String> {
        let groups = TerrainGroups::new(doc);
        let all = groups.deliveries(doc.model_space_entities().filter(|e| only.contains(&e.common().handle)))?;
        Ok(Deliveries { all, groups }.identify(doc))
    }

    /// When a delivery records a successor: the identity of each, so the
    /// link finds its successor through any tile that is left.
    fn identify(mut self, doc: &CadDocument) -> Deliveries {
        if self.all.iter().any(|d| d.replaced_by_id.is_some()) {
            let ids = crate::identity::Identities::read(doc, Uuid::nil());
            for d in &mut self.all {
                d.instance = instance(&ids, d);
            }
        }
        self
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

    /// The delivery that replaced a superseded one, while it is there.
    fn successor(&self, d: &Delivery) -> Option<&Delivery> {
        let id = Uuid::parse_str(d.replaced_by_id.as_deref()?.trim()).ok()?;
        self.all.iter().find(|s| s.instance == Some(id))
    }

    /// The deliveries `d` replaced.
    fn predecessors(&self, d: &Delivery) -> Vec<&Delivery> {
        self.all.iter().filter(|o| o.superseded() && self.successor(o).is_some_and(|s| s.first == d.first)).collect()
    }

    fn by_first(&self, first: Handle) -> Option<&Delivery> {
        self.all.iter().find(|d| d.first == first)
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
///
/// Only the existing ground (B) is a stack. Two designs (N) that cover one
/// place at other heights leave the height there open: the tool must
/// refuse and name both ([`Ground::check`], [`Ground::conflict`]).
pub struct Ground {
    /// Per status, its deliveries top first.
    sets: Vec<(char, Vec<Delivery>)>,
    used: BTreeSet<(usize, usize)>,
    references: HeightReferences,
    /// The first place where two deliveries of a status without an order
    /// give other heights: their labels and where.
    conflict: Option<(char, String, String, XY)>,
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
        Ok(Ground { sets, used: BTreeSet::new(), references: HeightReferences::default(), conflict: None })
    }

    pub fn is_empty(&self) -> bool {
        self.sets.iter().all(|(_, d)| d.is_empty())
    }

    /// The height (drawing units) at a drawing point and the status that
    /// gave it: the highest delivery there, exactly.
    pub fn sample(&mut self, p: XY) -> Option<(char, f64)> {
        for (s, (status, deliveries)) in self.sets.iter().enumerate() {
            let mut covering = deliveries.iter().enumerate().filter_map(|(i, d)| d.tin.height(p).map(|z| (i, z)));
            let Some((i, z)) = covering.next() else { continue };
            if self.used.insert((s, i)) {
                self.references.add(deliveries[i].tin.reference.clone());
            }
            if *status != 'B' && self.conflict.is_none() {
                let same = SAME_HEIGHT_M * unit_factor();
                if let Some((j, _)) = covering.find(|(_, w)| (w - z).abs() > same) {
                    self.conflict = Some((*status, deliveries[i].label(), deliveries[j].label(), p));
                }
            }
            return Some((*status, z));
        }
        None
    }

    /// Forget what was sampled: the next calculation starts afresh.
    pub fn reset(&mut self) {
        self.used.clear();
        self.references = HeightReferences::default();
        self.conflict = None;
    }

    /// Two deliveries without an order between them (designs) that gave
    /// other heights at a place sampled.
    pub fn conflict(&self) -> Result<(), String> {
        match &self.conflict {
            None => Ok(()),
            Some((status, a, b, at)) => Err(t!(
                "{} en {} (status {}) liggen over elkaar met andere hoogtes, bij {}: welke geldt is niet bepaald. Verwijder of verschuif er één.",
                "{} and {} (status {}) lie over each other at other heights, at {}: which one counts is not decided. Remove or move one of them.",
                a,
                b,
                status,
                place(*at)
            )),
        }
    }

    /// The declarations of the deliveries sampled so far.
    pub(crate) fn references(&self) -> &HeightReferences {
        &self.references
    }

    /// What was sampled may be used: one height reference, and one height
    /// at every place.
    pub fn check(&self) -> Result<HeightReference, String> {
        self.conflict()?;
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

    /// The deliveries sampled so far as a designer knows them, top first.
    pub(crate) fn used_labels(&self) -> Vec<String> {
        self.used().map(Delivery::label).collect()
    }

    /// Their names, top first, as a list.
    pub fn name_list(&self) -> Vec<String> {
        self.used().map(|d| d.name.clone()).collect()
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
    /// The ones that show under the footprint take part like samples.
    pub fn surface_under(&mut self, footprint: &Tin) -> Option<Tin> {
        let (_, set) = self.sets.first()?;
        let under: Vec<usize> = (0..set.len()).filter(|&i| surfaces_overlap(footprint, &set[i].tin)).collect();
        let chosen: Vec<&Delivery> = under.iter().map(|&i| &set[i]).collect();
        let composite = Composite::of(&chosen, Some(footprint.extent()))?;
        for (k, used) in composite.within(&[footprint]).into_iter().enumerate() {
            let i = under[composite.parts[k].at];
            if used && self.used.insert((0, i)) {
                self.references.add(set[i].tin.reference.clone());
            }
        }
        let mut tin = composite.tin;
        tin.reference = self.references.for_calculation().ok()?;
        Some(tin)
    }
}

// ── The composite ───────────────────────────────────────────────────────────

/// Several deliveries, top first, as one surface: each one clipped by the
/// plan cover of those above it, exactly. The faces, and for each the
/// delivery (index in `top_first`) it comes from. With an `area` (plan box
/// `[xmin, ymin, xmax, ymax]`), only the surface within it, for a tool that
/// reads the ground there alone.
fn layered(top_first: &[&Delivery], area: Option<[f64; 4]>) -> (Vec<[P3; 3]>, Vec<usize>) {
    let mut faces = Vec::new();
    let mut from = Vec::new();
    let area = area.map(|b| ([b[0], b[1]], [b[2], b[3]]));
    let all: Vec<Above> = top_first.iter().map(|d| Above::new(&d.tin)).collect();
    for (i, d) in top_first.iter().enumerate() {
        let e = all[i].extent;
        let above: Vec<&Above> = all[..i].iter().filter(|a| boxes_meet(a.extent, e)).collect();
        let triangles: Vec<usize> = match area {
            Some((lo, hi)) => d.tin.triangles_near(lo, hi).into_iter().filter(|&t| !apart(&d.tin.corners(t).map(|p| [p[0], p[1]]), lo, hi)).collect(),
            None => (0..d.tin.triangles.len()).collect(),
        };
        for t in triangles {
            uncovered(d.tin.corners(t), &above, area, &mut |f| faces.push(f));
        }
        from.resize(faces.len(), i);
    }
    (faces, from)
}

fn boxes_meet(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The part of triangle `t` that none of `above` covers, as triangles at
/// the heights of `t`, each given to `out`; with an `area` (lowest and
/// highest corner), only the part within it.
///
/// Close to linear in the triangles above: a region that is large next to
/// the triangles of a surface above is halved until the outline of that
/// surface misses it, so that it lies wholly under or beside it ([`cover`]);
/// near an outline, the triangles above are cut out of it ([`rest`]). A
/// triangle nothing above takes area from is given whole.
fn uncovered(t: [P3; 3], above: &[&Above], area: Option<(XY, XY)>, out: &mut impl FnMut([P3; 3])) {
    let xy = t.map(|p| [p[0], p[1]]);
    let (lo, hi) = plan_box(&xy);
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-9);
    let tol = Tolerance { eps: size * 1e-9, min_area: size * size * 1e-12 };
    let ccw = (xy[1][0] - xy[0][0]) * (xy[2][1] - xy[0][1]) - (xy[2][0] - xy[0][0]) * (xy[1][1] - xy[0][1]) >= 0.0;
    let mut poly = if ccw { xy.to_vec() } else { vec![xy[0], xy[2], xy[1]] };
    // Reaching out of the area: only its part within.
    let clipped = area.filter(|(alo, ahi)| lo[0] < alo[0] || lo[1] < alo[1] || hi[0] > ahi[0] || hi[1] > ahi[1]);
    if let Some((alo, ahi)) = clipped {
        for (axis, at, side) in [(0, alo[0], 1.0), (0, ahi[0], -1.0), (1, alo[1], 1.0), (1, ahi[1], -1.0)] {
            poly = clip_half(&poly, 0.0, |p: XY| side * (p[axis] - at));
        }
        if poly.len() < 3 || area_centroid(&poly).0 <= tol.min_area {
            return;
        }
    }
    let mut pieces = Vec::new();
    if !cover(poly.clone(), above, tol, 0, &mut pieces) {
        if clipped.is_none() {
            out(t);
            return;
        }
        pieces = vec![poly];
    }
    let plane = Plane::of(t);
    for p in pieces {
        for k in 1..p.len().saturating_sub(1) {
            let tri = [p[0], p[k], p[k + 1]];
            if area_centroid(&tri).0.abs() > tol.min_area {
                out(tri.map(|q| [q[0], q[1], plane.z(q)]));
            }
        }
    }
}

/// A surface above, for [`uncovered`]: its plan box, and its outline when
/// a region needs it.
struct Above<'a> {
    tin: &'a Tin,
    extent: [f64; 4],
    outline: std::cell::OnceCell<Option<Outline>>,
}

impl<'a> Above<'a> {
    fn new(tin: &'a Tin) -> Above<'a> {
        Above { tin, extent: tin.extent(), outline: std::cell::OnceCell::new() }
    }

    fn outline(&self) -> Option<&Outline> {
        self.outline.get_or_init(|| Outline::of(self.tin)).as_ref()
    }
}

/// The edges of a surface that only one of its triangles has, in a grid
/// of cells. Where the surface covers the plan, a region none of these
/// edges reaches into lies wholly under it or wholly beside it.
struct Outline {
    edges: Vec<[XY; 2]>,
    origin: XY,
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl Outline {
    /// `None` for a surface whose edges do not tell where it covers: a
    /// triangle without area, or an edge that two triangles on the same
    /// side share (they overlap) or more than two share.
    fn of(tin: &Tin) -> Option<Outline> {
        let mut uses: HashMap<(usize, usize), (u32, i32)> = HashMap::with_capacity(tin.triangles.len() * 2);
        for (t, tri) in tin.triangles.iter().enumerate() {
            if area_centroid(&tin.corners(t).map(|p| [p[0], p[1]])).0 <= 0.0 {
                return None;
            }
            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                let u = uses.entry((a.min(b), a.max(b))).or_default();
                u.0 += 1;
                u.1 += if a < b { 1 } else { -1 };
            }
        }
        let mut edges = Vec::new();
        for ((a, b), (n, way)) in uses {
            match (n, way) {
                (1, _) => edges.push([a, b].map(|i| [tin.points[i][0], tin.points[i][1]])),
                (2, 0) => {}
                _ => return None,
            }
        }
        let (lo, hi) = plan_box(&edges.iter().flatten().copied().collect::<Vec<XY>>());
        let n = (edges.len() as f64).sqrt().ceil().max(1.0);
        let cell = ((hi[0] - lo[0]).max(hi[1] - lo[1]) / n).max(1e-9);
        let cols = ((hi[0] - lo[0]) / cell) as usize + 1;
        let rows = ((hi[1] - lo[1]) / cell) as usize + 1;
        let mut cells = vec![Vec::new(); cols * rows];
        for (k, e) in edges.iter().enumerate() {
            let (elo, ehi) = plan_box(e);
            let (c0, c1, r0, r1) = Self::span(lo, cell, cols, rows, elo, ehi);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    cells[r * cols + c].push(k as u32);
                }
            }
        }
        Some(Outline { edges, origin: lo, cell, cols, rows, cells })
    }

    /// The cells (first and last column, first and last row) the box
    /// `lo`–`hi` lies in, held to the grid.
    fn span(origin: XY, cell: f64, cols: usize, rows: usize, lo: XY, hi: XY) -> (usize, usize, usize, usize) {
        let at = |v: f64, o: f64, n: usize| (((v - o) / cell).floor().max(0.0) as usize).min(n - 1);
        (at(lo[0], origin[0], cols), at(hi[0], origin[0], cols), at(lo[1], origin[1], rows), at(hi[1], origin[1], rows))
    }

    /// Whether an edge reaches into the box `lo`–`hi` (or touches it).
    fn reaches(&self, lo: XY, hi: XY) -> bool {
        let o = self.origin;
        let end = [o[0] + self.cols as f64 * self.cell, o[1] + self.rows as f64 * self.cell];
        if hi[0] < o[0] || hi[1] < o[1] || lo[0] > end[0] || lo[1] > end[1] {
            return false;
        }
        let (c0, c1, r0, r1) = Self::span(o, self.cell, self.cols, self.rows, lo, hi);
        (r0..=r1).any(|r| {
            (c0..=c1).any(|c| {
                self.cells[r * self.cols + c].iter().any(|&k| {
                    let (elo, ehi) = plan_box(&self.edges[k as usize]);
                    elo[0] <= hi[0] && lo[0] <= ehi[0] && elo[1] <= hi[1] && lo[1] <= ehi[1]
                })
            })
        })
    }
}

/// The convex region `poly` (counter-clockwise) minus the surfaces
/// `above`, as convex pieces added to `pieces`; whether any of them took
/// area from it. A region much larger than the triangles of a surface that
/// reaches into it is halved, unless the surface's outline misses it: then
/// it lies wholly under that surface (nothing is left) or wholly beside it.
fn cover(poly: Vec<XY>, above: &[&Above], tol: Tolerance, depth: u32, pieces: &mut Vec<Vec<XY>>) -> bool {
    let (lo, hi) = plan_box(&poly);
    let side = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    let mut near: Vec<&Above> = Vec::new();
    let mut large = false;
    for a in above.iter().copied() {
        if !boxes_meet(a.extent, [lo[0], lo[1], hi[0], hi[1]]) {
            continue;
        }
        if side > 4.0 * a.tin.cell() {
            if a.outline().is_some_and(|o| !o.reaches(lo, hi)) {
                if a.tin.height(area_centroid(&poly).1).is_some() {
                    return true;
                }
                continue;
            }
            large = true;
        }
        near.push(a);
    }
    if near.is_empty() {
        pieces.push(poly);
        return false;
    }
    if large && depth < 48 {
        let mut touched = false;
        for half in halves(&poly, lo, hi, tol) {
            touched |= cover(half, &near, tol, depth + 1, pieces);
        }
        return touched;
    }
    let mut triangles: Vec<[XY; 3]> = Vec::new();
    for a in near {
        for u in a.tin.triangles_near(lo, hi) {
            let c = a.tin.corners(u).map(|p| [p[0], p[1]]);
            if !apart(&c, lo, hi) {
                triangles.push(c);
            }
        }
    }
    if triangles.is_empty() {
        pieces.push(poly);
        return false;
    }
    rest(poly, &triangles, tol, 0, pieces)
}

/// A convex region cut in two across the longer side of its box `lo`–`hi`,
/// without halves too small to count.
fn halves(poly: &[XY], lo: XY, hi: XY, tol: Tolerance) -> Vec<Vec<XY>> {
    let axis = usize::from(hi[1] - lo[1] > hi[0] - lo[0]);
    let mid = (lo[axis] + hi[axis]) / 2.0;
    [1.0, -1.0]
        .into_iter()
        .map(|side| clip_half(poly, 0.0, |p| side * (mid - p[axis])))
        .filter(|half| half.len() >= 3 && area_centroid(half).0 > tol.min_area)
        .collect()
}

/// Lengths and areas below these are nothing, for the cuts of one triangle.
#[derive(Clone, Copy)]
struct Tolerance {
    eps: f64,
    min_area: f64,
}

/// At most this many triangles above are cut out of a region one by one.
const CUT_ONE_BY_ONE: usize = 12;

/// The convex region `poly` (counter-clockwise) minus the plan triangles
/// `near`, as convex pieces added to `pieces`; whether any of `near` took
/// area from it.
fn rest(poly: Vec<XY>, near: &[[XY; 3]], tol: Tolerance, depth: u32, pieces: &mut Vec<Vec<XY>>) -> bool {
    if near.len() > CUT_ONE_BY_ONE && depth < 48 {
        let (lo, hi) = plan_box(&poly);
        // Covered by one triangle above: nothing is left.
        let covers = |c: &[XY; 3]| {
            let (clo, chi) = plan_box(c);
            clo[0] <= lo[0] + tol.eps && clo[1] <= lo[1] + tol.eps && chi[0] >= hi[0] - tol.eps && chi[1] >= hi[1] - tol.eps && minus_triangle(&poly, *c, tol.eps, tol.min_area).is_empty()
        };
        if near.iter().any(covers) {
            return true;
        }
        let mut touched = false;
        for half in halves(&poly, lo, hi, tol) {
            let (hlo, hhi) = plan_box(&half);
            let mine: Vec<[XY; 3]> = near.iter().filter(|c| !apart(c, hlo, hhi)).copied().collect();
            if mine.is_empty() {
                pieces.push(half);
            } else {
                touched |= rest(half, &mine, tol, depth + 1, pieces);
            }
        }
        return touched;
    }
    let mut mine = vec![poly];
    let mut touched = false;
    for c in near {
        let mut next = Vec::with_capacity(mine.len());
        for p in mine {
            let common = clip_to_triangle(&p, *c, tol.eps);
            if common.len() >= 3 && area_centroid(&common).0 > tol.min_area {
                touched = true;
                next.extend(minus_triangle(&p, *c, tol.eps, tol.min_area));
            } else {
                next.push(p);
            }
        }
        mine = next;
        if mine.is_empty() {
            return true;
        }
    }
    pieces.extend(mine);
    touched
}

/// The plan box of `points`: lowest and highest corner.
fn plan_box(points: &[XY]) -> (XY, XY) {
    let lo = [points.iter().map(|p| p[0]).fold(f64::MAX, f64::min), points.iter().map(|p| p[1]).fold(f64::MAX, f64::min)];
    let hi = [points.iter().map(|p| p[0]).fold(f64::MIN, f64::max), points.iter().map(|p| p[1]).fold(f64::MIN, f64::max)];
    (lo, hi)
}

/// Whether plan triangle `c` lies wholly beside the box `lo`–`hi`.
fn apart(c: &[XY; 3], lo: XY, hi: XY) -> bool {
    c.iter().all(|p| p[0] <= lo[0]) || c.iter().all(|p| p[0] >= hi[0]) || c.iter().all(|p| p[1] <= lo[1]) || c.iter().all(|p| p[1] >= hi[1])
}

/// Whether plan triangle `t` and a triangle of `footprint` share area.
fn meets(t: [XY; 3], footprint: &Tin) -> bool {
    let (lo, hi) = plan_box(&t);
    let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-9);
    let (eps, min_area) = (size * 1e-9, size * size * 1e-12);
    let ccw = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]) >= 0.0;
    let poly = if ccw { t.to_vec() } else { vec![t[0], t[2], t[1]] };
    footprint.triangles_near(lo, hi).into_iter().any(|u| {
        let common = clip_to_triangle(&poly, footprint.corners(u).map(|p| [p[0], p[1]]), eps);
        common.len() >= 3 && area_centroid(&common).0 > min_area
    })
}

/// One delivery that shows in a composite.
struct Part {
    name: String,
    reference: HeightReference,
    /// Its index among the deliveries the composite was made of.
    at: usize,
}

/// The existing ground of one scope as one surface. Each triangle knows
/// the delivery it comes from: a tool checks the height references of the
/// deliveries that show where it works.
pub struct Composite {
    pub tin: Tin,
    /// Per triangle of `tin`, the part it comes from.
    from: Vec<usize>,
    /// The deliveries that show, top first.
    parts: Vec<Part>,
    /// The parts the last check counted.
    used: Vec<bool>,
}

impl Composite {
    /// Deliveries, top first, as one surface; `None` when nothing shows.
    fn of(top_first: &[&Delivery], area: Option<[f64; 4]>) -> Option<Composite> {
        let (faces, from_delivery) = layered(top_first, area);
        let (tin, kept) = Tin::from_faces_kept(&faces)?;
        let mut part_of: HashMap<usize, usize> = HashMap::new();
        let mut parts: Vec<Part> = Vec::new();
        let from = kept
            .iter()
            .map(|&f| {
                let d = from_delivery[f];
                *part_of.entry(d).or_insert_with(|| {
                    parts.push(Part { name: top_first[d].name.clone(), reference: top_first[d].tin.reference.clone(), at: d });
                    parts.len() - 1
                })
            })
            .collect();
        let used = vec![true; parts.len()];
        Some(Composite { tin, from, parts, used })
    }

    fn references(&self, used: &[bool]) -> HeightReferences {
        let mut references = HeightReferences::default();
        for (p, u) in self.parts.iter().zip(used) {
            if *u {
                references.add(p.reference.clone());
            }
        }
        references
    }

    /// The parts with a triangle among `triangles`.
    fn parts_of(&self, triangles: impl IntoIterator<Item = usize>) -> Vec<bool> {
        let mut used = vec![false; self.parts.len()];
        for t in triangles {
            used[self.from[t]] = true;
        }
        used
    }

    /// The parts with a triangle that shares plan area with `footprints`.
    fn within(&self, footprints: &[&Tin]) -> Vec<bool> {
        let mut used = vec![false; self.parts.len()];
        for t in 0..self.tin.triangles.len() {
            let part = self.from[t];
            if used[part] {
                continue;
            }
            let corners = self.tin.corners(t).map(|p| [p[0], p[1]]);
            if footprints.iter().any(|f| meets(corners, f)) {
                used[part] = true;
            }
        }
        used
    }

    /// The parts in `used` may be used together: one height reference, now
    /// the composite's. What it says names them from then on.
    fn check(&mut self, used: Vec<bool>) -> Result<HeightReference, String> {
        let reference = self.references(&used).for_calculation()?;
        self.tin.reference = reference.clone();
        self.used = used;
        Ok(reference)
    }

    /// For a tool that uses all of it.
    pub fn check_all(&mut self) -> Result<HeightReference, String> {
        self.check(vec![true; self.parts.len()])
    }

    /// For a tool that reads it on these triangles of its `tin`.
    pub fn check_on(&mut self, triangles: &[usize]) -> Result<HeightReference, String> {
        let used = self.parts_of(triangles.iter().copied().filter(|t| *t < self.from.len()));
        self.check(used)
    }

    /// For a tool that reads it at `points` (drawing units).
    pub fn check_at(&mut self, points: &[XY]) -> Result<HeightReference, String> {
        let used = self.parts_of(points.iter().filter_map(|p| self.tin.at(*p).map(|(t, _)| t)));
        self.check(used)
    }

    /// For a tool that reads it under a surface of its own (a design).
    pub fn check_within(&mut self, footprints: &[&Tin]) -> Result<HeightReference, String> {
        let used = self.within(footprints);
        self.check(used)
    }

    /// The names of the deliveries the last check counted, top first.
    pub fn names(&self) -> Vec<String> {
        self.parts.iter().zip(&self.used).filter(|(_, u)| **u).map(|(p, _)| p.name.clone()).collect()
    }

    /// For a result: ` (bestaand maaiveld: Inmeting R1 boven AHN)` when
    /// more than one delivery counted.
    pub fn said(&self) -> String {
        said(&self.names())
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
    /// The deliveries with a face among these (a selection), on any layer.
    Faces(&'a HashSet<Handle>),
    /// The deliveries that reach into this box (drawing units).
    Area([f64; 4]),
    /// The deliveries under these points and those that join them, on and
    /// on: all ground water from there can run over. None under them: all.
    Connected(Vec<XY>),
}

/// Whether water can run from one terrain onto the other: they overlap in
/// plan, or the outline of one lies on the other (tiles side by side).
fn joined(a: &Tin, b: &Tin) -> bool {
    let (ea, eb) = (a.extent(), b.extent());
    if ea[0] > eb[2] || eb[0] > ea[2] || ea[1] > eb[3] || eb[1] > ea[3] {
        return false;
    }
    let on = |a: &Tin, b: &Tin| a.boundary().iter().flatten().any(|p| b.height([p[0], p[1]]).is_some());
    surfaces_overlap(a, b) || on(a, b) || on(b, a)
}

/// The ground of one status as one surface, for a tool that takes a whole
/// terrain: the current deliveries in `scope`, each clipped by the ones
/// above it. Unchecked: the tool checks the height references where it
/// works ([`Composite::check_all`] and the others) before it draws.
pub fn surface(doc: &CadDocument, status: char, scope: Scope) -> Result<Option<Composite>, String> {
    let deliveries = match &scope {
        Scope::Faces(only) => Deliveries::read_faces(doc, only)?,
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
                let mut fresh: Vec<usize> = (0..chosen.len()).filter(|&i| keep[i]).collect();
                while !fresh.is_empty() {
                    let grow: Vec<usize> = (0..chosen.len()).filter(|&i| !keep[i] && fresh.iter().any(|&j| joined(&chosen[i].tin, &chosen[j].tin))).collect();
                    grow.iter().for_each(|&i| keep[i] = true);
                    fresh = grow;
                }
                let mut k = keep.into_iter();
                chosen.retain(|_| k.next().unwrap_or(false));
            }
        }
        _ => {}
    }
    chosen.sort_by(|a, b| bottom_up(b, a));
    let refs: Vec<&Delivery> = chosen.iter().collect();
    Ok(Composite::of(&refs, None))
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
/// where they overlap; the declarations of those that show under
/// `opposite` (all that show without it), unchecked (checked with the
/// other side's), and what it says about them.
pub(crate) fn ground_side(mut chosen: Vec<Delivery>, opposite: &[&Tin]) -> Result<Option<(Tin, HeightReferences, String)>, String> {
    if !opposite.is_empty() && chosen.len() > 1 {
        chosen.retain(|d| opposite.iter().any(|o| surfaces_overlap(o, &d.tin)));
        if chosen.is_empty() {
            return Err(tr("Het ontwerp overlapt het terrein nergens.", "The design does not overlap the ground.").into());
        }
    }
    chosen.sort_by(|a, b| bottom_up(b, a));
    let refs: Vec<&Delivery> = chosen.iter().collect();
    // Only the ground under the opposite side counts.
    let area = opposite.iter().map(|o| o.extent()).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let Some(mut composite) = Composite::of(&refs, area) else {
        return if refs.is_empty() || area.is_none() { Ok(None) } else { Err(tr("Het ontwerp overlapt het terrein nergens.", "The design does not overlap the ground.").into()) };
    };
    let used = if opposite.is_empty() { vec![true; composite.parts.len()] } else { composite.within(opposite) };
    let references = composite.references(&used);
    composite.used = used;
    let said = composite.said();
    Ok(Some((composite.tin, references, said)))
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

/// Changes to the objects of deliveries already drawn, each object
/// written once with all its changes.
#[derive(Default)]
struct Edits {
    changed: Vec<EntityType>,
    at: HashMap<Handle, usize>,
    /// The layers they came from.
    from: Vec<String>,
    /// An identity record written, to register its application with.
    identity: Option<(Handle, ExtendedDataRecord)>,
}

impl Edits {
    /// Change every object of `d`.
    fn on(&mut self, doc: &CadDocument, deliveries: &Deliveries, d: &Delivery, mut change: impl FnMut(&mut EntityType)) {
        for e in objects(doc, deliveries, d) {
            let h = e.common().handle;
            let i = *self.at.entry(h).or_insert_with(|| {
                self.from.push(e.common().layer.clone());
                self.changed.push(e.clone());
                self.changed.len() - 1
            });
            change(&mut self.changed[i]);
        }
    }

    /// Identity records on objects of `d` ([`own_identity`]).
    fn stamp(&mut self, doc: &CadDocument, deliveries: &Deliveries, d: &Delivery, records: &HashMap<Handle, ExtendedDataRecord>) {
        if records.is_empty() {
            return;
        }
        self.on(doc, deliveries, d, |e| {
            if let Some(r) = records.get(&e.common().handle) {
                e.common_mut().extended_data.upsert_record(r.clone());
            }
        });
        self.identity = records.iter().next().map(|(h, r)| (*h, r.clone()));
    }

    /// Its order number on every object of `d`.
    fn number(&mut self, doc: &CadDocument, deliveries: &Deliveries, d: &Delivery, rank: f64) {
        self.on(doc, deliveries, d, |e| edit(e, &[ORDER], &[(ORDER, format!("{rank}"))]));
    }

    /// New numbers for deliveries already in the order.
    fn renumber(&mut self, doc: &CadDocument, deliveries: &Deliveries, ranks: &[(Handle, f64)]) {
        for (first, rank) in ranks {
            if let Some(d) = deliveries.by_first(*first) {
                self.number(doc, deliveries, d, *rank);
            }
        }
    }

    /// Write them, in the caller's undo step.
    fn write(self, label: &str) -> Result<usize, String> {
        if self.changed.is_empty() {
            return Ok(0);
        }
        update(label, self.changed, &self.from, self.identity)
    }
}

/// Write changed objects of earlier imports in one undo step. Their own
/// layers and those they move to are unlocked for the change; only a layer
/// that was locked is locked again, and a layer they move to when the one
/// they came from was.
fn update(label: &str, changed: Vec<EntityType>, from: &[String], identity: Option<(Handle, ExtendedDataRecord)>) -> Result<usize, String> {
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
        let n = bridge::update_entities(label, changed)?;
        if let Some((h, record)) = identity {
            identity::register(h, record);
        }
        Ok(n)
    })
}

/// A delivery drawn again in place of its earlier self (a grading drawn
/// again under its name, [`super::rerun::replace`]) is the same delivery:
/// it keeps its place in the order and the successor it records, and so
/// stays superseded (status V) when it was. A link that names it names its
/// identity, which the redraw hands on ([`crate::identity`]). `earlier`:
/// the entities it replaces, read before they go; `drawn`: what the run
/// drew. A delivery is the same by its name; one drawn on another status
/// than B is another delivery.
pub(crate) fn carry(label: &str, earlier: &[EntityType], drawn: &[Handle]) -> Result<(), String> {
    let name = |e: &EntityType| ["terrein", "corridor", "grading"].iter().find_map(|k| crate::object_data::value(e, k)).map(|v| v.trim().to_owned());
    // Per delivery name: what it recorded, and whether it was superseded.
    let mut standing: HashMap<String, (Vec<(&str, String)>, bool)> = HashMap::new();
    for e in earlier {
        let (Some(status @ ('B' | 'V')), Some(n)) = (terrain_status(e), name(e)) else { continue };
        let (kept, superseded) = standing.entry(n).or_default();
        for k in [ORDER, REPLACED_BY, REPLACED_BY_ID] {
            if let Some(v) = crate::object_data::value(e, k).map(str::trim).filter(|v| !v.is_empty()) {
                if !kept.iter().any(|(key, _)| *key == k) {
                    kept.push((k, v.to_owned()));
                }
            }
        }
        *superseded |= status == 'V' && kept.iter().any(|(k, _)| *k != ORDER);
    }
    standing.retain(|_, (kept, _)| !kept.is_empty());
    if standing.is_empty() || drawn.is_empty() {
        return Ok(());
    }
    let (mut changed, mut from) = (Vec::new(), Vec::new());
    for mut e in bridge::entities(drawn)?.into_iter().flatten() {
        if terrain_status(&e) != Some('B') {
            continue;
        }
        let Some((kept, superseded)) = name(&e).and_then(|n| standing.get(&n)) else { continue };
        from.push(e.common().layer.clone());
        edit(&mut e, &[ORDER, REPLACED_BY, REPLACED_BY_ID], kept);
        if *superseded {
            let layer = with_status(&e.common().layer, 'V');
            e.common_mut().layer = layer;
        }
        changed.push(e);
    }
    if changed.is_empty() {
        return Ok(());
    }
    update(label, changed, &from, None).map(drop)
}

/// A place in the order: a delivery in the drawing, or the `i`-th that
/// arrives (or moves).
#[derive(Clone, Copy)]
enum Slot<'a> {
    Old(&'a Delivery),
    New(usize),
}

/// Where new surfaces of existing ground lie by default: `stack` (bottom
/// first) with them arrived, each by its own dates, the later in the file
/// as the later arrival. The import places them so, and its message and
/// the import dialog say what this gives.
fn arrival<'a>(stack: &[&'a Delivery], origin: Origin, dates: &[Dates]) -> Vec<Slot<'a>> {
    let n = dates.len();
    let keys: Vec<Key> = dates.iter().enumerate().map(|(i, d)| Key { origin, dates: d.clone(), first: u64::MAX - (n - 1 - i) as u64 }).collect();
    arrive(stack, &keys)
}

/// `stack` (bottom first) with deliveries arriving at their default place,
/// in the order they arrive: each directly under the lowest that lies
/// above it by default, else on top.
fn arrive<'a>(stack: &[&'a Delivery], keys: &[Key]) -> Vec<Slot<'a>> {
    let key_of = |s: &Slot| match s {
        Slot::Old(d) => d.key(),
        Slot::New(i) => keys[*i].clone(),
    };
    let mut list: Vec<Slot> = stack.iter().map(|d| Slot::Old(d)).collect();
    for (i, k) in keys.iter().enumerate() {
        let at = list.iter().position(|s| key_of(s).over(k).0).unwrap_or(list.len());
        list.insert(at, Slot::New(i));
    }
    list
}

/// `n` numbers between `lo` and `hi`, rising.
fn spread(lo: Option<f64>, hi: Option<f64>, n: usize) -> Vec<f64> {
    (1..=n)
        .map(|i| {
            let i = i as f64;
            match (lo, hi) {
                (Some(a), Some(b)) => a + (b - a) * i / (n as f64 + 1.0),
                (Some(a), None) => a + i,
                (None, Some(b)) => b - (n as f64 + 1.0 - i),
                (None, None) => i,
            }
        })
        .collect()
}

/// Order numbers for `list` (bottom first, with `n` arrivals in it): each
/// arrival a number between its neighbours. When the deliveries already
/// there do not all have distinct numbers rising in the order shown (a
/// copy keeps its original's, a drawing from before numbers), or there is
/// no room left between two, every one is numbered again from 1, in the
/// order shown. The numbers of the arrivals, and of the deliveries already
/// there that change.
fn number(list: &[Slot], n: usize) -> (Vec<f64>, Vec<(Handle, f64)>) {
    let mut new = vec![0.0; n];
    let olds: Vec<Option<f64>> = list.iter().filter_map(|s| if let Slot::Old(d) = s { Some(d.order) } else { None }).collect();
    let rising = olds.iter().all(Option::is_some) && olds.windows(2).all(|w| w[0] < w[1]);
    if rising {
        let rank = |s: &Slot| if let Slot::Old(d) = s { d.order } else { None };
        let mut room = true;
        let mut i = 0;
        while i < list.len() {
            if matches!(list[i], Slot::Old(_)) {
                i += 1;
                continue;
            }
            let start = i;
            while i < list.len() && matches!(list[i], Slot::New(_)) {
                i += 1;
            }
            let lo = start.checked_sub(1).and_then(|j| rank(&list[j]));
            let hi = list.get(i).and_then(rank);
            let mut below = lo;
            for (k, r) in spread(lo, hi, i - start).into_iter().enumerate() {
                room &= r.is_finite() && below.is_none_or(|b| r > b) && hi.is_none_or(|h| r < h);
                below = Some(r);
                if let Slot::New(m) = list[start + k] {
                    new[m] = r;
                }
            }
        }
        if room {
            return (new, Vec::new());
        }
    }
    let mut changed = Vec::new();
    for (i, s) in list.iter().enumerate() {
        let r = (i + 1) as f64;
        match s {
            Slot::New(m) => new[*m] = r,
            Slot::Old(d) if d.order != Some(r) => changed.push((d.first, r)),
            Slot::Old(_) => {}
        }
    }
    (new, changed)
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

/// The places of an import's new deliveries, decided before anything is
/// drawn: their order numbers go into their object data as they are drawn.
/// It holds the write lock until it is dropped, after the import's write:
/// another import decides its place after this one is in the drawing.
pub(crate) struct Placement {
    _held: bridge::WritesHeld,
    origin: Origin,
    /// Per new surface of existing ground, in the order they are drawn.
    dates: Vec<Dates>,
    ranks: Vec<f64>,
    /// Deliveries already there that get a new number in the same step.
    renumbered: Vec<(Handle, f64)>,
    replacement: Option<Replacement>,
    chosen: bool,
    /// Per new surface, its place among the existing ground (higher lies on top).
    place: Vec<usize>,
}

impl Placement {
    /// `new`: the new surfaces that become existing ground, in drawing
    /// coordinates and in the order they are drawn, with the dates each
    /// states. A design (status N) has no place in the order.
    pub(crate) fn plan(choice: &Choice, status: crate::nlcs::Status, origin: Origin, new: &[(&Tin, Dates)]) -> Result<Placement, String> {
        let mut placement = Placement {
            _held: bridge::hold_writes(),
            origin,
            dates: new.iter().map(|(_, d)| d.clone()).collect(),
            ranks: Vec::new(),
            renumbered: Vec::new(),
            replacement: None,
            chosen: matches!(choice, Choice::Above(_) | Choice::Below(_)),
            place: (0..new.len()).collect(),
        };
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
        let n = new.len();
        let dates: Vec<Dates> = new.iter().map(|(_, d)| d.clone()).collect();
        let list = match choice {
            Choice::Above(x) | Choice::Below(x) => {
                let d = deliveries.find(&doc, x)?;
                current_existing(d)?;
                let i = stack.iter().position(|s| s.first == d.first).unwrap_or(0);
                let at = if matches!(choice, Choice::Above(_)) { i + 1 } else { i };
                let mut list: Vec<Slot> = stack.iter().map(|s| Slot::Old(s)).collect();
                for k in (0..n).rev() {
                    list.insert(at, Slot::New(k));
                }
                list
            }
            Choice::Replaces(what) => {
                let tins: Vec<&Tin> = new.iter().map(|(t, _)| *t).collect();
                placement.replacement = Some(Replacement::plan(&doc, &deliveries, what, &tins)?);
                arrival(&stack, origin, &dates)
            }
            Choice::Default => arrival(&stack, origin, &dates),
        };
        for (at, slot) in list.iter().enumerate() {
            if let Slot::New(i) = slot {
                placement.place[*i] = at;
            }
        }
        (placement.ranks, placement.renumbered) = number(&list, n);
        Ok(placement)
    }

    /// Whether new surface `i` lies above new surface `j` where they overlap.
    pub(crate) fn above(&self, i: usize, j: usize) -> bool {
        self.place.get(i) > self.place.get(j)
    }

    /// The object data that puts new surface `i` (of existing ground) in
    /// its place, and what it records about its origin and dates.
    pub(crate) fn stamp(&self, i: usize) -> Vec<(&'static str, String)> {
        let mut out = vec![(ORIGIN, self.origin.text().to_owned())];
        if let Some(d) = self.dates.get(i) {
            if let Some(s) = &d.survey {
                out.push((DATE, s.clone()));
            }
            if let Some(f) = &d.delivered {
                out.push((DELIVERED, f.clone()));
            }
        }
        if let Some(r) = self.ranks.get(i) {
            out.push((ORDER, format!("{r}")));
        }
        out
    }

    /// After the new meshes are written, in the import's undo step: the
    /// new numbers of deliveries already there, and the replacement, if one
    /// was asked.
    pub(crate) fn apply(&self, label: &str, new: &[Handle]) -> Result<Option<String>, String> {
        if self.renumbered.is_empty() && self.replacement.is_none() {
            return Ok(None);
        }
        let doc = super::document_without_selection(&["tin", "as"], new)?;
        let deliveries = Deliveries::read(&doc)?;
        let mut edits = Edits::default();
        edits.renumber(&doc, &deliveries, &self.renumbered);
        let said = self.replacement.as_ref().map(|r| r.apply(&doc, &deliveries, new, &mut edits)).transpose()?;
        edits.write(label)?;
        Ok(said)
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
        for o in deliveries.stack('B').into_iter().rev().filter(|o| !mine.iter().any(|m| m.first == o.first)) {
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
    /// The first handle and label of each delivery it replaces.
    old: Vec<(Handle, String)>,
}

impl Replacement {
    /// `<name or handle>[;…]`: current deliveries of status B, each lying
    /// under at least part of `new`.
    fn plan(doc: &CadDocument, deliveries: &Deliveries, what: &str, new: &[&Tin]) -> Result<Replacement, String> {
        let mut old: Vec<(Handle, String)> = Vec::new();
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
            if !old.iter().any(|(h, _)| *h == d.first) {
                old.push((d.first, d.label()));
            }
        }
        if old.is_empty() {
            return Err(tr("VERVANGT: geef het terrein dat wordt vervangen (naam of handle)", "VERVANGT: give the terrain being replaced (name or handle)").into());
        }
        Ok(Replacement { old })
    }

    /// Mark the deliveries of `new` (any of their handles) as the revision
    /// of the old ones, in `edits`, and say what that leaves. Each old one
    /// records the new delivery that lies over it (the highest, when more
    /// do) as its successor.
    fn apply(&self, doc: &CadDocument, deliveries: &Deliveries, new: &[Handle], edits: &mut Edits) -> Result<String, String> {
        let olds: Vec<&Delivery> = self
            .old
            .iter()
            .map(|(first, label)| {
                deliveries.by_first(*first).filter(|d| current_existing(d).is_ok()).ok_or_else(|| t!("het terrein {} is niet meer in de tekening", "the terrain {} is no longer in the drawing", label))
            })
            .collect::<Result<_, _>>()?;
        let mine: Vec<&Delivery> = deliveries.all.iter().filter(|d| d.faces.iter().any(|h| new.contains(h))).collect();
        let Some(&fallback) = mine.first() else { return Err(tr("het nieuwe terrein is niet gevonden", "the new terrain was not found").into()) };
        let ids = Identities::read(doc, Uuid::nil());
        let mut named: HashMap<Handle, Uuid> = HashMap::new();
        let mut pairs: Vec<(&Delivery, &Delivery)> = Vec::new();
        for o in &olds {
            let s = mine.iter().copied().filter(|m| surfaces_overlap(&m.tin, &o.tin)).max_by(|a, b| bottom_up(a, b)).unwrap_or(fallback);
            if s.first == o.first {
                return Err(tr("een terrein kan zichzelf niet vervangen", "a terrain cannot replace itself").into());
            }
            let id = match named.get(&s.first) {
                Some(id) => *id,
                None => {
                    let (id, records) = own_identity(doc, deliveries, &ids, s);
                    edits.stamp(doc, deliveries, s, &records);
                    named.insert(s.first, id);
                    id
                }
            };
            // Plain faces are one delivery per layer: on the V layer, an
            // identity of its own keeps this one apart from others replaced
            // from that layer.
            if o.plain {
                let (_, records) = own_identity(doc, deliveries, &ids, o);
                edits.stamp(doc, deliveries, o, &records);
            }
            let (name, id) = (s.name.clone(), id.to_string());
            edits.on(doc, deliveries, o, |e| {
                let layer = with_status(&e.common().layer, 'V');
                e.common_mut().layer = layer;
                edit(e, &[REPLACED_BY, REPLACED_BY_ID], &[(REPLACED_BY, name.clone()), (REPLACED_BY_ID, id.clone())]);
            });
            pairs.push((o, s));
        }
        let old_labels = olds.iter().map(|d| d.label()).collect::<Vec<_>>().join(", ");
        super::api::note("vervangen", olds.iter().map(|d| d.label()).collect::<Vec<_>>());
        let mut successors: Vec<&Delivery> = Vec::new();
        for (_, s) in &pairs {
            if !successors.iter().any(|x| x.first == s.first) {
                successors.push(s);
            }
        }
        if mine.len() > 1 {
            super::api::note("opvolger", successors.iter().map(|s| s.label()).collect::<Vec<_>>().join(", "));
        }
        let who: Vec<String> = successors
            .iter()
            .map(|s| {
                let of: Vec<String> = pairs.iter().filter(|(_, x)| x.first == s.first).map(|(o, _)| o.label()).collect();
                t!("{} vervangt {}", "{} replaces {}", s.label(), of.join(", "))
            })
            .collect();
        let mut text = t!(
            "{}; de oude meting staat op de V-lagen en telt niet meer mee.",
            "{}; the old survey is on the V layers and no longer counts.",
            who.join("; ")
        );
        // The ground the old surveys gave that nothing current gives now,
        // counted once where they overlapped each other.
        let covers: Vec<Above> = deliveries.current('B').filter(|d| !olds.iter().any(|o| o.first == d.first)).map(|d| Above::new(&d.tin)).collect();
        let earlier: Vec<Above> = olds.iter().map(|o| Above::new(&o.tin)).collect();
        let mut bare = 0.0;
        for (i, d) in olds.iter().enumerate() {
            let e = earlier[i].extent;
            let near: Vec<&Above> = covers.iter().chain(&earlier[..i]).filter(|a| boxes_meet(a.extent, e)).collect();
            for t in 0..d.tin.triangles.len() {
                uncovered(d.tin.corners(t), &near, None, &mut |f| bare += area_centroid(&f.map(|p| [p[0], p[1]])).0.abs());
            }
        }
        let f = unit_factor();
        let left = bare / (f * f);
        super::api::note("zonder_maaiveld_m2", left);
        if left > 0.5 {
            text.push_str(&t!(
                " Van {} ligt {:.0} m² nu zonder maaiveld. Om dat te houden: lees het nieuwe terrein in met BOVEN= in plaats van VERVANGT=, of zet de oude terug ({}).",
                " {1:.0} m² of {0} now has no ground. To keep it: read the new terrain with BOVEN= instead of VERVANGT=, or restore the old one ({2}).",
                old_labels,
                left,
                olds.iter().map(|d| format!("CIV_TERRAIN_ORDER HERSTEL={}", handle_text(d.first))).collect::<Vec<_>>().join(", ")
            ));
        }
        // What was drawn on the old ground: the profiles in the graph that
        // read it (where they sample the ground), and the commands for the
        // rest.
        let products: Vec<String> = super::graaf::read()
            .into_iter()
            .filter(|p| {
                let points = super::graaf::footprint(doc, p);
                olds.iter().any(|d| points.iter().any(|q| d.tin.height(*q).is_some()))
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
/// the revision of others, in one undo step. What it replaced before stays
/// replaced.
pub fn revise(terrain: &str, replaces: &str) -> Result<String, String> {
    let doc = super::document(&["tin", "as"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let new = deliveries.find(&doc, terrain)?;
    current_existing(new)?;
    let plan = Replacement::plan(&doc, &deliveries, replaces, &[&new.tin])?;
    let first = new.first;
    let label = tr("Terreinrevisie", "Terrain revision");
    bridge::with_import_undo(label, || {
        let mut edits = Edits::default();
        let text = plan.apply(&doc, &deliveries, &[first], &mut edits)?;
        edits.write(label)?;
        Ok(text)
    })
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
    if d.first == o.first {
        return Err(tr("een terrein ligt niet boven of onder zichzelf", "a terrain does not lie above or under itself").into());
    }
    let stack: Vec<&Delivery> = deliveries.stack('B').into_iter().filter(|s| s.first != d.first).collect();
    let i = stack.iter().position(|s| s.first == o.first).unwrap_or(0);
    let mut list: Vec<Slot> = stack.iter().map(|s| Slot::Old(s)).collect();
    list.insert(if above { i + 1 } else { i }, Slot::New(0));
    let (rank, renumbered) = number(&list, 1);
    let mut edits = Edits::default();
    edits.renumber(&doc, &deliveries, &renumbered);
    edits.number(&doc, &deliveries, d, rank[0]);
    let label = tr("Terreinvolgorde", "Terrain order");
    bridge::with_import_undo(label, || edits.write(label))?;
    let names: Vec<&str> = list.iter().rev().map(|s| match s {
        Slot::Old(s) => s.name.as_str(),
        Slot::New(_) => d.name.as_str(),
    }).collect();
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
/// at its default place; it no longer records its successor, and so its
/// successor no longer replaces it. One undo step.
pub fn restore(terrain: &str) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let old = deliveries.find(&doc, terrain)?;
    if !old.superseded() {
        return Err(t!("{} is niet vervangen.", "{} has not been replaced.", old.label()));
    }
    let stack = deliveries.stack('B');
    let list = arrive(&stack, &[old.key()]);
    let (rank, renumbered) = number(&list, 1);
    let mut edits = Edits::default();
    edits.renumber(&doc, &deliveries, &renumbered);
    edits.on(&doc, &deliveries, old, |e| {
        let layer = with_status(&e.common().layer, 'B');
        e.common_mut().layer = layer;
        edit(e, &[REPLACED_BY, REPLACED_BY_ID, ORDER], &[(ORDER, format!("{}", rank[0]))]);
    });
    let label = tr("Terrein weer actueel", "Terrain current again");
    bridge::with_import_undo(label, || edits.write(label))?;
    // What lies above and under it now, where they overlap.
    let at = list.iter().position(|s| matches!(s, Slot::New(_))).unwrap_or(0);
    let near = |range: &[Slot]| -> Vec<String> {
        range.iter().rev().filter_map(|s| match s {
            Slot::Old(d) if surfaces_overlap(&d.tin, &old.tin) => Some(d.name.clone()),
            _ => None,
        }).collect()
    };
    let (below, above) = (near(&list[..at]), near(&list[at + 1..]));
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
        .map(|d| t!("{} door {}", "{} by {}", d["label"].as_str().unwrap_or_default(), d["vervangen_door"].as_str().unwrap_or_default()))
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
/// revision), and for each new surface that overlaps it whether it would
/// lie above it by default ([`arrival`], as the import places it).
/// Surfaces in drawing coordinates.
pub(crate) fn candidates(doc: &CadDocument, new: &[(String, Tin, Dates)], origin: Origin) -> Vec<(Handle, String, bool, Vec<(String, bool)>)> {
    let Ok(deliveries) = Deliveries::read(doc) else { return Vec::new() };
    let stack = deliveries.stack('B');
    let list = arrival(&stack, origin, &new.iter().map(|(_, _, d)| d.clone()).collect::<Vec<_>>());
    let at = |slot: &dyn Fn(&Slot) -> bool| list.iter().position(slot).unwrap_or(0);
    let mut out = Vec::new();
    for d in stack.iter().rev() {
        let old = at(&|s| matches!(s, Slot::Old(o) if o.first == d.first));
        let hits: Vec<(String, bool)> = new
            .iter()
            .enumerate()
            .filter(|(_, (_, t, _))| surfaces_overlap(t, &d.tin))
            .map(|(i, (name, _, _))| (name.clone(), at(&|s| matches!(s, Slot::New(k) if *k == i)) > old))
            .collect();
        if hits.is_empty() {
            continue;
        }
        let alike = new.iter().any(|(name, t, _)| surfaces_overlap(t, &d.tin) && same_name(name, &d.name) && same_extent(t.extent(), d.tin.extent()));
        out.push((d.first, d.label(), alike, hits));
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
        if let Some(date) = &d.dates.survey {
            v["datum"] = date.clone().into();
        }
        if let Some(date) = &d.dates.delivered {
            v["leverdatum"] = date.clone().into();
        }
        if d.plain {
            v["zonder_leveringsgegevens"] = true.into();
        }
        if d.superseded() {
            let by = match deliveries.successor(d) {
                Some(s) => s.label(),
                None => format!("'{}'", d.replaced_by.as_deref().unwrap_or_default()),
            };
            v["vervangen_door"] = by.into();
        }
        let before = deliveries.predecessors(d);
        if !before.is_empty() {
            v["vervangt"] = before.iter().map(|o| o.label()).collect::<Vec<_>>().into();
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
