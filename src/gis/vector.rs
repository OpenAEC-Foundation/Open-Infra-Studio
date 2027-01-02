use serde_json::Value;

use super::crs::{Placement, XY};
use super::site::Site;

#[derive(Clone, Debug, Default)]
pub struct Feature {
    pub point_geometry: bool,
    pub lines: Vec<(Vec<XY>, bool)>,
    pub points: Vec<XY>,
    pub props: serde_json::Map<String, Value>,
    pub table: Option<String>,
    pub areas: Vec<std::ops::Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AreaId(pub u64);

impl AreaId {
    pub fn of<'a>(rings: impl IntoIterator<Item = &'a Vec<XY>>) -> AreaId {
        const FNV_OFFSET: AreaId = AreaId(0xcbf2_9ce4_8422_2325);
        let numbers = rings.into_iter().flat_map(|ring| std::iter::once(ring.len() as u64).chain(ring.iter().flatten().map(|v| v.to_bits())));
        FNV_OFFSET.and(numbers.flat_map(u64::to_le_bytes))
    }

    pub fn of_object<'a>(self, data: impl IntoIterator<Item = &'a str>) -> AreaId {
        self.and(data.into_iter().flat_map(|text| text.bytes().chain([0])))
    }

    fn and(self, bytes: impl Iterator<Item = u8>) -> AreaId {
        const FNV_PRIME: u64 = 0x0100_0000_01b3;
        AreaId(bytes.fold(self.0, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stroke {
    Open,
    Closed,
    Outline(AreaId),
    Hole(AreaId),
}

impl Stroke {
    pub fn is_closed(self) -> bool {
        self != Stroke::Open
    }

    pub fn of_ring(area: AreaId, place_in_its_area: usize) -> Stroke {
        if place_in_its_area == 0 { Stroke::Outline(area) } else { Stroke::Hole(area) }
    }
}

impl From<bool> for Stroke {
    fn from(closed: bool) -> Stroke {
        if closed { Stroke::Closed } else { Stroke::Open }
    }
}

pub type Drawn = Vec<(Vec<XY>, Stroke)>;

impl Feature {
    pub fn push_areas(&mut self, outlines: Vec<Vec<XY>>, holes: Vec<Vec<XY>>) -> Vec<Vec<XY>> {
        let size = |r: &[XY]| if r.len() > 2 { signed_area(r).abs() } else { 0.0 };
        let mut areas: Vec<Vec<Vec<XY>>> = outlines.into_iter().map(|outline| vec![outline]).collect();
        let mut astray = Vec::new();
        for hole in holes {
            let around = label_point(&hole).and_then(|p| areas.iter_mut().filter(|a| point_in_ring(p, &a[0])).min_by(|a, b| size(&a[0]).total_cmp(&size(&b[0]))));
            match around {
                Some(area) => area.push(hole),
                None => astray.push(hole),
            }
        }
        areas.into_iter().for_each(|area| self.push_area(area));
        astray
    }

    pub fn push_area(&mut self, rings: impl IntoIterator<Item = Vec<XY>>) {
        let start = self.lines.len();
        self.lines.extend(rings.into_iter().map(|r| (r, true)));
        if self.lines.len() > start {
            self.areas.push(start..self.lines.len());
        }
    }

    pub fn distance_to(&self, r: Rect, to_site: &dyn Fn(XY) -> Option<XY>) -> f64 {
        let placed = |line: &[XY]| line.iter().filter_map(|at| to_site(*at)).collect::<Vec<XY>>();
        let lines: Vec<Vec<XY>> = self.lines.iter().map(|(line, closed)| placed(line).into_iter().chain(line.first().filter(|_| *closed).and_then(|first| to_site(*first))).collect()).collect();
        let middle = [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0];
        let rings_around = lines.iter().zip(&self.lines).filter(|(ring, (_, closed))| *closed && ring.len() > 2 && point_in_ring(middle, ring)).count();
        if rings_around % 2 == 1 {
            return 0.0;
        }
        let of_lines = lines.iter().flat_map(|line| line.windows(2).map(|w| span_to_rect(w[0], w[1], r)));
        let of_points = placed(&self.points).into_iter().map(|p| span_to_rect(p, p, r));
        of_lines.chain(of_points).fold(f64::INFINITY, f64::min)
    }

    pub fn drop_short_lines(&mut self) {
        let keep: Vec<bool> = self.lines.iter().map(|(l, _)| l.len() >= 2).collect();
        let before = |i: usize| keep[..i.min(keep.len())].iter().filter(|k| **k).count();
        self.areas = self.areas.iter().filter(|a| keep.get(a.start) == Some(&true)).map(|a| before(a.start)..before(a.end)).collect();
        let mut k = keep.into_iter();
        self.lines.retain(|_| k.next().unwrap_or(false));
    }
}

fn xy(v: &Value) -> Option<XY> {
    let a = v.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?])
}

fn ring(v: &Value) -> Vec<XY> {
    v.as_array().map(|a| a.iter().filter_map(xy).collect()).unwrap_or_default()
}

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn add_geometry(g: &Value, f: &mut Feature) {
    let c = &g["coordinates"];
    match g["type"].as_str().unwrap_or("") {
        "Point" => f.points.extend(xy(c)),
        "MultiPoint" => f.points.extend(list(c).filter_map(xy)),
        "LineString" => f.lines.push((ring(c), false)),
        "MultiLineString" => f.lines.extend(list(c).map(|l| (ring(l), false))),
        "Polygon" => f.push_area(list(c).map(ring)),
        "MultiPolygon" => list(c).for_each(|p| f.push_area(list(p).map(ring))),
        "GeometryCollection" => list(&g["geometries"]).for_each(|sub| add_geometry(sub, f)),
        _ => {}
    }
}

pub(crate) fn more_results(v: &Value, received: usize) -> bool {
    let total = |key: &str| v[key].as_u64().or_else(|| v[key].as_str()?.parse().ok());
    ["numberMatched", "totalFeatures"].iter().filter_map(|k| total(k)).any(|n| n > received as u64)
        || v["exceededTransferLimit"] == true
        || v["properties"]["exceededTransferLimit"] == true
        || v["links"].as_array().is_some_and(|links| links.iter().any(|link| link["rel"] == "next"))
        || v["next"].as_str().is_some_and(|s| !s.is_empty())
}

pub fn parse_geojson(v: &Value) -> Vec<Feature> {
    list(&v["features"]).map(|f| geojson_feature(f, f["properties"].as_object().cloned())).collect()
}

pub(crate) fn owned_geojson_feature(mut f: Value) -> Feature {
    let props = match f.get_mut("properties").map(Value::take) {
        Some(Value::Object(props)) => Some(props),
        _ => None,
    };
    geojson_feature(&f, props)
}

fn geojson_feature(f: &Value, props: Option<serde_json::Map<String, Value>>) -> Feature {
    let mut out = Feature { point_geometry: f["geometry"]["type"] == "Point", props: props.unwrap_or_default(), ..Default::default() };
    if f["geometry"].is_object() {
        add_geometry(&f["geometry"], &mut out);
    }
    out
}

fn sample(features: &[Feature]) -> Vec<XY> {
    let mut out = Vec::new();
    for f in features {
        out.extend(f.lines.iter().filter_map(|(l, _)| l.first().copied()));
        out.extend(f.points.iter().copied());
        if out.len() > 200 {
            break;
        }
    }
    out
}

pub fn data_to_site(site: &Site, data_crs: &str, features: &[Feature]) -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
    data_to_site_in(&Placement::current(), site, data_crs, features)
}

