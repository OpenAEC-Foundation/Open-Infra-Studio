use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::CadDocument;
use serde::Serialize;
use uuid::Uuid;

use super::ground::{self, Foot, Ground, Level, Under};
use super::kinds::{Kind, Kinds, Section};
use super::place::status_of;
use super::reconcile::{Finding, Report};
use super::record::{Layer, Record, Status, Target, Value};
use super::shape::Geometry;
use super::views::{self, Shown};
use crate::datum::Datum;
use crate::gis::crs::XY;
use crate::lang::tr;

pub const CHAMBER: &str = "manhole";
pub const DEPTH: &str = "depth";
const COVER: &str = "cover_level";
const BASE: &str = "invert_level";
const PIPE_END_REACH_M: f64 = 5.0;
const COVER_GROUND_REACH_M: f64 = 2.0;
const BASE_ABOVE_PIPE_M: f64 = 1.0;
const FLOW: &str = "flow";
const BY_GRAVITY: &str = "gravity";
const RISE_M: f64 = 0.01;
const NAMED_IN_REPORT: usize = 10;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "conflict")]
pub enum Conflict {
    CoverBelowPipe { pipe: Uuid, pipe_source: Option<String>, invert: f64, cover: f64 },
    BaseAboveCover { base: f64, cover: f64 },
    BaseAbovePipe { pipe: Uuid, pipe_source: Option<String>, invert: f64, base: f64 },
    CoverOffGround { ground: f64, cover: f64 },
    RisesDownstream { start: f64, end: f64 },
}

impl Conflict {
    pub fn says(&self) -> String {
        let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
        let m = |v: &f64| format!("{} m", views::fixed(*v, 3, language));
        match self {
            Conflict::CoverBelowPipe { pipe, pipe_source, invert, cover } => format!(
                "{} {} {} {} {} {}",
                tr("deksel", "cover"),
                m(cover),
                tr("onder de b.o.b.", "below the invert"),
                m(invert),
                tr("van leiding", "of pipe"),
                pipe_source.clone().unwrap_or_else(|| pipe.to_string())
            ),
            Conflict::BaseAbovePipe { pipe, pipe_source, invert, base } => format!(
                "{} {} {} {} {} {}",
                tr("bodem", "base"),
                m(base),
                tr("boven de b.o.b.", "above the invert"),
                m(invert),
                tr("van leiding", "of pipe"),
                pipe_source.clone().unwrap_or_else(|| pipe.to_string())
            ),
            Conflict::BaseAboveCover { base, cover } => format!("{} {} {} {}", tr("bodem", "base"), m(base), tr("boven het deksel", "above the cover"), m(cover)),
            Conflict::RisesDownstream { start, end } => format!("{} {} {} {} {}", tr("vrijverval, maar de b.o.b. stijgt van", "gravity, but the invert rises from"), m(start), tr("naar", "to"), m(end), tr("stroomafwaarts", "downstream")),
            Conflict::CoverOffGround { ground, cover } => format!("{} {}, {} {}", tr("deksel", "cover"), m(cover), tr("bestaand maaiveld", "existing ground"), m(ground)),
        }
    }

    fn involves(&self, among: &HashSet<Uuid>) -> bool {
        matches!(self, Conflict::CoverBelowPipe { pipe, .. } | Conflict::BaseAbovePipe { pipe, .. } if among.contains(pipe))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Marked {
    pub thing: Uuid,
    pub source: Option<String>,
    pub conflicts: Vec<Conflict>,
}

type Stated = Option<(f64, Option<Datum>)>;

#[derive(Clone)]
struct PipeEnds {
    pipe: Uuid,
    source: Option<String>,
    ends: [(XY, Stated); 2],
}

fn source_of(r: &Record) -> Option<String> {
    r.origin.as_ref().and_then(|o| o.source.clone())
}

fn pipe_ends<'a>(shown: &'a [Shown], kinds: &Kinds) -> HashMap<&'a str, Vec<PipeEnds>> {
    let mut by_chamber: HashMap<&str, Vec<PipeEnds>> = HashMap::new();
    for s in shown {
        let Some(kind) = kinds.get(&s.record.kind) else { continue };
        let Some(Section::LineCircle { invert: Some(invert), .. }) = &kind.section else { continue };
        let (Geometry::Lines(lines), [at_start, at_end]) = (&s.geometry, invert.as_slice()) else { continue };
        let (Some(first), Some(last)) = (lines.first().and_then(|l| l.first()), lines.last().and_then(|l| l.last())) else { continue };
        if status_of(&s.record) == Status::Removed {
            continue;
        }
        let level = |name: &str| s.record.value(kind, name).number();
        let pipe = PipeEnds { pipe: s.id, source: source_of(&s.record), ends: [([first[0], first[1]], level(at_start)), ([last[0], last[1]], level(at_end))] };
        for (role, target) in &s.record.relations {
            if let (Target::Source(chamber), true) = (target, kind.relations.get(role).is_some_and(|to| to == CHAMBER)) {
                by_chamber.entry(chamber.as_str()).or_default().push(pipe.clone());
            }
        }
    }
    by_chamber
}

