use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use uuid::Uuid;

use crate::geoexport::{geometry, Geom};
use crate::gis::vector::{label_point, point_in_ring, AreaId};
use crate::hoeveelheden::{millimetres, ring_key};
use crate::identity::{self, Identities};
use crate::object_data::{self, Part};
use crate::things::shape::{Geometry, Ring};

const EDGE_SLACK_M: f64 = 0.002;

pub fn outline(geometry: &Geometry, f: f64) -> u64 {
    let Geometry::Areas(areas) = geometry else { return 0 };
    areas.iter().flatten().fold(0, |sum, ring| {
        let corners: Vec<[i64; 2]> = ring.iter().map(|p| p.map(|v| millimetres(v, f))).collect();
        let edges = corners.iter().zip(corners.iter().cycle().skip(1)).filter(|(a, b)| a != b);
        edges.fold(sum, |sum, (a, b)| sum.wrapping_add(hashed(&(a.min(b), a.max(b)))))
    })
}

pub fn hashed(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

pub struct Counted<Row> {
    outlines: HashMap<(Row, u64), Vec<f64>>,
}

impl<Row> Default for Counted<Row> {
    fn default() -> Self {
        Counted { outlines: HashMap::new() }
    }
}

impl<Row: Eq + Hash> Counted<Row> {
    pub fn before(&mut self, row: Row, outline: u64, area: f64) -> bool {
        if area <= 0.0 {
            return false;
        }
        let areas = self.outlines.entry((row, outline)).or_default();
        let before = areas.iter().any(|a| (a - area).abs() <= 1e-3 * area);
        if !before {
            areas.push(area);
        }
        before
    }
}

pub struct Hole {
    pub handle: Handle,
    pub outline: Handle,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owner {
    Object(Option<Uuid>),
    Area(AreaId),
}

fn placed(e: &EntityType) -> Option<(Owner, bool)> {
    match Part::of(e) {
        Some(Part::Outline(area)) => Some((Owner::Area(area), false)),
        Some(Part::Hole(area)) => Some((Owner::Area(area), true)),
        _ => identity::ring_of(e).map(|ring| (Owner::Object(identity::stored_id(e)), matches!(ring, Ring::Hole(_)))),
    }
}

struct Shape {
    corners: Vec<[f64; 2]>,
    inside: [f64; 2],
    extent: [f64; 4],
    area: f64,
    clockwise: bool,
    key: Vec<i64>,
}

impl Shape {
    fn of(e: &EntityType, f: f64) -> Option<Shape> {
        let Geom::Polygon(rings) = geometry(e, f)? else { return None };
        let [ring] = &rings[..] else { return None };
        let mut corners: Vec<[f64; 2]> = ring.iter().map(|p| [p[0], p[1]]).collect();
        if corners.first() == corners.last() {
            corners.pop();
        }
        let inside = label_point(&corners)?;
        let [x, y] = corners[0];
        let side = |i: usize| (corners[i], corners[(i + 1) % corners.len()]);
        let area = (0..corners.len()).map(side).map(|(a, b)| (a[0] - x) * (b[1] - y) - (b[0] - x) * (a[1] - y)).sum::<f64>() / 2.0;
        let extent = corners.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
        let key = ring_key(&corners.iter().map(|p| (*p, 0.0)).collect::<Vec<_>>(), f);
        Some(Shape { corners, inside, extent, area: area.abs(), clockwise: area < 0.0, key })
    }

    fn holds(&self, hole: &Shape, f: f64) -> bool {
        let (a, b, slack) = (self.extent, hole.extent, EDGE_SLACK_M * f);
        self.key != hole.key
            && self.area > hole.area
            && a[0] <= b[0] + slack
            && a[1] <= b[1] + slack
            && a[2] >= b[2] - slack
            && a[3] >= b[3] - slack
            && point_in_ring(hole.inside, &self.corners)
    }

    fn surrounds(&self, other: &Shape, f: f64) -> bool {
        let n = other.corners.len();
        let halfway = |i: &usize| {
            let (a, b) = (other.corners[*i], other.corners[(i + 1) % n]);
            point_in_ring([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0], &self.corners)
        };
        self.holds(other, f) && (0..n).filter(halfway).count() * 2 > n
    }
}

#[derive(Default)]
struct Joined {
    outline_of: HashMap<Handle, Handle>,
    held: HashMap<Handle, Vec<(u32, Vec<i64>)>>,
}

impl Joined {
    fn join(&mut self, hole: Handle, part: u32, shape: &Shape, outline: Handle) {
        self.held.entry(outline).or_default().push((part, shape.key.clone()));
        self.outline_of.insert(hole, outline);
    }

    fn holds_part(&self, outline: Handle, part: u32) -> bool {
        self.held.get(&outline).is_some_and(|held| held.iter().any(|h| h.0 == part))
    }

    fn holds_shape(&self, outline: Handle, shape: &Shape) -> bool {
        self.held.get(&outline).is_some_and(|held| held.iter().any(|h| h.1 == shape.key))
    }
}

pub fn holes<'a>(doc: &CadDocument, entities: impl Iterator<Item = &'a EntityType>, f: f64) -> Vec<Hole> {
    let entities: Vec<&EntityType> = entities.collect();
    let mut joined = Joined::default();
    join_by_mark(doc, &entities, f, &mut joined);
    join_by_object_data(&entities, f, &mut joined);
    let handles = entities.iter().map(|e| e.common().handle);
    handles.filter_map(|handle| joined.outline_of.get(&handle).map(|outline| Hole { handle, outline: *outline })).collect()
}

fn join_by_mark(doc: &CadDocument, entities: &[&EntityType], f: f64, joined: &mut Joined) {
    let marks: Vec<(&EntityType, Owner, bool)> = entities.iter().filter_map(|e| placed(e).map(|(owner, is_hole)| (*e, owner, is_hole))).collect();
    let with_holes: HashSet<Owner> = marks.iter().filter(|m| m.2).map(|m| m.1).collect();
    if with_holes.is_empty() {
        return;
    }
    let ids = Identities::read(doc, Uuid::nil());
    let identity = |e: &EntityType| ids.get(e.common().handle);
    let mut outlines: HashMap<Owner, Vec<(&EntityType, Shape)>> = HashMap::new();
    let mut loose = Vec::new();
    for (e, owner, is_hole) in marks.into_iter().filter(|m| with_holes.contains(&m.1)) {
        let Some(shape) = Shape::of(e, f) else { continue };
        match is_hole {
            true => loose.push((e, owner, shape)),
            false => outlines.entry(owner).or_default().push((e, shape)),
        }
    }
    for in_the_same_copy in [true, false] {
        loose.retain(|(e, owner, hole)| {
            let part = identity(e).part;
            let fits = |outline: &EntityType| match (in_the_same_copy, owner) {
                (true, _) => identity(outline).object == identity(e).object,
                (false, Owner::Object(_)) => !joined.holds_part(outline.common().handle, part),
                (false, Owner::Area(_)) => !joined.holds_shape(outline.common().handle, hole),
            };
            let nearest = outlines
                .get(owner)
                .into_iter()
                .flatten()
                .filter(|(outline, shape)| fits(outline) && shape.holds(hole, f))
                .min_by(|(a, x), (b, y)| {
                    let elsewhere = |o: &EntityType| o.common().layer != e.common().layer;
                    elsewhere(a).cmp(&elsewhere(b)).then(x.area.total_cmp(&y.area))
                });
            let Some((outline, _)) = nearest else { return true };
            joined.join(e.common().handle, part, hole, outline.common().handle);
            false
        });
    }
}

fn is_closed_polyline(e: &EntityType) -> bool {
    match e {
        EntityType::LwPolyline(p) => p.is_closed,
        EntityType::Polyline2D(p) => p.flags.is_closed(),
        _ => false,
    }
}

fn is_numbered_bgt_object(data: &BTreeMap<String, String>) -> bool {
    data.get("bron").is_some_and(|source| source == "BGT") && data.get("lokaal_id").is_some_and(|id| !id.is_empty())
}

fn is_contour(data: &BTreeMap<String, String>) -> bool {
    data.contains_key("interval")
}

fn came_from_an_area(e: &EntityType, data: &BTreeMap<String, String>) -> bool {
    match Part::of(e) {
        Some(Part::Outline(_)) => identity::ring_of(e) == Some(Ring::Outer),
        Some(Part::Hole(_)) => true,
        Some(Part::Symbol) => false,
        None => is_closed_polyline(e) && !is_contour(data),
    }
}

struct AreaRing<'a> {
    entity: &'a EntityType,
    shape: Shape,
    drawn_in_one_go: u64,
}

