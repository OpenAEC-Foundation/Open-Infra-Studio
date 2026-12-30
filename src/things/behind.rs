use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::EntityType;
use uuid::Uuid;

use super::body;
use super::follow;
use super::kinds::Kinds;
use super::place;
use super::record::{self, Read, Record};
use super::shape::{self, Ring};
use super::stands::{Stands, Strays};
use super::views::{self, plan, plan::Placed};
use crate::identity;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Behind {
    pub things: BTreeSet<Uuid>,
    pub views: BTreeSet<Uuid>,
    pub drawing_changed: bool,
}

impl Behind {
    pub fn is_empty(&self) -> bool {
        self.things.is_empty() && self.views.is_empty()
    }

    pub fn extend(&mut self, other: Behind) {
        self.things.extend(other.things);
        self.views.extend(other.views);
        self.drawing_changed |= other.drawing_changed;
    }
}

#[derive(Default)]
struct Placement<'a> {
    parts: Vec<(u32, Option<Ring>, &'a EntityType)>,
    views: Vec<&'a EntityType>,
}

impl Placement<'_> {
    fn exploded(&self) -> bool {
        self.parts.iter().any(|(_, ring, e)| ring.is_some() && shape::is_fragment(e))
    }

    fn own(&self) -> Vec<(u32, Option<Ring>, &EntityType)> {
        let mut own = self.parts.clone();
        own.sort_by_key(|(part, _, e)| (*part, e.common().handle.value()));
        own.dedup_by_key(|(part, ..)| *part);
        own
    }

    fn family_left_behind(&self, thing: Uuid) -> bool {
        let named_alike = self.views.iter().all(|v| identity::view_of(v).is_some_and(|(of, _)| of == thing));
        let (own, copies) = follow::instances(thing, self.parts.iter().map(|(.., e)| *e).collect());
        if named_alike && copies.is_empty() {
            return self.left_behind();
        }
        let shared = Stands::of(thing, &own, &copies).share(self.views.iter().map(|v| (*v).clone()).collect());
        let own = own.into_iter().filter_map(|e| Some((identity::part_of(e)?.1, identity::ring_of(e), e))).collect();
        !shared.renamed.is_empty() || shared.gone.iter().any(|v| !body::is_body(v))
            || std::iter::once(own).chain(copies.into_iter().map(|(_, parts)| parts)).zip(&shared.of).any(|(parts, views)| Placement { parts, views: views.iter().collect() }.left_behind())
    }

    fn left_behind(&self) -> bool {
        if self.views.is_empty() || self.exploded() {
            return false;
        }
        let own = self.own();
        let Some(placed) = plan::placed_of(&own) else { return own.is_empty() && !self.views.iter().all(|v| body::is_body(v)) };
        let reshaped = || own.iter().find_map(|(_, _, e)| match record::of(e)? {
            Read::Thing(r) => Some(r.fp),
            _ => None,
        }).is_some_and(|written| written != shape::fingerprint(own.iter().map(|(_, _, e)| *e)));
        self.views.iter().any(|v| plan::left_behind(v, &placed) && (matches!(v, EntityType::Text(_)) || reshaped()))
    }
}

pub fn labels<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> BTreeSet<Uuid> {
    let mut placements: HashMap<Uuid, Placement> = HashMap::new();
    for e in entities {
        if let Some((thing, tag)) = identity::view_of(e) {
            if plan::followed(&tag) {
                placements.entry(thing).or_default().views.push(e);
            }
        } else if record::carried_by(e) {
            if let Some((thing, part)) = identity::part_of(e) {
                placements.entry(thing).or_default().parts.push((part, identity::ring_of(e), e));
            }
        }
    }
    bring_together(&mut placements);
    let named = |view: &EntityType| identity::view_of(view).map(|(thing, _)| thing);
    placements.into_iter().filter(|(thing, p)| p.family_left_behind(*thing)).flat_map(|(thing, p)| p.views.into_iter().filter_map(named).chain([thing]).collect::<Vec<_>>()).collect()
}

fn bring_together(placements: &mut HashMap<Uuid, Placement>) {
    let shapeless: HashSet<Uuid> = placements.iter().filter(|(_, p)| p.parts.is_empty()).map(|(thing, _)| *thing).collect();
    if shapeless.is_empty() {
        return;
    }
    let copies_of = |(thing, p): (&Uuid, &Placement)| p.parts.iter().map(|(.., e)| (identity::copy_of(*thing, e.common().handle), *thing)).filter(|(copy, _)| shapeless.contains(copy)).collect::<Vec<_>>();
    let copies: Vec<(Uuid, Uuid)> = placements.iter().flat_map(copies_of).collect();
    for (copy, original) in copies {
        let views = placements.remove(&copy).map(|p| p.views).unwrap_or_default();
        placements.entry(original).or_default().views.extend(views);
    }
    let mut strays = Strays::of(placements.values().filter(|p| p.parts.is_empty()).flat_map(|p| p.views.iter().copied()));
    if strays.is_empty() {
        return;
    }
    let mut taken = HashSet::new();
    for (thing, p) in placements.iter_mut().filter(|(_, p)| !p.parts.is_empty()) {
        let (own, copies) = follow::instances(*thing, p.parts.iter().map(|(.., e)| *e).collect());
        let theirs = strays.taken_by(&Stands::of(*thing, &own, &copies));
        taken.extend(theirs.iter().map(|view| view.common().handle));
        p.views.extend(theirs);
    }
    for p in placements.values_mut().filter(|p| p.parts.is_empty()) {
        p.views.retain(|view| !taken.contains(&view.common().handle));
    }
}

