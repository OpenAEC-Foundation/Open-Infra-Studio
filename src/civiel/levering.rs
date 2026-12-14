//! Terrain deliveries and the one existing ground every tool reads.
//!
//! A delivery is a terrain as it came in: the meshes of one LandXML
//! surface, one `CIV_TIN`, one AHN download. The existing ground is the
//! current deliveries of status B, and every tool reads it here:
//!
//! - only the deliveries under the work take part: a tool that samples
//!   asks [`Ground`] per place, a tool that takes a whole terrain asks
//!   [`surface`] for its scope;
//! - two deliveries of one status that cover the same place with different
//!   heights stop the tool before it draws, naming both and the place;
//! - deliveries that only share edges are one ground;
//! - a revision replaces its predecessor ([`replace`]): the old delivery
//!   moves to the status V layers of its objects (NLCS "vervallen"), keeps
//!   its data and records its successor, and no tool reads it as ground.
//!
//! Everything is plain DWG data: layers and the object data (XDATA) of the
//! delivery's meshes and outlines.

use std::collections::{BTreeSet, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::XDataValue;

use super::api::handle_text;
use super::heights::{HeightReference, HeightReferences};
use super::terrein::{surfaces_overlap, Plane, TerrainGroups, Tin, P3};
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

/// Heights closer than this (metres) are the same ground: a shared edge
/// interpolated from two triangulations.
const SAME_HEIGHT_M: f64 = 0.001;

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
    pub(crate) tin: Tin,
}