pub fn data_to_site_in(placement: &Placement, site: &Site, data_crs: &str, features: &[Feature]) -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
    data_to_in(placement, site, data_crs, &site.crs, features)
}

pub fn data_to(site: &Site, data_crs: &str, to: &str, features: &[Feature]) -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
    data_to_in(&Placement::current(), site, data_crs, to, features)
}

fn data_to_in(placement: &Placement, site: &Site, data_crs: &str, to: &str, features: &[Feature]) -> Result<Box<dyn Fn(XY) -> Option<XY>>, String> {
    let t = placement.transformer(data_crs, &site.crs)?;
    let out = placement.transformer(data_crs, to)?;
    let pts = sample(features);
    let near = |swap: bool| {
        pts.iter()
            .filter(|p| {
                let q = if swap { [p[1], p[0]] } else { **p };
                t.probe(q).is_ok_and(|r| (r[0] - site.origin_e).hypot(r[1] - site.origin_n) < 50_000.0)
            })
            .count()
    };
    let swap = !pts.is_empty() && near(true) > near(false);
    Ok(Box::new(move |p: XY| out.apply(if swap { [p[1], p[0]] } else { p }).ok()))
}

pub fn preview_lines(site: &Site, data_crs: &str, features: &[Feature], clip: bool) -> Result<Vec<Vec<XY>>, String> {
    let to_site = data_to_site(site, data_crs, features)?;
    let to_lon_lat = Placement::current().transformer(&site.crs, "EPSG:4326")?;
    let on_map = |p: &XY| to_lon_lat.apply(site.from_drawing(*p, 1.0)).ok();
    let mut out = Vec::new();
    for feat in features {
        let (lines, points) = feature_to_drawing(site, feat, &*to_site, 1.0, clip);
        for (line, stroke) in &lines {
            let mut pts: Vec<XY> = line.iter().filter_map(on_map).collect();
            if stroke.is_closed() && pts.len() > 2 && pts.first() != pts.last() {
                pts.push(pts[0]);
            }
            if pts.len() > 1 {
                out.push(pts);
            }
        }
        for p in &points {
            if let Some(q) = on_map(p) {
                let d = 0.00002;
                out.push(vec![[q[0] - d, q[1]], [q[0] + d, q[1]]]);
                out.push(vec![[q[0], q[1] - d], [q[0], q[1] + d]]);
            }
        }
    }
    Ok(out)
}