fn join_by_object_data(entities: &[&EntityType], f: f64, joined: &mut Joined) {
    let mut objects: HashMap<(&str, BTreeMap<String, String>), Vec<&EntityType>> = HashMap::new();
    for e in entities {
        let data = object_data::data(e);
        if !data.is_empty() && came_from_an_area(e, &data) {
            objects.entry((&e.common().layer, data)).or_default().push(e);
        }
    }
    for ((_, data), mut rings) in objects.into_iter().filter(|(_, rings)| rings.len() > 1) {
        let either_winding = is_numbered_bgt_object(&data);
        rings.sort_by_key(|e| e.common().handle.value());
        let mut rings: Vec<AreaRing> = rings
            .into_iter()
            .zip(0..)
            .filter_map(|(entity, place)| Some(AreaRing { entity, shape: Shape::of(entity, f)?, drawn_in_one_go: entity.common().handle.value().wrapping_sub(place) }))
            .collect();
        rings.sort_by(|a, b| b.shape.area.total_cmp(&a.shape.area));
        for (i, ring) in rings.iter().enumerate() {
            let hole = ring.entity.common().handle;
            let mark = Part::of(ring.entity);
            if joined.outline_of.contains_key(&hole) || matches!(mark, Some(Part::Outline(_))) {
                continue;
            }
            let drawn_as_its_hole = |o: &AreaRing| o.drawn_in_one_go == ring.drawn_in_one_go && (either_winding || o.shape.clockwise != ring.shape.clockwise);
            let fits = |o: &&AreaRing| (mark.is_some() || drawn_as_its_hole(o)) && o.shape.surrounds(&ring.shape, f);
            let around: Vec<&AreaRing> = rings[..i].iter().filter(fits).collect();
            let Some(nearest) = around.last() else { continue };
            let nearest: Vec<&EntityType> = around.iter().filter(|o| o.shape.key == nearest.shape.key).map(|o| o.entity).collect();
            if nearest.iter().any(|e| joined.outline_of.contains_key(&e.common().handle) || matches!(Part::of(e), Some(Part::Hole(_)))) {
                continue;
            }
            if let Some(outline) = nearest.iter().map(|e| e.common().handle).find(|h| !joined.holds_shape(*h, &ring.shape)) {
                joined.join(hole, 0, &ring.shape, outline);
            }
        }
    }
}
