use ocs_plugin_api::host::codec::EntityType;

use crate::gis::crs::XY;
use crate::gis::site::Metric;

const NO_BEND_M: f64 = 1e-3;
const SAME_DISTANCE_M: f64 = 2e-3;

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
