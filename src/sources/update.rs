use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::sources::meaning::{same_text, undotted, Geometry as Meant, Thing};
use crate::things::kinds::without_revision;
use crate::things::record::{Reason, Status, Value};

pub type XY = [f64; 2];

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Point(XY),
    Lines(Vec<Vec<XY>>),
    Areas(Vec<Vec<Vec<XY>>>),
}

#[derive(Clone, Debug)]
pub struct Supplied {
    pub kind: String,
    pub identifier: Option<String>,
    pub quality: Option<String>,
    pub status: Status,
    pub properties: BTreeMap<String, Value>,
    pub relations: BTreeMap<String, String>,
    pub shape: Shape,
    pub model: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "how", content = "metres")]
pub enum Moved {
    By(f64),
    Reshaped(f64),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Difference {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<(String, serde_json::Value, serde_json::Value)>,
    pub properties: Vec<(String, Option<Value>, Option<Value>)>,
    pub relations: Vec<(String, Option<String>, Option<String>)>,
    pub status: Option<(Status, Status)>,
    pub quality: Option<(Option<String>, Option<String>)>,
    pub moved: Option<Moved>,
    pub model: bool,
}

impl Difference {
    pub fn none(&self) -> bool {
        self.columns.is_empty() && self.properties.is_empty() && self.relations.is_empty() && self.status.is_none() && self.quality.is_none() && self.moved.is_none() && !self.model
    }
}

#[derive(Debug, Default)]
pub struct Comparison {
    pub pairs: Vec<(usize, usize, Difference)>,
    pub added: Vec<usize>,
    pub missing: Vec<usize>,
    pub unmatched_old: Vec<usize>,
    pub unmatched_new: Vec<usize>,
    pub repeated: usize,
}

pub fn shape_of(thing: &Thing, to: &dyn Fn(f64, f64) -> Result<XY, String>) -> Result<Shape, String> {
    match thing.parts.first().map(|p| &p.geometry) {
        Some(Meant::Point(v)) => Ok(Shape::Point(to(v.x, v.y)?)),
        Some(Meant::Line(_)) => {
            let mut lines = Vec::new();
            for part in &thing.parts {
                if let Meant::Line(vs) = &part.geometry {
                    lines.push(vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?);
                }
            }
            Ok(Shape::Lines(lines))
        }
        Some(Meant::Ring(_)) => {
            let mut polygons: Vec<Vec<Vec<XY>>> = Vec::new();
            let mut at: HashMap<usize, usize> = HashMap::new();
            for (i, part) in thing.parts.iter().enumerate() {
                let Meant::Ring(vs) = &part.geometry else { continue };
                let ring = vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?;
                match part.hole_of.and_then(|o| at.get(&o)) {
                    Some(&p) => polygons[p].push(ring),
                    None => {
                        at.insert(i, polygons.len());
                        polygons.push(vec![ring]);
                    }
                }
            }
            Ok(Shape::Areas(polygons))
        }
        None => Err("no geometry".into()),
    }
}

fn nothing(v: Option<&Value>) -> bool {
    match v {
        None => true,
        Some(Value::Unknown(Reason::Absent | Reason::DeclaredEmpty | Reason::Sentinel)) => true,
        Some(Value::Text(t)) => t.trim().is_empty(),
        _ => false,
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

pub fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    if nothing(a) && nothing(b) {
        return true;
    }
    match (a, b) {
        (Some(Value::Number(x)), Some(Value::Number(y))) => close(*x, *y),
        (Some(Value::Elevation(x)), Some(Value::Elevation(y))) => x.datum() == y.datum() && close(x.metres(), y.metres()),
        (Some(Value::Text(x)), Some(Value::Text(y))) => same_text(x, y),
        (Some(Value::Table(x)), Some(Value::Table(y))) => x == y,
        (Some(Value::Unknown(x)), Some(Value::Unknown(y))) => x == y,
        _ => false,
    }
}

pub fn differences(old: &Supplied, new: &Supplied, tolerance: f64) -> Difference {
    let mut properties = Vec::new();
    let names: std::collections::BTreeSet<&String> = old.properties.keys().chain(new.properties.keys()).collect();
    for name in names {
        let (a, b) = (old.properties.get(name), new.properties.get(name));
        if !same(a, b) {
            properties.push((name.clone(), a.cloned(), b.cloned()));
        }
    }
    let roles: std::collections::BTreeSet<&String> = old.relations.keys().chain(new.relations.keys()).collect();
    let relations = roles.into_iter().filter(|role| old.relations.get(*role) != new.relations.get(*role)).map(|role| (role.clone(), old.relations.get(role).cloned(), new.relations.get(role).cloned())).collect();
    let status = (old.status != new.status).then_some((old.status, new.status));
    let quality = (old.quality != new.quality).then(|| (old.quality.clone(), new.quality.clone()));
    Difference { columns: Vec::new(), properties, relations, status, quality, moved: moved(&old.shape, &new.shape, tolerance), model: old.model != new.model }
}

fn rings(s: &Shape) -> Vec<(Vec<XY>, bool)> {
    match s {
        Shape::Point(p) => vec![(vec![*p], false)],
        Shape::Lines(lines) => lines.iter().map(|l| (l.clone(), false)).collect(),
        Shape::Areas(polygons) => polygons.iter().flatten().map(|r| (r.clone(), true)).collect(),
    }
}

fn tidy(ring: &[XY], closed: bool, tolerance: f64) -> Vec<XY> {
    let mut out: Vec<XY> = Vec::with_capacity(ring.len());
    for p in ring {
        if out.last().is_none_or(|q: &XY| (p[0] - q[0]).hypot(p[1] - q[1]) > tolerance) {
            out.push(*p);
        }
    }
    if closed && out.len() > 1 && (out[0][0] - out[out.len() - 1][0]).hypot(out[0][1] - out[out.len() - 1][1]) <= tolerance {
        out.pop();
    }
    out
}

fn to_outline(p: XY, outline: &[(Vec<XY>, bool)]) -> f64 {
    let mut best = f64::INFINITY;
    for (ring, closed) in outline {
        if ring.len() == 1 {
            best = best.min((p[0] - ring[0][0]).hypot(p[1] - ring[0][1]));
            continue;
        }
        let n = if *closed { ring.len() } else { ring.len() - 1 };
        for i in 0..n {
            best = best.min(crate::gis::vector::segment_distance(p, ring[i], ring[(i + 1) % ring.len()]));
        }
    }
    best
}

fn apart(a: &[(Vec<XY>, bool)], b: &[(Vec<XY>, bool)]) -> f64 {
    let one = |from: &[(Vec<XY>, bool)], to: &[(Vec<XY>, bool)]| from.iter().flat_map(|(r, _)| r.iter()).map(|p| to_outline(*p, to)).fold(0.0, f64::max);
    one(a, b).max(one(b, a))
}

fn signed_area(ring: &[XY]) -> f64 {
    let n = ring.len();
    (0..n).map(|i| ring[i][0] * ring[(i + 1) % n][1] - ring[(i + 1) % n][0] * ring[i][1]).sum::<f64>() / 2.0
}

fn canonical(ring: &[XY], closed: bool) -> Vec<XY> {
    let mut r = ring.to_vec();
    let lowest = |r: &[XY]| (0..r.len()).min_by(|&i, &j| r[i][0].total_cmp(&r[j][0]).then(r[i][1].total_cmp(&r[j][1]))).unwrap_or(0);
    if closed {
        if signed_area(&r) < 0.0 {
            r.reverse();
        }
        let at = lowest(&r);
        r.rotate_left(at);
    } else if r.len() > 1 && (r[r.len() - 1][0], r[r.len() - 1][1]) < (r[0][0], r[0][1]) {
        r.reverse();
    }
    r
}

fn moved(old: &Shape, new: &Shape, tolerance: f64) -> Option<Moved> {
    let a: Vec<(Vec<XY>, bool)> = rings(old).into_iter().map(|(r, c)| (tidy(&r, c, tolerance), c)).collect();
    let b: Vec<(Vec<XY>, bool)> = rings(new).into_iter().map(|(r, c)| (tidy(&r, c, tolerance), c)).collect();
    let far = apart(&a, &b);
    if far <= tolerance {
        return None;
    }
    let ca: Vec<Vec<XY>> = a.iter().map(|(r, c)| canonical(r, *c)).collect();
    let cb: Vec<Vec<XY>> = b.iter().map(|(r, c)| canonical(r, *c)).collect();
    if ca.len() == cb.len() && ca.iter().zip(&cb).all(|(x, y)| x.len() == y.len()) {
        let shifts: Vec<XY> = ca.iter().flatten().zip(cb.iter().flatten()).map(|(p, q)| [q[0] - p[0], q[1] - p[1]]).collect();
        let n = shifts.len() as f64;
        let mean = shifts.iter().fold([0.0, 0.0], |s, d| [s[0] + d[0] / n, s[1] + d[1] / n]);
        if shifts.iter().all(|d| (d[0] - mean[0]).hypot(d[1] - mean[1]) <= tolerance) {
            return Some(Moved::By(mean[0].hypot(mean[1])));
        }
    }
    Some(Moved::Reshaped(far))
}

pub fn anchor(s: &Shape) -> XY {
    let all: Vec<XY> = rings(s).into_iter().flat_map(|(r, _)| r).collect();
    let n = all.len().max(1) as f64;
    all.iter().fold([0.0, 0.0], |a, p| [a[0] + p[0] / n, a[1] + p[1] / n])
}

pub fn shifted_together(moves: &[(XY, XY)], metre: f64) -> bool {
    const TURNED_OR_SCALED: f64 = 0.1;
    let middle = |of: &dyn Fn(&(XY, XY)) -> XY| {
        [0, 1].map(|axis| {
            let mut values: Vec<f64> = moves.iter().map(|m| of(m)[axis]).collect();
            values.sort_by(f64::total_cmp);
            values.get(values.len() / 2).copied().unwrap_or_default()
        })
    };
    let shift = |(from, to): &(XY, XY)| [to[0] - from[0], to[1] - from[1]];
    let away = |a: XY, b: XY| (a[0] - b[0]).hypot(a[1] - b[1]);
    let (common, centre) = (middle(&shift), middle(&|m| m.0));
    let together = moves.iter().filter(|m| away(shift(m), common) <= metre + TURNED_OR_SCALED * away(m.0, centre)).count();
    together * 2 > moves.len()
}

pub fn extent(s: &Shape) -> [f64; 4] {
    rings(s).into_iter().flat_map(|(r, _)| r).fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |e, p| [e[0].min(p[0]), e[1].min(p[1]), e[2].max(p[0]), e[3].max(p[1])])
}

fn outline_key(s: &Supplied) -> String {
    let grid = |x: f64| (x * 100.0).round() as i64;
    let mut parts: Vec<Vec<(i64, i64)>> = rings(&s.shape).into_iter().map(|(r, c)| canonical(&tidy(&r, c, 0.005), c).into_iter().map(|p| (grid(p[0]), grid(p[1]))).collect()).collect();
    parts.sort();
    format!("{parts:?}")
}

fn place_key(s: &Supplied) -> String {
    format!("{}|{}", without_revision(&s.kind), outline_key(s))
}

fn number_and_outline_key(s: &Supplied) -> String {
    format!("{}|{}", s.identifier.as_deref().unwrap_or_default(), outline_key(s))
}

fn same_kind(a: &Supplied, b: &Supplied) -> bool {
    without_revision(&a.kind) == without_revision(&b.kind)
}

fn content_key(s: &Supplied) -> String {
    let mut out = without_revision(&s.kind).to_string();
    for (name, v) in &s.properties {
        if nothing(Some(v)) {
            continue;
        }
        let said = match v {
            Value::Number(n) => format!("{n:.9e}"),
            Value::Elevation(e) => format!("{:.9e}@{:?}", e.metres(), e.datum().map(|d| d.to_string())),
            Value::Text(t) => undotted(t).to_string(),
            other => format!("{other:?}"),
        };
        out.push_str(&format!("|{name}={said}"));
    }
    out
}

fn content_and_status_key(s: &Supplied) -> String {
    format!("{:?}|{}", s.status, content_key(s))
}

fn unique<'a>(items: impl Iterator<Item = (usize, String)>) -> HashMap<String, Option<usize>> {
    let mut by: HashMap<String, Option<usize>> = HashMap::new();
    for (i, key) in items {
        by.entry(key).and_modify(|v| *v = None).or_insert(Some(i));
    }
    by
}