pub fn keep_reaching_the_area(placement: &Placement, site: &Site, data_crs: &str, features: &mut Vec<Feature>) -> Result<(), String> {
    let to_site = data_to_site_in(placement, site, data_crs, features)?;
    features.retain(|f| {
        let (lines, points) = feature_to_drawing(site, f, &*to_site, 1.0, true);
        !lines.is_empty() || !points.is_empty()
    });
    Ok(())
}

pub type Rect = [f64; 4];

pub fn inside(p: XY, r: Rect) -> bool {
    p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3]
}

pub(crate) fn segment_distance(p: XY, a: XY, b: XY) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx * dx + dy * dy;
    let t = if len == 0.0 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len).clamp(0.0, 1.0) };
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

fn span_to_rect(a: XY, b: XY, r: Rect) -> f64 {
    if span_inside(a, b, r).is_some() {
        return 0.0;
    }
    let from_an_end = [a, b].map(|p| (r[0] - p[0]).max(p[0] - r[2]).max(0.0).hypot((r[1] - p[1]).max(p[1] - r[3]).max(0.0)));
    let from_a_corner = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]].map(|corner| segment_distance(corner, a, b));
    from_an_end.into_iter().chain(from_a_corner).fold(f64::INFINITY, f64::min)
}

pub(crate) fn span_inside(a: XY, b: XY, r: Rect) -> Option<(f64, f64)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (p, q) in [(-dx, a[0] - r[0]), (dx, r[2] - a[0]), (-dy, a[1] - r[1]), (dy, r[3] - a[1])] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            if t > t1 {
                return None;
            }
            t0 = t0.max(t);
        } else {
            if t < t0 {
                return None;
            }
            t1 = t1.min(t);
        }
    }
    Some((t0, t1))
}

