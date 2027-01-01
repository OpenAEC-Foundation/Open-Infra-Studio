use std::collections::HashMap;

use ocs_plugin_api::host::codec::EntityType;
use ocs_plugin_api::host::XDataValue;
use serde_json::Value as Json;
use uuid::Uuid;

use super::kinds::Kind;
use super::record::{Status, Value};
use super::shape::Ring;
use super::views::plan::{Drawn, Placed};
use super::views::{Looks, View};
use crate::civiel::model3d::MeshBuilder;
use crate::datum::Datum;
use crate::gis::bag3d::triangulate;
use crate::gis::citygml::{corners, Rings};
use crate::gis::crs::XY;
use crate::identity;

pub const TAG: &str = "body";
const ROLE: &str = "oi.role";
const DATUM: &str = "oi.datum";
const PRINT: &str = "oi.print";
const POSE: &str = "oi.pose";
const STANDS_ON: &str = "oi.stands_on";
const HARDLY: f64 = 1e-3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Roof,
    Wall,
    Ground,
    Ceiling,
    Other,
}

impl Role {
    pub const ALL: [Role; 5] = [Role::Roof, Role::Wall, Role::Ground, Role::Ceiling, Role::Other];

    pub fn word(self) -> &'static str {
        match self {
            Role::Roof => "roof",
            Role::Wall => "wall",
            Role::Ground => "ground",
            Role::Ceiling => "ceiling",
            Role::Other => "other",
        }
    }

    fn called(word: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|role| role.word() == word)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub datum: Option<Datum>,
    pub print: String,
    faces: Vec<(Role, Rings)>,
}

fn rings(told: &Json, metres: f64) -> Option<Rings> {
    told.as_array()?.iter().map(|ring| {
        ring.as_array()?.iter().map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()? * metres])).collect::<Option<Vec<_>>>().map(corners).filter(|r| r.len() >= 3)
    }).collect::<Option<Rings>>().filter(|rings| !rings.is_empty())
}

