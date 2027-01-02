use std::collections::HashMap;
use std::ops::Range;

use super::{FromEdition, P3, XY};
use crate::{cores, quick_hash::QuickHash};

const STEP: f64 = 0.15;
const USUAL_REACH: f64 = 3.0;
const LONGEST_REACH: f64 = 100.0;
const ALONE: usize = 4;
const CROWDED: usize = 200;
const ENOUGH_FOR_A_LEVEL: usize = 100;

fn square_distance(a: P3, b: P3) -> f64 { (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) }

fn has_ground_between(a: P3, b: P3, ground: &[P3]) -> bool {
    ground.iter().any(|p| (a[0] - p[0]) * (b[0] - p[0]) + (a[1] - p[1]) * (b[1] - p[1]) < 0.0)
}

struct Nearby {
    reach: f64,
    points: Vec<(P3, usize)>,
    squares: HashMap<(i64, i64), Range<usize>, QuickHash>,
}

impl Nearby {
    fn new(points: &[P3], reach: f64) -> Self {
        let square = |i: &usize| Self::square(points[*i], reach);
        let mut order: Vec<usize> = (0..points.len()).collect();
        order.sort_by_cached_key(square);
        let mut squares = HashMap::default();
        let mut start = 0;
        for same in order.chunk_by(|i, j| square(i) == square(j)) {
            squares.insert(square(&same[0]), start..start + same.len());
            start += same.len();
        }
        Self { reach, points: order.into_iter().map(|i| (points[i], i)).collect(), squares }
    }

    fn square(p: P3, reach: f64) -> (i64, i64) { ((p[0] / reach).floor() as i64, (p[1] / reach).floor() as i64) }

    fn points_of(&self, p: P3) -> impl Iterator<Item = &(P3, usize)> {
        let (x, y) = Self::square(p, self.reach);
        (-1..=1).flat_map(move |dx| (-1..=1).map(move |dy| (x + dx, y + dy)))
            .filter_map(|square| self.squares.get(&square)).flat_map(|range| &self.points[range.clone()])
            .filter(move |(q, _)| square_distance(*q, p) <= self.reach * self.reach)
    }

    fn of(&self, p: P3) -> impl Iterator<Item = usize> + '_ { self.points_of(p).map(|&(_, i)| i) }

    fn in_company(points: &[P3], units: f64) -> Self {
        let mut reach = USUAL_REACH;
        loop {
            let near = Self::new(points, reach * units);
            let mut company: Vec<usize> = points.iter().step_by(points.len().div_ceil(1000)).map(|&p| near.of(p).take(CROWDED + 2).count() - 1).collect();
            let middle = company.len() / 2;
            reach *= match *company.select_nth_unstable(middle).1 {
                0..=ALONE if reach < LONGEST_REACH => 2.0,
                n if n > CROWDED => 0.5,
                _ => return near,
            };
        }
    }
}

struct Joined(Vec<usize>);

impl Joined {
    fn apart(n: usize) -> Self { Self((0..n).collect()) }

    fn join(&mut self, i: usize, j: usize) {
        let (a, b) = (self.root(i), self.root(j));
        self.0[a.max(b)] = a.min(b);
    }

    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
}

fn bodies(local: &[f64], near: &Nearby, ground: &Nearby, step: f64) -> Vec<Vec<usize>> {
    let workers = cores::count();
    let part = near.points.len().div_ceil(workers).max(1);
    let mut all = Joined::apart(local.len());
    cores::in_order(near.points.len().div_ceil(part), workers, || |k| {
        let mut joined = Joined::apart(local.len());
        for &(p, i) in near.points.iter().skip(k * part).take(part) {
            let mut beside = None;
            for &(q, j) in near.points_of(p) {
                if j <= i || (local[i] - local[j]).abs() > step || joined.root(i) == joined.root(j) { continue; }
                if !has_ground_between(p, q, beside.get_or_insert_with(|| ground.points_of(p).map(|g| g.0).collect::<Vec<_>>())) { joined.join(i, j); }
            }
        }
        joined
    }, |joined| {
        for (i, &with) in joined.0.iter().enumerate() { all.join(i, with); }
        true
    });
    let mut bodies = vec![Vec::new(); local.len()];
    for i in 0..local.len() { bodies[all.root(i)].push(i); }
    bodies.retain(|body| !body.is_empty());
    bodies
}

#[derive(Default)]
pub(super) struct Water {
    pub bank: Vec<usize>,
    pub largest: Option<(usize, [f64; 2])>,
    pub adjustment: f64,
    pub isolated: usize,
    pub off_level: Option<(f64, XY)>,
}

fn median(values: &mut [f64]) -> f64 {
    let n = values.len();
    let (left, middle, _) = values.select_nth_unstable_by(n / 2, f64::total_cmp);
    if n % 2 == 1 { *middle } else { (left.iter().copied().fold(f64::NEG_INFINITY, f64::max) + *middle) / 2.0 }
}

fn lower_median(heights: &mut [f64]) -> Option<f64> {
    let middle = heights.len().checked_sub(1)? / 2;
    Some(*heights.select_nth_unstable_by(middle, f64::total_cmp).1)
}

fn level_on_its_own_side(own: f64, mut around: Vec<f64>, step: f64) -> f64 {
    const LEAST_SHARE: usize = 3;
    let (mut level, mut alike) = (own, Vec::new());
    for _ in 0..3 {
        alike = around.iter().copied().filter(|z| (z - level).abs() <= step).collect();
        let middle = lower_median(&mut alike).unwrap_or(level);
        if middle == level { break; }
        level = middle;
    }
    if alike.len() * LEAST_SHARE >= around.len() { level } else { lower_median(&mut around).unwrap_or(own) }
}