pub fn clip_line(pts: &[XY], r: Rect) -> Vec<Vec<XY>> {
    let mut out = Vec::new();
    let mut cur: Vec<XY> = Vec::new();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let Some((t0, t1)) = span_inside(a, b, r) else {
            if cur.len() > 1 { out.push(std::mem::take(&mut cur)); } else { cur.clear(); }
            continue;
        };
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let s = [a[0] + t0 * dx, a[1] + t0 * dy];
        let e = [a[0] + t1 * dx, a[1] + t1 * dy];
        if cur.is_empty() {
            cur.push(s);
        }
        cur.push(e);
        if t1 < 1.0 {
            if cur.len() > 1 { out.push(std::mem::take(&mut cur)); } else { cur.clear(); }
        }
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    out
}

pub fn clip_ring(pts: &[XY], r: Rect) -> Vec<XY> {
    type Edge = (fn(XY, Rect) -> bool, fn(XY, XY, Rect) -> XY);
    let edges: [Edge; 4] = [
        (|p, r| p[0] >= r[0], |a, b, r| [r[0], a[1] + (b[1] - a[1]) * (r[0] - a[0]) / (b[0] - a[0])]),
        (|p, r| p[0] <= r[2], |a, b, r| [r[2], a[1] + (b[1] - a[1]) * (r[2] - a[0]) / (b[0] - a[0])]),
        (|p, r| p[1] >= r[1], |a, b, r| [a[0] + (b[0] - a[0]) * (r[1] - a[1]) / (b[1] - a[1]), r[1]]),
        (|p, r| p[1] <= r[3], |a, b, r| [a[0] + (b[0] - a[0]) * (r[3] - a[1]) / (b[1] - a[1]), r[3]]),
    ];
    let mut ring = pts.to_vec();
    for (is_in, cut) in edges {
        if ring.is_empty() {
            break;
        }
        let mut next = Vec::with_capacity(ring.len() + 4);
        for i in 0..ring.len() {
            let a = ring[(i + ring.len() - 1) % ring.len()];
            let b = ring[i];
            match (is_in(a, r), is_in(b, r)) {
                (_, true) => {
                    if !is_in(a, r) {
                        next.push(cut(a, b, r));
                    }
                    next.push(b);
                }
                (true, false) => next.push(cut(a, b, r)),
                (false, false) => {}
            }
        }
        ring = next;
    }
    ring
}

pub(crate) fn signed_area(r: &[XY]) -> f64 {
    let o = r[0];
    (0..r.len())
        .map(|i| {
            let (a, b) = (r[i], r[(i + 1) % r.len()]);
            (a[0] - o[0]) * (b[1] - o[1]) - (b[0] - o[0]) * (a[1] - o[1])
        })
        .sum::<f64>()
        / 2.0
}

pub fn clip_area(rings: &[Vec<XY>], r: Rect) -> Vec<Vec<XY>> {
    clip_rings(AreaId::of(rings), rings, r).into_iter().map(|(ring, _)| ring).collect()
}

