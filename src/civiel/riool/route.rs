use ocs_plugin_api::host::codec::EntityType;

use crate::gis::crs::XY;
use crate::gis::site::Metric;

const NO_BEND_M: f64 = 1e-3;
const SAME_DISTANCE_M: f64 = 2e-3;
const NO_COINCIDENCE_M: f64 = 2e-2;
const RECORDED_TO_M: f64 = 1e-3;

#[derive(Clone, Debug)]
pub struct Route(Vec<Metric>);

#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub starts_at: f64,
    pub from: Metric,
    pub to: Metric,
}

pub struct Crossing {
    pub along: f64,
    pub along_other: f64,
}

pub struct Nearest {
    pub along: f64,
    pub away: f64,
}

#[derive(Clone, Copy)]
pub struct Movement {
    from: Metric,
    to: Metric,
    pub turned: f64,
}

impl Movement {
    pub fn as_one_whole([a, b]: [Metric; 2], [a_now, b_now]: [Metric; 2]) -> Option<Movement> {
        let (was, now) = (Span { starts_at: 0.0, from: a, to: b }, Span { starts_at: 0.0, from: a_now, to: b_now });
        if (was.length() - now.length()).abs() > SAME_DISTANCE_M {
            return None;
        }
        let only_shifted = b.moved(a_now[0] - a[0], a_now[1] - a[1]).distance(b_now) <= SAME_DISTANCE_M;
        let turned = if only_shifted { 0.0 } else { now.direction() - was.direction() };
        Some(Movement { from: a, to: a_now, turned })
    }

    pub fn at_rest(&self) -> bool {
        self.turned == 0.0 && self.from.distance(self.to) <= NO_BEND_M
    }

    pub fn back(self) -> Movement {
        Movement { from: self.to, to: self.from, turned: -self.turned }
    }

    pub fn carry(&self, p: Metric) -> Metric {
        let (sin, cos) = self.turned.sin_cos();
        let (x, y) = (p[0] - self.from[0], p[1] - self.from[1]);
        self.to.moved(x * cos - y * sin, x * sin + y * cos)
    }
}

#[derive(Clone, Copy)]
pub struct Moved {
    pub was: Metric,
    pub now: Metric,
}

impl Moved {
    fn away(&self) -> f64 {
        self.was.distance(self.now)
    }

    fn shift(&self) -> Movement {
        Movement { from: self.was, to: self.now, turned: 0.0 }
    }

    fn missed_by(&self, movement: &Movement) -> f64 {
        movement.carry(self.was).distance(self.now)
    }
}

pub struct Carried {
    pub movement: Movement,
    pub one_end_went_further: bool,
}

pub struct SewerMovements {
    manholes: Vec<Moved>,
    together: Vec<(Movement, f64)>,
}

impl SewerMovements {
    pub fn of(manholes: Vec<Moved>, pipes: impl Iterator<Item = [Moved; 2]>) -> SewerMovements {
        let mut candidates: Vec<(Movement, f64, [Moved; 2])> = pipes
            .filter_map(|ends| {
                let [a, b] = ends;
                let movement = Movement::as_one_whole([a.was, b.was], [a.now, b.now]).filter(|movement| !movement.at_rest())?;
                Some((movement, a.was.distance(b.was), ends))
            })
            .collect();
        candidates.sort_by(|(a, a_length, _), (b, b_length, _)| (a.turned != 0.0).cmp(&(b.turned != 0.0)).then(b_length.total_cmp(a_length)));
        let mut found = SewerMovements { manholes, together: Vec::new() };
        for (movement, length, ends) in candidates {
            if ends.iter().all(|end| found.together.iter().any(|known| carries(known, end))) {
                continue;
            }
            let candidate = (movement, length);
            let carried: Vec<&Moved> = found.manholes.iter().filter(|manhole| carries(&candidate, manhole)).collect();
            let no_coincidence = movement.turned == 0.0 || carried.len() > 2;
            if no_coincidence && carried.iter().filter(|manhole| manhole.away() > SAME_DISTANCE_M).count() > 1 {
                found.together.push(candidate);
            }
        }
        found
    }

    pub fn of_a_pipe(&self, was: [Metric; 2], now: [Metric; 2]) -> Option<Carried> {
        let ends = [Moved { was: was[0], now: now[0] }, Moved { was: was[1], now: now[1] }];
        let [a, b] = ends;
        let as_one = |movement| Some(Carried { movement, one_end_went_further: false });
        let one_further = |movement| Some(Carried { movement, one_end_went_further: true });
        let own = Movement::as_one_whole(was, now);
        if let Some(shift) = own.filter(|own| own.turned == 0.0) {
            return as_one(shift);
        }
        if let Some((movement, _)) = self.together.iter().find(|known| ends.iter().all(|end| carries(known, end))) {
            return as_one(*movement);
        }
        let nearly = |known: &&(Movement, f64)| [(a, b), (b, a)].iter().any(|(one, other)| carries(known, one) && other.missed_by(&known.0) <= other.away() / 2.0);
        if let Some((movement, _)) = self.together.iter().find(nearly) {
            return one_further(*movement);
        }
        let went_without_the_other = |end: &Moved| end.away() > SAME_DISTANCE_M && self.together.iter().any(|known| carries(known, end));
        if ends.iter().any(went_without_the_other) {
            return None;
        }
        let apart = b.missed_by(&a.shift());
        if let Some(turned) = own.filter(|_| apart * apart / (2.0 * was[0].distance(was[1])) > NO_COINCIDENCE_M) {
            return as_one(turned);
        }
        let least = a.away().min(b.away());
        if least <= NO_BEND_M {
            return None;
        }
        if apart <= least / 2.0 {
            let went_the_same_way = |end: &Moved| self.manholes.iter().filter(|manhole| manhole.missed_by(&end.shift()) <= SAME_DISTANCE_M).count();
            return one_further(if went_the_same_way(&b) > went_the_same_way(&a) { b.shift() } else { a.shift() });
        }
        own.and_then(one_further)
    }
}

