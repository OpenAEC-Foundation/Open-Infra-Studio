use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::TextHorizontalAlignment;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use uuid::Uuid;

use super::{plan, Looks};
use crate::gis::crs::XY;
use crate::identity::{self, Marks};

const FROM_LINE_TO_LINE: f64 = 1.5;
const READABLE_GAP: f64 = 0.2;
const ONE_SPOT_ON_PAPER: f64 = 1.0;
const CELL_ON_PAPER: f64 = 10.0;
const NEARLY: f64 = 0.02;
const MOST_LINES: i64 = 30;

fn along(p: XY, direction: XY) -> f64 {
    p[0] * direction[0] + p[1] * direction[1]
}

fn less(a: XY, b: XY) -> XY {
    [a[0] - b[0], a[1] - b[1]]
}

fn farther(p: XY, direction: XY, distance: f64) -> XY {
    [p[0] + direction[0] * distance, p[1] + direction[1] * distance]
}

#[derive(Clone, Copy)]
struct Label {
    at: XY,
    turn: f64,
    height: f64,
    across: [f64; 2],
    by_rule: bool,
}

impl Label {
    fn down(&self) -> XY {
        [self.turn.sin(), -self.turn.cos()]
    }

    fn right(&self) -> XY {
        [self.turn.cos(), self.turn.sin()]
    }

    fn line_from(&self, of: XY) -> Option<i64> {
        line_number(along(less(self.at, of), self.down()) / self.height)
    }

    fn lower(&self, lines: i64) -> Label {
        Label { at: farther(self.at, self.down(), self.height * FROM_LINE_TO_LINE * lines as f64), ..*self }
    }

    fn corners(&self) -> [XY; 4] {
        let [from, to] = self.across.map(|across| farther(self.at, self.right(), across));
        let half = self.height / 2.0;
        [farther(from, self.down(), half), farther(to, self.down(), half), farther(from, self.down(), -half), farther(to, self.down(), -half)]
    }

    fn touches(&self, other: &Label) -> bool {
        let gap = READABLE_GAP * self.height.max(other.height);
        let meets = |direction: XY, [low, high]: [f64; 2]| {
            let seen = other.corners().map(|corner| along(less(corner, self.at), direction));
            seen.iter().any(|p| *p > low - gap) && seen.iter().any(|p| *p < high + gap)
        };
        meets(self.down(), [-self.height / 2.0, self.height / 2.0]) && meets(self.right(), self.across)
    }

    fn stands_at(&self, point: XY, of: XY) -> bool {
        let column = along(less(of, self.at), self.right());
        let (below, across) = (along(less(point, self.at), self.down()), along(less(point, self.at), self.right()));
        below.abs() < self.height && across > column.min(self.across[0]) - self.height && across < column.max(self.across[1])
    }
}

fn line_number(below: f64) -> Option<i64> {
    [0.0, -plan::LIFT_ABOVE_A_LINE, plan::LIFT_ABOVE_A_LINE].into_iter().find_map(|first| {
        let lines = (below - first) / FROM_LINE_TO_LINE;
        ((lines - lines.round()).abs() < NEARLY).then(|| lines.round() as i64)
    })
}

#[derive(Clone, Copy)]
pub struct Standing {
    of: XY,
    label: Option<Label>,
}

impl Standing {
    pub fn of(e: &EntityType) -> Option<Standing> {
        let point = match e {
            EntityType::Text(text) => {
                let (marks, at) = (identity::marks_of(e)?, plan::spot(e)?);
                let width = crate::tekenblad::letter_widths(&text.value) * text.height;
                let across = if text.horizontal_alignment == TextHorizontalAlignment::Left { [0.0, width] } else { [-width / 2.0, width / 2.0] };
                let [x, y] = less(at, marks.at);
                let by_rule = !marks.hand && x.abs() + y.abs() < 1e-6;
                return Some(Standing { of: marks.of, label: Some(Label { at, turn: text.rotation, height: text.height, across, by_rule }) });
            }
            EntityType::Circle(circle) => circle.center,
            EntityType::Point(point) => point.location,
            _ => return None,
        };
        (identity::part_of(e).is_some() && identity::view_of(e).is_none()).then_some(Standing { of: [point.x, point.y], label: None })
    }

