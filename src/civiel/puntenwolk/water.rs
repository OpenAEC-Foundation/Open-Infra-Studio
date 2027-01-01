use std::collections::HashMap;

use super::{FromEdition, P3};
use crate::quick_hash::QuickHash;

#[derive(Default)]
pub(super) struct Water {
    pub bank: Vec<usize>,
    pub largest: Option<(usize, [f64; 2])>,
    pub adjustment: f64,
    pub isolated: usize,
}

fn median(values: &mut [f64]) -> f64 {
    let n = values.len();
    let (left, middle, _) = values.select_nth_unstable_by(n / 2, f64::total_cmp);
    if n % 2 == 1 { *middle } else { (left.iter().copied().fold(f64::NEG_INFINITY, f64::max) + *middle) / 2.0 }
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
        let size = cell.max(1.0) * units;
        let key = |p: P3| ((p[0] / size).floor() as i64, (p[1] / size).floor() as i64);
        let adjacent = |(x, y): (i64, i64)| (-1..=1).flat_map(move |dx| (-1..=1).map(move |dy| (x + dx, y + dy)));
        let mut cells: HashMap<_, usize, QuickHash> = HashMap::default();
        let mut next = vec![usize::MAX; points.len()];
        for (i, &(p, _)) in points.iter().enumerate() {
            if wet[i] {
                next[i] = cells.insert(key(p), i).unwrap_or(usize::MAX);
            }
        }
        let mut pinned = vec![false; points.len()];
        let mut land = std::collections::HashSet::<_, QuickHash>::default();
        for (i, &(p, _)) in points.iter().enumerate() {
            if wet[i] { continue; }
            land.insert(key(p));
            for k in adjacent(key(p)) {
                let Some(&head) = cells.get(&k) else { continue };
                let mut j = head;
                while j != usize::MAX {
                    let q = points[j].0;
                    if (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) <= size * size {
                        pinned[i] = true;
                        pinned[j] = true;
                    }
                    j = next[j];
                }
            }
        }
        let mut isolated = vec![false; points.len()];
        let mut body = Vec::new();
        let mut stack = Vec::new();
        for i in 0..points.len() {
            if !wet[i] { continue; }
            let start = key(points[i].0);
            let first = cells.get_mut(&start).unwrap();
            if *first == usize::MAX { continue; }
            stack.push((start, std::mem::replace(first, usize::MAX)));
            body.clear();
            while let Some((k, mut j)) = stack.pop() {
                while j != usize::MAX {
                    body.push(j);
                    j = next[j];
                }
                let mut visit = |n| {
                    let Some(head) = cells.get_mut(&n) else { return false };
                    if *head != usize::MAX { stack.push((n, std::mem::replace(head, usize::MAX))); }
                    true
                };
                for n in adjacent(k) {
                    if !visit(n) && cell <= 1.0 && !land.contains(&n) {
                        for other in adjacent(n) { visit(other); }
                    }
                }
            }
            if body.len() >= 3 {
                water.level(points, &body, units);
            } else {
                for &j in &body { isolated[j] = true; }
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