fn carries((movement, length): &(Movement, f64), manhole: &Moved) -> bool {
    let recorded_to = if movement.turned == 0.0 { 0.0 } else { RECORDED_TO_M * movement.from.distance(manhole.was) / length.max(NO_BEND_M) };
    manhole.missed_by(movement) <= SAME_DISTANCE_M + recorded_to
}

impl Span {
    pub fn length(&self) -> f64 {
        self.from.distance(self.to)
    }

    pub fn direction(&self) -> f64 {
        (self.to[1] - self.from[1]).atan2(self.to[0] - self.from[0])
    }

    fn nearest(&self, p: Metric) -> Nearest {
        let (dx, dy, length) = (self.to[0] - self.from[0], self.to[1] - self.from[1], self.length());
        let t = (((p[0] - self.from[0]) * dx + (p[1] - self.from[1]) * dy) / (length * length).max(1e-18)).clamp(0.0, 1.0);
        Nearest { along: self.starts_at + t * length, away: self.from.towards(self.to, t).distance(p) }
    }

    fn crossing(&self, other: &Span) -> Option<Crossing> {
        let r = [self.to[0] - self.from[0], self.to[1] - self.from[1]];
        let s = [other.to[0] - other.from[0], other.to[1] - other.from[1]];
        let den = r[0] * s[1] - r[1] * s[0];
        if den.abs() < 1e-12 {
            return None;
        }
        let q = [other.from[0] - self.from[0], other.from[1] - self.from[1]];
        let t = (q[0] * s[1] - q[1] * s[0]) / den;
        let u = (q[0] * r[1] - q[1] * r[0]) / den;
        ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then(|| Crossing { along: self.starts_at + t * self.length(), along_other: other.starts_at + u * other.length() })
    }
}

impl Route {
    pub fn new(points: Vec<Metric>) -> Route {
        Route(points)
    }

    pub fn through(from: Metric, bends: &[Metric], to: Metric) -> Route {
        Route(std::iter::once(from).chain(bends.iter().copied()).chain([to]).collect())
    }

    pub fn points(&self) -> &[Metric] {
        &self.0
    }

    pub fn start(&self) -> Metric {
        self.0.first().copied().unwrap_or_default()
    }

    pub fn end(&self) -> Metric {
        self.0.last().copied().unwrap_or_default()
    }

    pub fn spans(&self) -> impl Iterator<Item = Span> + '_ {
        self.0.windows(2).scan(0.0, |run, w| {
            let span = Span { starts_at: *run, from: w[0], to: w[1] };
            *run += span.length();
            Some(span)
        })
    }

    pub fn length(&self) -> f64 {
        self.spans().map(|s| s.length()).sum()
    }

    pub fn span_at(&self, along: f64) -> Span {
        let here = |s: &Span| s.length() > 0.0 && along <= s.starts_at + s.length();
        self.spans().find(here).or_else(|| self.spans().filter(|s| s.length() > 0.0).last()).unwrap_or(Span { starts_at: 0.0, from: self.start(), to: self.end() })
    }

    pub fn at(&self, along: f64) -> Metric {
        let span = self.span_at(along);
        span.from.towards(span.to, (along - span.starts_at) / span.length().max(1e-9))
    }

    pub fn nearest(&self, p: Metric) -> Nearest {
        self.spans().map(|s| s.nearest(p)).min_by(|a, b| a.away.total_cmp(&b.away)).unwrap_or(Nearest { along: 0.0, away: self.start().distance(p) })
    }

    pub fn crossings(&self, other: &Route) -> Vec<Crossing> {
        let mut found: Vec<Crossing> = self.spans().flat_map(|own| other.spans().filter_map(move |span| own.crossing(&span))).collect();
        found.sort_by(|a, b| a.along.total_cmp(&b.along));
        found.dedup_by(|a, b| (a.along - b.along).abs() < NO_BEND_M && (a.along_other - b.along_other).abs() < NO_BEND_M);
        found
    }

    pub fn bends(&self) -> Vec<Metric> {
        let Some((&first, rest)) = self.0.split_first() else { return Vec::new() };
        let Some((&last, between)) = rest.split_last() else { return Vec::new() };
        let straight = Span { starts_at: 0.0, from: first, to: last };
        if between.iter().all(|&p| straight.nearest(p).away <= NO_BEND_M) {
            return Vec::new();
        }
        let mut bends: Vec<Metric> = Vec::with_capacity(between.len());
        for &p in between {
            if p.distance(*bends.last().unwrap_or(&first)) > NO_BEND_M && p.distance(last) > NO_BEND_M {
                bends.push(p);
            }
        }
        bends
    }

    pub fn bends_split_at(&self, along: f64) -> [Vec<Metric>; 2] {
        let (mut before, mut after) = (Vec::new(), Vec::new());
        for span in self.spans().skip(1) {
            match span.starts_at - along {
                further if further < -NO_BEND_M => before.push(span.from),
                further if further > NO_BEND_M => after.push(span.from),
                _ => {}
            }
        }
        [before, after]
    }
}

pub fn drawn_points(e: &EntityType) -> Vec<XY> {
    match e {
        EntityType::LwPolyline(p) if p.vertices.iter().any(|v| v.bulge.abs() > 1e-12) => {
            let arcs: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y, 0.0], v.bulge)).collect();
            crate::geoexport::bulged(&arcs, false).into_iter().map(|p| [p[0], p[1]]).collect()
        }
        _ => super::vertices(e).into_iter().map(|(p, _)| p).collect(),
    }
}
