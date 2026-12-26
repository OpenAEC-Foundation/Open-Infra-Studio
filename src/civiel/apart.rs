use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{Text, TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{entities::BoundaryEdge, EntityType, Handle};
use ocs_plugin_api::host::XDataValue;

use super::as_profiel::Seg;
use super::{Ctx, Out};
use crate::gis::crs::XY;
use crate::gis::vector::point_in_ring;
use crate::nlcs::LayerSpec;

const LETTER_WIDTH: f64 = 0.8;
const CLEARANCE_MM: f64 = 0.3;
const REACH_MM: [i32; 2] = [24, 16];
const REACH_IN_ITS_AREA_MM: [i32; 2] = [80, 16];
const ALONG_COST: f64 = 0.6;
const CROSSED_LINE_COST: f64 = 3.8;
const MOST_LINES_COUNTED: usize = 2;
const COVERED_TEXT_COST: f64 = 60.0;
const LEADER_FROM_MM: f64 = 4.0;
const OWN_LINE_WITHIN_MM: f64 = 6.0;
const SYMBOL_BEFORE_LINE_MM: f64 = 2.5;
const STACKED_WITHIN_LINES: f64 = 1.9;

#[derive(Clone, Copy, Debug)]
struct Label {
    middle: XY,
    along: XY,
    half: XY,
}

impl Label {
    fn of(text: &Text) -> Label {
        let half = [text.value.chars().count() as f64 * text.height * LETTER_WIDTH / 2.0, text.height / 2.0];
        let along = [text.rotation.cos(), text.rotation.sin()];
        let anchor = crate::emit::text_anchor(text);
        let right = match text.horizontal_alignment {
            TextHorizontalAlignment::Center | TextHorizontalAlignment::Middle => 0.0,
            TextHorizontalAlignment::Right => -half[0],
            _ => half[0],
        };
        let up = match text.vertical_alignment {
            TextVerticalAlignment::Middle => 0.0,
            TextVerticalAlignment::Top => -half[1],
            _ => half[1],
        };
        Label { middle: [anchor.x, anchor.y], along, half }.moved([right, up])
    }

    fn drawn(&self, own: XY) -> XY {
        let [c, s] = self.along;
        [self.middle[0] + c * own[0] - s * own[1], self.middle[1] + s * own[0] + c * own[1]]
    }

    fn own(&self, p: XY) -> XY {
        let ([c, s], d) = (self.along, [p[0] - self.middle[0], p[1] - self.middle[1]]);
        [c * d[0] + s * d[1], c * d[1] - s * d[0]]
    }

    fn moved(&self, own: XY) -> Label {
        Label { middle: self.drawn(own), ..*self }
    }

    fn corners(&self) -> [XY; 4] {
        let [w, h] = self.half;
        [[-w, -h], [w, -h], [w, h], [-w, h]].map(|p| self.drawn(p))
    }

    fn lies_in(&self, area: &[XY]) -> bool {
        self.corners().into_iter().all(|p| point_in_ring(p, area))
    }

    fn covers(&self, other: &Label, clearance: f64) -> bool {
        let apart = |a: &Label, b: &Label| {
            let c = b.corners().map(|p| a.own(p));
            (0..2).any(|i| {
                let (low, high) = c.iter().fold((f64::MAX, f64::MIN), |(l, h), p| (l.min(p[i]), h.max(p[i])));
                low >= a.half[i] + clearance || high <= -a.half[i] - clearance
            })
        };
        !apart(self, other) && !apart(other, self)
    }

    fn crossed_by(&self, line: &[XY; 2], clearance: f64) -> bool {
        let (a, b, half) = (self.own(line[0]), self.own(line[1]), self.half.map(|h| h + clearance));
        let (mut from, mut to) = (0.0f64, 1.0f64);
        for i in 0..2 {
            let d = b[i] - a[i];
            if d.abs() < 1e-12 {
                if a[i].abs() >= half[i] {
                    return false;
                }
                continue;
            }
            let (t0, t1) = ((-half[i] - a[i]) / d, (half[i] - a[i]) / d);
            from = from.max(t0.min(t1));
            to = to.min(t0.max(t1));
        }
        from < to
    }

    fn nearest_edge(&self, p: XY) -> XY {
        let q = self.own(p);
        self.drawn([q[0].clamp(-self.half[0], self.half[0]), q[1].clamp(-self.half[1], self.half[1])])
    }

    fn stands_under(&self, other: &Label) -> bool {
        let d = self.own(other.middle);
        let turned = self.along[0] * other.along[0] + self.along[1] * other.along[1] < 0.9999;
        !turned && !self.covers(other, 0.0) && (self.half[1] - other.half[1]).abs() < 1e-9 && d[1].abs() <= 2.0 * self.half[1] * STACKED_WITHIN_LINES && d[0].abs() <= self.half[0] + other.half[0]
    }
}

struct Cells<T> {
    size: f64,
    items: Vec<T>,
    at: HashMap<(i64, i64), Vec<usize>>,
}

impl<T> Cells<T> {
    fn new(size: f64) -> Cells<T> {
        Cells { size, items: Vec::new(), at: HashMap::new() }
    }

    fn over(&self, points: &[XY], margin: f64) -> impl Iterator<Item = (i64, i64)> + use<T> {
        let b = extent(points.iter().copied());
        let cell = |v: f64| (v / self.size).floor() as i64;
        let (x, y) = (cell(b[0] - margin)..=cell(b[2] + margin), cell(b[1] - margin)..=cell(b[3] + margin));
        x.flat_map(move |i| y.clone().map(move |j| (i, j)))
    }

    fn add(&mut self, item: T, points: &[XY]) {
        let n = self.items.len();
        for cell in self.over(points, 0.0) {
            self.at.entry(cell).or_default().push(n);
        }
        self.items.push(item);
    }

    fn near(&self, points: &[XY], margin: f64) -> Vec<&T> {
        let found: std::collections::BTreeSet<usize> = self.over(points, margin).filter_map(|cell| self.at.get(&cell)).flatten().copied().collect();
        found.into_iter().map(|i| &self.items[i]).collect()
    }
}

fn extent(points: impl Iterator<Item = XY>) -> [f64; 4] {
    points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn lines_of(e: &EntityType) -> Vec<[XY; 2]> {
    let run = |points: Vec<XY>| points.windows(2).map(|w| [w[0], w[1]]).collect::<Vec<_>>();
    let along = |seg: Seg, steps: usize| (0..=steps).map(|i| seg.at(seg.length() * i as f64 / steps as f64).0).collect::<Vec<_>>();
    match e {
        EntityType::Line(l) => vec![[[l.start.x, l.start.y], [l.end.x, l.end.y]]],
        EntityType::Circle(c) => run((0..=12).map(|i| f64::from(i) * std::f64::consts::TAU / 12.0).map(|a| [c.center.x + c.radius * a.cos(), c.center.y + c.radius * a.sin()]).collect()),
        EntityType::Polyline3D(l) => run(l.vertices.iter().map(|v| [v.position.x, v.position.y]).collect()),
        EntityType::LwPolyline(l) => {
            let n = l.vertices.len();
            let last = if l.is_closed { n } else { n.saturating_sub(1) };
            (0..last)
                .flat_map(|i| {
                    let (a, b) = (&l.vertices[i], &l.vertices[(i + 1) % n]);
                    let seg = Seg::from_bulge([a.location.x, a.location.y], [b.location.x, b.location.y], a.bulge);
                    let steps = if matches!(seg, Seg::Arc { .. }) { 16 } else { 1 };
                    run(along(seg, steps))
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

fn is_symbol(e: &EntityType) -> bool {
    matches!(e, EntityType::Circle(_)) || matches!(e, EntityType::LwPolyline(l) if l.is_closed)
}

fn nearest_on(line: &[XY; 2], p: XY) -> (f64, XY) {
    let d = [line[1][0] - line[0][0], line[1][1] - line[0][1]];
    let long = d[0] * d[0] + d[1] * d[1];
    let t = if long > 0.0 { (((p[0] - line[0][0]) * d[0] + (p[1] - line[0][1]) * d[1]) / long).clamp(0.0, 1.0) } else { 0.0 };
    let q = [line[0][0] + d[0] * t, line[0][1] + d[1] * t];
    ((q[0] - p[0]).hypot(q[1] - p[1]), q)
}

fn areas_of(e: &EntityType) -> Vec<Vec<XY>> {
    let EntityType::Hatch(h) = e else { return Vec::new() };
    let rings = h.paths.iter().flat_map(|path| &path.edges).filter_map(|edge| match edge {
        BoundaryEdge::Polyline(p) => Some(p.vertices.iter().map(|v| [v.x, v.y]).collect()),
        _ => None,
    });
    rings.collect()
}

fn places([far, wide]: [i32; 2]) -> Vec<(f64, XY)> {
    let mut out: Vec<(f64, XY)> = (-far..=far).flat_map(|u| (-wide..=wide).map(move |v| [f64::from(u), f64::from(v)])).map(|[u, v]| (ALONG_COST * u.abs() + v.abs(), [u, v])).collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

pub(super) struct Move {
    pub index: usize,
    by: XY,
    pub leader: Option<[XY; 2]>,
}

impl Move {
    pub fn apply(&self, e: &mut EntityType) {
        let EntityType::Text(t) = e else { return };
        for p in std::iter::once(&mut t.insertion_point).chain(&mut t.alignment_point) {
            p.x += self.by[0];
            p.y += self.by[1];
        }
    }
}

fn standing(area: [f64; 4], going: &HashSet<Handle>) -> (Vec<Label>, Vec<[XY; 2]>) {
    let stays = |h: Handle| !going.contains(&h) && !super::rerun::is_going(h);
    let (mut found, mut lines) = (Vec::new(), Vec::new());
    for design in [serde_json::json!({"layer": "*-AM-AS-G", "type": "LWPOLYLINE", "bounds": area}), serde_json::json!({"type": "POLYLINE3D", "bounds": area})] {
        let _ = crate::bridge::visit_query_pages(design, 500, |e| {
            if stays(e.common().handle) {
                lines.extend(lines_of(&e));
            }
            Ok(())
        });
    }
    let _ = crate::bridge::visit_query_pages(serde_json::json!({"type": "TEXT", "bounds": area}), 2000, |e| {
        if let EntityType::Text(t) = &e {
            let c = e.common();
            let printed = !crate::nlcs::is_check_or_analysis_layer(&c.layer);
            if printed && stays(c.handle) {
                found.push(Label::of(t));
            }
        }
        Ok(())
    });
    (found, lines)
}

pub(super) fn moves<'a>(ctx: &Ctx, own: impl Iterator<Item = &'a EntityType>, others: impl Iterator<Item = &'a EntityType>, going: &[Handle]) -> Vec<Move> {
    let k = ctx.k;
    let cell = 20.0 * k;
    let mut stacks: Vec<Vec<(usize, Label)>> = Vec::new();
    let mut lines = Cells::new(cell);
    let mut own_lines = Cells::new(cell);
    for (i, e) in own.enumerate() {
        if let EntityType::Text(t) = e {
            let label = Label::of(t);
            match stacks.last_mut().filter(|s| s.last().is_some_and(|(j, above)| j + 1 == i && above.stands_under(&label))) {
                Some(stack) => stack.push((i, label)),
                None => stacks.push(vec![(i, label)]),
            }
        }
        let ahead = if is_symbol(e) { SYMBOL_BEFORE_LINE_MM * k } else { 0.0 };
        for line in lines_of(e) {
            lines.add(line, &line);
            own_lines.add((line, ahead), &line);
        }
    }
    if stacks.is_empty() {
        return Vec::new();
    }
    let others: Vec<&EntityType> = others.collect();
    let areas: Vec<Vec<XY>> = others.iter().flat_map(|e| areas_of(e)).collect();
    let reach = f64::from(if areas.is_empty() { REACH_MM } else { REACH_IN_ITS_AREA_MM }[0]) * k;
    let b = extent(stacks.iter().flatten().flat_map(|(_, l)| l.corners()));
    let mut taken = Cells::new(cell);
    let (texts, design) = standing([b[0] - reach, b[1] - reach, b[2] + reach, b[3] + reach], &going.iter().copied().collect());
    for label in texts {
        taken.add(label, &label.corners());
    }
    for line in design {
        lines.add(line, &line);
    }
    for e in others {
        if let EntityType::Text(t) = e {
            let label = Label::of(t);
            taken.add(label, &label.corners());
        }
        for line in lines_of(e) {
            lines.add(line, &line);
        }
    }
    let widest = |s: &[(usize, Label)]| s.iter().map(|(_, l)| l.half[0]).fold(0.0, f64::max);
    stacks.sort_by(|a, b| b[0].1.half[1].total_cmp(&a[0].1.half[1]).then(widest(a).total_cmp(&widest(b))));
    let (anywhere, in_its_area) = (places(REACH_MM), places(REACH_IN_ITS_AREA_MM));
    let mut out = Vec::new();
    for stack in stacks {
        let corners: Vec<XY> = stack.iter().flat_map(|(_, l)| l.corners()).collect();
        let (texts, crossing) = (taken.near(&corners, reach), lines.near(&corners, reach));
        let area = areas.iter().find(|area| stack.iter().all(|(_, l)| l.lies_in(area)));
        let stays_in_its_area = |own: XY| area.is_none_or(|area| stack.iter().all(|(_, l)| l.moved(own).lies_in(area)));
        let mut best = (f64::MAX, [0.0, 0.0]);
        for (far, place) in if area.is_some() { &in_its_area } else { &anywhere } {
            if *far >= best.0 {
                break;
            }
            let own = place.map(|mm| mm * k);
            if !stays_in_its_area(own) {
                continue;
            }
            let cost = far
                + stack
                    .iter()
                    .map(|(_, l)| {
                        let l = l.moved(own);
                        let covered = texts.iter().filter(|t| l.covers(t, CLEARANCE_MM * k)).count();
                        let crossed = crossing.iter().filter(|c| l.crossed_by(c, CLEARANCE_MM * k)).take(MOST_LINES_COUNTED).count();
                        covered as f64 * COVERED_TEXT_COST + crossed as f64 * CROSSED_LINE_COST
                    })
                    .sum::<f64>();
            if cost < best.0 {
                best = (cost, own);
            }
        }
        for (n, (index, label)) in stack.into_iter().enumerate() {
            let there = label.moved(best.1);
            if best.1 != [0.0, 0.0] {
                let near = own_lines.near(&label.corners(), OWN_LINE_WITHIN_MM * k);
                let edge = |c: &[XY; 2]| label.nearest_edge(nearest_on(c, label.middle).1);
                let named = near
                    .iter()
                    .map(|(c, ahead)| {
                        let on = nearest_on(c, edge(c)).1;
                        let at = label.nearest_edge(on);
                        ((on[0] - at[0]).hypot(on[1] - at[1]) - ahead, on)
                    })
                    .filter(|(d, _)| *d <= OWN_LINE_WITHIN_MM * k)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map_or(label.middle, |(_, on)| on);
                let end = there.nearest_edge(named);
                let leader = (n == 0 && area.is_none() && (end[0] - named[0]).hypot(end[1] - named[1]) > LEADER_FROM_MM * k).then_some([named, end]);
                out.push(Move { index, by: [there.middle[0] - label.middle[0], there.middle[1] - label.middle[1]], leader });
            }
            taken.add(there, &there.corners());
        }
    }
    out
}

pub(super) fn leader(ctx: &Ctx, line: [XY; 2], text: &EntityType) -> EntityType {
    let c = text.common();
    let mut e = crate::emit::polylines(&[(line.to_vec(), false)], &c.layer, ctx.k, None).remove(0);
    e.common_mut().extended_data = c.extended_data.clone();
    if let Some(mut data) = c.extended_data.get_record(crate::bridge::XDATA_APP).cloned() {
        data.values.retain(|value| !matches!(value, XDataValue::String(field) if field.starts_with("as=")));
        data.add_value(XDataValue::String(format!("{LEADER}=ja")));
        e.common_mut().extended_data.upsert_record(data);
    }
    e
}

const LEADER: &str = "aanhaallijn";

pub(super) fn is_leader(line: &EntityType) -> bool {
    super::data_value(line, LEADER).is_some()
}

impl Out {
    pub(super) fn keep_apart(&mut self, ctx: &Ctx, others: &[&Out], going: &[Handle]) {
        for (spec, e) in self.moved_apart(ctx, others, going) {
            self.put(&spec, [e]);
        }
    }

    pub(super) fn keep_apart_beside(&mut self, ctx: &Ctx, on: &LayerSpec, line: Option<EntityType>, going: &[Handle]) {
        let given = line.is_some();
        self.put(on, line);
        self.keep_apart(ctx, &[], going);
        if let (true, Some((_, drawn))) = (given, self.layers.iter_mut().find(|(spec, _)| spec.name == on.name)) {
            drawn.pop();
        }
    }

    pub(super) fn moved_apart(&mut self, ctx: &Ctx, others: &[&Out], going: &[Handle]) -> Vec<(LayerSpec, EntityType)> {
        let moves = moves(ctx, self.entities(), others.iter().flat_map(|o| o.entities()), going);
        let owner: Vec<usize> = self.layers.iter().enumerate().flat_map(|(n, (_, es))| std::iter::repeat_n(n, es.len())).collect();
        let specs: Vec<LayerSpec> = self.layers.iter().map(|(spec, _)| spec.clone()).collect();
        let mut texts: Vec<&mut EntityType> = self.entities_mut().collect();
        let mut leaders = Vec::new();
        for m in moves {
            let text = &mut *texts[m.index];
            m.apply(text);
            leaders.extend(m.leader.map(|line| (specs[owner[m.index]].clone(), leader(ctx, line, text))));
        }
        leaders
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_at_a_manhole_can_all_be_read_and_a_free_text_stays() {
        let ctx = Ctx { f: 1.0, k: 0.25, site: None, opt: super::super::CivielOptions::default() };
        let text = |at: XY, value: &str, mm: f64, rotation: f64| crate::emit::text(at, value, mm * ctx.k, rotation, "T", None);
        let pipe = crate::emit::polylines(&[(vec![[-30.0, 0.0], [30.0, 0.0]], false)], "G", ctx.k, None);
        let mut drawn = vec![
            text([0.0, 0.5], "V02", 2.5, 0.0),
            text([0.5, 0.4], "BOB +1,42", 1.8, 0.0),
            text([-0.5, 0.4], "BOB +1,38", 1.8, 0.0),
            text([0.2, 0.3], "mv +3,26", 1.8, 0.7),
            text([0.0, 0.6], "PVC Ø250  L=50,00 m  i=1:250", 1.8, 0.0),
            text([25.0, 4.0], "V03", 2.5, 0.0),
        ];
        let moved = moves(&ctx, drawn.iter().chain(&pipe), std::iter::empty(), &[]);
        assert!(moved.iter().all(|m| m.index != 0 && m.index != 5));
        for m in &moved {
            m.apply(&mut drawn[m.index]);
        }
        let labels: Vec<Label> = drawn.iter().map(|e| if let EntityType::Text(t) = e { Label::of(t) } else { unreachable!() }).collect();
        for (i, a) in labels.iter().enumerate() {
            assert!(!a.crossed_by(&[[-30.0, 0.0], [30.0, 0.0]], 0.0), "text {i} lies on the pipe");
            assert!(labels[i + 1..].iter().all(|b| !a.covers(b, 0.0)), "text {i} is covered");
        }
    }

    #[test]
    fn a_text_that_names_an_area_gives_way_without_leaving_it() {
        let ctx = Ctx { f: 1.0, k: 0.25, site: None, opt: super::super::CivielOptions::default() };
        let strip = |low: f64| vec![[-30.0, low], [30.0, low], [30.0, low + 2.0], [-30.0, low + 2.0]];
        let fills: Vec<EntityType> = [0.0, 2.0].map(|low| EntityType::Hatch(Box::new(crate::plannen::hatch(&[strip(low)], false, 1.0)))).into();
        let text = |at: XY, value: &str| crate::emit::text(at, value, 1.8 * ctx.k, 0.0, "T", None);
        let mut named = vec![text([0.0, 1.0], "footway 2.00 m"), text([0.0, 3.0], "parking 2.00 m")];
        let across: Vec<EntityType> = [0.6, 1.0, 1.4, 2.6, 3.0, 3.4].map(|y| text([0.0, y], "PVC 315  L=77.16 m")).into();
        let moved = moves(&ctx, named.iter(), fills.iter().chain(&across), &[]);
        assert_eq!(moved.len(), 2);
        for m in &moved {
            m.apply(&mut named[m.index]);
        }
        for (e, low) in named.iter().zip([0.0, 2.0]) {
            let EntityType::Text(t) = e else { unreachable!() };
            assert!(Label::of(t).lies_in(&strip(low)), "{} left its area", t.value);
            assert!(across.iter().all(|a| if let EntityType::Text(a) = a { !Label::of(t).covers(&Label::of(a), 0.0) } else { true }), "{} is covered", t.value);
        }
    }
}
