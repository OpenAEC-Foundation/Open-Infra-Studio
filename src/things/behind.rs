use std::collections::{BTreeSet, HashMap};

use ocs_plugin_api::host::codec::EntityType;
use uuid::Uuid;

use super::kinds::Kinds;
use super::record::{self, Read, Record};
use super::shape::{self, Ring};
use super::views::{self, plan, plan::Placed};
use crate::identity;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Behind {
    pub things: BTreeSet<Uuid>,
    pub views: BTreeSet<Uuid>,
}

impl Behind {
    pub fn is_empty(&self) -> bool {
        self.things.is_empty() && self.views.is_empty()
    }

    pub fn extend(&mut self, other: Behind) {
        self.things.extend(other.things);
        self.views.extend(other.views);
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

    fn left_behind(&self) -> bool {
        if self.views.is_empty() || self.exploded() {
            return false;
        }
        let own = self.own();
        let Some(placed) = plan::placed_of(&own) else { return own.is_empty() };
        let reshaped = || own.iter().find_map(|(_, _, e)| match Record::decode(e.common().extended_data.get_record(record::APP)?) {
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
        } else if e.common().extended_data.get_record(record::APP).is_some() {
            if let Some((thing, part)) = identity::part_of(e) {
                placements.entry(thing).or_default().parts.push((part, identity::ring_of(e), e));
            }
        }
    }
    placements.into_iter().filter(|(_, p)| p.left_behind()).map(|(thing, _)| thing).collect()
}

pub fn on_the_dotted_layer<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> Behind {
    let mut behind = Behind::default();
    for e in entities.into_iter().filter(|e| views::on_the_dotted_layer(&e.common().layer)) {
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

pub fn stated<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> HashMap<Uuid, u64> {
    entities.into_iter().filter_map(|e| Some((identity::view_record_of(e)?, identity::facts_of(e)?))).collect()
}

pub struct Sheet {
    view: Uuid,
    facts: u64,
    things: Vec<Uuid>,
}

pub fn followed(views: &[views::Stored]) -> impl Iterator<Item = &views::Stored> {
    views.iter().filter(|v| !v.frozen && [views::section::WHAT, views::quantity::WHAT].contains(&v.what.as_str()))
}

pub fn sheets<'a>(views: &[views::Stored], shown: impl IntoIterator<Item = &'a views::Shown> + Clone, kinds: &'a Kinds, ground: u64) -> Result<Vec<Sheet>, String> {
    followed(views).map(|view| {
        if view.what == views::section::WHAT {
            let met = views::section::met(view, shown.clone(), kinds, ground)?;
            return Ok(Sheet { view: view.id, facts: met.facts, things: met.things });
        }
        Ok(Sheet { view: view.id, facts: views::quantity::facts_now(view, shown.clone(), kinds, ground)?, things: Vec::new() })
    }).collect()
}

pub fn compared(things: BTreeSet<Uuid>, stated: &HashMap<Uuid, u64>, now: &[Sheet]) -> Behind {
    let moved = !things.is_empty();
    let views = now.iter().filter(|sheet| stated.get(&sheet.view).map_or(moved, |then| *then != sheet.facts)).map(|sheet| sheet.view).collect();
    Behind { things, views }
}

pub fn met(now: Vec<Sheet>) -> HashMap<Uuid, BTreeSet<Uuid>> {
    now.into_iter().map(|sheet| (sheet.view, sheet.things.into_iter().collect())).collect()
}