fn against_ground(kind: &Kind, r: &Record, at: XY, ground: &Ground) -> Option<Conflict> {
    let as_built = !matches!(status_of(r), Status::Planned | Status::UnderConstruction | Status::Removed | Status::Temporary) && r.layer_of(COVER) != Some(Layer::Designed);
    let (cover, datum) = r.value(kind, COVER).number()?;
    if !as_built || !matches!(ground.level(datum), Level::At(_)) {
        return None;
    }
    let ground = ground.at(at)?;
    ((cover - ground).abs() > COVER_GROUND_REACH_M).then_some(Conflict::CoverOffGround { ground, cover })
}

fn rising_pipes(shown: &[Shown], kinds: &Kinds) -> BTreeMap<Uuid, Marked> {
    let mut found = BTreeMap::new();
    for s in shown {
        let Some(kind) = kinds.get(&s.record.kind) else { continue };
        let Some(Section::LineCircle { invert: Some(invert), .. }) = &kind.section else { continue };
        let [at_start, at_end] = invert.as_slice() else { continue };
        if status_of(&s.record) == Status::Removed || !matches!(s.record.value(kind, FLOW), Value::Text(t) if t == BY_GRAVITY) {
            continue;
        }
        let (Some((start, of)), Some((end, datum))) = (s.record.value(kind, at_start).number(), s.record.value(kind, at_end).number()) else { continue };
        if of == datum && end - start > RISE_M {
            found.insert(s.id, Marked { thing: s.id, source: source_of(&s.record), conflicts: vec![Conflict::RisesDownstream { start, end }] });
        }
    }
    found
}

pub fn conflicts(doc: &CadDocument, shown: &[Shown], kinds: &Kinds, unit_factor: f64) -> BTreeMap<Uuid, Marked> {
    let chambers: Vec<(&Shown, &Kind, XY)> = shown
        .iter()
        .filter_map(|s| {
            let kind = kinds.get(&s.record.kind).filter(|k| k.kind == CHAMBER)?;
            let Geometry::Point(p) = &s.geometry else { return None };
            (status_of(&s.record) != Status::Removed).then_some((s, kind, [p[0], p[1]]))
        })
        .collect();
    let mut found = rising_pipes(shown, kinds);
    if chambers.is_empty() {
        return found;
    }
    let ground = Ground::read(doc, unit_factor).ok().flatten();
    let pipes = pipe_ends(shown, kinds);
    for (s, kind, at) in chambers {
        let r = &s.record;
        let source = source_of(r);
        let mut conflicts = Vec::new();
        let cover = r.value(kind, COVER).number();
        let base = r.value(kind, BASE).number();
        if let (Some((cover, datum)), Some((base, of))) = (cover, base) {
            if of == datum && base > cover {
                conflicts.push(Conflict::BaseAboveCover { base, cover });
            }
        }
        let mut highest_below_base: Option<(&PipeEnds, f64)> = None;
        let mut base_meets_a_pipe = false;
        for pipe in source.as_deref().and_then(|id| pipes.get(id)).into_iter().flatten() {
            let away = |end: XY| (end[0] - at[0]).hypot(end[1] - at[1]);
            let Some((end, level)) = pipe.ends.iter().min_by(|a, b| away(a.0).total_cmp(&away(b.0))) else { continue };
            if away(*end) > PIPE_END_REACH_M * unit_factor {
                continue;
            }
            let Some((invert, of)) = *level else { continue };
            if let Some((cover, _)) = cover.filter(|(cover, datum)| *datum == of && invert > *cover) {
                conflicts.push(Conflict::CoverBelowPipe { pipe: pipe.pipe, pipe_source: pipe.source.clone(), invert, cover });
            }
            match base.filter(|(_, datum)| *datum == of) {
                Some((base, _)) if base - invert > BASE_ABOVE_PIPE_M => {
                    if highest_below_base.is_none_or(|(_, highest)| invert > highest) {
                        highest_below_base = Some((pipe, invert));
                    }
                }
                Some(_) => base_meets_a_pipe = true,
                None => {}
            }
        }
        if let (Some((pipe, invert)), Some((base, _)), false) = (highest_below_base, base, base_meets_a_pipe) {
            conflicts.push(Conflict::BaseAbovePipe { pipe: pipe.pipe, pipe_source: pipe.source.clone(), invert, base });
        }
        conflicts.extend(ground.as_ref().and_then(|g| against_ground(kind, r, at, g)));
        if !conflicts.is_empty() {
            found.insert(s.id, Marked { thing: s.id, source, conflicts });
        }
    }
    found
}