fn alone_together(old: &[Supplied], new: &[Supplied], old_left: &[usize], new_left: &[usize], tolerance: f64, joins: fn(&Supplied, &Supplied) -> bool) -> Vec<(usize, usize)> {
    let cell = tolerance.max(0.01);
    let corner = |s: &Supplied| [0, 1].map(|axis| (extent(&s.shape)[axis] / cell).floor() as i64);
    let mut by_corner: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    for &j in new_left {
        by_corner.entry(corner(&new[j])).or_default().push(j);
    }
    let same_place = |i: usize, j: usize| joins(&old[i], &new[j]) && moved(&old[i].shape, &new[j].shape, tolerance).is_none();
    let together: Vec<(usize, usize)> = old_left
        .iter()
        .flat_map(|&i| {
            let [column, row] = corner(&old[i]);
            let around = (column - 1..=column + 1).flat_map(move |c| (row - 1..=row + 1).map(move |r| [c, r]));
            around.filter_map(|at| by_corner.get(&at)).flatten().copied().filter(move |&j| same_place(i, j)).map(move |j| (i, j)).collect::<Vec<_>>()
        })
        .collect();
    let (mut of_old, mut of_new): (HashMap<usize, usize>, HashMap<usize, usize>) = Default::default();
    for (i, j) in &together {
        *of_old.entry(*i).or_default() += 1;
        *of_new.entry(*j).or_default() += 1;
    }
    together.into_iter().filter(|(i, j)| of_old[i] == 1 && of_new[j] == 1).collect()
}