    fn lowered_by_rule(&self) -> Option<(Label, i64)> {
        let label = self.label.filter(|label| label.by_rule)?;
        Some((label, label.line_from(self.of).filter(|line| *line != 0)?))
    }
}

fn below(label: &EntityType) -> Option<f64> {
    let (EntityType::Text(text), marks) = (label, identity::marks_of(label)?) else { return None };
    Some(along(less(marks.at, marks.of), [text.rotation.sin(), -text.rotation.cos()]) / text.height)
}

pub fn lines_below(label: &EntityType, first: &EntityType) -> i64 {
    let Some((there, first)) = below(label).zip(below(first)) else { return 0 };
    let lines = (there - first) / FROM_LINE_TO_LINE;
    if (lines - lines.round()).abs() < NEARLY { lines.round() as i64 } else { 0 }
}

pub fn lowered(label: &EntityType, lines: i64) -> EntityType {
    let mut label = label.clone();
    let (Some(marks), Some((thing, _)), Some(record)) = (identity::marks_of(&label), identity::view_of(&label), identity::view_record_of(&label)) else { return label };
    let EntityType::Text(text) = &mut label else { return label };
    let distance = text.height * FROM_LINE_TO_LINE * lines as f64;
    let [x, y] = [text.rotation.sin() * distance, -text.rotation.cos() * distance];
    for point in std::iter::once(&mut text.insertion_point).chain(&mut text.alignment_point) {
        point.x += x;
        point.y += y;
    }
    let marks = Marks { at: [marks.at[0] + x, marks.at[1] + y], ..marks };
    label.common_mut().extended_data.upsert_record(identity::label_view(thing, record, &marks));
    label
}

fn put_anew(label: &EntityType, before: Option<&EntityType>) -> bool {
    let moved = |now: Marks| before.and_then(identity::marks_of).is_none_or(|then| now.at != then.at || now.of != then.of);
    identity::marks_of(label).is_some_and(|marks| !marks.hand && moved(marks))
}

#[derive(Default)]
pub struct Arrived<'a> {
    labels: Vec<(&'a mut EntityType, f64)>,
    settled: Vec<Standing>,
}

impl<'a> Arrived<'a> {
    pub fn add(&mut self, e: &'a mut EntityType, before: Option<&EntityType>) {
        if put_anew(e, before) {
            self.labels.push((e, before.and_then(below).unwrap_or(f64::INFINITY)));
        } else {
            self.settled.extend(Standing::of(e));
        }
    }

    pub fn see_point(&mut self, e: &EntityType) {
        self.settled.extend(Standing::of(e).filter(|s| s.label.is_none()));
    }
}

