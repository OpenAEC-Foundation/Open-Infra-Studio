use std::borrow::Borrow;
use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::{EntityType, Handle};
use uuid::Uuid;

use super::behind;
use super::follow::Parts;
use super::views::plan::{self, Placed};
use crate::gis::crs::XY;
use crate::identity;

const CELL: f64 = 0.01;

struct Stand {
    id: Uuid,
    placed: Option<Placed>,
    anchor: Option<XY>,
}

pub struct Stands {
    object: Uuid,
    all: Vec<Stand>,
    named: HashMap<Uuid, usize>,
    at: OnceCell<HashMap<[i64; 2], Vec<usize>>>,
}

#[derive(Default)]
pub struct Shared {
    pub of: Vec<Vec<EntityType>>,
    pub renamed: HashSet<Handle>,
    pub gone: Vec<EntityType>,
}

fn cell([x, y]: XY) -> [i64; 2] {
    [x, y].map(|v| (v / CELL).floor() as i64)
}

fn around(foot: XY) -> impl Iterator<Item = [i64; 2]> {
    let [x, y] = cell(foot);
    (-1..=1).flat_map(move |dx| (-1..=1).map(move |dy| [x + dx, y + dy]))
}

fn is_label(view: &EntityType) -> bool {
    matches!(view, EntityType::Text(_))
}

pub(super) fn same_view(a: &EntityType, b: &EntityType) -> bool {
    if identity::view_record_of(a) != identity::view_record_of(b) || super::body::role_of(a) != super::body::role_of(b) {
        return false;
    }
    match (a, b) {
        (EntityType::Mesh(a), EntityType::Mesh(b)) => a.vertices == b.vertices && a.faces == b.faces,
        (EntityType::Hatch(a), EntityType::Hatch(b)) => a.paths == b.paths,
        (EntityType::Text(_), EntityType::Text(_)) => plan::same_label(a, b),
        _ => false,
    }
}

impl Stand {
    fn corners(&self) -> impl Iterator<Item = XY> + '_ {
        self.anchor.into_iter().chain(self.placed.iter().flat_map(plan::first_corners))
    }
}

pub struct Strays<V> {
    views: Vec<Option<V>>,
    at: HashMap<[i64; 2], Vec<usize>>,
}

impl<V: Borrow<EntityType>> Strays<V> {
    pub fn of(views: impl IntoIterator<Item = V>) -> Strays<V> {
        let views: Vec<Option<V>> = views.into_iter().map(Some).collect();
        let mut at: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
        for (i, view) in views.iter().enumerate() {
            for foot in view.iter().flat_map(|view| plan::feet(view.borrow())) {
                at.entry(cell(foot)).or_default().push(i);
            }
        }
        Strays { views, at }
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    pub fn taken_by(&mut self, stands: &Stands) -> Vec<V> {
        if self.is_empty() {
            return Vec::new();
        }
        let near: BTreeSet<usize> = stands.all.iter().flat_map(Stand::corners).flat_map(around).filter_map(|cell| self.at.get(&cell)).flatten().copied().collect();
        near.into_iter().filter_map(|i| self.views[i].take_if(|view| !stands.beneath((*view).borrow()).is_empty())).collect()
    }
}

impl Stands {
    pub fn of(object: Uuid, own: &[&EntityType], copies: &[(Uuid, Parts)]) -> Stands {
        let copies = copies.iter().map(|(copy, parts)| (*copy, parts.iter().map(|(.., e)| *e).collect::<Vec<_>>()));
        let shapes: Vec<(Uuid, Vec<&EntityType>)> = std::iter::once((object, own.to_vec())).filter(|(_, own)| !own.is_empty()).chain(copies).collect();
        let named = shapes.iter().enumerate().flat_map(|(i, (_, shapes))| shapes.iter().map(move |e| (identity::copy_of(object, e.common().handle), i))).collect();
        let all = shapes.into_iter().map(|(id, shapes)| {
            let placed = behind::placed(shapes);
            Stand { id, anchor: placed.as_ref().and_then(plan::anchor), placed }
        }).collect();
        Stands { object, all, named, at: OnceCell::new() }
    }

    pub fn beneath(&self, view: &EntityType) -> Vec<usize> {
        let at = self.at.get_or_init(|| {
            let mut at: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
            for (i, stand) in self.all.iter().enumerate() {
                for foot in stand.corners() {
                    at.entry(cell(foot)).or_default().push(i);
                }
            }
            at
        });
        let mut found: Vec<usize> = plan::feet(view).into_iter().flat_map(around).filter_map(|cell| at.get(&cell)).flatten().copied().collect();
        found.sort_unstable();
        found.dedup();
        found.retain(|i| self.all[*i].placed.as_ref().is_some_and(|placed| plan::stands_on(view, placed, self.all[*i].anchor)));
        found
    }

    pub fn share(&self, mut views: Vec<EntityType>) -> Shared {
        let name = |view: &EntityType| identity::view_of(view).map(|(thing, _)| thing).unwrap_or_default();
        let mut shared = Shared { of: self.all.iter().map(|_| Vec::new()).collect(), ..Shared::default() };
        views.sort_by_key(|view| view.common().handle.value());
        let taken_over = views.iter().any(|view| self.named.get(&name(view)) == Some(&0));
        let owner = |view: &EntityType| self.named.get(&name(view)).copied().or_else(|| (name(view) == self.object && !taken_over && !self.all.is_empty()).then_some(0));
        let mut alike: HashMap<(usize, String), usize> = HashMap::new();
        let mut loose = Vec::new();
        for view in views {
            let beneath = self.beneath(&view);
            let kind = plan::likeness(&view);
            let fewest = beneath.into_iter().min_by_key(|i| (alike.get(&(*i, kind.clone())).copied().unwrap_or(0), owner(&view) != Some(*i), *i));
            let repeated = fewest.is_some_and(|i| shared.of[i].iter().any(|other| same_view(other, &view)));
            let fewest = if repeated {
                (0..self.all.len()).filter(|&i| !alike.contains_key(&(i, kind.clone())))
                    .min_by_key(|i| (owner(&view) != Some(*i), *i))
            } else {
                fewest
            };
            match fewest {
                Some(i) => {
                    *alike.entry((i, kind)).or_default() += 1;
                    shared.of[i].push(view);
                }
                None if repeated => shared.gone.push(view),
                None => loose.push(view),
            }
        }
        let exploded = self.all.iter().any(|stand| stand.placed.is_none());
        for view in loose {
            let labelled = |i: &usize| shared.of[*i].iter().any(is_label);
            let own = owner(&view);
            let without = (is_label(&view) && own.is_none_or(|i| labelled(&i))).then(|| {
                let away = |i: usize| plan::spot(&view).zip(self.all[i].anchor).map(|(at, of)| (at[0] - of[0]).hypot(at[1] - of[1]));
                (0..self.all.len()).filter(|i| !labelled(i)).filter_map(|i| Some((i, away(i)?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i)
            }).flatten();
            match without.or(own) {
                Some(i) => shared.of[i].push(view),
                None if exploded => {}
                None => shared.gone.push(view),
            }
        }
        for (stand, views) in self.all.iter().zip(&mut shared.of) {
            let Some(placed) = &stand.placed else { continue };
            for view in views.iter_mut().filter(|view| name(view) != stand.id) {
                shared.renamed.insert(view.common().handle);
                *view = plan::handed_over(view, stand.id, placed);
            }
        }
        shared
    }
}