impl Delivery {
    /// A delivery from its meshes and faces, as [`TerrainGroups`] groups them.
    pub(crate) fn read(key: String, parts: Vec<&EntityType>) -> Result<Option<Delivery>, String> {
        let Some(head) = parts.iter().min_by_key(|e| u64::from(e.common().handle)).copied() else { return Ok(None) };
        let value = |k: &str| crate::object_data::value(head, k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        let status = super::terrein::terrain_status(head).unwrap_or('B');
        let faces = parts.iter().map(|e| e.common().handle).collect();
        let Some(tin) = Tin::read(parts.into_iter())? else { return Ok(None) };
        Ok(Some(Delivery {
            key,
            status,
            name: value("terrein").or_else(|| value("corridor")).or_else(|| value("grading")).unwrap_or_else(|| tr("Terrein", "Terrain").into()),
            source: value("bron").unwrap_or_default(),
            id: value(super::terrein::TERRAIN_ID),
            first: head.common().handle,
            faces,
            replaced_by: value(REPLACED_BY),
            replaces: value(REPLACES),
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
}

/// The successor's name when `e` belongs to a superseded delivery.
pub(crate) fn superseded_by(e: &EntityType) -> Option<String> {
    let by = crate::object_data::value(e, REPLACED_BY).map(str::trim).filter(|v| !v.is_empty())?;
    (super::terrein::terrain_status(e) == Some('V') || e.common().layer.starts_with("V-")).then(|| by.to_owned())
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
        let all = groups.deliveries(doc.model_space_entities().filter(|e| super::terrein::terrain_status(e).is_some() && keep(e)))?;
        Ok(Deliveries { all, groups })
    }

    /// The deliveries of one status that tools read: never a superseded one.
    pub(crate) fn current(&self, status: char) -> impl Iterator<Item = &Delivery> {
        self.all.iter().filter(move |d| d.status == status)
    }

    /// A delivery by the handle of any of its objects (a mesh or its
    /// outline), or by its terrain name.
    pub(crate) fn find(&self, doc: &CadDocument, what: &str) -> Result<&Delivery, String> {
        let what = what.trim();
        if let Ok(h) = super::api::parse_handle(what) {
            if let Some(e) = doc.get_entity(h) {
                let key = self.groups.key(e);
                if let Some(d) = self.all.iter().find(|d| d.faces.contains(&h) || d.key == key) {
                    return Ok(d);
                }
            }
        }
        let named: Vec<&Delivery> = self.all.iter().filter(|d| d.name.eq_ignore_ascii_case(what)).collect();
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

    /// The pairs of current deliveries of one status whose plan areas
    /// overlap: each pair once, older first.
    pub(crate) fn overlaps(&self, status: char) -> Vec<(&Delivery, &Delivery)> {
        let current: Vec<&Delivery> = self.current(status).collect();
        let mut out = Vec::new();
        for (i, a) in current.iter().enumerate() {
            for b in &current[i + 1..] {
                if surfaces_overlap(&a.tin, &b.tin) {
                    out.push(if a.first < b.first { (*a, *b) } else { (*b, *a) });
                }
            }
        }
        out
    }
}

/// A point of the drawing in project coordinates, for a message.
fn place(at: XY) -> String {
    let f = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    let p = match bridge::site() {
        Some(s) => s.from_drawing(at, f),
        None => [at[0] / f, at[1] / f],
    };
    format!("X={:.3} Y={:.3}", p[0], p[1])
}

/// Two deliveries of one status with different heights at `at`: both
/// names, the place, and what to do.
pub(crate) fn overlap_message(a: &Delivery, b: &Delivery, at: XY) -> String {
    let (old, new) = if a.first < b.first { (a, b) } else { (b, a) };
    let fix = if old.status == 'B' {
        t!(
            "Markeer de nieuwste als revisie: CIV_TERRAIN_REVISION TERREIN={} VERVANGT={}.",
            "Mark the newest as the revision: CIV_TERRAIN_REVISION TERREIN={} VERVANGT={}.",
            handle_text(new.first),
            handle_text(old.first)
        )
    } else {
        tr("Verwijder er één, of zet er één op een andere laag.", "Remove one, or move one to another layer.").to_owned()
    };
    t!(
        "De terreinen {} en {} liggen allebei bij {} en geven daar verschillende hoogtes. {}",
        "The terrains {} and {} both lie at {} and give different heights there. {}",
        old.label(),
        new.label(),
        place(at),
        fix
    )
}

/// The ground for a tool that samples: per place, the current deliveries
/// of the first status (in the order asked) that cover it. Only what is
/// sampled takes part. Call [`Ground::check`] before drawing.
pub struct Ground {
    sets: Vec<(char, Vec<Delivery>)>,
    conflict: Option<(usize, usize, usize, XY)>,
    used: BTreeSet<(usize, usize)>,
    references: HeightReferences,
    tolerance: f64,
}

impl Ground {
    /// The current deliveries of `statuses`, in that order of preference.
    /// `f`: drawing units per metre.
    pub fn read(doc: &CadDocument, statuses: &[char], f: f64) -> Result<Ground, String> {
        let deliveries = Deliveries::read_where(doc, |e| super::terrein::terrain_status(e).is_some_and(|s| statuses.contains(&s)))?;
        let mut all = deliveries.all;
        let sets = statuses
            .iter()
            .map(|&s| {
                let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut all).into_iter().partition(|d| d.status == s);
                all = rest;
                (s, mine)
            })
            .collect();
        Ok(Ground { sets, conflict: None, used: BTreeSet::new(), references: HeightReferences::default(), tolerance: SAME_HEIGHT_M * f })
    }

    pub fn is_empty(&self) -> bool {
        self.sets.iter().all(|(_, d)| d.is_empty())
    }

    /// The height (drawing units) at a drawing point and the status that
    /// gave it. After two deliveries disagreed, nothing more.
    pub fn sample(&mut self, p: XY) -> Option<(char, f64)> {
        if self.conflict.is_some() {
            return None;
        }
        for (s, (status, deliveries)) in self.sets.iter().enumerate() {
            let mut hit: Option<(usize, f64)> = None;
            for (i, d) in deliveries.iter().enumerate() {
                let Some(z) = d.tin.height(p) else { continue };
                self.used.insert((s, i));
                self.references.add(d.tin.reference.clone());
                match hit {
                    Some((j, prev)) if (z - prev).abs() > self.tolerance => {
                        self.conflict = Some((s, j, i, p));
                        return None;
                    }
                    Some(_) => {}
                    None => hit = Some((i, z)),
                }
            }
            if let Some((_, z)) = hit {
                return Some((*status, z));
            }
        }
        None
    }

    /// Forget what was sampled: the next calculation starts afresh.
    pub fn reset(&mut self) {
        self.conflict = None;
        self.used.clear();
        self.references = HeightReferences::default();
    }

    /// The declarations of the deliveries sampled so far.
    pub(crate) fn references(&self) -> &HeightReferences {
        &self.references
    }

    /// Two deliveries that gave different heights at one place.
    pub fn conflict(&self) -> Option<String> {
        let (s, a, b, at) = self.conflict?;
        let set = &self.sets[s].1;
        Some(overlap_message(&set[a], &set[b], at))
    }

    /// What was sampled may be used: one reference, no overlap.
    pub fn check(&self) -> Result<HeightReference, String> {
        let reference = self.references.for_calculation()?;
        match self.conflict() {
            Some(why) => Err(why),
            None => Ok(reference),
        }
    }

    fn used(&self) -> impl Iterator<Item = &Delivery> {
        self.used.iter().map(|&(s, i)| &self.sets[s].1[i])
    }

    /// The deliveries sampled so far, else all of them.
    fn shown(&self) -> Vec<&Delivery> {
        let shown: Vec<&Delivery> = self.used().collect();
        if shown.is_empty() { self.sets.iter().flat_map(|(_, d)| d).collect() } else { shown }
    }

    /// Their names: `Inmeting R1 + Weg`.
    pub fn names(&self) -> String {
        self.shown().iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(" + ")
    }

    pub fn label(&self) -> String {
        let triangles: usize = self.shown().iter().map(|d| d.tin.triangles.len()).sum();
        t!("terrein {} (TIN, {} driehoeken)", "terrain {} (TIN, {} triangles)", self.names(), triangles)
    }

    /// The deliveries of the first status under `footprint` as one
    /// surface, for an exact volume. They take part like samples. Two that
    /// overlap there give none: with different heights that is a conflict,
    /// with equal ones the volume would count the area twice.
    pub fn surface_under(&mut self, footprint: &Tin) -> Option<Tin> {
        if self.conflict.is_some() {
            return None;
        }
        let set = self.sets.first()?;
        let under: Vec<usize> = (0..set.1.len()).filter(|&i| surfaces_overlap(footprint, &set.1[i].tin)).collect();
        for &i in &under {
            self.used.insert((0, i));
            self.references.add(set.1[i].tin.reference.clone());
        }
        for (n, &i) in under.iter().enumerate() {
            for &j in &under[n + 1..] {
                let (a, b) = (&set.1[i].tin, &set.1[j].tin);
                if super::terrein::overlap_within(footprint, a, b) {
                    if let Some(at) = differ(a, b, Some(footprint.extent())) {
                        self.conflict = Some((0, i, j, at));
                    }
                    return None;
                }
            }
        }
        join(under.iter().map(|&i| &set.1[i].tin), self.references.for_calculation().ok()?)
    }
}

/// Several triangulations as one, with the reference they share.
fn join<'a>(tins: impl Iterator<Item = &'a Tin>, reference: HeightReference) -> Option<Tin> {
    let faces: Vec<[P3; 3]> = tins.flat_map(|t| (0..t.triangles.len()).map(move |i| t.corners(i))).collect();
    let mut tin = Tin::from_faces(&faces)?;
    tin.reference = reference;
    Some(tin)
}

/// Where a tool that takes a whole terrain looks.
pub enum Scope<'a> {
    /// Every current delivery of the status.
    All,
    /// The deliveries with a face among these (a selection).
    Faces(&'a HashSet<Handle>),
    /// The deliveries that reach into this box (drawing units).
    Area([f64; 4]),
}

/// The ground of one status as one surface, for a tool that takes a whole
/// terrain: the current deliveries in `scope`. Two that overlap there with
/// different heights stop it, as do different height references.
pub fn surface(doc: &CadDocument, status: char, scope: Scope) -> Result<Option<Tin>, String> {
    let deliveries = match &scope {
        Scope::Faces(only) => Deliveries::read_where(doc, |e| only.contains(&e.common().handle))?,
        _ => Deliveries::read_where(doc, |e| super::terrein::terrain_status(e) == Some(status))?,
    };
    let area = match scope {
        Scope::Area(b) => Some(b),
        _ => None,
    };
    let inside = |t: &Tin| {
        area.is_none_or(|b| {
            let e = t.extent();
            e[0] <= b[2] && b[0] <= e[2] && e[1] <= b[3] && b[1] <= e[3]
        })
    };
    let chosen: Vec<&Delivery> = deliveries.all.iter().filter(|d| (d.status == status || matches!(scope, Scope::Faces(_))) && inside(&d.tin)).collect();
    let mut references = HeightReferences::default();
    for d in &chosen {
        references.add(d.tin.reference.clone());
    }
    let reference = references.for_calculation()?;
    for (i, a) in chosen.iter().enumerate() {
        for b in &chosen[i + 1..] {
            if let Some(at) = differ(&a.tin, &b.tin, area) {
                return Err(overlap_message(a, b, at));
            }
        }
    }
    Ok(join(chosen.iter().map(|d| &d.tin), reference))
}

/// A place where two triangulations overlap with different heights,
/// within `area` when given.
pub(crate) fn differ(a: &Tin, b: &Tin, area: Option<[f64; 4]>) -> Option<XY> {
    let [ax, ay, ar, at] = a.extent();
    let [bx, by, br, bt] = b.extent();
    if ax >= br || bx >= ar || ay >= bt || by >= at {
        return None;
    }
    // The tolerance in drawing units follows the size of the terrain.
    let f = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    let tolerance = SAME_HEIGHT_M * f;
    let mut found = None;
    super::terrein::overlay(a, b, |piece, ta, tb| {
        if found.is_some() {
            return;
        }
        let (pa, pb) = (Plane::of(a.corners(ta)), Plane::of(b.corners(tb)));
        let (_, c) = super::terrein::area_centroid(piece);
        let within = area.is_none_or(|r| c[0] >= r[0] && c[0] <= r[2] && c[1] >= r[1] && c[1] <= r[3]);
        if within && piece.iter().any(|p| (pa.z(*p) - pb.z(*p)).abs() > tolerance) {
            found = Some(c);
        }
    });
    found
}

// ── A revision replaces its predecessor ─────────────────────────────────────

/// The status of a layer name, swapped: `B-XX-OG-TRIANGULATIE-G` and
/// `V-XX-OG-TRIANGULATIE-G`.
fn with_status(layer: &str, status: char) -> String {
    let mut chars = layer.chars();
    chars.next();
    format!("{status}{}", chars.as_str())
}

/// The objects of a delivery: its meshes or faces and its outlines.
fn objects<'a>(doc: &'a CadDocument, d: &Delivery) -> Vec<&'a EntityType> {
    let groups = TerrainGroups::new(doc);
    let id = d.id.as_deref();
    doc.model_space_entities()
        .filter(|e| {
            let layer = &e.common().layer;
            let terrain = layer.contains("-OG-TRIANGULATIE-") || layer.contains("-OG-GRENS-");
            terrain && (d.faces.contains(&e.common().handle)
                || (!matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) && match id {
                    Some(id) => crate::object_data::value(e, super::terrein::TERRAIN_ID) == Some(id),
                    None => groups.key(e) == d.key,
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

/// Write changed objects of earlier imports in one undo step: their own
/// layers and those they move to are unlocked for the change and locked
/// again as they were.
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
            layers.moved(&e.common().layer, e.common().handle);
        }
        bridge::update_entities(label, changed)
    })
}

/// What a designer asked to be replaced, checked before anything is drawn.
pub(crate) struct Replacement {
    old: Vec<(String, Option<String>, String)>,
}

impl Replacement {
    /// `VERVANGT=` of an import, checked before anything is drawn: only new
    /// existing ground (status B) replaces a survey.
    pub(crate) fn before_import(what: Option<&str>, status: crate::nlcs::Status) -> Result<Option<Replacement>, String> {
        let Some(what) = what else { return Ok(None) };
        if status != crate::nlcs::Status::B {
            return Err(tr(
                "VERVANGT: alleen een bestaand terrein (STATUS=B) vervangt een meting",
                "VERVANGT: only existing ground (STATUS=B) replaces a survey",
            ).into());
        }
        Replacement::plan(&super::document(&["tin"], &[])?, what).map(Some)
    }

    /// `VERVANGT=<name or handle>[;…]`: current deliveries of status B.
    pub(crate) fn plan(doc: &CadDocument, what: &str) -> Result<Replacement, String> {
        let deliveries = Deliveries::read(doc)?;
        let mut old = Vec::new();
        for part in what.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let d = deliveries.find(doc, part)?;
            if d.superseded() {
                return Err(t!(
                    "{} is al vervangen door '{}'.",
                    "{} has already been replaced by '{}'.",
                    d.label(),
                    d.replaced_by.as_deref().unwrap_or_default()
                ));
            }
            if d.status != 'B' {
                return Err(t!(
                    "{} is geen bestaand terrein (B): alleen een meting kan worden vervangen.",
                    "{} is not existing ground (B): only a survey can be replaced.",
                    d.label()
                ));
            }
            old.push((d.key.clone(), d.id.clone(), d.name.clone()));
        }
        if old.is_empty() {
            return Err(tr("VERVANGT: geef het terrein dat wordt vervangen (naam of handle)", "VERVANGT: give the terrain being replaced (name or handle)").into());
        }
        Ok(Replacement { old })
    }

    /// Mark the delivery of `new` (any of its handles) as the revision:
    /// inside the caller's undo step.
    pub(crate) fn apply(&self, label: &str, new: &[Handle]) -> Result<String, String> {
        let doc = super::document_without_selection(&["tin"], new)?;
        let deliveries = Deliveries::read(&doc)?;
        let successor = new
            .iter()
            .find_map(|h| deliveries.all.iter().find(|d| d.faces.contains(h)))
            .ok_or(tr("het nieuwe terrein is niet gevonden", "the new terrain was not found"))?;
        let olds: Vec<&Delivery> = self
            .old
            .iter()
            .map(|(key, id, name)| {
                deliveries
                    .all
                    .iter()
                    .find(|d| &d.key == key || (id.is_some() && &d.id == id))
                    .ok_or_else(|| t!("het terrein '{}' is niet meer in de tekening", "the terrain '{}' is no longer in the drawing", name))
            })
            .collect::<Result<_, _>>()?;
        if olds.iter().any(|d| d.key == successor.key) {
            return Err(tr("een terrein kan zichzelf niet vervangen", "a terrain cannot replace itself").into());
        }
        let successor_id = successor.id.clone().unwrap_or_else(|| handle_text(successor.first));
        let mut changed = Vec::new();
        let mut from = Vec::new();
        for d in &olds {
            for e in objects(&doc, d) {
                let mut e = e.clone();
                from.push(e.common().layer.clone());
                e.common_mut().layer = with_status(&e.common().layer, 'V');
                edit(&mut e, &[REPLACED_BY, REPLACED_BY_ID], &[(REPLACED_BY, successor.name.clone()), (REPLACED_BY_ID, successor_id.clone())]);
                changed.push(e);
            }
        }
        let names: Vec<String> = olds.iter().map(|d| d.name.clone()).collect();
        let ids: Vec<String> = olds.iter().map(|d| d.id.clone().unwrap_or_else(|| handle_text(d.first))).collect();
        for e in objects(&doc, successor) {
            let mut e = e.clone();
            from.push(e.common().layer.clone());
            edit(&mut e, &[REPLACES, REPLACES_ID], &[(REPLACES, names.join("; ")), (REPLACES_ID, ids.join("; "))]);
            changed.push(e);
        }
        update(label, changed, &from)?;
        super::api::note("vervangen", olds.iter().map(|d| d.label()).collect::<Vec<_>>());
        Ok(t!(
            "{} vervangt {}; de oude meting staat op de V-lagen en telt niet meer mee.",
            "{} replaces {}; the old survey is on the V layers and no longer counts.",
            successor.label(),
            olds.iter().map(|d| d.label()).collect::<Vec<_>>().join(", ")
        ))
    }
}

/// `CIV_TERRAIN_REVISION TERREIN=<new> VERVANGT=<old>`: mark an imported
/// terrain as the revision of another, in one undo step.
pub fn revise(terrain: &str, replaces: &str) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let new = deliveries.find(&doc, terrain)?;
    if new.status != 'B' {
        return Err(t!("{} is geen bestaand terrein (B).", "{} is not existing ground (B).", new.label()));
    }
    let first = new.first;
    let plan = Replacement::plan(&doc, replaces)?;
    let label = tr("Terreinrevisie", "Terrain revision");
    bridge::with_import_undo(label, || plan.apply(label, &[first]))
}