fn clip_rings(area: AreaId, rings: &[Vec<XY>], r: Rect) -> Drawn {
    let tidy = |mut ring: Vec<XY>| {
        ring.dedup();
        while ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        ring
    };
    let clipped: Vec<Vec<XY>> = rings.iter().map(|ring| tidy(clip_ring(ring, r))).collect();
    let oriented: Vec<Vec<XY>> = rings
        .iter()
        .zip(&clipped)
        .enumerate()
        .filter(|(_, (_, c))| c.len() > 2)
        .map(|(i, (ring, c))| {
            let mut c = c.clone();
            if (signed_area(ring) > 0.0) != (i == 0) {
                c.reverse();
            }
            c
        })
        .collect();
    let side = |a: XY, b: XY| -> Option<(bool, f64)> {
        [(true, r[0]), (true, r[2]), (false, r[1]), (false, r[3])].into_iter().find(|&(v, c)| {
            let k = usize::from(!v);
            a[k] == c && b[k] == c && a != b
        })
    };
    let mut stops: Vec<((bool, f64), f64)> = Vec::new();
    for p in oriented.iter().flatten() {
        for (v, c) in [(true, r[0]), (true, r[2]), (false, r[1]), (false, r[3])] {
            let (k, along) = if v { (0, 1) } else { (1, 0) };
            if p[k] == c {
                stops.push(((v, c), p[along]));
            }
        }
    }
    let mut edges: Vec<(XY, XY)> = Vec::new();
    for ring in &oriented {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let Some((v, c)) = side(a, b) else {
                edges.push((a, b));
                continue;
            };
            let along = usize::from(v);
            let (lo, hi) = (a[along].min(b[along]), a[along].max(b[along]));
            let mut cuts: Vec<f64> = stops.iter().filter(|(l, t)| *l == (v, c) && *t > lo && *t < hi).map(|(_, t)| *t).collect();
            cuts.sort_by(f64::total_cmp);
            cuts.dedup();
            if b[along] < a[along] {
                cuts.reverse();
            }
            let mut prev = a;
            for t in cuts {
                let p = if v { [c, t] } else { [t, c] };
                edges.push((prev, p));
                prev = p;
            }
            edges.push((prev, b));
        }
    }
    type K = (u64, u64);
    let key = |p: XY| -> K { (p[0].to_bits(), p[1].to_bits()) };
    let mut used = vec![false; edges.len()];
    let mut open: std::collections::HashMap<(K, K), Vec<usize>> = std::collections::HashMap::new();
    for (i, &(a, b)) in edges.iter().enumerate() {
        if side(a, b).is_none() {
            continue;
        }
        if let Some(j) = open.get_mut(&(key(b), key(a))).and_then(Vec::pop) {
            used[i] = true;
            used[j] = true;
        } else {
            open.entry((key(a), key(b))).or_default().push(i);
        }
    }
    if !used.contains(&true) {
        return clipped.into_iter().enumerate().filter(|(_, c)| c.len() > 2).map(|(i, c)| (c, Stroke::of_ring(area, i))).collect();
    }
    let mut from: std::collections::HashMap<K, Vec<usize>> = std::collections::HashMap::new();
    for i in (0..edges.len()).filter(|i| !used[*i]) {
        from.entry(key(edges[i].0)).or_default().push(i);
    }
    let turn = |d: XY, j: usize| {
        let (a, b) = edges[j];
        let e = [b[0] - a[0], b[1] - a[1]];
        let t = (d[0] * e[1] - d[1] * e[0]).atan2(d[0] * e[0] + d[1] * e[1]);
        if t > std::f64::consts::PI - 1e-9 { -std::f64::consts::PI } else { t }
    };
    let mut out = Vec::new();
    for s in 0..edges.len() {
        if used[s] {
            continue;
        }
        let start = key(edges[s].0);
        let mut ring = Vec::new();
        let mut cur = s;
        loop {
            used[cur] = true;
            let (a, b) = edges[cur];
            ring.push(a);
            if key(b) == start {
                break;
            }
            let d = [b[0] - a[0], b[1] - a[1]];
            let next = from.get(&key(b)).into_iter().flatten().copied().filter(|j| !used[*j]).max_by(|i, j| turn(d, *i).total_cmp(&turn(d, *j)));
            let Some(n) = next else { break };
            cur = n;
        }
        let mut i = 0;
        while ring.len() > 3 && i < ring.len() {
            let n = ring.len();
            let (a, p, b) = (ring[(i + n - 1) % n], ring[i], ring[(i + 1) % n]);
            let straight = side(a, p).zip(side(p, b)).is_some_and(|(s, t)| s == t) && {
                let along = usize::from(side(a, p).is_some_and(|(v, _)| v));
                (p[along] - a[along]) * (b[along] - p[along]) > 0.0
            };
            if straight {
                ring.remove(i);
            } else {
                i += 1;
            }
        }
        let ring = tidy(ring);
        if ring.len() > 2 && signed_area(&ring).abs() > 0.0 {
            let stroke = if signed_area(&ring) > 0.0 { Stroke::Outline(area) } else { Stroke::Hole(area) };
            out.push((ring, stroke));
        }
    }
    out
}

