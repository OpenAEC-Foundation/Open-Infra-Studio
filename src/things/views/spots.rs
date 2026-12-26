use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::{EntityType, Handle};

use super::{plan, Looks};
use crate::gis::crs::XY;
use crate::identity::{self, Marks};

const FROM_LINE_TO_LINE: f64 = 1.5;
const READABLE_APART: f64 = 1.2;
const ONE_SPOT_ON_PAPER: f64 = 1.0;
const NEARLY: f64 = 0.02;

fn down(label: &EntityType) -> XY {
    let turn = if let EntityType::Text(text) = label { text.rotation } else { 0.0 };
    [turn.sin(), -turn.cos()]
}

fn along(p: XY, direction: XY) -> f64 {
    p[0] * direction[0] + p[1] * direction[1]
}

fn less(a: XY, b: XY) -> XY {
    [a[0] - b[0], a[1] - b[1]]
}

#[derive(Clone, Copy)]
pub struct Standing {
    of: XY,
    at: XY,
    height: f64,
}

impl Standing {
    pub fn of(label: &EntityType) -> Option<Standing> {
        let EntityType::Text(text) = label else { return None };
        Some(Standing { of: identity::marks_of(label)?.of, at: plan::spot(label)?, height: text.height })
    }
}

fn below(label: &EntityType) -> Option<f64> {
    let (EntityType::Text(text), marks) = (label, identity::marks_of(label)?) else { return None };
    Some(along(less(marks.at, marks.of), down(label)) / text.height)
}

pub fn lines_below(label: &EntityType, first: &EntityType) -> usize {
    let Some((there, first)) = below(label).zip(below(first)) else { return 0 };
    let lines = (there - first) / FROM_LINE_TO_LINE;
    if (lines - lines.round()).abs() < NEARLY { lines.round().max(0.0) as usize } else { 0 }
}

pub fn lowered(label: &EntityType, lines: usize) -> EntityType {
    let mut label = label.clone();
    let (Some(marks), Some((thing, _)), Some(record)) = (identity::marks_of(&label), identity::view_of(&label), identity::view_record_of(&label)) else { return label };
    let direction = down(&label);
    let EntityType::Text(text) = &mut label else { return label };
    let [x, y] = direction.map(|part| part * text.height * FROM_LINE_TO_LINE * lines as f64);
    for point in std::iter::once(&mut text.insertion_point).chain(&mut text.alignment_point) {
        point.x += x;
        point.y += y;
    }
    let marks = Marks { at: [marks.at[0] + x, marks.at[1] + y], ..marks };
    label.common_mut().extended_data.upsert_record(identity::label_view(thing, record, &marks));
    label
}

pub fn put_anew(label: &EntityType, before: Option<&EntityType>) -> bool {
    let moved = |now: Marks| before.and_then(identity::marks_of).is_none_or(|then| now.at != then.at || now.of != then.of);
    identity::marks_of(label).is_some_and(|marks| !marks.hand && moved(marks))
}

pub struct Anew<'a> {
    label: &'a mut EntityType,
    below_before: f64,
}

pub fn anew<'a>(label: &'a mut EntityType, before: Option<&EntityType>) -> Option<Anew<'a>> {
    put_anew(label, before).then(|| Anew { label, below_before: before.and_then(below).unwrap_or(f64::INFINITY) })
}

pub fn apart(looks: &Looks, mut anew: Vec<Anew>, elsewhere: &[Handle], standing: impl IntoIterator<Item = (Handle, Standing)>) {
    if anew.is_empty() {
        return;
    }
    let elsewhere: HashSet<Handle> = anew.iter().map(|a| a.label.common().handle).chain(elsewhere.iter().copied()).collect();
    let mut spots = Spots::new(looks, standing.into_iter().filter(|(h, _)| !elsewhere.contains(h)).map(|(_, label)| label));
    anew.sort_by(|a, b| a.below_before.total_cmp(&b.below_before));
    anew.into_iter().for_each(|a| spots.settle(a.label));
}

pub struct Spots {
    reach: f64,
    cells: HashMap<[i64; 2], Vec<Standing>>,
}

impl Spots {
    pub fn new(looks: &Looks, standing: impl IntoIterator<Item = Standing>) -> Spots {
        let mut spots = Spots { reach: looks.paper(ONE_SPOT_ON_PAPER), cells: HashMap::new() };
        standing.into_iter().for_each(|label| spots.add(label));
        spots
    }

    fn cell(&self, p: XY) -> [i64; 2] {
        p.map(|part| (part / self.reach).floor() as i64)
    }

    fn add(&mut self, label: Standing) {
        self.cells.entry(self.cell(label.of)).or_default().push(label);
    }

    fn on_the_spot(&self, of: XY) -> impl Iterator<Item = &Standing> {
        let [x, y] = self.cell(of);
        let cells = (-1..=1).flat_map(move |right| (-1..=1).map(move |up| [x + right, y + up]));
        cells.filter_map(|cell| self.cells.get(&cell)).flatten().filter(move |other| {
            let [x, y] = less(other.of, of);
            x.hypot(y) <= self.reach
        })
    }

    fn free_line(&self, label: &EntityType, own: Standing) -> usize {
        let line = own.height * FROM_LINE_TO_LINE;
        let mut taken: Vec<[f64; 2]> = self.on_the_spot(own.of).map(|other| {
            let (below, clear) = (along(less(other.at, own.at), down(label)), READABLE_APART * own.height.max(other.height));
            [(below - clear) / line, (below + clear) / line]
        }).collect();
        taken.sort_by(|a, b| a[0].total_cmp(&b[0]));
        taken.into_iter().fold(0, |free, [from, to]| if from < free as f64 && (free as f64) < to { to.ceil() as usize } else { free })
    }

    pub fn settle(&mut self, label: &mut EntityType) {
        let Some(own) = Standing::of(label) else { return };
        let lines = self.free_line(label, own);
        if lines > 0 {
            *label = lowered(label, lines);
        }
        self.cells.entry(self.cell(own.of)).or_default().extend(Standing::of(label));
    }
}
