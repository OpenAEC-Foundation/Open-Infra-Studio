use std::hash::{DefaultHasher, Hash, Hasher};

use ocs_plugin_api::host::codec::{EntityType, XDataValue};
use serde_json::Value as Json;
use uuid::Uuid;

use super::kinds::Kind;
use super::record::{Status, Value};
use super::views::plan::{Drawn, Placed};
use super::views::{Looks, View};
use crate::civiel::model3d::MeshBuilder;
use crate::datum::Datum;
use crate::gis::bag3d::triangulate;
use crate::gis::citygml::Rings;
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
    pub faces: Vec<(Role, Rings)>,
}

fn rings(told: &Json, metres: f64) -> Option<Rings> {
    told.as_array()?.iter().map(|ring| {
        ring.as_array()?.iter().map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()? * metres])).collect::<Option<Vec<_>>>().filter(|r| r.len() >= 3)
    }).collect::<Option<Rings>>().filter(|rings| !rings.is_empty())
}

impl Body {
    pub fn read(told: &Json, metres: f64, datum: Option<Datum>) -> Option<Body> {
        let of_role = |role: Role| told[role.word()].as_array().into_iter().flatten().map(move |face| Some((role, rings(face, metres)?)));
        let faces: Vec<(Role, Rings)> = Role::ALL.into_iter().flat_map(of_role).collect::<Option<_>>()?;
        (!faces.is_empty()).then_some(Body { datum, faces })
    }

    pub fn placed(&self, to: &dyn Fn(f64, f64) -> Result<XY, String>, unit_factor: f64) -> Result<Body, String> {
        let point = |p: &[f64; 3]| to(p[0], p[1]).map(|[x, y]| [x, y, p[2] * unit_factor]);
        let faces = self.faces.iter().map(|(role, rings)| Ok((*role, rings.iter().map(|ring| ring.iter().map(point).collect::<Result<_, String>>()).collect::<Result<_, String>>()?)));
        Ok(Body { datum: self.datum, faces: faces.collect::<Result<_, String>>()? })
    }

    fn print(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.datum.map(|d| d.to_string()).hash(&mut hasher);
        for (role, rings) in &self.faces {
            role.word().hash(&mut hasher);
            for p in rings.iter().flatten() {
                p.map(|v| (v * 1000.0).round() as i64).hash(&mut hasher);
            }
        }
        format!("{:016x}", hasher.finish())
    }

    pub fn stands_as(&self, shown: &[EntityType]) -> bool {
        let print = self.print();
        let mut bodies = shown.iter().filter(|e| is_body(e)).peekable();
        bodies.peek().is_some() && bodies.all(|e| identity::view_says(e, PRINT) == Some(print.as_str()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn views(&self, kind: &Kind, looks: &Looks, id: Uuid, record: Uuid, status: Status, placed: &Placed, value: &dyn Fn(&str) -> Value) -> Vec<Drawn> {
        let Some(outline) = Pose::of_outline(placed) else { return Vec::new() };
        let print = self.print();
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
                for (key, told) in [(ROLE, role.word().to_owned()), (DATUM, datum), (PRINT, print.clone()), (POSE, pose.told()), (STANDS_ON, outline.told())] {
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
        Pose::of(&mesh.vertices.iter().map(|v| [v.x, v.y]).collect::<Vec<_>>(), 0.0)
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
        let same_size = (self.size - now.size).abs() <= HARDLY.max(self.size.abs() * 1e-6);
        let heading = |p: Pose| (p.to[1] - p.from[1]).atan2(p.to[0] - p.from[0]);
        (same_length && same_size).then(|| Motion { from: self.from, turn: heading(now) - heading(self), to: now.from })
    }
}

#[derive(Clone, Copy, Debug)]
struct Motion {
    from: XY,
    turn: f64,
    to: XY,
}

impl Motion {
    fn of(self, p: XY) -> XY {
        let (sin, cos) = self.turn.sin_cos();
        let (dx, dy) = (p[0] - self.from[0], p[1] - self.from[1]);
        [self.to[0] + dx * cos - dy * sin, self.to[1] + dx * sin + dy * cos]
    }

    fn back(self) -> Motion {
        Motion { from: self.to, turn: -self.turn, to: self.from }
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
    Some([t.stood.from, t.stood.to].into_iter().all(|p| apart(mesh.of(p), outline.of(p)) <= HARDLY))
}

pub fn went_with(e: &EntityType, placed: &Placed) -> bool {
    travelled(e, placed).is_some_and(|t| end_at_the_same(&t) == Some(true) && t.outline.is_some_and(|m| apart(m.of(t.stood.from), t.stood.from) > HARDLY || apart(m.of(t.stood.to), t.stood.to) > HARDLY))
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
    if end_at_the_same(&t) == Some(true) {
        return Follow::Stays;
    }
    let Some(mesh) = t.mesh else { return Follow::NoLongerFits };
    let mut moved = e.clone();
    if let EntityType::Mesh(m) = &mut moved {
        for v in &mut m.vertices {
            let [x, y] = outline.of(mesh.back().of([v.x, v.y]));
            (v.x, v.y) = (x, y);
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
        let looks = Looks::new(crate::localisation::Region::Nl, 500.0, 1.0);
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
        assert_eq!(corners(&moved), [[100_000, 50_000, 8000], [100_000, 60_000, 8000], [95_000, 60_000, 8000], [95_000, 50_000, 8000]].into_iter().collect());
        assert!(matches!(follow(&moved, &outline(&quarter)), Follow::Stays) && went_with(&moved, &outline(&quarter)));
        assert!(matches!(follow(roof, &outline(&|[x, y]| [x * 1.5, y])), Follow::NoLongerFits));
        assert!(matches!(follow(roof, &outline(&|[x, y]| [-x, y])), Follow::NoLongerFits));
    }
}