pub struct Dotted {
    pub behind: Behind,
    pub from: Vec<EntityType>,
    pub to: BTreeSet<String>,
}

pub fn dotted<'a>(entities: impl IntoIterator<Item = &'a EntityType> + Clone, looks: &views::Looks) -> Option<Dotted> {
    let there: Vec<(&EntityType, views::View)> = entities.clone().into_iter().filter_map(|e| Some((e, views::view_on_the_dotted_layer(&e.common().layer)?))).collect();
    if there.is_empty() {
        return None;
    }
    let mut records: HashMap<Uuid, Record> = HashMap::new();
    for e in entities {
        let Some((thing, _)) = identity::part_of(e) else { continue };
        if let Some(Read::Thing(r)) = record::of(e) {
            records.entry(thing).or_insert(r);
        }
    }
    let looks = views::Looks { dotted: false, ..*looks };
    let ordinary = |(e, view): &(&EntityType, views::View)| {
        let r = records.get(&identity::view_of(e).map(|(thing, _)| thing).or_else(|| Some(identity::part_of(e)?.0))?)?;
        Some(looks.look(&r.kind, *view, place::status_of(r), &|p| r.effective(p).cloned()).layer.name)
    };
    let from: BTreeMap<String, EntityType> = there.iter().map(|(e, _)| (e.common().layer.to_ascii_uppercase(), (*e).clone())).collect();
    let to = there.iter().filter_map(ordinary).collect();
    Some(Dotted { behind: carrying(there.iter().map(|(e, _)| *e)), from: from.into_values().collect(), to })
}

fn carrying<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> Behind {
    let mut behind = Behind::default();
    for e in entities {
        match (identity::view_of(e).filter(|(_, tag)| plan::followed(tag)), identity::view_record_of(e)) {
            (Some((thing, _)), _) => drop(behind.things.insert(thing)),
            (None, Some(view)) => drop(behind.views.insert(view)),
            (None, None) => behind.things.extend(identity::part_of(e).map(|(thing, _)| thing)),
        }
    }
    behind
}

pub fn placed<'a>(shapes: impl IntoIterator<Item = &'a EntityType>) -> Option<Placed> {
    let parts = shapes.into_iter().filter_map(|e| Some((identity::part_of(e)?.1, identity::ring_of(e), e))).collect();
    let placement = Placement { parts, views: Vec::new() };
    if placement.exploded() { None } else { plan::placed_of(&placement.own()) }
}

#[derive(Default)]
pub struct Stated<'a> {
    facts: HashMap<Uuid, u64>,
    words: HashMap<Uuid, u64>,
    texts: HashMap<Uuid, HashSet<&'a str>>,
}

impl Stated<'_> {
    fn words(&self, view: Uuid, now: &views::quantity::Wording) -> bool {
        match self.words.get(&view) {
            Some(then) => *then == now.print(),
            None => self.texts.get(&view).is_none_or(|texts| now.stands_in(texts)),
        }
    }
}

pub fn stated<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> Stated<'a> {
    let mut stated = Stated::default();
    for e in entities {
        let Some(view) = identity::view_record_of(e) else { continue };
        stated.facts.extend(identity::facts_of(e).map(|facts| (view, facts)));
        stated.words.extend(identity::words_of(e).map(|words| (view, words)));
        match (e, identity::view_of(e)) {
            (EntityType::Text(text), Some((_, tag))) if tag == "quantity" => drop(stated.texts.entry(view).or_default().insert(&text.value)),
            _ => {}
        }
    }
    stated
}

pub struct Sheet {
    view: Uuid,
    facts: u64,
    words: Option<views::quantity::Wording>,
    things: Vec<Uuid>,
}

pub fn followed(views: &[views::Stored]) -> impl Iterator<Item = &views::Stored> {
    views.iter().filter(|v| !v.frozen && [views::section::WHAT, views::quantity::WHAT].contains(&v.what.as_str()))
}

pub fn sheets<'a>(views: &[views::Stored], shown: impl IntoIterator<Item = &'a views::Shown> + Clone, kinds: &'a Kinds, ground: u64) -> Result<Vec<Sheet>, String> {
    followed(views).map(|view| {
        if view.what == views::section::WHAT {
            let met = views::section::met(view, shown.clone(), kinds, ground)?;
            return Ok(Sheet { view: view.id, facts: met.facts, words: None, things: met.things });
        }
        let (facts, words) = views::quantity::facts_now(view, shown.clone(), kinds, ground)?;
        Ok(Sheet { view: view.id, facts, words: Some(words), things: Vec::new() })
    }).collect()
}

pub fn compared(things: BTreeSet<Uuid>, stated: &Stated, now: &[Sheet]) -> Behind {
    let moved = !things.is_empty();
    let (changed, same): (Vec<&Sheet>, Vec<&Sheet>) = now.iter().partition(|sheet| stated.facts.get(&sheet.view).map_or(moved, |then| *then != sheet.facts));
    let reworded = same.into_iter().filter(|sheet| sheet.words.as_ref().is_some_and(|now| !stated.words(sheet.view, now)));
    Behind { things, drawing_changed: moved || !changed.is_empty(), views: changed.iter().copied().chain(reworded).map(|sheet| sheet.view).collect() }
}

pub fn met(now: Vec<Sheet>) -> HashMap<Uuid, BTreeSet<Uuid>> {
    now.into_iter().map(|sheet| (sheet.view, sheet.things.into_iter().collect())).collect()
}