pub fn oriented(rings: &[Vec<XY>]) -> Vec<Vec<XY>> {
    rings
        .iter()
        .filter(|ring| ring.len() > 2)
        .enumerate()
        .map(|(i, ring)| if (signed_area(ring) > 0.0) == (i == 0) { ring.clone() } else { ring.iter().rev().copied().collect() })
        .collect()
}

pub fn polygons_of(rings: Vec<Vec<XY>>) -> Vec<Vec<Vec<XY>>> {
    let area = |r: &[XY]| signed_area(r).abs();
    let mut rings: Vec<Vec<XY>> = rings.into_iter().filter(|r| r.len() > 2).collect();
    rings.sort_by(|a, b| area(b).total_cmp(&area(a)));
    let mut polygons: Vec<Vec<Vec<XY>>> = Vec::new();
    for ring in rings {
        let around = label_point(&ring).and_then(|p| polygons.iter_mut().rev().find(|polygon| point_in_ring(p, &polygon[0])));
        match around {
            Some(polygon) => polygon.push(ring),
            None => polygons.push(vec![ring]),
        }
    }
    polygons
}

pub fn feature_polygons(site: &Site, f: &Feature, to_site: &dyn Fn(XY) -> Option<XY>, unit_factor: f64, clip: bool) -> Vec<Vec<Vec<XY>>> {
    f.areas
        .iter()
        .flat_map(|area| {
            let mut one = Feature::default();
            one.push_area(f.lines[area.clone()].iter().map(|(ring, _)| ring.clone()));
            polygons_of(feature_to_drawing(site, &one, to_site, unit_factor, clip).0.into_iter().map(|(ring, _)| ring).collect())
        })
        .collect()
}

pub(crate) fn prop_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

pub fn feature_to_drawing(site: &Site, f: &Feature, to_site: &dyn Fn(XY) -> Option<XY>, unit_factor: f64, clip: bool) -> (Drawn, Vec<XY>) {
    feature_within(site, f, to_site, unit_factor, clip.then(|| site.drawing_rect(unit_factor)))
}

pub fn feature_within(site: &Site, f: &Feature, to_site: &dyn Fn(XY) -> Option<XY>, unit_factor: f64, area: Option<Rect>) -> (Drawn, Vec<XY>) {
    drawing(site, f, to_site, unit_factor, area, true)
}

pub fn feature_within_by_ring(site: &Site, f: &Feature, to_site: &dyn Fn(XY) -> Option<XY>, unit_factor: f64, area: Option<Rect>) -> (Drawn, Vec<XY>) {
    drawing(site, f, to_site, unit_factor, area, false)
}