impl Water {
    fn level(&mut self, points: &mut [FromEdition], body: &[usize], units: f64) {
        let span = |axis: usize| body.iter().map(|&i| points[i].0[axis]).fold([f64::INFINITY, f64::NEG_INFINITY], |[lo, hi], x| [lo.min(x), hi.max(x)]);
        let [x, u] = span(0);
        let [y, v] = span(1);
        let axis = usize::from(v - y > u - x);
        let length = (u - x).max(v - y);
        let start = [x, y][axis];
        let sections = ((length / (50.0 * units)).floor() as usize).clamp(1, (body.len() / 20).max(1));
        let position = |p: P3| (p[axis] - start) / length.max(units) * sections as f64;
        let mut samples = vec![Vec::new(); sections];
        for &i in body {
            let p = points[i].0;
            samples[(position(p) as usize).min(sections - 1)].push(p[2]);
        }
        let mut levels: Vec<_> = samples.iter_mut().enumerate().filter(|(_, s)| s.len() >= 5 || sections == 1)
            .map(|(i, s)| (i as f64 + 0.5, median(s))).collect();
        if levels.len() > 1 && length < 2.0 * (u - x).min(v - y) {
            let (low, high) = levels.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &(_, z)| (lo.min(z), hi.max(z)));
            if high - low <= 0.10 * units {
                levels = vec![(0.5, median(&mut samples.concat()))];
            }
        }
        let mut bounds = [f64::INFINITY, f64::NEG_INFINITY];
        for &i in body {
            let p = &mut points[i].0;
            let at = position(*p);
            let j = levels.partition_point(|&(centre, _)| centre < at);
            let (a, lo) = levels[j.saturating_sub(1)];
            let (b, hi) = levels[j.min(levels.len() - 1)];
            let z = if a == b { lo } else { lo + (hi - lo) * (at - a) / (b - a) };
            self.adjustment = self.adjustment.max((z - p[2]).abs() / units);
            p[2] = z;
            bounds[0] = bounds[0].min(z / units);
            bounds[1] = bounds[1].max(z / units);
        }
        if self.largest.is_none_or(|(n, _)| body.len() > n) { self.largest = Some((body.len(), bounds)); }
    }

    pub fn from_returns(points: &mut Vec<FromEdition>, wet: &[bool], cell: f64, units: f64) -> Self {
        let mut water = Self::default();
        if !wet.contains(&true) { return water; }
        let (returns, dry): (Vec<usize>, Vec<usize>) = (0..points.len()).partition(|&i| wet[i]);
        let at = |of: &[usize]| of.iter().map(|&i| points[i].0).collect::<Vec<P3>>();
        let (measured, ground) = (at(&returns), at(&dry));
        let measured = measured.as_slice();
        let near = Nearby::in_company(measured, units);
        let beside = Nearby::new(&ground, near.reach);
        let seen_from = |i: usize| {
            let p = measured[i];
            let (around, beside) = (near.points_of(p).collect::<Vec<_>>(), beside.points_of(p).map(|g| g.0).collect::<Vec<_>>());
            let every = around.len().div_ceil(ENOUGH_FOR_A_LEVEL);
            around.into_iter().step_by(every).filter(move |(q, _)| !has_ground_between(p, *q, &beside))
        };
        let step = STEP * units;
        let local = cores::map(measured.len(), |i| level_on_its_own_side(measured[i][2], seen_from(i).map(|(q, _)| q[2]).collect(), step));
        let bank = cell.max(1.0) * units;
        let mut pinned = vec![false; points.len()];
        for (&i, &p) in dry.iter().zip(&ground) {
            for j in near.of(p).filter(|&j| square_distance(measured[j], p) <= bank * bank) {
                pinned[i] = true;
                pinned[returns[j]] = true;
            }
        }
        let mut isolated = vec![false; points.len()];
        let (mut surfaces, loose): (Vec<_>, Vec<_>) = bodies(&local, &near, &beside, step).into_iter().partition(|body| body.len() >= 3);
        let mut surface_of = vec![None; measured.len()];
        for (k, body) in surfaces.iter().enumerate() { for &i in body { surface_of[i] = Some(k); } }
        let fitted: Vec<(usize, Option<usize>)> = loose.into_iter().flatten().map(|i| {
            let off = |j: usize| (measured[i][2] - local[j]).abs();
            let nearest = near.of(measured[i]).filter_map(|j| surface_of[j].map(|k| (off(j), k))).min_by(|a, b| a.0.total_cmp(&b.0));
            (i, nearest.filter(|(off, _)| *off <= step).map(|(_, k)| k))
        }).collect();
        for (i, surface) in fitted {
            surface_of[i] = surface;
            match surface {
                Some(k) => surfaces[k].push(i),
                None => isolated[returns[i]] = true,
            }
        }
        for body in surfaces {
            let places: Vec<usize> = body.iter().map(|&i| returns[i]).collect();
            water.level(points, &places, units);
            for (i, place) in body.into_iter().zip(places) {
                let [x, y, z] = points[place].0;
                if (z - measured[i][2]).abs() <= step { continue; }
                let mut beside: Vec<f64> = seen_from(i).filter(|(_, j)| surface_of[*j] == surface_of[i]).map(|(q, _)| q[2]).collect();
                let off = (z - lower_median(&mut beside).unwrap_or(z)).abs() / units;
                if off > water.off_level.map_or(STEP, |(most, _)| most) { water.off_level = Some((off, [x, y])); }
            }
        }
        let mut kept = 0;
        for (i, &pin) in pinned.iter().enumerate() {
            if isolated[i] { continue; }
            if pin { water.bank.push(kept); }
            points[kept] = points[i];
            kept += 1;
        }
        water.isolated = points.len() - kept;
        points.truncate(kept);
        water
    }
}
