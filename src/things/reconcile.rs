use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde::Serialize;
use uuid::Uuid;

use super::journal::Checkpoint;
use super::levels::Conflict;
use super::record::{Layer, Read, Record, Status, Value};
use super::shape::{self, Ring};
use crate::identity::{self, Identities, State};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Binding {
    pub property: String,
    pub placeholder: f64,
    pub scale: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "what")]
pub enum Finding {
    ShapeEdited { layer: Layer, ask: bool },
    BoundEdited { property: String, old: Option<f64>, new: f64, layer: Layer, ask: bool },
    Copy { from: Uuid },
    LooseHole { from: Uuid },
    Split { from: Uuid },
    Removed,
    Exploded { parts: Vec<u32> },
    InvalidShape { holes_without_outer: Vec<u32> },
    Unfinished { rev: u32, checkpoint: u32 },
    Behind { rev: u32, checkpoint: u32 },
    Arrived { originals_here: bool },
    Newer { mark: String },
    Broken { why: String },
    LevelsConflict { conflicts: Vec<Conflict> },
    GroundUnderPart,
}

#[derive(Clone, Debug, Serialize)]
pub struct Part {
    pub handle: String,
    pub part: u32,
    pub ring: Option<Ring>,
    pub entity: String,
    pub layer: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Thing {
    pub id: Uuid,
    pub kind: String,
    pub rev: u32,
    pub record: Option<Record>,
    pub parts: Vec<Part>,
    pub views: Vec<String>,
    pub fp_ok: bool,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub things: Vec<Thing>,
    pub checkpoint: usize,
    pub unchanged: usize,
    pub asks: usize,
    pub counts: BTreeMap<String, usize>,
}

struct Member<'a> {
    handle: Handle,
    entity: &'a EntityType,
    part: u32,
}

pub fn handle_text(h: Handle) -> String {
    format!("{:X}", h.value())
}

pub fn index(doc: &CadDocument) -> HashMap<Uuid, Vec<Handle>> {
    let ids = Identities::read(doc, Uuid::nil());
    let mut index: HashMap<Uuid, Vec<Handle>> = HashMap::new();
    for e in doc.entities() {
        let h = e.common().handle;
        if let Some((thing, _)) = identity::view_of(e) {
            index.entry(thing).or_default().push(h);
        } else if e.common().extended_data.get_record(super::record::APP).is_some() {
            index.entry(ids.get(h).object).or_default().push(h);
        }
    }
    index
}

pub fn reconcile(doc: &CadDocument, checkpoint: &Checkpoint, binds: &HashMap<String, Binding>, deliveries: &HashSet<Uuid>) -> Report {
    reconcile_only(doc, checkpoint, binds, deliveries, None)
}