/// `CIV_TERRAIN_REVISION HERSTEL=<old>`: a superseded terrain is current
/// again, and its successor no longer records it. One undo step.
pub fn restore(terrain: &str) -> Result<String, String> {
    let doc = super::document(&["tin"], &[])?;
    let deliveries = Deliveries::read(&doc)?;
    let old = deliveries.find(&doc, terrain)?;
    if !old.superseded() {
        return Err(t!("{} is niet vervangen.", "{} has not been replaced.", old.label()));
    }
    let old_id = old.id.clone().unwrap_or_else(|| handle_text(old.first));
    let mut changed = Vec::new();
    let mut from = Vec::new();
    for e in objects(&doc, old) {
        let mut e = e.clone();
        from.push(e.common().layer.clone());
        e.common_mut().layer = with_status(&e.common().layer, 'B');
        edit(&mut e, &[REPLACED_BY, REPLACED_BY_ID], &[]);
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
        for e in objects(&doc, s) {
            let mut e = e.clone();
            from.push(e.common().layer.clone());
            edit(&mut e, &[REPLACES, REPLACES_ID], &set);
            changed.push(e);
        }
    }
    let label = tr("Terrein weer actueel", "Terrain current again");
    bridge::with_import_undo(label, || update(label, changed, &from))?;
    Ok(t!(
        "{} is weer actueel{}.",
        "{} is current again{}.",
        old.label(),
        successor.map(|s| t!(" naast {}", " beside {}", s.label())).unwrap_or_default()
    ))
}