pub fn apart(looks: &Looks, mut arrived: Arrived, elsewhere: &[Handle], standing: impl IntoIterator<Item = (Handle, Standing)>, read: impl FnOnce(&[Handle]) -> Vec<EntityType>) -> Vec<EntityType> {
    let elsewhere: HashSet<Handle> = arrived.labels.iter().map(|(label, _)| label.common().handle).chain(elsewhere.iter().copied()).collect();
    let standing: Vec<(Handle, Standing)> = standing.into_iter().filter(|(h, _)| !elsewhere.contains(h)).collect();
    if arrived.labels.is_empty() && (arrived.settled.is_empty() || standing.iter().all(|(_, s)| s.lowered_by_rule().is_none())) {
        return Vec::new();
    }
    let mut spots = Spots { reach: looks.paper(ONE_SPOT_ON_PAPER), cell: looks.paper(CELL_ON_PAPER), cells: HashMap::new(), seen: HashSet::new() };
    standing.iter().for_each(|(_, s)| spots.add(*s));
    arrived.settled.iter().for_each(|s| spots.add(*s));
    arrived.labels.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (mut first, mut later) = (Vec::new(), Vec::new());
    for (label, _) in arrived.labels {
        if spots.takes_the_first_line(label) { first.push(Standing::of(label)) } else { later.push(label) }
    }
    let mut new: Vec<Standing> = first.into_iter().flatten().collect();
    for label in later {
        spots.settle(label);
        new.extend(Standing::of(label));
    }
    new.extend(arrived.settled);
    let newcomers = Spots::of(&spots, new);
    let in_the_way: Vec<(Handle, i64)> = standing.iter().filter_map(|(h, s)| {
        let (label, line) = s.lowered_by_rule()?;
        (newcomers.row(s.of, &label, line) != Row::Free).then_some((*h, line))
    }).collect();
    if in_the_way.is_empty() {
        return Vec::new();
    }
    let handles: Vec<Handle> = in_the_way.iter().map(|(h, _)| *h).collect();
    let gone: HashSet<Handle> = handles.iter().copied().collect();
    let staying = standing.iter().filter(|(h, _)| !gone.contains(h)).map(|(_, s)| *s);
    let mut spots = Spots::of(&spots, staying.chain(newcomers.all()));
    let lines: HashMap<Handle, i64> = in_the_way.into_iter().collect();
    read(&handles).into_iter().map(|label| {
        let mut label = lowered(&label, -lines.get(&label.common().handle).copied().unwrap_or(0));
        spots.settle(&mut label);
        label
    }).collect()
}

pub fn standing_in(doc: &CadDocument) -> impl Iterator<Item = (Handle, Standing)> + '_ {
    doc.entities().filter_map(|e| Some((e.common().handle, Standing::of(e)?)))
}

pub fn apart_in_writes<'a>(looks: &Looks, doc: &CadDocument, frozen: &HashSet<Uuid>, writes: impl Iterator<Item = (&'a mut Vec<EntityType>, &'a mut Vec<EntityType>, &'a [Handle])>, standing: impl IntoIterator<Item = (Handle, Standing)>, read: impl FnOnce(&[Handle]) -> Vec<EntityType>) -> Vec<EntityType> {
    let mut arrived = Arrived::default();
    let mut elsewhere = Vec::new();
    for (updates, adds, removes) in writes {
        elsewhere.extend_from_slice(removes);
        for e in updates {
            elsewhere.push(e.common().handle);
            let before = doc.get_entity(e.common().handle);
            arrived.add(e, before);
        }
        adds.iter_mut().for_each(|e| arrived.add(e, None));
    }
    let mut moved = apart(looks, arrived, &elsewhere, standing, read);
    moved.retain(|label| !identity::view_record_of(label).is_some_and(|view| frozen.contains(&view)));
    moved
}

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Free,
    Taken,
    OfAnother,
}

struct Spots {
    reach: f64,
    cell: f64,
    cells: HashMap<[i64; 2], Vec<Standing>>,
    seen: HashSet<[u64; 4]>,
}

impl Spots {
    fn of(like: &Spots, standing: impl IntoIterator<Item = Standing>) -> Spots {
        let mut spots = Spots { reach: like.reach, cell: like.cell, cells: HashMap::new(), seen: HashSet::new() };
        standing.into_iter().for_each(|s| spots.add(s));
        spots
    }