pub fn reconcile_only(doc: &CadDocument, checkpoint: &Checkpoint, binds: &HashMap<String, Binding>, deliveries: &HashSet<Uuid>, only: Option<&HashSet<Uuid>>) -> Report {
    let wanted = |id: &Uuid| only.is_none_or(|o| o.contains(id));
    let ids = Identities::read(doc, Uuid::nil());
    let mut groups: BTreeMap<Uuid, (State, Vec<Member>, Option<Read>)> = BTreeMap::new();
    let mut views: HashMap<Uuid, Vec<Handle>> = HashMap::new();
    for e in doc.entities() {
        let h = e.common().handle;
        if let Some((thing, _)) = identity::view_of(e) {
            if wanted(&thing) {
                views.entry(thing).or_default().push(h);
            }
            continue;
        }
        let Some(r) = e.common().extended_data.get_record(super::record::APP) else { continue };
        let id = ids.get(h);
        let g = groups.entry(id.object).or_insert_with(|| (id.state, Vec::new(), None));
        if g.2.is_none() {
            g.2 = Some(Record::decode(r));
        }
        g.1.push(Member { handle: h, entity: e, part: id.part });
    }
    let mut report = Report { checkpoint: checkpoint.things.len(), ..Default::default() };
    let original_intact: HashMap<Uuid, bool> = groups
        .iter()
        .filter(|(_, (state, ..))| *state == State::Stored)
        .map(|(id, (_, members, read))| (*id, matches!(read, Some(Read::Thing(r)) if fp(members) == r.fp && !members.iter().any(|m| ids.exploded(m.handle)))))
        .collect();
    let handles: HashMap<Uuid, usize> = groups.iter().filter(|(_, (state, ..))| *state == State::Stored).map(|(id, (_, members, _))| (*id, members.len())).collect();
    let mut present = HashSet::new();
    for (object, (state, mut members, read)) in groups {
        if !wanted(&object) {
            continue;
        }
        members.sort_by_key(|m| (m.part, m.handle.value()));
        let mut findings = Vec::new();
        let parts = members
            .iter()
            .map(|m| Part { handle: handle_text(m.handle), part: m.part, ring: identity::ring_of(m.entity), entity: kind_name(m.entity), layer: m.entity.common().layer.clone() })
            .collect::<Vec<_>>();
        let record = match read {
            Some(Read::Thing(r)) => Some(r),
            Some(Read::Newer(mark)) => {
                findings.push(Finding::Newer { mark });
                None
            }
            Some(Read::Broken(why)) => {
                findings.push(Finding::Broken { why });
                None
            }
            None => None,
        };
        let now = fp(&members);
        let fp_ok = record.as_ref().is_some_and(|r| r.fp == now);
        if !matches!(state, State::Copy(_)) {
            present.insert(object);
        }
        if let State::Copy(from) = state {
            let has_body = parts.iter().any(|p| !matches!(p.ring, Some(Ring::Hole(_))));
            if !has_body {
                findings.push(Finding::LooseHole { from });
            } else if members.iter().any(|m| identity::copied_from(m.entity) == Some(from)) || (original_intact.get(&from) == Some(&true) && handles.get(&from) == Some(&members.len())) {
                findings.push(Finding::Copy { from });
                if let Some(r) = &record {
                    findings.extend(bound_edited(binds, r, &members).map(|(finding, _)| finding));
                }
            } else {
                findings.push(Finding::Split { from });
            }
        } else if let Some(r) = &record {
            match checkpoint.things.get(&object) {
                Some((rev, _)) if r.rev > *rev => findings.push(Finding::Unfinished { rev: r.rev, checkpoint: *rev }),
                Some((rev, _)) if r.rev < *rev => findings.push(Finding::Behind { rev: r.rev, checkpoint: *rev }),
                Some(_) => {}
                None => findings.push(Finding::Arrived { originals_here: r.origin.as_ref().is_some_and(|o| deliveries.contains(&o.delivery)) }),
            }
            let exploded: Vec<u32> = {
                let mut p: Vec<u32> = members.iter().filter(|m| ids.exploded(m.handle)).map(|m| m.part).collect();
                p.dedup();
                p
            };
            let outers: HashSet<u32> = parts.iter().filter(|p| p.ring == Some(Ring::Outer)).map(|p| p.part).collect();
            let orphans: Vec<u32> = parts.iter().filter_map(|p| match p.ring {
                Some(Ring::Hole(of)) if !outers.contains(&of) => Some(p.part),
                _ => None,
            }).collect();
            if !exploded.is_empty() {
                findings.push(Finding::Exploded { parts: exploded });
            } else if !orphans.is_empty() {
                findings.push(Finding::InvalidShape { holes_without_outer: orphans });
            } else if !fp_ok {
                let designed = designed_shape(r);
                let mut shape_edited = true;
                if let Some((finding, still)) = bound_edited(binds, r, &members) {
                    findings.push(finding);
                    shape_edited = still;
                }
                if shape_edited {
                    findings.push(Finding::ShapeEdited { layer: if designed { Layer::Designed } else { Layer::Corrected }, ask: !designed });
                }
            }
        }
        let (kind, rev) = record.as_ref().map_or_else(|| (checkpoint.kind_of(&object).unwrap_or("").to_string(), 0), |r| (r.kind.clone(), r.rev));
        let mut view_handles: Vec<String> = views.remove(&object).unwrap_or_default().into_iter().map(handle_text).collect();
        view_handles.sort();
        report.things.push(Thing { id: object, kind, rev, record, parts, views: view_handles, fp_ok, findings });
    }
    for (id, _) in &checkpoint.things {
        if !present.contains(id) && wanted(id) {
            report.things.push(Thing { id: *id, kind: checkpoint.kind_of(id).unwrap_or("").to_string(), rev: 0, record: None, parts: Vec::new(), views: views.remove(id).unwrap_or_default().into_iter().map(handle_text).collect(), fp_ok: false, findings: vec![Finding::Removed] });
        }
    }
    for t in &report.things {
        if t.findings.is_empty() {
            report.unchanged += 1;
        }
        for f in &t.findings {
            let name = serde_json::to_value(f).ok().and_then(|v| v["what"].as_str().map(str::to_string)).unwrap_or_default();
            *report.counts.entry(name).or_default() += 1;
            if asks(f) {
                report.asks += 1;
            }
        }
    }
    report
}

fn asks(f: &Finding) -> bool {
    match f {
        Finding::ShapeEdited { ask, .. } | Finding::BoundEdited { ask, .. } => *ask,
        Finding::Removed | Finding::Exploded { .. } | Finding::InvalidShape { .. } | Finding::Copy { .. } | Finding::Split { .. } => true,
        _ => false,
    }
}

fn bound_edited(binds: &HashMap<String, Binding>, r: &Record, members: &[Member]) -> Option<(Finding, bool)> {
    let (bind, [only]) = (binds.get(&r.kind)?, members) else { return None };
    let radius = shape::radius(only.entity)?;
    let old = match r.effective(&bind.property) {
        Some(Value::Number(n)) => Some(*n),
        _ => None,
    };
    let expected = old.filter(|d| *d > 0.0).map_or(bind.placeholder, |d| d / 2.0) * bind.scale;
    if (radius - expected).abs() <= 1e-6 {
        return None;
    }
    let layer = match r.layer_of(&bind.property) {
        Some(Layer::Designed) => Layer::Designed,
        _ => Layer::Corrected,
    };
    let mut restored = only.entity.clone();
    if let EntityType::Circle(c) = &mut restored {
        c.radius = expected;
    }
    Some((Finding::BoundEdited { property: bind.property.clone(), old, new: radius * 2.0 / bind.scale, layer, ask: layer != Layer::Designed }, shape::fingerprint([&restored]) != r.fp))
}

fn designed_shape(r: &Record) -> bool {
    r.origin.is_none() || r.layer_of(super::change::SHAPE) == Some(Layer::Designed) || r.status.iter().any(|(l, s)| *l == Layer::Designed && *s == Status::Planned)
}

fn fp(members: &[Member]) -> u64 {
    shape::fingerprint(members.iter().map(|m| m.entity))
}

fn kind_name(e: &EntityType) -> String {
    match e {
        EntityType::Circle(_) => "circle",
        EntityType::Point(_) => "point",
        EntityType::Line(_) => "line",
        EntityType::Arc(_) => "arc",
        EntityType::LwPolyline(_) => "lwpolyline",
        EntityType::Polyline2D(_) | EntityType::Polyline3D(_) | EntityType::Polyline(_) => "polyline",
        _ => "other",
    }
    .into()
}