const NEAR: f64 = 10.0;

fn near(a: &Supplied, b: &Supplied) -> bool {
    let (p, q) = (anchor(&a.shape), anchor(&b.shape));
    (p[0] - q[0]).hypot(p[1] - q[1]) <= NEAR
}

fn numbered(a: &Supplied, b: &Supplied) -> bool {
    a.identifier.is_some() && b.identifier.is_some()
}

fn near_with_a_status_not_stated(a: &Supplied, b: &Supplied) -> bool {
    near(a, b) && [a, b].iter().any(|s| s.status == Status::Unknown)
}

pub fn compare(old: &[Supplied], new: &[Supplied], stable: bool, tolerance: f64) -> Comparison {
    let mut c = Comparison::default();
    let mut old_left: Vec<usize> = (0..old.len()).collect();
    let mut new_left: Vec<usize> = (0..new.len()).collect();
    if stable {
        let mut count: HashMap<&str, (usize, usize)> = HashMap::new();
        for o in old.iter().filter_map(|o| o.identifier.as_deref()) {
            count.entry(o).or_default().0 += 1;
        }
        for n in new.iter().filter_map(|n| n.identifier.as_deref()) {
            count.entry(n).or_default().1 += 1;
        }
        fn lasting<'a>(s: &'a Supplied, count: &HashMap<&str, (usize, usize)>) -> Option<&'a str> {
            s.identifier.as_deref().filter(|id| count.get(id).is_some_and(|(a, b)| *a <= 1 && *b <= 1))
        }
        c.repeated = count.values().filter(|(a, b)| *a > 1 || *b > 1).map(|(a, b)| a.max(b)).sum();
        let by_id: HashMap<&str, usize> = new.iter().enumerate().filter_map(|(j, n)| lasting(n, &count).map(|id| (id, j))).collect();
        let mut used = vec![false; new.len()];
        old_left.clear();
        for (i, o) in old.iter().enumerate() {
            match lasting(o, &count).map(|id| by_id.get(id)) {
                Some(Some(&j)) => {
                    used[j] = true;
                    c.pairs.push((i, j, differences(o, &new[j], tolerance)));
                }
                Some(None) => c.missing.push(i),
                None => old_left.push(i),
            }
        }
        new_left.clear();
        for (j, n) in new.iter().enumerate().filter(|(j, _)| !used[*j]) {
            if lasting(n, &count).is_some() { c.added.push(j) } else { new_left.push(j) }
        }
    }
    let same_place = |content: fn(&Supplied) -> String| move |s: &Supplied| format!("{}#{}", place_key(s), content(s));
    type Key<'a> = &'a dyn Fn(&Supplied) -> String;
    let alike = |key: Key, joins: fn(&Supplied, &Supplied) -> bool, old_left: &[usize], new_left: &[usize]| -> Vec<(usize, usize)> {
        let a = unique(old_left.iter().map(|&i| (i, key(&old[i]))));
        let b = unique(new_left.iter().map(|&j| (j, key(&new[j]))));
        a.iter().filter_map(|(k, i)| Some(((*i)?, (*b.get(k)?)?))).filter(|(i, j)| joins(&old[*i], &new[*j])).collect()
    };
    let of_any_kind = |_: &Supplied, _: &Supplied| true;
    type Stage<'a> = &'a dyn Fn(&[usize], &[usize]) -> Vec<(usize, usize)>;
    let stages: [Stage; 8] = [
        &|a, b| alike(&same_place(content_and_status_key), same_kind, a, b),
        &|a, b| alike(&same_place(content_key), same_kind, a, b),
        &|a, b| alike(&place_key, same_kind, a, b),
        &|a, b| alone_together(old, new, a, b, tolerance, same_kind),
        &|a, b| alike(&content_and_status_key, near, a, b),
        &|a, b| alike(&content_key, near_with_a_status_not_stated, a, b),
        &|a, b| alike(&number_and_outline_key, numbered, a, b),
        &|a, b| alone_together(old, new, a, b, tolerance, of_any_kind),
    ];
    for stage in stages {
        let matched = stage(&old_left, &new_left);
        let (joined_old, joined_new): (HashSet<usize>, HashSet<usize>) = matched.iter().copied().unzip();
        c.pairs.extend(matched.into_iter().map(|(i, j)| (i, j, differences(&old[i], &new[j], tolerance))));
        old_left.retain(|i| !joined_old.contains(i));
        new_left.retain(|j| !joined_new.contains(j));
    }
    for &j in &new_left {
        let contested = old_left.iter().any(|&i| same_kind(&old[i], &new[j]) && near(&old[i], &new[j]));
        if contested { c.unmatched_new.push(j) } else { c.added.push(j) }
    }
    c.unmatched_old = old_left;
    c.pairs.sort_by_key(|(i, ..)| *i);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(x: f64, y: f64, height: f64) -> Supplied {
        Supplied { kind: "tree@1".into(), identifier: None, quality: None, status: Status::Existing, properties: [("height".to_string(), Value::Number(height))].into(), relations: BTreeMap::new(), shape: Shape::Point([x, y]), model: None }
    }

    #[test]
    fn without_identifiers_a_taller_tree_and_a_moved_one_are_followed_and_two_alike_are_not_guessed() {
        let old = vec![tree(0.0, 0.0, 6.0), tree(20.0, 0.0, 9.0), tree(40.0, 0.0, 5.0), tree(41.0, 0.0, 5.0)];
        let new = vec![tree(0.0, 0.0, 7.0), tree(22.0, 0.0, 9.0), tree(40.5, 0.0, 5.0), tree(41.5, 0.0, 5.0)];
        let c = compare(&old, &new, false, 0.001);
        let pairs: Vec<(usize, usize)> = c.pairs.iter().map(|(i, j, _)| (*i, *j)).collect();
        assert_eq!(pairs, [(0, 0), (1, 1)]);
        assert_eq!(c.pairs[0].2.properties.len(), 1);
        assert_eq!(c.pairs[1].2.moved, Some(Moved::By(2.0)));
        assert_eq!((c.unmatched_old.len(), c.unmatched_new.len(), c.added.len()), (2, 2, 0));
    }

    #[test]
    fn an_identifier_two_objects_share_never_joins_them() {
        let named = |id: &str, x: f64, height: f64| Supplied { identifier: Some(id.into()), ..tree(x, 0.0, height) };
        let old = vec![named("7", 0.0, 6.0), named("7", 30.0, 9.0), named("8", 60.0, 4.0)];
        let new = vec![named("7", 30.0, 9.0), named("7", 0.0, 7.0), named("8", 60.0, 4.5)];
        let c = compare(&old, &new, true, 0.001);
        let pairs: Vec<(usize, usize)> = c.pairs.iter().map(|(i, j, _)| (*i, *j)).collect();
        assert_eq!(pairs, [(0, 1), (1, 0), (2, 2)]);
        assert_eq!(c.repeated, 2);
        assert!(c.added.is_empty() && c.missing.is_empty() && c.unmatched_old.is_empty() && c.unmatched_new.is_empty());
    }

    #[test]
    fn a_ring_started_elsewhere_and_turned_the_other_way_is_the_same_outline() {
        let square = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let turned = vec![[10.0, 10.0], [10.0, 0.0], [0.0, 0.0], [0.0, 10.0], [10.0, 10.0]];
        assert_eq!(moved(&Shape::Areas(vec![vec![square.clone()]]), &Shape::Areas(vec![vec![turned]]), 0.001), None);
        let shifted: Vec<XY> = square.iter().map(|p| [p[0] + 0.5, p[1]]).collect();
        assert_eq!(moved(&Shape::Areas(vec![vec![square]]), &Shape::Areas(vec![vec![shifted]]), 0.001), Some(Moved::By(0.5)));
    }
}