/// The end of an import's message: what it replaced, and any survey it
/// still overlaps without replacing it.
pub(crate) fn after_import(replaced: Option<String>, new: &[Handle]) -> String {
    replaced.into_iter().chain(overlap_note(new)).map(|n| format!(" {n}")).collect()
}

/// After an import: the current deliveries of the same status that the
/// new terrain overlaps, and how to mark it as their revision.
pub(crate) fn overlap_note(new: &[Handle]) -> Option<String> {
    let doc = super::document_without_selection(&["tin"], new).ok()?;
    let deliveries = Deliveries::read(&doc).ok()?;
    let mine: Vec<&Delivery> = deliveries.all.iter().filter(|d| d.faces.iter().any(|h| new.contains(h)) && d.status == 'B').collect();
    let mut lines = Vec::new();
    let mut found = Vec::new();
    for n in &mine {
        for o in deliveries.current('B').filter(|o| o.key != n.key && !mine.iter().any(|m| m.key == o.key)) {
            if surfaces_overlap(&n.tin, &o.tin) {
                found.push(serde_json::json!({"terrein": n.name, "handle": handle_text(n.first), "overlapt": o.name, "overlapt_handle": handle_text(o.first)}));
                lines.push(t!(
                    "{} overlapt {}. Is het een revisie? CIV_TERRAIN_REVISION TERREIN={} VERVANGT={} (of lees het in met VERVANGT=).",
                    "{} overlaps {}. Is it a revision? CIV_TERRAIN_REVISION TERREIN={} VERVANGT={} (or import it with VERVANGT=).",
                    n.label(),
                    o.label(),
                    handle_text(n.first),
                    handle_text(o.first)
                ));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    super::api::note("overlapt", found);
    Some(lines.join(" "))
}

/// For an import dialog: the current deliveries of status B that the
/// new surfaces overlap, with whether name and extent match (a likely
/// revision). Surfaces in drawing coordinates.
pub(crate) fn candidates(doc: &CadDocument, new: &[(String, Tin)]) -> Vec<(Handle, String, bool)> {
    let Ok(deliveries) = Deliveries::read(doc) else { return Vec::new() };
    let mut out: Vec<(Handle, String, bool)> = Vec::new();
    for d in deliveries.current('B') {
        let hits: Vec<&(String, Tin)> = new.iter().filter(|(_, t)| surfaces_overlap(t, &d.tin)).collect();
        if hits.is_empty() {
            continue;
        }
        let alike = hits.iter().any(|(name, t)| same_name(name, &d.name) && same_extent(t.extent(), d.tin.extent()));
        out.push((d.first, d.label(), alike));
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

/// For `CIV_INFO`: every delivery and the overlaps among current ones.
pub(crate) fn info(doc: &CadDocument) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let Ok(deliveries) = Deliveries::read(doc) else { return (Vec::new(), Vec::new()) };
    let list = deliveries
        .all
        .iter()
        .filter(|d| d.status == 'B' || d.superseded())
        .map(|d| {
            let mut v = serde_json::json!({
                "naam": d.name, "bron": d.source, "handle": handle_text(d.first),
                "status": if d.superseded() { "vervangen" } else { "actueel" },
                "driehoeken": d.tin.triangles.len(),
            });
            if let Some(n) = &d.replaced_by {
                v["vervangen_door"] = n.clone().into();
            }
            if let Some(n) = &d.replaces {
                v["vervangt"] = n.clone().into();
            }
            v
        })
        .collect();
    let overlaps = deliveries
        .overlaps('B')
        .into_iter()
        .filter_map(|(a, b)| differ(&a.tin, &b.tin, None).map(|at| serde_json::json!({"a": a.label(), "b": b.label(), "bij": place(at)})))
        .collect();
    (list, overlaps)
}