fn print(datum: Option<Datum>, faces: &[(Role, Rings)]) -> String {
    let in_degrees = faces.iter().flat_map(|(_, rings)| rings).flatten().all(|p| p[0].abs() <= 360.0 && p[1].abs() <= 360.0);
    let decimals = if in_degrees { 8 } else { 3 };
    let words = |(role, rings): &(Role, Rings)| rings.iter().flatten().fold(role.word().to_owned(), |said, p| format!("{said} {:.decimals$} {:.decimals$} {:.3}", p[0], p[1], p[2]));
    let mut faces: Vec<String> = faces.iter().map(words).collect();
    faces.sort_unstable();
    let datum = datum.map(|d| d.to_string()).unwrap_or_default();
    let hash = faces.iter().flat_map(|face| face.bytes()).chain(datum.bytes()).fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

impl Body {
    pub fn read(told: &Json, metres: f64, datum: Option<Datum>) -> Option<Body> {
        let of_role = |role: Role| told[role.word()].as_array().into_iter().flatten().map(move |face| Some((role, rings(face, metres)?)));
        let faces: Vec<(Role, Rings)> = Role::ALL.into_iter().flat_map(of_role).collect::<Option<_>>()?;
        (!faces.is_empty()).then(|| Body { datum, print: print(datum, &faces), faces })
    }

    pub fn placed(&self, to: &dyn Fn(f64, f64) -> Result<XY, String>, unit_factor: f64) -> Result<Body, String> {
        let point = |p: &[f64; 3]| to(p[0], p[1]).map(|[x, y]| [x, y, p[2] * unit_factor]);
        let faces = self.faces.iter().map(|(role, rings)| Ok((*role, rings.iter().map(|ring| ring.iter().map(point).collect::<Result<_, String>>()).collect::<Result<_, String>>()?)));
        Ok(Body { datum: self.datum, print: self.print.clone(), faces: faces.collect::<Result<_, String>>()? })
    }

    pub fn gone_along(&self, stood: &[Placed], stands: &Placed) -> Option<Body> {
        let now = Pose::of_outline(stands)?;
        let motion = stood.iter().find_map(|placed| Pose::of_outline(placed)?.motion(now))?;
        let mut body = self.placed(&|x, y| Ok(motion.of([x, y])), 1.0).ok()?;
        if motion.mirror.is_some() {
            body.faces.iter_mut().flat_map(|(_, rings)| rings).for_each(|ring| ring.reverse());
        }
        Some(body)
    }

    pub fn same_within(&self, other: &Body, metres_per_unit: f64, tolerance: f64) -> bool {
        self.datum == other.datum && self.faces.len() == other.faces.len() && self.faces.iter().zip(&other.faces).all(|((role, a), (other_role, b))| {
            role == other_role && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| {
                a.len() == b.len() && a.iter().zip(b).all(|(p, q)| {
                    (p[0] - q[0]).abs() * metres_per_unit <= tolerance && (p[1] - q[1]).abs() * metres_per_unit <= tolerance && (p[2] - q[2]).abs() <= tolerance
                })
            })
        })
    }

    pub fn stands_as(&self, shown: &[EntityType]) -> bool {
        let mut bodies = shown.iter().filter(|e| is_body(e)).peekable();
        bodies.peek().is_some() && bodies.all(|e| print_of(e) == Some(self.print.as_str()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn views(&self, kind: &Kind, looks: &Looks, id: Uuid, record: Uuid, status: Status, placed: &Placed, value: &dyn Fn(&str) -> Value) -> Vec<Drawn> {
        let Some(outline) = Pose::of_outline(placed) else { return Vec::new() };
        let mut out = Vec::new();
        for role in Role::ALL {
            let mut mesh = MeshBuilder::default();
            for [a, b, c] in self.faces.iter().filter(|(of, _)| *of == role).flat_map(|(_, rings)| triangulate(rings)) {
                mesh.tri(a, b, c);
            }
            let look = looks.look(&kind.kind, View::Body(role), status, &|p| Some(value(p)));
            for mut entity in mesh.finish(&look.layer.name, None, None) {
                let Some(pose) = Pose::of_mesh(&entity) else { continue };
                let mut tie = identity::thing_view(id, TAG, record);
                let datum = self.datum.map(|d| d.to_string()).unwrap_or_default();
                for (key, told) in [(ROLE, role.word().to_owned()), (DATUM, datum), (PRINT, self.print.clone()), (POSE, pose.told()), (STANDS_ON, outline.told())] {
                    tie.add_value(XDataValue::String(format!("{key}={told}")));
                }
                entity.common_mut().extended_data.upsert_record(tie);
                out.push(Drawn { layer: look.layer.clone(), entity });
            }
        }
        out
    }
}

pub fn is_body(e: &EntityType) -> bool {
    identity::view_of(e).is_some_and(|(_, tag)| tag == TAG)
}

pub fn print_of(e: &EntityType) -> Option<&str> {
    identity::view_says(e, PRINT)
}

pub fn role_of(e: &EntityType) -> Role {
    identity::view_says(e, ROLE).and_then(Role::called).unwrap_or(Role::Other)
}

pub fn datum_of(e: &EntityType) -> Option<Datum> {
    Datum::named(identity::view_says(e, DATUM)?)
}

pub fn triangles(e: &EntityType) -> Vec<[[f64; 3]; 3]> {
    let EntityType::Mesh(mesh) = e else { return Vec::new() };
    let at = |i: usize| mesh.vertices.get(i).map(|v| [v.x, v.y, v.z]);
    let fan = |face: &[usize]| (1..face.len().saturating_sub(1)).filter_map(|i| Some([at(face[0])?, at(face[i])?, at(face[i + 1])?])).collect::<Vec<_>>();
    mesh.faces.iter().flat_map(|face| fan(&face.vertices)).collect()
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub datum: Option<Datum>,
    pub triangles: Vec<[[f64; 3]; 3]>,
    pub floor: Vec<[[f64; 3]; 3]>,
}

impl Model {
    fn of<'a>(bodies: impl Iterator<Item = &'a EntityType>) -> Option<Model> {
        let mut distinct: Vec<&EntityType> = Vec::new();
        for body in bodies {
            if !distinct.iter().any(|other| super::stands::same_view(other, body)) {
                distinct.push(body);
            }
        }
        let datum = datum_of(distinct.first()?);
        let floor = distinct.iter().filter(|e| role_of(e) == Role::Ground).flat_map(|e| triangles(e)).collect();
        Some(Model { datum, triangles: distinct.into_iter().flat_map(triangles).collect(), floor })
    }

    pub fn corners(&self, metres: f64) -> (Vec<[f64; 3]>, Vec<[usize; 3]>) {
        let (mut points, mut known) = (Vec::new(), HashMap::new());
        let triangles = self.triangles.iter().map(|t| {
            t.map(|[x, y, z]| {
                *known.entry([x, y, z].map(|v| (v / metres * 1000.0).round() as i64)).or_insert_with(|| {
                    points.push([x, y, z / metres]);
                    points.len() - 1
                })
            })
        }).filter(|[a, b, c]| a != b && b != c && a != c).collect();
        (points, triangles)
    }

    pub fn cut(&self, from: XY, to: XY) -> Vec<Vec<XY>> {
        let length = apart(from, to);
        let way = [(to[0] - from[0]) / length, (to[1] - from[1]) / length];
        let off = |p: [f64; 3]| (p[0] - from[0]) * way[1] - (p[1] - from[1]) * way[0];
        let crossing = |a: [f64; 3], b: [f64; 3]| {
            let (a, b) = if a.map(f64::to_bits) < b.map(f64::to_bits) { (a, b) } else { (b, a) };
            let t = off(a) / (off(a) - off(b));
            let at = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
            [(at[0] - from[0]) * way[0] + (at[1] - from[1]) * way[1], at[2]]
        };
        let pieces = self.triangles.iter().filter_map(|t| {
            let ends: Vec<XY> = (0..3).map(|i| (t[i], t[(i + 1) % 3])).filter(|(a, b)| (off(*a) >= 0.0) != (off(*b) >= 0.0)).map(|(a, b)| crossing(a, b)).collect();
            within([*ends.first()?, *ends.get(1)?], length)
        });
        chained(pieces.collect())
    }
}

fn within([a, b]: [XY; 2], length: f64) -> Option<[XY; 2]> {
    let clipped = |p: XY, q: XY| {
        let d = p[0].clamp(0.0, length);
        if d == p[0] { p } else { [d, p[1] + (q[1] - p[1]) * (d - p[0]) / (q[0] - p[0])] }
    };
    let outside = a[0].max(b[0]) <= 0.0 || a[0].min(b[0]) >= length;
    (!outside && apart(a, b) > 1e-6).then(|| [clipped(a, b), clipped(b, a)])
}

fn chained(pieces: Vec<[XY; 2]>) -> Vec<Vec<XY>> {
    let key = |p: XY| p.map(|v| (v * 1e4).round() as i64);
    let mut at: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    for (i, piece) in pieces.iter().enumerate() {
        piece.iter().for_each(|p| at.entry(key(*p)).or_default().push(i));
    }
    let mut left: Vec<bool> = vec![true; pieces.len()];
    let onward = |from: XY, left: &mut Vec<bool>| {
        let next = at.get(&key(from))?.iter().copied().find(|i| left[*i])?;
        left[next] = false;
        let [a, b] = pieces[next];
        Some(if key(a) == key(from) { b } else { a })
    };
    let mut out = Vec::new();
    for i in 0..pieces.len() {
        if !std::mem::take(&mut left[i]) {
            continue;
        }
        let mut line = std::collections::VecDeque::from(pieces[i]);
        while let Some(p) = line.back().copied().and_then(|end| onward(end, &mut left)) {
            line.push_back(p);
        }
        while let Some(p) = line.front().copied().and_then(|end| onward(end, &mut left)) {
            line.push_front(p);
        }
        out.push(straightened(line.into()));
    }
    out
}

fn straightened(line: Vec<XY>) -> Vec<XY> {
    let mut out: Vec<XY> = Vec::new();
    for p in line {
        while let [.., a, b] = out[..] {
            let bend = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
            let onward = (b[0] - a[0]) * (p[0] - b[0]) + (b[1] - a[1]) * (p[1] - b[1]) >= 0.0;
            if !onward || bend.abs() > HARDLY * apart(a, p) {
                break;
            }
            out.pop();
        }
        out.push(p);
    }
    out
}

#[derive(Default)]
pub struct Models<'a>(HashMap<Uuid, Vec<&'a EntityType>>);

impl<'a> Models<'a> {
    pub fn among(entities: impl Iterator<Item = &'a EntityType>) -> Models<'a> {
        let mut found: HashMap<Uuid, Vec<&EntityType>> = HashMap::new();
        for e in entities {
            if let Some((thing, _)) = identity::view_of(e).filter(|(_, tag)| tag == TAG) {
                found.entry(thing).or_default().push(e);
            }
        }
        Models(found)
    }

    pub fn standing_on(&self, own: Uuid, stored: Uuid, outline: &[(u32, Option<Ring>, &EntityType)]) -> Option<Model> {
        if self.0.is_empty() {
            return None;
        }
        let placed = super::views::plan::placed_of(outline)?;
        let copies = outline.iter().map(|(.., e)| identity::copy_of(stored, e.common().handle));
        std::iter::once(own).chain(copies).chain([stored]).find_map(|thing| {
            let mut here = self.0.get(&thing)?.iter().copied().filter(|e| !left_behind(e, &placed)).peekable();
            let drawn_as = identity::view_record_of(here.peek()?);
            Model::of(here.filter(|e| identity::view_record_of(e) == drawn_as))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    from: XY,
    to: XY,
    size: f64,
}

fn apart(a: XY, b: XY) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn turned(ring: &[XY]) -> f64 {
    let [x, y] = ring.first().copied().unwrap_or_default();
    (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).map(|(a, b)| (a[0] - x) * (b[1] - y) - (b[0] - x) * (a[1] - y)).sum::<f64>() / 2.0
}

impl Pose {
    fn of(points: &[XY], size: f64) -> Option<Pose> {
        let from = *points.first()?;
        let to = points.iter().copied().max_by(|a, b| apart(*a, from).total_cmp(&apart(*b, from)))?;
        (apart(from, to) > HARDLY).then_some(Pose { from, to, size })
    }

    fn of_outline(placed: &Placed) -> Option<Pose> {
        let Placed::Areas(polygons) = placed else { return None };
        let largest = polygons.iter().filter_map(|rings| rings.first()).max_by(|a, b| turned(a).abs().total_cmp(&turned(b).abs()))?;
        Pose::of(largest, polygons.iter().flatten().map(|ring| turned(ring)).sum())
    }

    fn of_mesh(e: &EntityType) -> Option<Pose> {
        let EntityType::Mesh(mesh) = e else { return None };
        let points: Vec<XY> = mesh.vertices.iter().map(|v| [v.x, v.y]).collect();
        let flat = Pose::of(&points, 0.0)?;
        let aside = |p: &XY| turned(&[flat.from, flat.to, *p]) / apart(flat.from, flat.to);
        Some(Pose { size: points.iter().map(aside).find(|off| off.abs() > HARDLY).map_or(0.0, f64::signum), ..flat })
    }

    fn told(self) -> String {
        let Pose { from: [a, b], to: [c, d], size } = self;
        format!("{a},{b},{c},{d},{size}")
    }

    fn read(e: &EntityType, key: &str) -> Option<Pose> {
        let numbers: Vec<f64> = identity::view_says(e, key)?.split(',').map(|n| n.parse().ok()).collect::<Option<_>>()?;
        let [a, b, c, d, size] = numbers[..] else { return None };
        Some(Pose { from: [a, b], to: [c, d], size })
    }

    fn motion(self, now: Pose) -> Option<Motion> {
        let same_length = (apart(self.from, self.to) - apart(now.from, now.to)).abs() <= HARDLY;
        let same_size = self.size * now.size == 0.0 || (self.size.abs() - now.size.abs()).abs() <= HARDLY.max(self.size.abs() * 1e-6);
        let mirror = (self.size * now.size < 0.0).then(|| self.heading());
        (same_length && same_size).then(|| Motion { from: self.from, mirror, turn: now.heading() - self.heading(), to: now.from })
    }

    fn heading(self) -> f64 {
        (self.to[1] - self.from[1]).atan2(self.to[0] - self.from[0])
    }
}

#[derive(Clone, Copy, Debug)]
struct Motion {
    from: XY,
    mirror: Option<f64>,
    turn: f64,
    to: XY,
}

impl Motion {
    fn of(self, p: XY) -> XY {
        let (sin, cos) = self.turn.sin_cos();
        let [dx, dy] = self.mirror.map_or([p[0] - self.from[0], p[1] - self.from[1]], |axis| {
            let (sin, cos) = (2.0 * axis).sin_cos();
            let (dx, dy) = (p[0] - self.from[0], p[1] - self.from[1]);
            [dx * cos + dy * sin, dx * sin - dy * cos]
        });
        [self.to[0] + dx * cos - dy * sin, self.to[1] + dx * sin + dy * cos]
    }

    fn back(self) -> Motion {
        Motion { from: self.to, mirror: self.mirror.map(|axis| axis + self.turn), turn: -self.turn, to: self.from }
    }
}

struct Travelled {
    mesh: Option<Motion>,
    outline: Option<Motion>,
    stood: Pose,
}

fn travelled(e: &EntityType, placed: &Placed) -> Option<Travelled> {
    let stood = Pose::read(e, POSE)?;
    Some(Travelled { mesh: stood.motion(Pose::of_mesh(e)?), outline: Pose::read(e, STANDS_ON)?.motion(Pose::of_outline(placed)?), stood })
}

fn end_at_the_same(t: &Travelled) -> Option<bool> {
    let (mesh, outline) = t.mesh.zip(t.outline)?;
    let faces_alike = t.stood.size == 0.0 || mesh.mirror.is_some() == outline.mirror.is_some();
    Some(faces_alike && [t.stood.from, t.stood.to].into_iter().all(|p| apart(mesh.of(p), outline.of(p)) <= HARDLY))
}

fn at_rest(t: &Travelled) -> bool {
    let stays = |motion: Motion| motion.mirror.is_none() && [t.stood.from, t.stood.to].into_iter().all(|p| apart(motion.of(p), p) <= HARDLY);
    t.outline.is_some_and(stays) && t.mesh.is_some_and(stays)
}

pub fn feet(e: &EntityType) -> Vec<XY> {
    let Some(((stood, outline), now)) = Pose::read(e, POSE).zip(Pose::read(e, STANDS_ON)).zip(Pose::of_mesh(e)) else { return Vec::new() };
    let Some(motion) = stood.motion(now) else { return Vec::new() };
    let mirrored = (stood.size == 0.0).then(|| Motion { mirror: Some(stood.heading()), ..motion });
    std::iter::once(motion).chain(mirrored).map(|motion| motion.of(outline.from)).collect()
}

pub fn left_behind(e: &EntityType, placed: &Placed) -> bool {
    travelled(e, placed).is_none_or(|t| end_at_the_same(&t) != Some(true))
}

pub enum Follow {
    Stays,
    Moves(Box<EntityType>),
    NoLongerFits,
}

pub fn follow(e: &EntityType, placed: &Placed) -> Follow {
    let Some(t) = travelled(e, placed) else { return Follow::NoLongerFits };
    let Some(outline) = t.outline else { return Follow::NoLongerFits };
    if at_rest(&t) {
        return Follow::Stays;
    }
    let Some(mesh) = t.mesh else { return Follow::NoLongerFits };
    let mut moved = e.clone();
    let goes_along = end_at_the_same(&t) == Some(true);
    if let EntityType::Mesh(m) = &mut moved {
        if !goes_along {
            for v in &mut m.vertices {
                let [x, y] = outline.of(mesh.back().of([v.x, v.y]));
                (v.x, v.y) = (x, y);
            }
        }
        if outline.mirror.is_some() {
            m.faces.iter_mut().for_each(|face| face.vertices.reverse());
        }
    }
    for (key, pose) in [(POSE, Pose::of_mesh(&moved)), (STANDS_ON, Pose::of_outline(placed))] {
        if let Some(pose) = pose {
            identity::view_says_now(&mut moved, key, &pose.told());
        }
    }
    Follow::Moves(Box::new(moved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_goes_with_its_outline_and_leaves_an_outline_of_another_shape() {
        let kinds = crate::things::kinds::Kinds::shipped().unwrap();
        let kind = kinds.get("building@3").unwrap();
        let looks = Looks::new(crate::localisation::Region::Netherlands, 500.0, 1.0);
        let told = serde_json::json!({"roof": [[[[0.0, 0.0, 8.0], [10.0, 0.0, 8.0], [10.0, 5.0, 8.0], [0.0, 5.0, 8.0], [0.0, 0.0, 8.0]]]], "wall": [[[[0.0, 0.0, 1.0], [10.0, 0.0, 1.0], [10.0, 0.0, 8.0], [0.0, 0.0, 8.0]]]]});
        let body = Body::read(&told, 1.0, None).unwrap();
        let outline = |f: &dyn Fn(XY) -> XY| Placed::Areas(vec![vec![[[0.0, 0.0], [10.0, 0.0], [10.0, 5.0], [0.0, 5.0]].into_iter().map(f).collect()]]);
        let drawn = body.views(kind, &looks, Uuid::new_v4(), Uuid::new_v4(), Status::Existing, &outline(&|p| p), &|_| Value::Unknown(crate::things::record::Reason::Absent));
        assert_eq!(drawn.iter().map(|d| role_of(&d.entity)).collect::<Vec<_>>(), [Role::Roof, Role::Wall]);
        let roof = &drawn[0].entity;
        assert!(matches!(follow(roof, &outline(&|p| p)), Follow::Stays));
        let quarter = |[x, y]: XY| [100.0 - y, 50.0 + x];
        let Follow::Moves(moved) = follow(roof, &outline(&quarter)) else { panic!("stays") };
        let corners = |e: &EntityType| triangles(e).into_iter().flatten().map(|[x, y, z]| [x, y, z].map(|v| (v * 1000.0).round() as i64)).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(corners(&moved), std::collections::BTreeSet::from([[100_000, 50_000, 8000], [100_000, 60_000, 8000], [95_000, 60_000, 8000], [95_000, 50_000, 8000]]));
        assert!(matches!(follow(&moved, &outline(&quarter)), Follow::Stays));
        let mut moved_by_hand = roof.clone();
        if let EntityType::Mesh(mesh) = &mut moved_by_hand {
            for v in &mut mesh.vertices {
                [v.x, v.y] = quarter([v.x, v.y]);
            }
        }
        assert!(!left_behind(&moved_by_hand, &outline(&quarter)) && left_behind(roof, &outline(&quarter)));
        let mut cut = Model::of(drawn.iter().map(|d| &d.entity)).unwrap().cut([2.0, -5.0], [2.0, 5.0]);
        cut[0].sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
        assert_eq!(cut, [[[5.0, 1.0], [5.0, 8.0], [10.0, 8.0]]]);
        assert!(matches!(follow(roof, &outline(&|[x, y]| [x * 1.5, y])), Follow::NoLongerFits));
        let across = |[x, y]: XY| [-x, y];
        let Follow::Moves(mirrored) = follow(roof, &outline(&across)) else { panic!("does not follow a mirrored outline") };
        assert_eq!(corners(&mirrored), std::collections::BTreeSet::from([[0, 0, 8000], [-10_000, 0, 8000], [-10_000, 5000, 8000], [0, 5000, 8000]]));
        let looks_up = |e: &EntityType| triangles(e).into_iter().all(|[a, b, c]| (b[0] - a[0]) * (c[1] - a[1]) > (b[1] - a[1]) * (c[0] - a[0]));
        assert!(looks_up(roof) && looks_up(&mirrored));
        assert!(matches!(follow(&mirrored, &outline(&across)), Follow::Stays));
    }
}