fn drawing(site: &Site, f: &Feature, to_site: &dyn Fn(XY) -> Option<XY>, unit_factor: f64, area: Option<Rect>, whole: bool) -> (Drawn, Vec<XY>) {
    let conv = |p: XY| to_site(p).map(|q| site.to_drawing(q, unit_factor));
    let converted: Vec<Option<Vec<XY>>> = f
        .lines
        .iter()
        .map(|(raw, closed)| {
            let mut pts: Vec<XY> = raw.iter().filter_map(|p| conv(*p)).collect();
            if *closed && pts.len() > 2 && pts.first() == pts.last() {
                pts.pop();
            }
            (pts.len() >= 2).then_some(pts)
        })
        .collect();
    let mut area_of: Vec<Option<std::ops::Range<usize>>> = vec![None; f.lines.len()];
    let mut ids: std::collections::HashMap<usize, AreaId> = std::collections::HashMap::new();
    for a in &f.areas {
        ids.insert(a.start, AreaId::of(f.lines.get(a.clone()).into_iter().flatten().map(|(ring, _)| ring)));
        for i in a.clone().filter(|i| f.lines.get(*i).is_some_and(|l| l.1)) {
            area_of[i] = Some(a.clone());
        }
    }
    let mut lines = Vec::new();
    for (i, ((_, closed), pts)) in f.lines.iter().zip(&converted).enumerate() {
        let Some(pts) = pts else { continue };
        let stroke = match &area_of[i] {
            _ if !*closed => Stroke::Open,
            Some(area) => Stroke::of_ring(ids[&area.start], i - area.start),
            None => Stroke::Closed,
        };
        let Some(rect) = area else {
            lines.push((pts.clone(), stroke));
            continue;
        };
        if !*closed {
            lines.extend(clip_line(pts, rect).into_iter().map(|l| (l, stroke)));
        } else if !whole {
            let r = clip_ring(pts, rect);
            if r.len() > 2 {
                lines.push((r, stroke));
            }
        } else if let Some(a) = &area_of[i] {
            if i == a.start {
                let rings: Vec<Vec<XY>> = a.clone().filter(|j| area_of.get(*j).is_some_and(|b| b.as_ref() == Some(a))).filter_map(|j| converted[j].clone()).collect();
                lines.extend(clip_rings(ids[&a.start], &rings, rect));
            }
        } else {
            lines.extend(clip_area(std::slice::from_ref(pts), rect).into_iter().map(|r| (r, stroke)));
        }
    }
    let points = f.points.iter().filter_map(|p| conv(*p)).filter(|q| area.is_none_or(|rect| inside(*q, rect))).collect();
    (lines, points)
}

pub fn label_point(ring: &[XY]) -> Option<XY> {
    if ring.len() < 3 {
        return None;
    }
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    let o = ring[0];
    for i in 0..ring.len() {
        let p = [ring[i][0] - o[0], ring[i][1] - o[1]];
        let q = [ring[(i + 1) % ring.len()][0] - o[0], ring[(i + 1) % ring.len()][1] - o[1]];
        let c = p[0] * q[1] - q[0] * p[1];
        a += c;
        cx += (p[0] + q[0]) * c;
        cy += (p[1] + q[1]) * c;
    }
    if a.abs() < 1e-12 {
        return None;
    }
    let c = [cx / (3.0 * a) + o[0], cy / (3.0 * a) + o[1]];
    if point_in_ring(c, ring) {
        return Some(c);
    }
    let mut xs: Vec<f64> = Vec::new();
    for i in 0..ring.len() {
        let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
        if (p[1] > c[1]) != (q[1] > c[1]) {
            xs.push(p[0] + (c[1] - p[1]) / (q[1] - p[1]) * (q[0] - p[0]));
        }
    }
    xs.sort_by(f64::total_cmp);
    xs.chunks(2).filter(|w| w.len() == 2).max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0]))).map(|w| [(w[0] + w[1]) / 2.0, c[1]])
}

pub(crate) fn crosses_ray([x, y]: XY, [[x0, y0], [x1, y1]]: [XY; 2]) -> bool {
    (y1 > y) != (y0 > y) && x < (x0 - x1) * (y - y1) / (y0 - y1) + x1
}