pub fn stands_on_ground(kind: &Kind) -> bool {
    matches!(kind.section, Some(Section::AreaExtrusion { base: Some(_), .. }))
}

pub fn on_part_ground(shown: &[Shown], kinds: &Kinds, ground: &Ground) -> BTreeMap<Uuid, Option<String>> {
    shown
        .iter()
        .filter(|s| matches!(s.geometry, Geometry::Areas(_)))
        .filter(|s| {
            let Some(kind) = kinds.get(&s.record.kind) else { return false };
            let Some(Section::AreaExtrusion { bottom, top, base: Some(base) }) = &kind.section else { return false };
            let foot = ground::foot(kind, &s.record, Some(bottom.as_str()), Some(top.as_str()), Some(*base), ground.datum, Some(ground), &ground::plan_of(&s.geometry));
            matches!(foot, Ok(Foot::Ground(_, Under::Part)))
        })
        .map(|s| (s.id, source_of(&s.record)))
        .collect()
}

pub fn says_part_ground(part: &BTreeMap<Uuid, Option<String>>) -> String {
    let mut named: Vec<String> = part.iter().take(NAMED_IN_REPORT).map(|(id, source)| source.clone().unwrap_or_else(|| id.to_string())).collect();
    if part.len() > NAMED_IN_REPORT {
        named.push(format!("{} {} {}", tr("en nog", "and"), part.len() - NAMED_IN_REPORT, tr("andere", "more")));
    }
    format!(
        "{} {}: {}",
        part.len(),
        tr("object(en) staan op maaiveld dat maar onder een deel ervan bekend is", "thing(s) stand on ground known under part of them"),
        named.join(", ")
    )
}

pub fn mark(report: &mut Report, doc: &CadDocument, kinds: &Kinds, unit_factor: f64) {
    let shown = views::things(doc);
    let mut found = conflicts(doc, &shown, kinds, unit_factor);
    let standing = shown.iter().any(|s| kinds.get(&s.record.kind).is_some_and(stands_on_ground));
    let ground = if standing { Ground::read(doc, unit_factor).ok().flatten() } else { None };
    let part = ground.map(|g| on_part_ground(&shown, kinds, &g)).unwrap_or_default();
    for t in &mut report.things {
        if let Some(marked) = found.remove(&t.id) {
            t.findings.push(Finding::LevelsConflict { conflicts: marked.conflicts });
            *report.counts.entry("levels_conflict".into()).or_default() += 1;
        }
        if part.contains_key(&t.id) {
            t.findings.push(Finding::GroundUnderPart);
            *report.counts.entry("ground_under_part".into()).or_default() += 1;
        }
    }
}

pub fn brought_by(doc: &CadDocument, kinds: &Kinds, unit_factor: f64, placed: &HashSet<Uuid>) -> Vec<Marked> {
    let mut out: Vec<Marked> = conflicts(doc, &views::things(doc), kinds, unit_factor)
        .into_values()
        .filter(|m| placed.contains(&m.thing) || m.conflicts.iter().any(|c| c.involves(placed)))
        .collect();
    out.sort_by(|a, b| a.source.cmp(&b.source).then(a.thing.cmp(&b.thing)));
    out
}

pub fn says(marked: &[Marked]) -> String {
    let mut named: Vec<String> = marked
        .iter()
        .take(NAMED_IN_REPORT)
        .map(|m| format!("{} ({})", m.source.clone().unwrap_or_else(|| m.thing.to_string()), m.conflicts.iter().map(Conflict::says).collect::<Vec<_>>().join(", ")))
        .collect();
    if marked.len() > NAMED_IN_REPORT {
        named.push(format!("{} {} {}", tr("en nog", "and"), marked.len() - NAMED_IN_REPORT, tr("andere", "more")));
    }
    format!(
        "{} {}: {}",
        marked.len(),
        tr("put(ten) of leiding(en) gemarkeerd omdat de hoogtes elkaar tegenspreken; de getallen van de leverancier zijn niet veranderd", "manhole(s) or pipe(s) marked because their levels contradict each other; the supplier's numbers are unchanged"),
        named.join(", ")
    )
}