    fn all(&self) -> impl Iterator<Item = Standing> + '_ {
        self.cells.values().flatten().copied()
    }

    fn covered(&self, corners: &[XY], around: f64) -> impl Iterator<Item = [i64; 2]> {
        let at = |axis: usize, far: f64, pick: fn(f64, f64) -> f64| ((corners.iter().map(|c| c[axis]).reduce(pick).unwrap_or_default() + far) / self.cell).floor() as i64;
        let [columns, rows] = [0, 1].map(|axis| at(axis, -around, f64::min)..=at(axis, around, f64::max));
        columns.flat_map(move |x| rows.clone().map(move |y| [x, y]))
    }

    fn add(&mut self, s: Standing) {
        let at = s.label.map_or(s.of, |label| label.at);
        let key = [s.of[0], s.of[1], at[0], at[1]].map(f64::to_bits);
        if !self.seen.insert(if s.label.is_some() { key } else { [key[0], key[1], u64::MAX, u64::MAX] }) {
            return;
        }
        let cells: Vec<[i64; 2]> = match &s.label {
            Some(label) => self.covered(&label.corners(), 0.0).collect(),
            None => self.covered(&[s.of], 0.0).collect(),
        };
        for cell in cells {
            self.cells.entry(cell).or_default().push(s);
        }
    }

    fn row(&self, of: XY, label: &Label, line: i64) -> Row {
        let mut found = Row::Free;
        let mut corners = label.corners().to_vec();
        corners.push(farther(label.at, label.right(), along(less(of, label.at), label.right())));
        for other in self.covered(&corners, label.height).filter_map(|cell| self.cells.get(&cell)).flatten() {
            let [x, y] = less(other.of, of);
            let own_spot = x.hypot(y) <= self.reach;
            match &other.label {
                Some(standing) if own_spot => if label.touches(standing) { found = Row::Taken },
                Some(standing) => if line != 0 && label.touches(standing) { return Row::OfAnother },
                None => if line != 0 && !own_spot && label.stands_at(other.of, of) { return Row::OfAnother },
            }
        }
        found
    }

    fn takes_the_first_line(&mut self, label: &EntityType) -> bool {
        let Some(standing @ Standing { of, label: Some(own) }) = Standing::of(label) else { return false };
        let takes = own.line_from(of).unwrap_or(0) == 0 && self.row(of, &own, 0) == Row::Free;
        if takes {
            self.add(standing);
        }
        takes
    }

    fn free_line(&self, of: XY, own: &Label, now: i64) -> i64 {
        let row = |line: i64| self.row(of, &own.lower(line - now), line);
        if let Some(line) = [now, 0].into_iter().find(|line| row(*line) == Row::Free) {
            return line;
        }
        let beside_its_own = |way: i64| (1..=MOST_LINES).map(|n| way * n).map(|line| (line, row(line))).take_while(|(_, row)| *row != Row::OfAnother).find(|(_, row)| *row == Row::Free).map(|(line, _)| line);
        beside_its_own(1).or_else(|| beside_its_own(-1)).or_else(|| (1..=MOST_LINES).flat_map(|n| [n, -n]).find(|line| row(*line) == Row::Free)).unwrap_or(0)
    }

    fn settle(&mut self, label: &mut EntityType) {
        let Some(Standing { of, label: Some(own) }) = Standing::of(label) else { return };
        let now = own.line_from(of).unwrap_or(0);
        let line = self.free_line(of, &own, now);
        if line != now {
            *label = lowered(label, line - now);
        }
        if let Some(settled) = Standing::of(label) {
            self.add(settled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIGHT: f64 = 0.9;
    const PAPER_MM: f64 = 0.5;

    fn looks() -> Looks {
        Looks { standard: super::super::Standard::Neutral, scale: 500.0, unit_factor: 1.0, language: "en", dotted: false, discipline: crate::discipline::USUAL }
    }

    fn label(of: XY) -> EntityType {
        let at = [of[0] + PAPER_MM + HEIGHT / 2.0, of[1]];
        let mut label = crate::emit::text(at, "+1.25 m NAP", HEIGHT, 0.0, "L", None);
        if let EntityType::Text(text) = &mut label {
            text.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
        }
        label.common_mut().extended_data.add_record(identity::label_view(uuid::Uuid::new_v4(), uuid::Uuid::nil(), &Marks { at, of, hand: false }));
        label
    }

    fn object(of: XY) -> [EntityType; 2] {
        let mut point = EntityType::Circle(ocs_plugin_api::host::codec::entities::Circle::from_center_radius(ocs_plugin_api::host::codec::Vector3::new(of[0], of[1], 0.0), PAPER_MM));
        point.common_mut().extended_data.add_record(identity::imported(Uuid::new_v4(), 0, None));
        [point, label(of)]
    }

    fn drawn_in_steps(steps: &[&[XY]]) -> Vec<EntityType> {
        let mut drawing: Vec<EntityType> = Vec::new();
        for step in steps {
            let mut new: Vec<EntityType> = step.iter().flat_map(|of| object(*of)).collect();
            let mut arrived = Arrived::default();
            new.iter_mut().for_each(|e| arrived.add(e, None));
            let standing: Vec<_> = drawing.iter().filter_map(|e| Some((e.common().handle, Standing::of(e)?))).collect();
            let moved = apart(&looks(), arrived, &[], standing, |handles| drawing.iter().filter(|e| handles.contains(&e.common().handle)).cloned().collect());
            for e in moved {
                let handle = e.common().handle;
                *drawing.iter_mut().find(|old| old.common().handle == handle).unwrap() = e;
            }
            for mut e in new {
                e.common_mut().handle = Handle::from(drawing.len() as u64 + 1);
                drawing.push(e);
            }
        }
        drawing
    }

    fn rows(drawing: &[EntityType]) -> Vec<(f64, XY)> {
        drawing.iter().filter_map(|e| Some((plan::spot(e)?[1], identity::marks_of(e)?.of))).collect()
    }

    #[test]
    fn a_label_never_stands_at_the_point_of_another_object() {
        let (upper, lower) = ([0.0, 3.0 * PAPER_MM], [0.0, 0.0]);
        for order in [[upper, upper, lower, lower], [lower, lower, upper, upper], [upper, lower, upper, lower]] {
            let one_by_one: Vec<&[XY]> = order.chunks(1).collect();
            for steps in [vec![&order[..]], order.chunks(2).collect(), one_by_one] {
                let rows = rows(&drawn_in_steps(&steps));
                assert_eq!(rows.len(), 4);
                for (i, (row, of)) in rows.iter().enumerate() {
                    for other in order.iter().filter(|other| *other != of) {
                        assert!((row - other[1]).abs() >= HEIGHT, "{steps:?}: label {i} at {row} stands at the point {other:?}");
                    }
                    for (j, (other, _)) in rows.iter().enumerate().filter(|(j, _)| *j != i) {
                        assert!((row - other).abs() >= HEIGHT * (1.0 + READABLE_GAP) - 1e-9, "{steps:?}: labels {i} and {j} touch at {row} and {other}");
                    }
                }
            }
        }
    }

    #[test]
    fn labels_on_one_spot_stand_below_each_other_and_a_dragged_one_frees_its_line() {
        let spot = [0.0, 0.0];
        let line = HEIGHT * FROM_LINE_TO_LINE;
        let on = |rows: Vec<(f64, XY)>| rows.into_iter().map(|(row, _)| (row / line).round() as i64).collect::<Vec<_>>();
        assert_eq!(on(rows(&drawn_in_steps(&[&[spot, spot, spot]]))), [0, -1, -2]);
        assert_eq!(on(rows(&drawn_in_steps(&[&[spot], &[[0.3, 0.0]], &[spot]]))), [0, -1, -2]);

        let mut dragged = label(spot);
        if let EntityType::Text(text) = &mut dragged {
            text.insertion_point.x += 20.0;
            text.alignment_point.as_mut().unwrap().x += 20.0;
        }
        let mut new = label(spot);
        let mut arrived = Arrived::default();
        arrived.add(&mut new, None);
        apart(&looks(), arrived, &[], [(Handle::from(9), Standing::of(&dragged).unwrap())], |_| Vec::new());
        assert_eq!(on(rows(&[new])), [0]);
    }
}