pub fn point_in_ring(p: XY, ring: &[XY]) -> bool {
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        if crosses_ray(p, [ring[j], ring[i]]) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn property_names(features: &[Feature]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for f in features.iter().take(50) {
        for k in f.props.keys() {
            if !names.contains(k) {
                names.push(k.clone());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Rect = [0.0, 0.0, 10.0, 10.0];

    #[test]
    fn line_crossing_is_cut_into_pieces() {
        let pieces = clip_line(&[[-5.0, 5.0], [5.0, 5.0], [15.0, 5.0], [15.0, 8.0], [5.0, 8.0]], R);
        assert_eq!(pieces, vec![vec![[0.0, 5.0], [5.0, 5.0], [10.0, 5.0]], vec![[10.0, 8.0], [5.0, 8.0]]]);
    }

    #[test]
    fn ring_is_clipped_to_rect() {
        let r = clip_ring(&[[-5.0, -5.0], [5.0, -5.0], [5.0, 5.0], [-5.0, 5.0]], R);
        let mut xs: Vec<_> = r.iter().map(|p| (p[0] as i32, p[1] as i32)).collect();
        xs.sort();
        xs.dedup();
        assert_eq!(xs, vec![(0, 0), (0, 5), (5, 0), (5, 5)]);
    }

    fn measure(r: &[XY]) -> (f64, f64) {
        let east = (0..r.len()).map(|i| (r[i], r[(i + 1) % r.len()])).filter(|(a, b)| a[0] == 10.0 && b[0] == 10.0).map(|(a, b)| (b[1] - a[1]).abs()).sum();
        (signed_area(r), east)
    }

    #[test]
    fn an_area_with_a_hole_across_the_edge_is_clipped_as_one() {
        let lake = vec![[-5.0, -5.0], [15.0, -5.0], [15.0, 15.0], [-5.0, 15.0]];
        let island = vec![[6.0, 3.0], [6.0, 7.0], [12.0, 7.0], [12.0, 3.0]];
        let out = clip_area(&[lake.clone(), island.clone()], R);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].len(), 8, "{:?}", out[0]);
        assert_eq!(measure(&out[0]), (84.0, 6.0));
        let cw = |r: &Vec<XY>| r.iter().rev().copied().collect::<Vec<_>>();
        assert_eq!(measure(&clip_area(&[cw(&lake), cw(&island)], R)[0]).1, 6.0);
        let inner = vec![[3.0, 3.0], [3.0, 7.0], [7.0, 7.0], [7.0, 3.0]];
        let out = clip_area(&[lake, inner.clone()], R);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1], inner);
    }

    #[test]
    fn a_ring_without_overlap_is_clipped_as_before() {
        let ring = vec![[-5.0, -5.0], [5.0, -5.0], [5.0, 5.0], [-5.0, 5.0]];
        let out = clip_area(&[ring.clone()], R);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 4, "{out:?}");
        assert_eq!(signed_area(&out[0]), 25.0);
    }

    #[test]
    fn a_concave_ring_leaves_no_bridge_along_the_edge() {
        let u = vec![[2.0, -5.0], [8.0, -5.0], [8.0, 8.0], [6.0, 8.0], [6.0, -2.0], [4.0, -2.0], [4.0, 8.0], [2.0, 8.0]];
        let mut out = clip_area(&[u], R);
        assert_eq!(out.len(), 2, "{out:?}");
        out.sort_by(|a, b| a[0][0].total_cmp(&b[0][0]));
        for (arm, x0) in out.iter().zip([2.0, 6.0]) {
            assert_eq!(arm.len(), 4, "{arm:?}");
            assert_eq!(signed_area(arm), 16.0);
            assert!(arm.iter().all(|p| p[0] == x0 || p[0] == x0 + 2.0), "{arm:?}");
        }
    }

    #[test]
    fn dropping_short_lines_keeps_polygons_together() {
        let mut f = Feature::default();
        f.lines.push((vec![[0.0, 0.0]], false));
        f.push_area([vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0]], vec![[1.0, 1.0]], vec![[1.0, 1.0], [2.0, 1.0], [2.0, 2.0]]]);
        f.push_area([vec![[5.0, 5.0]], vec![[5.0, 5.0], [6.0, 5.0], [6.0, 6.0]]]);
        f.drop_short_lines();
        assert_eq!(f.lines.len(), 3);
        assert_eq!(f.areas, vec![0..2]);
    }

    #[test]
    fn geojson_polygon_and_point() {
        let v: Value = serde_json::from_str(r#"{"features":[{"properties":{"n":1},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}},{"properties":{},"geometry":{"type":"Point","coordinates":[2,3]}}]}"#).unwrap();
        let f = parse_geojson(&v);
        assert_eq!(f.len(), 2);
        assert!(f[0].lines[0].1);
        assert_eq!(f[1].points, vec![[2.0, 3.0]]);
    }
}
