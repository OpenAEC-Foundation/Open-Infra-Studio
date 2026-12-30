use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::{FRAC_PI_2, PI};

use ocs_plugin_api::host::codec::entities::{BoundaryEdge, Hatch, HatchStyleType, Insert, Mesh};
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};

use uuid::Uuid;

use crate::civiel::as_profiel::{stands_for_axis, Alignment, Seg};
use crate::civiel::riool::{Materiaal, Vorm};
use crate::lang::{tr, tr_format};
use crate::object_data::Part;
use crate::things::kinds::Kinds;
use crate::things::record::{self, Read, Status};
use crate::things::views::quantity::{rules, Rule};
use crate::things::views::{fixed, Looks};
use crate::{areas, identity, library::infra::host, nlcs};

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub quantity_unit: String,
    pub layer: String,
    pub status: String,
    pub discipline: String,
    pub group: String,
    pub object: String,
    pub element: String,
    pub material: String,
    pub product: String,
    pub unstated: String,
    pub count: usize,
    pub length: f64,
    pub perimeter: f64,
    pub area: f64,
    pub volume: Option<f64>,
    pub closed: usize,
    pub symbols: usize,
    pub bodies: usize,
    pub duplicates: usize,
    pub duplicate_length: f64,
    pub klic_detail: bool,
    pub kind: String,
    pub rules: Vec<Rule>,
}

impl Row {
    fn is_thing(&self) -> bool {
        !self.kind.is_empty()
    }
    pub fn nlcs(&self) -> bool {
        !self.group.is_empty()
    }
    fn is_the_project_area(&self) -> bool {
        self.group == "ZZ" && self.object == "GRENS_PROJECT"
    }

    fn has_an_object(&self) -> bool {
        self.nlcs() || self.is_thing()
    }
    fn words(&self) -> bool {
        self.quantity_unit.is_empty() && matches!(self.element.as_str(), "T" | "M" | "L")
    }
    pub fn annotation(&self) -> bool {
        !self.klic_detail && !self.is_thing() && nlcs::is_sheet_layer(&self.layer)
    }
    pub fn is_quantity(&self) -> bool {
        !self.annotation() && !self.words() && !self.is_the_project_area()
    }
    pub fn object_label(&self) -> String {
        let object = if !self.product.is_empty() {
            self.product.clone()
        } else if self.is_thing() {
            self.object.clone()
        } else if self.nlcs() {
            crate::words::plain_name(&self.object)
        } else {
            self.layer.clone()
        };
        [object.as_str(), &self.unstated, &self.material].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" – ")
    }
    fn label_of_its_kind(&self) -> String {
        Row { product: String::new(), ..self.clone() }.object_label()
    }
    pub fn is_found_by(&self, words: &str) -> bool {
        let words = words.trim().to_lowercase();
        [self.layer.clone(), self.object_label(), self.label_of_its_kind()].iter().any(|told| told.to_lowercase().contains(&words))
    }
    fn label_within(&self, most: usize) -> String {
        let label = self.object_label();
        if label.chars().count() <= most {
            return label;
        }
        let room = |from: usize| most.saturating_sub(label[from..].chars().count());
        let first_size = label.find(|letter: char| letter.is_ascii_digit()).and_then(|at| label[..at].rfind(", ").or_else(|| label[..at].rfind(' ')));
        let mut sizes = first_size.into_iter().chain(label.match_indices(", ").map(|(at, _)| at).filter(|at| Some(*at) > first_size));
        match first_size.and(sizes.find(|from| room(*from) > SHORTEST_NAME)) {
            Some(from) => format!("{}…{}", label.chars().take(room(from) - 1).collect::<String>().trim_end(), &label[from..]),
            None => label.chars().take(most - 1).chain(['…']).collect(),
        }
    }
    pub fn main(&self) -> (f64, &'static str) {
        match self.quantity_unit.as_str() {
            "m" => return (self.length, "m"),
            "m2" => return (self.area, "m²"),
            "st" => return (self.count as f64, "st"),
            _ => {}
        }
        if self.symbols > 0 && self.symbols == self.count {
            return (self.count as f64, "st");
        }
        let measures = self.element != "T" && self.bodies * 2 < self.count;
        if self.element == "A" || self.closed * 2 > self.count && self.area > 0.0 {
            (self.area, "m²")
        } else if measures && self.length > 0.0 {
            (self.length, "m")
        } else if measures && self.area > 0.0 {
            (self.area, "m²")
        } else {
            (self.count as f64, "st")
        }
    }

    pub fn told(&self, looks: &Looks) -> String {
        let amount = |rule: Rule| {
            let metres = match rule {
                Rule::Count => self.count as f64,
                Rule::Length => self.length,
                Rule::Area => self.area,
            };
            format!("{} {}", rule.formatted(looks, metres), rule.unit(looks))
        };
        if self.is_thing() {
            return self.rules.iter().map(|r| amount(*r)).collect::<Vec<_>>().join(", ");
        }
        if self.main().1 == "st" {
            return amount(Rule::Count);
        }
        let measured = [(Rule::Length, self.length), (Rule::Area, self.area)].into_iter().filter(|(_, sum)| *sum > 0.0).map(|(rule, _)| amount(rule));
        std::iter::once(amount(Rule::Count)).chain(measured).collect::<Vec<_>>().join(", ")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Quantities {
    pub rows: Vec<Row>,
    pub unit_factor: f64,
    pub from_selection: bool,
    pub duplicates: Vec<(String, Handle, Handle)>,
    pub past_edge: usize,
    pub on_another: usize,
    pub overlapping_junctions: Vec<(String, String)>,
    pub also_in_3d: usize,
}

impl Quantities {
    pub fn without_annotation(mut self) -> Quantities {
        self.rows.retain(Row::is_quantity);
        let layers: HashSet<&str> = self.rows.iter().map(|r| r.layer.as_str()).collect();
        self.duplicates.retain(|(layer, ..)| layers.contains(layer.as_str()));
        self
    }

    pub fn entities(&self) -> usize {
        self.rows.iter().filter(|r| r.is_quantity()).map(|r| r.count).sum()
    }

    pub fn looks(&self) -> Looks {
        Looks::new(crate::localisation::Region::International, 1.0, self.unit_factor)
    }

    pub fn notes(&self) -> Option<String> {
        let past_edge = (self.past_edge > 0).then(|| {
            crate::lang::tr_format!(
                "{} objecten lopen door buiten het projectgebied en tellen in hun geheel mee",
                "{} objects run past the edge of the project area and count in full",
                self.past_edge
            )
        });
        let also_in_3d = (self.also_in_3d > 0).then(|| {
            crate::lang::tr_format!(
                "{} objecten staan ook in 3D in de tekening en tellen één keer",
                "{} objects are also in the drawing in 3D and count once",
                self.also_in_3d
            )
        });
        let overlaps = self.overlapping_junctions.iter().map(|(a, b)| {
            crate::lang::tr_format!(
                "{} en {} overlappen: de verharding en de banden waar ze over elkaar liggen tellen dubbel",
                "{} and {} overlap: the paving and the kerbs where they lie on top of each other count twice",
                a, b
            )
        });
        let notes: Vec<String> = self.duplicates_note().into_iter().chain(on_another_note(self.on_another, &self.looks())).chain(past_edge).chain(also_in_3d).chain(overlaps).collect();
        (!notes.is_empty()).then(|| notes.join("; "))
    }

    pub fn duplicates_note(&self) -> Option<String> {
        if self.duplicates.is_empty() {
            return None;
        }
        let looks = self.looks();
        let len = looks.from_metres(self.rows.iter().map(|r| r.duplicate_length).sum());
        let mut layers: Vec<&str> = self.rows.iter().filter(|r| r.duplicates > 0).map(|r| r.layer.as_str()).collect();
        let more = layers.len().saturating_sub(3);
        layers.truncate(3);
        Some(format!(
            "{} {} ({} {}) {} {}{}",
            self.duplicates.len(),
            tr("dubbel getekende elementen", "double-drawn elements"),
            fixed(len, 1, looks.language),
            looks.length_unit(),
            tr("niet meegeteld, op", "not counted, on"),
            layers.join(", "),
            if more > 0 { format!(" (+{more})") } else { String::new() }
        ))
    }
}

pub(crate) fn on_another_note(objects: usize, looks: &Looks) -> Option<String> {
    match objects {
        0 => None,
        1 => Some(looks.words("1 object ligt op de omtrek van een ander; hun oppervlakte telt één keer", "1 object lies on the outline of another; their area counts once").to_string()),
        n => Some(looks.words("{} objecten liggen op de omtrek van een ander; hun oppervlakte telt één keer", "{} objects lie on the outline of another; their area counts once").replace("{}", &n.to_string())),
    }
}

pub(crate) fn millimetres(v: f64, f: f64) -> i64 {
    ((v / f * 1e8).round() / 1e5).round() as i64
}

fn poly(tag: i64, pts: Vec<[i64; 4]>, closed: bool) -> Vec<i64> {
    let n = pts.len();
    let reversed: Vec<[i64; 4]> = (0..n)
        .rev()
        .map(|i| {
            let bulge = if closed { pts[(i + n - 1) % n][3] } else if i > 0 { pts[i - 1][3] } else { 0 };
            [pts[i][0], pts[i][1], pts[i][2], -bulge]
        })
        .collect();
    let mut options = vec![pts, reversed];
    if closed && n > 0 {
        options = options
            .into_iter()
            .filter_map(|v| {
                let first = v.iter().map(|p| &p[..3]).min()?;
                (0..n).filter(|i| &v[*i][..3] == first).map(|start| [&v[start..], &v[..start]].concat()).min()
            })
            .collect();
    }
    let best = options.into_iter().min().unwrap_or_default();
    let mut key = vec![tag, closed as i64];
    key.extend(best.iter().flatten());
    key
}

pub(crate) fn ring_key(pts: &[([f64; 2], f64)], f: f64) -> Vec<i64> {
    let mut ring: Vec<[i64; 4]> = pts.iter().map(|(q, bulge)| [millimetres(q[0], f), millimetres(q[1], f), 0, (bulge * 1e4).round() as i64]).collect();
    ring.dedup_by(|a, b| a[..2] == b[..2]);
    if ring.len() > 1 && ring[0][..2] == ring[ring.len() - 1][..2] {
        ring.pop();
    }
    poly(6, ring, true)
}

pub(crate) fn shape_key(e: &EntityType, f: f64) -> Option<Vec<i64>> {
    let mm = |v| millimetres(v, f);
    let b = |v: f64| (v * 1e4).round() as i64;
    match e {
        EntityType::Line(l) => Some(poly(1, vec![[mm(l.start.x), mm(l.start.y), mm(l.start.z), 0], [mm(l.end.x), mm(l.end.y), mm(l.end.z), 0]], false)),
        EntityType::LwPolyline(p) if p.vertices.len() >= 2 => {
            let tag = if p.vertices.len() == 2 && !p.is_closed && p.vertices[0].bulge == 0.0 { 1 } else { 2 };
            Some(poly(tag, p.vertices.iter().map(|v| [mm(v.location.x), mm(v.location.y), mm(p.elevation), b(v.bulge)]).collect(), p.is_closed))
        }
        EntityType::Polyline2D(p) if p.vertices.len() >= 2 => {
            Some(poly(2, p.vertices.iter().map(|v| [mm(v.location.x), mm(v.location.y), mm(v.location.z), b(v.bulge)]).collect(), p.flags.is_closed()))
        }
        EntityType::Polyline3D(p) if p.vertices.len() >= 2 => {
            Some(poly(3, p.vertices.iter().map(|v| [mm(v.position.x), mm(v.position.y), mm(v.position.z), 0]).collect(), p.flags.closed))
        }
        EntityType::Arc(_) => None,
        EntityType::Circle(c) => Some(vec![5, mm(c.center.x), mm(c.center.y), mm(c.center.z), mm(c.radius)]),
        EntityType::Ellipse(e) => {
            let mut key = vec![8];
            key.extend([e.center.x, e.center.y, e.center.z, e.major_axis.x, e.major_axis.y, e.major_axis.z].map(mm));
            key.extend([e.minor_axis_ratio, e.start_parameter, e.end_parameter, e.normal.z].map(b));
            Some(key)
        }
        EntityType::Hatch(h) => {
            let mut rings: Vec<Vec<i64>> = hatch_paths(h).iter().map(|pts| poly(6, pts.iter().map(|(q, bulge)| [mm(q[0]), mm(q[1]), 0, b(*bulge)]).collect(), true)).collect();
            rings.sort();
            let mut key = vec![6, rings.len() as i64];
            for r in rings {
                key.push(r.len() as i64);
                key.extend(r);
            }
            (key.len() > 2).then_some(key)
        }
        EntityType::Solid(s) => {
            let mut corners = [&s.first_corner, &s.second_corner, &s.fourth_corner, &s.third_corner].map(|p| [mm(p.x), mm(p.y), mm(p.z), 0]).to_vec();
            corners.dedup();
            if corners.len() > 1 && corners.first() == corners.last() {
                corners.pop();
            }
            Some(poly(9, corners, true))
        }
        _ => None,
    }
}

fn block_key(i: &Insert, f: f64) -> Vec<i64> {
    use std::hash::{Hash, Hasher};
    let mut written = std::collections::hash_map::DefaultHasher::new();
    i.block_name.hash(&mut written);
    i.attributes.iter().for_each(|a| (&a.tag, &a.value).hash(&mut written));
    let (at, normal) = (i.insert_point, i.normal);
    let mut key = vec![7, written.finish() as i64, i.column_count.into(), i.row_count.into()];
    key.extend([at.x, at.y, at.z, i.column_spacing, i.row_spacing].map(|v| millimetres(v, f)));
    key.extend([i.x_scale(), i.y_scale(), i.z_scale(), i.rotation, normal.x, normal.y, normal.z].map(|v| (v * 1e4).round() as i64));
    key
}

fn boundary_hatch(e: &EntityType) -> Option<&Hatch> {
    let EntityType::Hatch(h) = e else { return None };
    let p = nlcs::parse_layer(&e.common().layer).ok()?;
    (p.group == "ZZ" && p.object == "GRENS" && p.element == "A").then_some(&**h)
}

#[derive(Clone, Copy, Debug, Default)]
struct Body {
    length: f64,
    area: f64,
    volume: f64,
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn body(m: &Mesh) -> Body {
    let Some(o) = m.vertices.first().copied() else { return Body::default() };
    let at = |i: usize| -> [f64; 3] { [m.vertices[i].x - o.x, m.vertices[i].y - o.y, m.vertices[i].z - o.z] };
    let faces: Vec<&[usize]> = m.faces.iter().map(|f| f.vertices.as_slice()).filter(|f| f.len() > 2 && f.iter().all(|i| *i < m.vertices.len())).collect();
    let mut parent: Vec<usize> = (0..m.vertices.len()).collect();
    let mut open: HashMap<(usize, usize), i32> = HashMap::new();
    for f in &faces {
        for (i, a) in f.iter().enumerate() {
            let b = f[(i + 1) % f.len()];
            let (ra, rb) = (root(&mut parent, *a), root(&mut parent, b));
            parent[ra] = rb;
            *open.entry((*a, b)).or_default() += 1;
            *open.entry((b, *a)).or_default() -= 1;
        }
    }
    open.retain(|_, n| *n > 0);
    let mut rim: Vec<usize> = (0..m.vertices.len()).collect();
    for (a, b) in open.keys() {
        let (ra, rb) = (root(&mut rim, *a), root(&mut rim, *b));
        rim[ra.max(rb)] = ra.min(rb);
    }

    #[derive(Default)]
    struct Piece {
        volume: f64,
        up: f64,
        down: f64,
        along: f64,
        sides: usize,
    }
    let six_volumes = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| {
        a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])
    };
    let mut pieces: HashMap<usize, Piece> = HashMap::new();
    for f in &faces {
        let piece = pieces.entry(root(&mut parent, f[0])).or_default();
        for i in 1..f.len() - 1 {
            let (a, b, c) = (at(f[0]), at(f[i]), at(f[i + 1]));
            piece.volume += six_volumes(a, b, c) / 6.0;
            let plan = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2.0;
            if plan > 0.0 { piece.up += plan } else { piece.down -= plan }
        }
        if let [a, b, c, d] = **f {
            let along = |i: usize, j: usize| (at(j)[0] - at(i)[0]).hypot(at(j)[1] - at(i)[1]);
            piece.along += (along(b, c) + along(d, a)) / 2.0;
            piece.sides += 1;
        }
    }
    for ((a, b), n) in &open {
        let apex = at(root(&mut rim, *a));
        let volume = six_volumes(at(*b), at(*a), apex) / 6.0;
        pieces.entry(root(&mut parent, *a)).or_default().volume += volume * f64::from(*n);
    }
    pieces.into_values().fold(Body::default(), |sum, p| Body {
        length: sum.length + if p.sides > 0 { p.along / p.sides as f64 } else { 0.0 },
        area: sum.area + if p.volume < 0.0 { p.down } else { p.up },
        volume: sum.volume + p.volume.abs(),
    })
}

enum Road {
    Layer(String),
    Kerb(String),
    Junction { name: String, paving: Option<String> },
    Underside,
}

fn road(e: &EntityType, fields: &BTreeMap<String, String>) -> Option<Road> {
    let EntityType::Mesh(_) = e else { return None };
    let field = |k: &str| fields.get(k).cloned();
    if fields.contains_key("corridor") {
        return field("laag").map(Road::Layer).or_else(|| field("band").map(Road::Kerb)).or_else(|| fields.contains_key("oppervlak").then_some(Road::Underside));
    }
    (fields.contains_key("zijweg") || fields.contains_key("rotonde")).then(|| Road::Junction { name: field("kruispunt").or_else(|| field("rotonde")).unwrap_or_default(), paving: field("verharding") })
}

pub(crate) struct RoadLines {
    paved: HashSet<String>,
    kerbs: HashSet<String>,
    corridor: HashSet<Handle>,
    junction_edges: Vec<Corner>,
    returns: HashSet<Handle>,
    along_a_counted_axis: HashSet<Handle>,
    unit: f64,
}

struct Course {
    sections: Vec<Station>,
    slack: f64,
}

struct Station {
    point: [f64; 2],
    heading: Option<Heading>,
}

#[derive(Clone, Copy)]
enum Heading {
    Along(f64),
    AlongOrBack(f64),
}

struct Pass {
    station: f64,
    runs_as_drawn: Option<bool>,
}

struct EdgeLine<'a> {
    layer: &'a str,
    points: Vec<[f64; 2]>,
}

impl Course {
    fn of(line: &EntityType, drawn_in_order: &BTreeMap<u64, Option<EdgeLine>>) -> Option<Course> {
        let drawn = Alignment::from_entity(line)?;
        let slack = 1e-5 * drawn.length();
        let points: Vec<[f64; 2]> = drawn.seg_starts().into_iter().chain([drawn.length()]).map(|s| drawn.at(s).0).collect();
        let apart = |a: &[[f64; 2]], b: &[[f64; 2]]| a.len() == b.len() && a.iter().zip(b).all(|(p, q)| distance(*p, *q) > slack);
        let square_to = |a: [f64; 2], b: [f64; 2]| (b[1] - a[1]).atan2(b[0] - a[0]) + FRAC_PI_2;
        let own = line.common().handle.value();
        let mut edges: Vec<&EdgeLine> = drawn_in_order.range(..own).rev().map_while(|(_, edge)| edge.as_ref()).collect();
        edges.reverse();
        edges.extend(drawn_in_order.range(own + 1..).map_while(|(_, edge)| edge.as_ref()));
        edges.retain(|edge| apart(&edge.points, &points) && mostly_lies_square_to(&points, &edge.points.iter().zip(&points).map(|(edge, point)| square_to(*point, *edge)).collect::<Vec<_>>()));
        let left_and_right = edges.iter().enumerate().find_map(|(i, left)| edges[i + 1..].iter().find(|right| right.layer == left.layer && apart(&left.points, &right.points)).map(|right| (left, right)));
        let heading = |i: usize| match left_and_right {
            Some((left, right)) => Some(Heading::Along(square_to(left.points[i], right.points[i]))),
            None => edges.first().map(|edge| Heading::AlongOrBack(square_to(points[i], edge.points[i]))),
        };
        Some(Course { sections: points.iter().enumerate().map(|(i, point)| Station { point: *point, heading: heading(i) }).collect(), slack })
    }

    fn follows(&self, axis: &Alignment, unit: f64) -> bool {
        (self.is_passed_in_order(axis, 1.0) || self.is_passed_in_order(axis, -1.0)) && self.has_a_section_at_every_change(axis, unit)
    }

    fn is_passed_in_order(&self, axis: &Alignment, way: f64) -> bool {
        const STRAIGHT: f64 = 1.0;
        const JUST_UNDER_HALF_A_TURN: f64 = 1.5;
        let length = axis.length();
        let closed = distance(axis.at(0.0).0, axis.at(length).0) <= self.slack;
        let Some((first, rest)) = self.sections.split_first() else { return false };
        self.passes(first, axis, way).into_iter().any(|start| {
            let further = |s: f64| if closed && s - start.station <= self.slack { s - start.station + length } else { s - start.station };
            let mut last = Pass { station: 0.0, ..start };
            self.sections.iter().zip(rest).all(|(here, section)| {
                let ahead = self.passes(section, axis, way).into_iter().map(|pass| Pass { station: further(pass.station), ..pass });
                let Some(next) = ahead.filter(|pass| pass.station > last.station).min_by(|a, b| a.station.total_cmp(&b.station)) else { return false };
                let longest_by_chord = match last.runs_as_drawn {
                    Some(true) => f64::INFINITY,
                    Some(false) => STRAIGHT,
                    None => JUST_UNDER_HALF_A_TURN,
                };
                let goes_there = next.station - last.station <= longest_by_chord * distance(here.point, section.point) + self.slack;
                last = next;
                goes_there
            })
        })
    }

    fn passes(&self, section: &Station, axis: &Alignment, way: f64) -> Vec<Pass> {
        const COSINE_OF_THE_SAME_HEADING: f64 = 1.0 - 5e-7;
        let pass = |(start, seg): (f64, &Seg)| {
            let (s, _, away) = seg.project(section.point);
            let direction = seg.at(s).1 + if way < 0.0 { PI } else { 0.0 };
            let turned = section.heading.map(|(Heading::Along(heading) | Heading::AlongOrBack(heading))| (direction - heading).cos());
            let runs_as_drawn = turned.filter(|_| matches!(section.heading, Some(Heading::Along(_)))).map(|cosine| cosine > 0.0);
            (away <= self.slack && turned.is_none_or(|cosine| cosine.abs() >= COSINE_OF_THE_SAME_HEADING)).then_some(Pass { station: way * (start + s), runs_as_drawn })
        };
        axis.seg_starts().into_iter().zip(&axis.segs).filter_map(pass).collect()
    }

    fn has_a_section_at_every_change(&self, axis: &Alignment, unit: f64) -> bool {
        const SECTIONS_MERGE_WITHIN_M: f64 = 0.06;
        const SECTIONS_MERGE_WITHIN_INTERVAL: f64 = 1e-3;
        const POINT_OF_INFLECTION: &str = "BP";
        let interval = self.sections.windows(2).map(|pair| distance(pair[0].point, pair[1].point)).fold(0.0, f64::max);
        let near = SECTIONS_MERGE_WITHIN_M * unit + SECTIONS_MERGE_WITHIN_INTERVAL * interval;
        let stations: Vec<f64> = self.sections.iter().map(|section| axis.station_offset(section.point).0).collect();
        let first = stations.iter().copied().fold(f64::INFINITY, f64::min);
        let last = stations.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        axis.marks().iter().filter(|mark| mark.code != POINT_OF_INFLECTION && first < mark.s && mark.s < last).all(|mark| {
            let change = axis.at(mark.s).0;
            self.sections.iter().any(|section| distance(section.point, change) <= near)
        })
    }
}

fn mostly_lies_square_to(points: &[[f64; 2]], headings: &[f64]) -> bool {
    const SPIRAL_LEANS_PER_TURN: f64 = 0.4;
    const NEARLY: f64 = 2e-3;
    let within_half_a_turn = |angle: f64| angle.sin().atan2(angle.cos()).abs();
    let square = points.windows(2).zip(headings.windows(2)).filter(|(ends, headings)| {
        let chord = (ends[1][1] - ends[0][1]).atan2(ends[1][0] - ends[0][0]);
        let leans = within_half_a_turn(headings[0] + headings[1] - 2.0 * chord);
        leans <= SPIRAL_LEANS_PER_TURN * within_half_a_turn(headings[1] - headings[0]) + NEARLY
    });
    2 * square.count() >= headings.len() - 1
}

fn along_a_counted_axis(doc: &CadDocument, axes: &[(Handle, Alignment)], drawn_again: &[(&EntityType, Option<Handle>)], unit: f64) -> HashSet<Handle> {
    let (of_a_counted_axis, others): (Vec<_>, Vec<_>) = drawn_again.iter().partition(|(_, made_for)| axes.iter().any(|(axis, _)| Some(*axis) == *made_for));
    let edge_line = |e: &EntityType| match e {
        EntityType::Polyline3D(line) if !on_the_axis_layer(e) && crate::object_data::data(e).is_empty() => Some(line.vertices.iter().map(|v| [v.position.x, v.position.y]).collect()),
        _ => None,
    };
    let drawn_in_order: BTreeMap<u64, Option<EdgeLine>> = if others.is_empty() || axes.is_empty() {
        BTreeMap::new()
    } else {
        doc.model_space_entities().map(|e| (e.common().handle.value(), edge_line(e).map(|points| EdgeLine { layer: &e.common().layer, points }))).collect()
    };
    let along = others.into_iter().filter(|(line, _)| Course::of(line, &drawn_in_order).is_some_and(|course| axes.iter().any(|(_, axis)| course.follows(axis, unit))));
    of_a_counted_axis.into_iter().chain(along).map(|(line, _)| line.common().handle).collect()
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn is_on_object(e: &EntityType, group: &str, object: &str) -> bool {
    nlcs::parse_layer(&e.common().layer).is_ok_and(|layer| layer.group == group && layer.object == object)
}

fn on_the_axis_layer(e: &EntityType) -> bool {
    is_on_object(e, "AM", "AS")
}

fn captioned_section_types(doc: &CadDocument) -> HashSet<&str> {
    let captions = doc.model_space_entities().filter(|e| matches!(e, EntityType::Text(_)) && is_on_object(e, "AL", "PROFIELBALK"));
    captions.filter_map(|e| crate::object_data::value(e, "profieltype")).collect()
}

impl RoadLines {
    pub(crate) fn of(doc: &CadDocument, unit: f64, counted: &dyn Fn(&EntityType) -> bool) -> RoadLines {
        let corridor = crate::bridge::index_read().into_iter().filter(|(kind, ..)| kind == "corridor").flat_map(|(_, _, hs)| hs).collect();
        let mut lines = RoadLines { paved: HashSet::new(), kerbs: HashSet::new(), corridor, junction_edges: Vec::new(), returns: HashSet::new(), along_a_counted_axis: HashSet::new(), unit };
        let mut arcs = Vec::new();
        let mut loose = Vec::new();
        let mut axes = Vec::new();
        let mut drawn_again = Vec::new();
        for e in doc.model_space_entities().filter(|e| counted(e)) {
            let fields = crate::object_data::data(e);
            if on_the_axis_layer(e) {
                if stands_for_axis(e) {
                    drawn_again.push((e, fields.get("as_handle").and_then(|handle| crate::civiel::api::parse_handle(handle).ok())));
                } else {
                    axes.extend(Alignment::from_entity(e).map(|axis| (e.common().handle, axis)));
                }
            }
            match road(e, &fields) {
                Some(Road::Layer(_)) => {
                    lines.paved.insert(e.common().layer.clone());
                }
                Some(Road::Kerb(_)) => {
                    lines.kerbs.insert(e.common().layer.clone());
                }
                Some(Road::Junction { paving: Some(layer), .. }) => {
                    lines.paved.insert(layer);
                }
                _ => {}
            }
            if fields.contains_key("zijweg") {
                if let Some(c) = corner(e) {
                    lines.junction_edges.push(c);
                    arcs.push(e);
                }
            } else if fields.is_empty() {
                loose.push(e);
            }
        }
        lines.along_a_counted_axis = along_a_counted_axis(doc, &axes, &drawn_again, unit);
        lines.returns = return_lines(&arcs, &loose, 0.001 * unit).drawn;
        lines
    }

    fn same(&self, a: [f64; 2], b: [f64; 2]) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) < 0.001 * self.unit
    }

    pub(crate) fn designed(&self, e: &EntityType) -> bool {
        self.corridor.contains(&e.common().handle) || self.returns.contains(&e.common().handle)
    }

    fn drawn_elsewhere(&self, e: &EntityType, fields: &BTreeMap<String, String>) -> bool {
        if self.along_a_counted_axis.contains(&e.common().handle) {
            return true;
        }
        let layer = &e.common().layer;
        if self.corridor.contains(&e.common().handle) {
            return self.paved.contains(layer) || self.kerbs.contains(layer);
        }
        if matches!(e, EntityType::LwPolyline(_)) && fields.contains_key("zijweg") && self.paved.contains(layer) {
            return true;
        }
        if let Some((centre, start, radius)) = corner(e).filter(|_| fields.contains_key("zijweg")) {
            return self.junction_edges.iter().any(|(c, s, r)| {
                let cross = (start[0] - centre[0]) * (s[1] - c[1]) - (start[1] - centre[1]) * (s[0] - c[0]);
                self.same(*c, centre) && *r < radius - 0.001 * self.unit && cross.abs() < 0.001 * self.unit * radius
            });
        }
        self.designed(e)
    }
}

type Corner = ([f64; 2], [f64; 2], f64);

pub(crate) struct ReturnLines {
    pub drawn: HashSet<Handle>,
    pub origin_unknown: Vec<Handle>,
}

pub(crate) fn return_lines(arcs: &[&EntityType], loose: &[&EntityType], tolerance: f64) -> ReturnLines {
    let starts: Vec<(&str, [f64; 2])> = arcs.iter().filter_map(|e| Some((e.common().layer.as_str(), corner(e)?.1))).collect();
    let mut along: Vec<&EntityType> = loose
        .iter()
        .copied()
        .filter(|e| {
            let EntityType::Polyline3D(p) = e else { return false };
            let Some(first) = p.vertices.first().map(|v| v.position) else { return false };
            starts.iter().any(|(layer, s)| *layer == e.common().layer && (s[0] - first.x).hypot(s[1] - first.y) < tolerance)
        })
        .collect();
    along.sort_by_key(|e| e.common().handle);
    let mut series: HashMap<u64, &str> = arcs.iter().map(|e| (e.common().handle.value(), e.common().layer.as_str())).collect();
    let mut found = ReturnLines { drawn: HashSet::new(), origin_unknown: Vec::new() };
    for e in along {
        let (handle, layer) = (e.common().handle, e.common().layer.as_str());
        if series.get(&handle.value().wrapping_sub(1)) == Some(&layer) {
            series.insert(handle.value(), layer);
            found.drawn.insert(handle);
        } else {
            found.origin_unknown.push(handle);
        }
    }
    found
}

pub(crate) fn corner(e: &EntityType) -> Option<Corner> {
    let EntityType::LwPolyline(p) = e else { return None };
    let [a, b] = p.vertices.as_slice() else { return None };
    if p.is_closed || a.bulge.abs() < 1e-9 {
        return None;
    }
    let (x, y) = (b.location.x - a.location.x, b.location.y - a.location.y);
    let chord = x.hypot(y);
    let to_centre = (1.0 / a.bulge - a.bulge) / 4.0;
    let centre = [(a.location.x + b.location.x) / 2.0 - y * to_centre, (a.location.y + b.location.y) / 2.0 + x * to_centre];
    let radius = chord * (1.0 + a.bulge * a.bulge) / (4.0 * a.bulge.abs());
    Some((centre, [a.location.x, a.location.y], radius))
}

pub fn measure(e: &EntityType) -> (f64, f64, bool) {
    match e {
        EntityType::Line(l) => ((l.end.x - l.start.x).hypot(l.end.y - l.start.y).hypot(l.end.z - l.start.z), 0.0, false),
        EntityType::LwPolyline(p) => {
            let pts: Vec<([f64; 2], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
            ring_measure(&pts, p.is_closed)
        }
        EntityType::Polyline2D(p) => {
            let pts: Vec<([f64; 2], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect();
            ring_measure(&pts, p.flags.is_closed())
        }
        EntityType::Polyline3D(p) => {
            let v: Vec<[f64; 3]> = p.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z]).collect();
            let closed = p.flags.closed;
            let mut len: f64 = v.windows(2).map(|w| dist3(w[0], w[1])).sum();
            if closed && v.len() > 2 {
                len += dist3(v[v.len() - 1], v[0]);
            }
            let flat: Vec<([f64; 2], f64)> = v.iter().map(|p| ([p[0], p[1]], 0.0)).collect();
            let area = if closed { ring_measure(&flat, true).1 } else { 0.0 };
            (len, area, closed)
        }
        EntityType::Arc(a) => {
            let mut sweep = a.end_angle - a.start_angle;
            if sweep <= 0.0 {
                sweep += 2.0 * PI;
            }
            (a.radius * sweep, 0.0, false)
        }
        EntityType::Circle(c) => (2.0 * PI * c.radius, PI * c.radius * c.radius, true),
        EntityType::Ellipse(el) => {
            let a = el.major_axis.x.hypot(el.major_axis.y).hypot(el.major_axis.z);
            let b = a * el.minor_axis_ratio;
            let full = (el.end_parameter - el.start_parameter - 2.0 * PI).abs() < 1e-6 || (el.end_parameter - el.start_parameter).abs() < 1e-9;
            let h = ((a - b) / (a + b)).powi(2);
            let perimeter = PI * (a + b) * (1.0 + 3.0 * h / (10.0 + (4.0 - 3.0 * h).sqrt()));
            if full {
                (perimeter, PI * a * b, true)
            } else {
                let mut sweep = el.end_parameter - el.start_parameter;
                if sweep <= 0.0 {
                    sweep += 2.0 * PI;
                }
                (perimeter * sweep / (2.0 * PI), 0.0, false)
            }
        }
        EntityType::Spline(s) => {
            let pts: Vec<[f64; 3]> = if s.fit_points.len() >= 2 { s.fit_points.iter().map(|p| [p.x, p.y, p.z]).collect() } else { s.control_points.iter().map(|p| [p.x, p.y, p.z]).collect() };
            (pts.windows(2).map(|w| dist3(w[0], w[1])).sum(), 0.0, false)
        }
        EntityType::Hatch(h) => {
            let len = if boundary_hatch(e).is_some() { hatch_paths(h).iter().map(|pts| ring_measure(pts, true).0).sum() } else { 0.0 };
            (len, hatch_area(h), true)
        }
        EntityType::Solid(s) => {
            let c = [s.first_corner, s.second_corner, s.fourth_corner, s.third_corner];
            let pts: Vec<([f64; 2], f64)> = c.iter().map(|p| ([p.x, p.y], 0.0)).collect();
            ring_measure(&pts, true)
        }
        _ => (0.0, 0.0, false),
    }
}

fn plan_area(m: &Mesh) -> f64 {
    let at = |i: usize| ([m.vertices[i].x, m.vertices[i].y], 0.0);
    m.faces.iter().map(|f| ring_measure(&f.vertices.iter().map(|i| at(*i)).collect::<Vec<_>>(), true).1).sum()
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt()
}

fn ring_measure(pts: &[([f64; 2], f64)], closed: bool) -> (f64, f64, bool) {
    let n = pts.len();
    if n < 2 {
        return (0.0, 0.0, closed);
    }
    let segments = if closed { n } else { n - 1 };
    let (mut len, mut twice_area) = (0.0, 0.0);
    for i in 0..segments {
        let (a, bulge) = pts[i];
        let b = pts[(i + 1) % n].0;
        let chord = (b[0] - a[0]).hypot(b[1] - a[1]);
        let (x, y) = (pts[0].0[0], pts[0].0[1]);
        twice_area += (a[0] - x) * (b[1] - y) - (b[0] - x) * (a[1] - y);
        if bulge.abs() < 1e-12 || chord == 0.0 {
            len += chord;
        } else {
            let theta = 4.0 * bulge.atan();
            let radius = chord / (2.0 * (theta / 2.0).sin()).abs();
            len += radius * theta.abs();
            let segment = radius * radius * (theta.abs() - theta.abs().sin()) / 2.0;
            twice_area += 2.0 * segment * bulge.signum();
        }
    }
    let area = if closed { (twice_area / 2.0).abs() } else { 0.0 };
    (len, area, closed)
}

fn hatch_paths(h: &Hatch) -> Vec<Ring> {
    let mut paths = Vec::new();
    for path in &h.paths {
        let mut pts: Vec<([f64; 2], f64)> = Vec::new();
        for edge in &path.edges {
            match edge {
                BoundaryEdge::Polyline(p) => {
                    pts.extend(p.vertices.iter().map(|v| ([v.x, v.y], v.z)));
                }
                BoundaryEdge::Line(l) => {
                    if pts.last().is_none_or(|q| (q.0[0] - l.start.x).abs() > 1e-9 || (q.0[1] - l.start.y).abs() > 1e-9) {
                        pts.push(([l.start.x, l.start.y], 0.0));
                    }
                    pts.push(([l.end.x, l.end.y], 0.0));
                }
                BoundaryEdge::CircularArc(a) => {
                    let mut sweep = a.end_angle - a.start_angle;
                    if sweep <= 0.0 {
                        sweep += 2.0 * PI;
                    }
                    let steps = ((sweep / (PI / 36.0)).ceil() as usize).max(2);
                    for k in 0..=steps {
                        let t = if a.counter_clockwise { a.start_angle + sweep * k as f64 / steps as f64 } else { -(a.start_angle + sweep * k as f64 / steps as f64) };
                        pts.push(([a.center.x + a.radius * t.cos(), a.center.y + a.radius * t.sin()], 0.0));
                    }
                }
                BoundaryEdge::EllipticArc(e) => {
                    let (mx, my) = (e.major_axis_endpoint.x, e.major_axis_endpoint.y);
                    let a = mx.hypot(my);
                    let b = a * e.minor_axis_ratio;
                    let rot = my.atan2(mx);
                    let mut sweep = e.end_angle - e.start_angle;
                    if sweep <= 0.0 {
                        sweep += 2.0 * PI;
                    }
                    let steps = ((sweep / (PI / 36.0)).ceil() as usize).max(2);
                    for k in 0..=steps {
                        let t = e.start_angle + sweep * k as f64 / steps as f64;
                        let t = if e.counter_clockwise { t } else { -t };
                        let (x, y) = (a * t.cos(), b * t.sin());
                        pts.push(([e.center.x + x * rot.cos() - y * rot.sin(), e.center.y + x * rot.sin() + y * rot.cos()], 0.0));
                    }
                }
                BoundaryEdge::Spline(s) => {
                    if s.fit_points.len() >= 2 {
                        pts.extend(s.fit_points.iter().map(|p| ([p.x, p.y], 0.0)));
                    } else {
                        pts.extend(s.control_points.iter().map(|p| ([p.x, p.y], 0.0)));
                    }
                }
            }
        }
        if pts.len() > 1 {
            paths.push(pts);
        }
    }
    paths
}

struct Edge {
    ring: Ring,
    area: f64,
    extent: [f64; 4],
}

impl Edge {
    fn halfway_sides(&self) -> impl Iterator<Item = ([f64; 2], f64)> + '_ {
        self.ring.iter().zip(self.ring.iter().cycle().skip(1)).map(|((a, bulge), (b, _))| {
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let halfway = [(a[0] + b[0] + dy * bulge) / 2.0, (a[1] + b[1] - dx * bulge) / 2.0];
            (halfway, if *bulge == 0.0 { dx.hypot(dy) } else { 0.0 })
        })
    }
}

struct Filled {
    edge: Edge,
    islands: Vec<Edge>,
}

fn without(islands: impl Iterator<Item = f64>, area: f64) -> f64 {
    (area - islands.sum::<f64>()).max(0.0)
}

struct Enclosed {
    corners: Vec<[f64; 2]>,
    inside: Option<[f64; 2]>,
    area: f64,
    extent: [f64; 4],
}

impl Enclosed {
    fn by(ring: &Ring) -> Self {
        let bulging: Vec<([f64; 3], f64)> = ring.iter().map(|(p, bulge)| ([p[0], p[1], 0.0], *bulge)).collect();
        let corners: Vec<[f64; 2]> = crate::geoexport::bulged(&bulging, true).iter().map(|p| [p[0], p[1]]).collect();
        Enclosed { inside: crate::gis::vector::label_point(&corners), extent: extent_of(&corners), corners, area: ring_measure(ring, true).1 }
    }

    fn lies_in(&self, other: &Enclosed) -> bool {
        self.area < other.area && self.inside.is_some_and(|p| is_in(p, other.extent) && crate::gis::vector::point_in_ring(p, &other.corners))
    }
}

fn is_in([x, y]: [f64; 2], [x0, y0, x1, y1]: [f64; 4]) -> bool {
    x0 <= x && x <= x1 && y0 <= y && y <= y1
}

fn rings_around(rings: &[Enclosed]) -> Vec<Vec<usize>> {
    let mut around = vec![Vec::new(); rings.len()];
    let mut from_the_left: Vec<usize> = (0..rings.len()).collect();
    from_the_left.sort_by(|a, b| rings[*a].extent[0].total_cmp(&rings[*b].extent[0]));
    let mut points: Vec<(f64, usize)> = rings.iter().enumerate().filter_map(|(i, ring)| Some((ring.inside?[0], i))).collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut to_come = from_the_left.into_iter().peekable();
    let mut here: Vec<usize> = Vec::new();
    for (x, i) in points {
        here.extend(std::iter::from_fn(|| to_come.next_if(|other| rings[*other].extent[0] <= x)));
        here.retain(|other| rings[*other].extent[2] >= x);
        around[i] = here.iter().copied().filter(|other| rings[i].lies_in(&rings[*other])).collect();
    }
    around
}

fn filled_by(h: &Hatch) -> Vec<Filled> {
    let rings = hatch_paths(h);
    let enclosed: Vec<Enclosed> = rings.iter().map(Enclosed::by).collect();
    let around = rings_around(&enclosed);
    let deepest_drawn = match h.style {
        HatchStyleType::Normal => usize::MAX,
        HatchStyleType::Outer => 1,
        HatchStyleType::Ignore => 0,
    };
    let edge = |i: usize| Edge { ring: rings[i].clone(), area: enclosed[i].area, extent: enclosed[i].extent };
    let drawn = |i: &usize| around[*i].len() <= deepest_drawn;
    let mut islands: Vec<Vec<usize>> = vec![Vec::new(); rings.len()];
    for i in (0..rings.len()).filter(drawn) {
        around[i].iter().filter(|other| around[**other].len() + 1 == around[i].len()).for_each(|other| islands[*other].push(i));
    }
    (0..rings.len()).filter(drawn).filter(|i| around[*i].len() % 2 == 0).map(|i| Filled { edge: edge(i), islands: islands[i].iter().copied().map(edge).collect() }).collect()
}

fn hatch_area(h: &Hatch) -> f64 {
    area_of(&filled_by(h))
}

fn area_of(filled: &[Filled]) -> f64 {
    filled.iter().map(|part| without(part.islands.iter().map(|island| island.area), part.edge.area)).sum()
}

struct Things {
    rows: Vec<Row>,
    past_edge: usize,
    on_another: usize,
    drawn: HashSet<Handle>,
    sources: HashSet<String>,
    buildings: Vec<Outline>,
}

fn known_record(e: &EntityType, kinds: &Kinds) -> bool {
    matches!(record::of(e), Some(Read::Thing(r)) if kinds.get(&r.kind).is_some())
}

fn things(doc: &CadDocument, f: f64, looks: &Looks, selection: Option<&HashSet<Handle>>) -> Things {
    let mut drawn: HashSet<Handle> = doc.model_space_entities().filter(|e| identity::view_of(e).is_some()).map(|e| e.common().handle).collect();
    let recorded: Vec<&EntityType> = doc.model_space_entities().filter(|e| !drawn.contains(&e.common().handle) && record::carried_by(e)).collect();
    if recorded.is_empty() {
        return Things { rows: Vec::new(), past_edge: 0, on_another: 0, drawn, sources: HashSet::new(), buildings: Vec::new() };
    }
    let kinds = crate::things::copies::kinds_or_shipped();
    let ids = identity::Identities::read(doc, Uuid::nil());
    let mut layers: HashMap<Uuid, &str> = HashMap::new();
    let mut only_words: HashMap<Uuid, bool> = HashMap::new();
    for e in recorded.into_iter().filter(|e| known_record(e, &kinds)) {
        let c = e.common();
        drawn.insert(c.handle);
        if selection.is_none_or(|s| s.contains(&c.handle)) {
            let object = ids.get(c.handle).object;
            layers.entry(object).or_insert(&c.layer);
            *only_words.entry(object).or_insert(true) &= matches!(e, EntityType::Text(_) | EntityType::MText(_));
        }
    }
    let mut rows: BTreeMap<(String, String, String, String), Row> = BTreeMap::new();
    let area = crate::bridge::site().map(|s| s.drawing_rect(f));
    let (mut past_edge, mut on_another) = (0, 0);
    let mut counted = areas::Counted::default();
    let (mut sources, mut buildings) = (HashSet::new(), Vec::new());
    for s in crate::things::views::things(doc) {
        let (Some(kind), Some(layer)) = (kinds.get(&s.record.kind), layers.get(&s.id)) else { continue };
        if only_words.get(&s.id).is_some_and(|words| *words) {
            continue;
        }
        sources.extend(s.record.origin.as_ref().and_then(|origin| origin.source.as_deref()).map(|id| id.trim_start_matches(BAG_PREFIX).to_owned()));
        if let ("building", crate::things::shape::Geometry::Areas(areas)) = (kind.kind.as_str(), &s.geometry) {
            buildings.extend(Outline::of(areas.iter().flatten().cloned().collect()));
        }
        let role = nlcs::parse_layer(layer).ok();
        let stated = crate::things::place::status_of(&s.record);
        let status = match &role {
            Some(r) if stated != Status::Unknown || r.status != nlcs::Status::B => r.status.code(),
            _ => looks.status_word(stated),
        }.to_string();
        let rules = rules(kind);
        let form = s.record.origin.as_ref().map(|origin| origin.form.clone()).unwrap_or_default();
        let row_key = (layer.to_string(), kind.kind.clone(), status.clone(), form);
        let row = rows.entry(row_key.clone()).or_insert_with(|| Row {
            layer: layer.to_string(),
            status,
            discipline: role.as_ref().map(|r| r.discipline.clone()).unwrap_or_default(),
            group: role.map(|r| r.group).unwrap_or_default(),
            object: looks.kind_name(kind),
            quantity_unit: match rules.last() {
                Some(Rule::Area) => "m2",
                Some(Rule::Length) => "m",
                _ => "st",
            }
            .into(),
            kind: kind.kind.clone(),
            rules: rules.clone(),
            ..Default::default()
        });
        row.count += 1;
        past_edge += usize::from(rules != [Rule::Count] && area.is_some_and(|a| s.geometry.runs_past(a)));
        if rules.contains(&Rule::Length) {
            row.length += s.length / f;
        }
        if rules.contains(&Rule::Area) {
            row.closed += 1;
            if counted.before(row_key, areas::outline(&s.geometry, f), s.area) {
                on_another += 1;
            } else {
                row.area += s.area / (f * f);
            }
        }
    }
    Things { rows: named_after_their_source(rows, &kinds), past_edge, on_another, drawn, sources, buildings }
}

fn named_after_their_source(mut rows: BTreeMap<(String, String, String, String), Row>, kinds: &Kinds) -> Vec<Row> {
    let mut sources: HashMap<String, HashSet<String>> = HashMap::new();
    for (_, kind, _, form) in rows.keys() {
        sources.entry(kind.clone()).or_default().insert(form.clone());
    }
    let language = tr("nl", "en");
    for ((.., form), row) in rows.iter_mut().filter(|((_, kind, ..), _)| sources[kind].len() > 1) {
        let form = crate::things::copies::form_here(form, kinds).ok().flatten();
        row.material = form.and_then(|form| form.label.get(language).or_else(|| form.label.get("en")).cloned()).unwrap_or_default();
    }
    rows.into_values().collect()
}

type Ring = Vec<([f64; 2], f64)>;

fn closed_ring(e: &EntityType) -> Option<Ring> {
    match e {
        EntityType::LwPolyline(p) if p.is_closed => Some(p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect()),
        EntityType::Polyline2D(p) if p.flags.is_closed() => Some(p.vertices.iter().map(|v| ([v.location.x, v.location.y], v.bulge)).collect()),
        EntityType::Polyline3D(p) if p.flags.closed => Some(p.vertices.iter().map(|v| ([v.position.x, v.position.y], 0.0)).collect()),
        _ => None,
    }
}

const ON_THE_OUTLINE_M: f64 = 0.002;
const LOST_BETWEEN_CORNERS: f64 = 0.02;

fn between_curve_and_chord(chord: f64, radius: f64) -> f64 {
    radius - (radius * radius - (chord / 2.0).min(radius).powi(2)).sqrt()
}

fn from_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2], bulge: f64) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let chord = dx.hypot(dy);
    let to = |q: [f64; 2]| (p[0] - q[0]).hypot(p[1] - q[1]);
    if chord == 0.0 {
        return to(a);
    }
    if bulge.abs() < 1e-12 {
        let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (chord * chord)).clamp(0.0, 1.0);
        return to([a[0] + t * dx, a[1] + t * dy]);
    }
    let towards_centre = (1.0 - bulge * bulge) / (4.0 * bulge);
    let centre = [(a[0] + b[0]) / 2.0 - dy * towards_centre, (a[1] + b[1]) / 2.0 + dx * towards_centre];
    let radius = (a[0] - centre[0]).hypot(a[1] - centre[1]);
    let angle = |q: [f64; 2]| (q[1] - centre[1]).atan2(q[0] - centre[0]);
    let turned = ((angle(p) - angle(a)) * bulge.signum()).rem_euclid(2.0 * PI);
    if turned <= 4.0 * bulge.abs().atan() { (to(centre) - radius).abs() } else { to(a).min(to(b)) }
}

struct Drawn<'a> {
    round: Option<&'a EntityType>,
    handle: Handle,
    edge: Edge,
    around: [f64; 2],
    reach: f64,
}

impl<'a> Drawn<'a> {
    fn of(e: &'a EntityType) -> Option<Self> {
        let (round, ring, around) = match e {
            EntityType::Circle(c) => (Some(e), Ring::new(), [c.center.x, c.center.y]),
            EntityType::Ellipse(oval) => (Some(e), Ring::new(), [oval.center.x, oval.center.y]),
            _ => closed_ring(e).and_then(|ring| ring.first().map(|(start, _)| *start).map(|start| (None, ring, start)))?,
        };
        let (length, area, closed) = measure(e);
        let reach = length / 2.0;
        let extent = match round {
            Some(_) => extent_of(&[-1.0, 1.0].map(|side| [0, 1].map(|axis| around[axis] + side * reach))),
            None => Enclosed::by(&ring).extent,
        };
        closed.then_some(Drawn { round, handle: e.common().handle, edge: Edge { ring, area, extent }, around, reach })
    }

    fn by_hatch(handle: Handle, edge: Edge) -> Self {
        let around = edge.ring.first().map_or([0.0; 2], |(start, _)| *start);
        Drawn { round: None, handle, reach: ring_measure(&edge.ring, true).0 / 2.0, edge, around }
    }

    fn length(&self) -> f64 {
        2.0 * self.reach
    }

    fn is_same_as(&self, other: &Drawn, f: f64) -> bool {
        self.is_followed_by(&other.edge, f) || other.is_followed_by(&self.edge, f)
    }

    fn within_reach(&self, p: [f64; 2], slack: f64) -> bool {
        (p[0] - self.around[0]).hypot(p[1] - self.around[1]) <= self.reach + slack
    }

    fn passes(&self, p: [f64; 2], chord: f64, slack: f64, side: &mut usize) -> bool {
        match self.round {
            Some(EntityType::Circle(c)) => ((p[0] - c.center.x).hypot(p[1] - c.center.y) - c.radius).abs() <= slack + between_curve_and_chord(chord, c.radius),
            Some(EntityType::Ellipse(e)) => {
                let long = e.major_axis.x.hypot(e.major_axis.y);
                let (x, y) = (p[0] - e.center.x, p[1] - e.center.y);
                let along = (x * e.major_axis.x + y * e.major_axis.y) / long;
                let across = (y * e.major_axis.x - x * e.major_axis.y) / long;
                (along.hypot(across / e.minor_axis_ratio) - long).abs() <= (slack + between_curve_and_chord(chord, long * e.minor_axis_ratio * e.minor_axis_ratio)) / e.minor_axis_ratio
            }
            _ => {
                let sides = self.edge.ring.len();
                let mut nearest_first = (0..=sides / 2).flat_map(|step| [*side + step, *side + sides - step]).map(|i| i % sides);
                let on_it = |i: &usize| {
                    let ((a, bulge), (b, _)) = (self.edge.ring[*i], self.edge.ring[(*i + 1) % sides]);
                    let radius = (b[0] - a[0]).hypot(b[1] - a[1]) * (1.0 + bulge * bulge) / (4.0 * bulge.abs());
                    let beside = if bulge == 0.0 { 0.0 } else { between_curve_and_chord(chord, radius) };
                    from_segment(p, a, b, bulge) <= slack + beside
                };
                let found = nearest_first.find(on_it);
                *side = found.unwrap_or(*side);
                found.is_some()
            }
        }
    }

    fn is_followed_by(&self, hatch: &Edge, f: f64) -> bool {
        let slack = ON_THE_OUTLINE_M * f;
        let mut side = 0;
        (hatch.area - self.edge.area).abs() <= LOST_BETWEEN_CORNERS * self.edge.area
            && hatch.ring.iter().all(|(p, _)| self.within_reach(*p, slack))
            && hatch.ring.iter().all(|(p, _)| self.passes(*p, 0.0, slack, &mut side))
            && hatch.halfway_sides().all(|(p, chord)| self.passes(p, chord, slack, &mut side))
    }
}

fn hash_of_data(e: &EntityType) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for record in e.common().extended_data.records().iter().filter(|r| ![identity::APP, crate::object_data::PART_APP].contains(&r.application_name.as_str())) {
        format!("{record:?}").hash(&mut h);
    }
    h.finish()
}

fn take_off_holes<'a>(doc: &CadDocument, entities: impl Iterator<Item = &'a EntityType>, f: f64, found: &mut Fills) {
    let area = |h: Handle| doc.get_entity(h).map_or(0.0, |e| measure(e).1);
    let filled: HashSet<Handle> = found.net.keys().copied().collect();
    for hole in areas::holes(doc, entities, f) {
        if !filled.contains(&hole.outline) {
            let ring = doc.get_entity(hole.handle).and_then(closed_ring).unwrap_or_default();
            found.leave_out(hole.outline, &ring, f);
            *found.net.entry(hole.outline).or_insert_with(|| area(hole.outline)) -= area(hole.handle);
        }
        found.areas_with_holes.extend([hole.outline, hole.handle]);
        found.holes.insert(hole.handle);
    }
}

struct Area<'a> {
    object: &'a [String; 4],
    hatch: Handle,
    edge: Drawn<'a>,
    counted_by: Handle,
    islands: Vec<Drawn<'a>>,
}

impl Area<'_> {
    fn filled(&self) -> f64 {
        without(self.islands.iter().map(|island| island.edge.area), self.edge.edge.area)
    }

    fn without_an_outline(&self, edge: &Drawn) -> f64 {
        if edge.handle == self.hatch { edge.length() } else { 0.0 }
    }

    fn is_a_line(&self) -> bool {
        let [_, _, group, object] = self.object;
        nlcs::is_a_line(group, object)
    }
}

struct FilledIslands {
    open: Vec<Vec<usize>>,
    fillers: HashSet<usize>,
}

impl FilledIslands {
    fn among(parts: &[Area], f: f64) -> Self {
        let mut by_size: HashMap<&[String; 4], Vec<usize>> = HashMap::new();
        for (i, part) in parts.iter().enumerate() {
            by_size.entry(part.object).or_default().push(i);
        }
        let area = |i: usize| parts[i].edge.edge.area;
        by_size.values_mut().for_each(|of_one_object| of_one_object.sort_by(|a, b| area(*a).total_cmp(&area(*b))));
        let mut fillers = HashSet::new();
        let mut is_open = |part: &Area, island: &Drawn| {
            let of_one_object = &by_size[part.object];
            let (least, most) = (island.edge.area * (1.0 - 2.0 * LOST_BETWEEN_CORNERS), island.edge.area * (1.0 + 2.0 * LOST_BETWEEN_CORNERS));
            let from = of_one_object.partition_point(|i| area(*i) < least);
            let as_large = of_one_object[from..].iter().copied().take_while(|i| area(*i) <= most);
            let filler = as_large.filter(|i| parts[*i].hatch != part.hatch).find(|i| parts[*i].edge.is_same_as(island, f));
            fillers.extend(filler);
            filler.is_none()
        };
        let open = parts.iter().map(|part| (0..part.islands.len()).filter(|i| is_open(part, &part.islands[*i])).collect()).collect();
        FilledIslands { open, fillers }
    }
}

struct Around<'a> {
    outline: Drawn<'a>,
    corners: Vec<[f64; 2]>,
}

impl<'a> Around<'a> {
    fn of(e: &'a EntityType) -> Option<Self> {
        let outline = Drawn::of(e)?;
        let corners = Enclosed::by(&outline.edge.ring).corners;
        Some(Around { outline, corners })
    }

    fn encloses(&self, p: [f64; 2]) -> bool {
        match self.outline.round {
            Some(EntityType::Circle(c)) => (p[0] - c.center.x).hypot(p[1] - c.center.y) <= c.radius,
            Some(EntityType::Ellipse(e)) => {
                let (x, y, long) = (p[0] - e.center.x, p[1] - e.center.y, e.major_axis.x.hypot(e.major_axis.y));
                let along = (x * e.major_axis.x + y * e.major_axis.y) / long;
                let across = (y * e.major_axis.x - x * e.major_axis.y) / long;
                along.hypot(across / e.minor_axis_ratio) <= long
            }
            _ => crate::gis::vector::point_in_ring(p, &self.corners),
        }
    }

    fn holds(&self, part: &Edge, f: f64) -> bool {
        let slack = ON_THE_OUTLINE_M * f;
        let mut side = 0;
        let mut within = |p: [f64; 2], chord: f64| self.encloses(p) || self.outline.passes(p, chord, slack, &mut side);
        let (around, extent) = (self.outline.edge.extent, part.extent);
        (0..2).all(|axis| around[axis] <= extent[axis] + slack && around[axis + 2] >= extent[axis + 2] - slack)
            && part.ring.iter().all(|(p, _)| within(*p, 0.0))
            && part.halfway_sides().all(|(p, chord)| within(p, chord))
    }
}

fn extent_of(points: &[[f64; 2]]) -> [f64; 4] {
    points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn touch(a: [f64; 4], b: [f64; 4], slack: f64) -> bool {
    (0..2).all(|axis| a[axis] <= b[axis + 2] + slack && b[axis] <= a[axis + 2] + slack)
}

fn hatched_within<'a>(parts: &[Area], entities: impl Iterator<Item = &'a EntityType>, hatched: impl Fn(Handle) -> bool, f: f64) -> Vec<Option<(Handle, f64)>> {
    let mut by_object: HashMap<[String; 4], Vec<&EntityType>> = parts.iter().map(|part| (part.object.clone(), Vec::new())).collect();
    for e in entities {
        if let Some(drawn) = by_object.get_mut(&object_drawn_by(e)) {
            drawn.push(e);
        }
    }
    let around: HashMap<&[String; 4], [Vec<Around>; 2]> = by_object
        .iter()
        .filter_map(|(object, drawn)| {
            let mut outlines: Vec<Around> = drawn.iter().filter_map(|e| Around::of(e)).collect();
            outlines.sort_by(|a, b| a.outline.edge.area.total_cmp(&b.outline.edge.area));
            let (hatched, open): (Vec<Around>, Vec<Around>) = outlines.into_iter().partition(|around| hatched(around.outline.handle));
            (!open.is_empty()).then_some((object, [open, hatched]))
        })
        .collect();
    let within = |part: &Area| {
        let [open, hatched] = around.get(part.object)?;
        let area = part.edge.edge.area;
        let nearest = |outlines: &[Around]| {
            let larger = outlines.partition_point(|around| around.outline.edge.area < area * (1.0 - LOST_BETWEEN_CORNERS));
            let holds = |around: &&Around| around.outline.handle != part.counted_by && around.holds(&part.edge.edge, f);
            outlines[larger..].iter().find(holds).map(|around| (around.outline.handle, around.outline.edge.area))
        };
        let (outline, size) = nearest(open)?;
        nearest(hatched).is_none_or(|(_, nearer)| nearer >= size).then_some((outline, size))
    };
    parts.iter().map(within).collect()
}

struct Fills {
    net: HashMap<Handle, f64>,
    left_out: HashMap<Handle, u64>,
    drawn_twice: HashSet<Handle>,
    holes: HashSet<Handle>,
    areas_with_holes: HashSet<Handle>,
    hatched_within: HashMap<Handle, f64>,
    hatched: HashMap<Handle, f64>,
    without_an_outline: HashMap<Handle, f64>,
}

impl Fills {
    fn leave_out(&mut self, outline: Handle, hole: &Ring, f: f64) {
        let holes = self.left_out.entry(outline).or_default();
        *holes = holes.wrapping_add(areas::hashed(&ring_key(hole, f)));
    }
}

fn object_drawn_by(e: &EntityType) -> [String; 4] {
    let layer = e.common().layer.to_uppercase();
    match nlcs::parse_layer(&layer) {
        Ok(p) => [p.status.code().to_string(), p.discipline, p.group, p.object],
        Err(_) => [layer, String::new(), String::new(), String::new()],
    }
}

fn fills<'a>(entities: impl Iterator<Item = &'a EntityType> + Clone, is_symbol: impl Fn(&EntityType) -> bool, f: f64) -> Fills {
    let mut outlines: HashMap<_, Vec<(Handle, f64)>> = HashMap::new();
    let mut by_object: HashMap<_, Vec<Drawn>> = HashMap::new();
    let mut hatches = Vec::new();
    let mut symbols: HashSet<Handle> = HashSet::new();
    for e in entities.clone() {
        if let (EntityType::Hatch(h), None) = (e, boundary_hatch(e)) {
            hatches.push((e.common().handle, object_drawn_by(e), &**h));
        }
        if let Some(ring) = closed_ring(e) {
            outlines.entry((object_drawn_by(e), ring_key(&ring, f))).or_default().push((e.common().handle, measure(e).1));
        }
        if matches!(e, EntityType::Hatch(_) | EntityType::Circle(_) | EntityType::Ellipse(_) | EntityType::LwPolyline(_) | EntityType::Polyline2D(_) | EntityType::Polyline3D(_)) && is_symbol(e) {
            symbols.insert(e.common().handle);
        }
        if let Some(drawn) = Drawn::of(e) {
            by_object.entry(object_drawn_by(e)).or_default().push(drawn);
        }
    }
    let mut found = Fills { net: HashMap::new(), left_out: HashMap::new(), drawn_twice: HashSet::new(), holes: HashSet::new(), areas_with_holes: HashSet::new(), hatched_within: HashMap::new(), hatched: HashMap::new(), without_an_outline: HashMap::new() };
    let mut parts: Vec<Area> = Vec::new();
    let mut outlined: HashMap<Handle, usize> = HashMap::new();
    let mut without_outline: HashMap<_, Vec<([f64; 4], usize)>> = HashMap::new();
    let mut partly = HashSet::new();
    let mut inner = Vec::new();
    for (handle, object, h) in &hatches {
        let is_symbol = symbols.contains(handle);
        let counts_it = |outline: Handle| is_symbol || !symbols.contains(&outline);
        let drawn = |edge: &Edge| -> Vec<(Handle, f64)> {
            let on = match outlines.get(&(object.clone(), ring_key(&edge.ring, f))) {
                Some(on) => on.clone(),
                None => by_object.get(object).into_iter().flatten().filter(|d| d.is_followed_by(edge, f)).map(|d| (d.handle, d.edge.area)).collect(),
            };
            on.into_iter().filter(|(outline, _)| counts_it(*outline)).collect()
        };
        let measured = |edge: Edge, on: &[(Handle, f64)]| match on.first() {
            Some((outline, area)) => Drawn::by_hatch(*outline, Edge { area: *area, ..edge }),
            None => Drawn::by_hatch(*handle, edge),
        };
        let loose = without_outline.entry((object, is_symbol)).or_default();
        let filled = filled_by(h);
        found.hatched.insert(*handle, area_of(&filled));
        let (areas, mut own) = (filled.len(), 0);
        for Filled { edge, islands } in filled {
            let on = drawn(&edge);
            let edge = measured(edge, &on);
            let mut left_open = Vec::new();
            for island in islands {
                let on = drawn(&island);
                left_open.push(measured(island, &on));
                inner.push(on);
            }
            let free = on.iter().map(|(outline, _)| *outline).find(|outline| !outlined.contains_key(outline));
            let before = match (free, on.first()) {
                (Some(_), _) => None,
                (None, Some((outline, _))) => outlined.get(outline).copied(),
                (None, None) => loose.iter().filter(|(there, _)| touch(*there, edge.edge.extent, ON_THE_OUTLINE_M * f)).map(|(_, i)| *i).find(|i| parts[*i].edge.is_same_as(&edge, f)),
            };
            if let Some(before) = before.map(|i| &mut parts[i]) {
                let islands = before.islands.len();
                before.islands.retain(|island| left_open.iter().any(|other| island.is_same_as(other, f)));
                if before.islands.len() < islands {
                    partly.insert(before.counted_by);
                }
                continue;
            }
            match free {
                Some(outline) => {
                    outlined.insert(outline, parts.len());
                }
                None => {
                    loose.push((edge.edge.extent, parts.len()));
                    own += 1;
                }
            }
            parts.push(Area { object, hatch: *handle, edge, counted_by: free.unwrap_or(*handle), islands: left_open });
        }
        if own == 0 && areas > 0 {
            found.drawn_twice.insert(*handle);
        } else if own < areas {
            partly.insert(*handle);
        }
    }
    for part in &parts {
        let has_outline = outlined.contains_key(&part.counted_by);
        if has_outline || partly.contains(&part.counted_by) {
            *found.net.entry(part.counted_by).or_default() += part.filled();
        }
        if has_outline {
            part.islands.iter().for_each(|island| found.leave_out(part.counted_by, &island.edge.ring, f));
        }
    }
    parts.retain(|part| !symbols.contains(&part.counted_by));
    let areas = entities.filter(|e| !symbols.contains(&e.common().handle));
    let within = hatched_within(&parts, areas, |outline| outlined.contains_key(&outline), f);
    let islands = FilledIslands::among(&parts, f);
    let mut hatched_of: HashMap<Handle, f64> = HashMap::new();
    for (i, within) in within.iter().enumerate().filter(|(i, _)| !islands.fillers.contains(i)) {
        if let Some((outline, _)) = within {
            *hatched_of.entry(*outline).or_default() += parts[i].edge.edge.area;
        }
    }
    for (i, (part, within)) in parts.iter().zip(within).enumerate() {
        let open = || islands.open[i].iter().map(|island| &part.islands[*island]);
        let fills_the_outline = within.is_some_and(|(outline, size)| hatched_of.get(&outline).is_some_and(|hatched| *hatched >= size * (1.0 - LOST_BETWEEN_CORNERS)));
        if let Some((outline, _)) = within {
            let left_open: f64 = if fills_the_outline { open().map(|island| island.edge.area).sum() } else { 0.0 };
            *found.hatched_within.entry(outline).or_default() += part.filled() + left_open;
        }
        let has_edges_of_its_own = fills_the_outline || within.is_none() || part.is_a_line();
        let is_an_edge = !fills_the_outline && !islands.fillers.contains(&i);
        let edges = std::iter::once(&part.edge).filter(|_| is_an_edge).chain(open()).filter(|_| has_edges_of_its_own);
        *found.without_an_outline.entry(part.counted_by).or_default() += edges.map(|edge| part.without_an_outline(edge)).sum::<f64>();
    }
    let mut taken: HashSet<Handle> = outlined.into_keys().collect();
    for on in inner {
        if let Some((h, _)) = on.into_iter().find(|(h, _)| !taken.contains(h)) {
            taken.insert(h);
            found.holes.insert(h);
        }
    }
    found
}

fn is_symbol(e: &EntityType, element: &str, klic_detail: bool, fields: &BTreeMap<String, String>) -> bool {
    element == "S"
        || matches!(e, EntityType::Insert(i) if crate::basisdata::is_bgt_symbol(&i.block_name))
        || Part::of(e) == Some(Part::Symbol)
        || klic_detail && matches!(e, EntityType::Circle(_))
        || fields.get("rol").is_some_and(|role| role == "put")
}

fn labels_an_object(e: &EntityType, element: &str) -> bool {
    matches!(e, EntityType::Text(_) | EntityType::MText(_) | EntityType::Dimension(_) | EntityType::Leader(_) | EntityType::MultiLeader(_) | EntityType::Tolerance(_)) && !matches!(element, "S" | "T" | "M" | "L")
}

fn sewer_as_ordered(layer: &str, fields: &BTreeMap<String, String>) -> String {
    let told = |key: &str| fields.get(key).map(String::as_str).filter(|value| !value.is_empty());
    if told("riool").is_none() || told("bestaand") == Some("ja") {
        return String::new();
    }
    let number = |key: &str| told(key).and_then(|value| value.parse::<f64>().ok());
    let shape = number("diameter").and_then(|across| Vorm::unless_round(told("vorm").unwrap_or_default(), across, number("hoogte_leiding")));
    let layer_ends_in = |across: &str| nlcs::parse_layer(layer).is_ok_and(|named| named.object.ends_with(&format!("_{across}")));
    let size = match told("rol") {
        Some("leiding") if shape.is_none() && told("diameter").is_some_and(layer_ends_in) => return String::new(),
        Some("leiding") => {
            let material = told("materiaal").and_then(Materiaal::parse).map(|material| material.label().to_owned());
            let named = shape.as_ref().filter(|shape| !shape.soort.is_empty()).map(|shape| shape.told().to_owned());
            let size = told("diameter").map(|across| match (&shape, told("hoogte_leiding")) {
                (None, _) => format!("Ø{across} mm"),
                (Some(_), Some(high)) => format!("{across}×{high} mm"),
                (Some(_), None) => format!("{across} mm"),
            });
            [material, named, size].into_iter().flatten().collect::<Vec<_>>().join(" ")
        }
        Some("put") => told("afmeting").filter(|size| size.starts_with(|first: char| first.is_ascii_digit())).map(|size| if size.contains('x') { format!("{} mm", size.replace('x', "×")) } else { format!("Ø{size} mm") }).unwrap_or_default(),
        _ => String::new(),
    };
    let object = nlcs::parse_layer(layer).map_or_else(|_| layer.to_owned(), |named| nlcs::humanize(&named.object));
    if size.is_empty() { size } else { format!("{object} – {size}") }
}

fn explains_a_sewer(e: &EntityType, fields: &BTreeMap<String, String>) -> bool {
    !matches!(e, EntityType::Text(_) | EntityType::MText(_)) && fields.contains_key("riool") && fields.get("rol").is_some_and(|role| role == "label")
}

#[derive(Default)]
struct Symbols {
    drawn: HashMap<(String, BTreeMap<String, String>), Vec<[f64; 4]>>,
}

impl Symbols {
    fn continues(&mut self, e: &EntityType, fields: BTreeMap<String, String>) -> bool {
        if fields.is_empty() || matches!(e, EntityType::Insert(_)) {
            return false;
        }
        let extent = e.as_entity().bounding_box();
        let extent = [extent.min.x, extent.min.y, extent.max.x, extent.max.y];
        let centre = [(extent[0] + extent[2]) / 2.0, (extent[1] + extent[3]) / 2.0];
        let slack = (extent[2] - extent[0]).max(extent[3] - extent[1]) * 1e-3;
        let drawn = self.drawn.entry((e.common().layer.clone(), fields)).or_default();
        let same_place = |b: &[f64; 4]| (0..2).all(|i| centre[i] >= b[i] - slack && centre[i] <= b[i + 2] + slack);
        let continues = drawn.iter().any(same_place);
        if !continues {
            drawn.push(extent);
        }
        continues
    }
}

const BAG_PREFIX: &str = "NL.IMBAG.Pand.";

fn object_ids(e: &EntityType) -> impl Iterator<Item = &str> {
    ["identificatie", "bag_pnd", "lokaal_id"]
        .into_iter()
        .filter_map(|field| crate::object_data::value(e, field))
        .map(|id| id.trim_start_matches(BAG_PREFIX))
        .filter(|id| !id.is_empty())
}

struct Outline {
    rings: Vec<Vec<[f64; 2]>>,
    low: [f64; 2],
    high: [f64; 2],
}

impl Outline {
    fn of(rings: Vec<Vec<[f64; 2]>>) -> Option<Self> {
        let corners = || rings.iter().flatten();
        corners().next()?;
        let low = corners().fold([f64::MAX; 2], |low, p| [low[0].min(p[0]), low[1].min(p[1])]);
        let high = corners().fold([f64::MIN; 2], |high, p| [high[0].max(p[0]), high[1].max(p[1])]);
        Some(Outline { rings, low, high })
    }

    fn holds(&self, p: [f64; 2]) -> bool {
        let near = (0..2).all(|axis| self.low[axis] <= p[axis] && p[axis] <= self.high[axis]);
        near && self.rings.iter().filter(|ring| crate::bgt_mutatie::point_in_ring(p, ring)).count() % 2 == 1
    }
}

fn middles(m: &Mesh) -> Vec<[f64; 2]> {
    let corners = |face: &[usize]| face.iter().filter_map(|i| m.vertices.get(*i)).map(|v| [v.x, v.y]).collect::<Vec<_>>();
    m.faces.iter().map(|face| corners(&face.vertices)).filter(|at| !at.is_empty()).map(|at| [0, 1].map(|axis| at.iter().map(|p| p[axis]).sum::<f64>() / at.len() as f64)).collect()
}

fn is_in_the_bill(e: &EntityType) -> bool {
    nlcs::parse_layer(&e.common().layer).is_ok()
}

#[derive(Default)]
struct Bodies<'a> {
    drawn_flat: HashSet<(&'a str, bool)>,
    buildings: &'a [Outline],
    also_flat: HashSet<&'a str>,
    counts: HashMap<&'a str, (usize, &'a str, Handle)>,
}

impl<'a> Bodies<'a> {
    fn of(entities: impl Iterator<Item = &'a EntityType>, things: &'a Things) -> Self {
        let mut bodies = Bodies { buildings: &things.buildings, ..Default::default() };
        bodies.drawn_flat.extend(things.sources.iter().map(|source| (source.as_str(), true)));
        for e in entities {
            match e {
                EntityType::Text(_) | EntityType::MText(_) => {}
                EntityType::Mesh(_) => {
                    let Some(id) = object_ids(e).next() else { continue };
                    let c = e.common();
                    let on_the_most_general_layer = (c.layer.len(), c.layer.as_str(), c.handle);
                    bodies.counts.entry(id).and_modify(|counts| *counts = (*counts).min(on_the_most_general_layer)).or_insert(on_the_most_general_layer);
                }
                _ => bodies.drawn_flat.extend(object_ids(e).map(|id| (id, is_in_the_bill(e)))),
            }
        }
        bodies
    }

    fn stands_on_a_building(&self, m: &Mesh) -> bool {
        let middles = middles(m);
        self.buildings.iter().any(|building| 2 * middles.iter().filter(|p| building.holds(**p)).count() > middles.len())
    }

    fn already_counts(&mut self, e: &'a EntityType) -> bool {
        let EntityType::Mesh(m) = e else { return false };
        let Some(id) = object_ids(e).next() else { return false };
        if self.also_flat.contains(id) {
            return true;
        }
        if self.drawn_flat.contains(&(id, true)) || !is_in_the_bill(e) && self.drawn_flat.contains(&(id, false)) || self.stands_on_a_building(m) {
            self.also_flat.insert(id);
            return true;
        }
        self.counts.get(id).is_some_and(|(.., counted)| *counted != e.common().handle)
    }
}

pub fn compute(doc: &CadDocument, unit_factor: f64, selection: Option<&HashSet<Handle>>) -> Quantities {
    let mut rows = BTreeMap::new();
    let f = unit_factor.max(1e-9);
    let mut q = Quantities { from_selection: selection.is_some(), unit_factor: f, ..Default::default() };
    let things = things(doc, f, &q.looks(), selection);
    let section_types = captioned_section_types(doc);
    let counted = |e: &EntityType| {
        !matches!(e, EntityType::Viewport(_) | EntityType::AttributeDefinition(_) | EntityType::RasterImage(_))
            && !things.drawn.contains(&e.common().handle)
            && selection.is_none_or(|s| s.contains(&e.common().handle))
            && !crate::profielkader::is_profile_graphics(e)
            && !crate::compare::is_overlay(e)
            && !crate::civiel::landmeten::is_cross(e)
            && crate::object_data::value(e, "profieltype").is_none_or(|name| !section_types.contains(name))
    };
    let lines = RoadLines::of(doc, f, &counted);
    let mut junctions: Vec<(String, crate::civiel::terrein::Tin)> = Vec::new();
    let loose: Vec<&EntityType> = doc.model_space_entities().filter(|e| counted(e)).collect();
    let library_part = host::output_parts(doc, f);
    let counts_as_a_symbol = |e: &EntityType| {
        let (layer, fields) = (&e.common().layer, crate::object_data::data(e));
        let element = nlcs::parse_layer(layer).map_or(String::new(), |p| p.element);
        library_part(e, &fields).is_none() && is_symbol(e, &element, nlcs::is_klic_detail(layer, &fields), &fields)
    };
    let mut fills = fills(loose.iter().copied(), counts_as_a_symbol, f);
    take_off_holes(doc, loose.iter().copied(), f, &mut fills);
    let mut seen: HashMap<(String, Vec<i64>, u64), Handle> = HashMap::new();
    let mut counted_areas = areas::Counted::default();
    let mut on_another = things.on_another;
    let mut symbols = Symbols::default();
    let mut bodies = Bodies::of(loose.iter().copied(), &things);
    for e in loose.iter().copied() {
        let c = e.common();
        if fills.drawn_twice.contains(&c.handle) {
            continue;
        }
        let fields = crate::object_data::data(e);
        let part = road(e, &fields);
        if explains_a_sewer(e, &fields) || matches!(part, Some(Road::Underside)) || lines.drawn_elsewhere(e, &fields) {
            continue;
        }
        let primary = match library_part(e, &fields) {
            Some(part) => match part.primary {
                Some(p) => Some(p),
                None => continue,
            },
            None => None,
        };
        if part.is_none() && primary.is_none() && bodies.already_counts(e) {
            continue;
        }
        if primary.is_none() && labels_an_object(e, &nlcs::parse_layer(&c.layer).map_or(String::new(), |p| p.element)) {
            continue;
        }
        let (len, area, closed) = fills.hatched.get(&c.handle).map_or_else(|| measure(e), |area| (0.0, *area, true));
        let area = fills.net.get(&c.handle).copied().unwrap_or(area);
        let klic_detail = nlcs::is_klic_detail(&c.layer, &fields);
        let library_key = primary.as_ref().map(|p| {
            let r = &p.role;
            (r.group.clone(), r.object.clone(), r.status.code(), r.discipline.clone(), r.element.clone(), p.unit())
        });
        let layer = match &part {
            Some(Road::Junction { paving: Some(layer), .. }) => layer.clone(),
            _ => c.layer.clone(),
        };
        let material = match &part {
            Some(Road::Layer(m) | Road::Kerb(m)) => m.clone(),
            Some(Road::Junction { name, .. }) => name.clone(),
            _ => String::new(),
        };
        let product = primary.as_ref().map_or_else(|| sewer_as_ordered(&layer, &fields), host::Primary::as_ordered);
        let unstated = crate::gis::gwsw::Unstated::by_source(&layer, |k| fields.get(k).cloned()).words().join(", ");
        let row_key = (layer.clone(), klic_detail, library_key, product.clone(), material.clone(), unstated.clone());
        let row = rows.entry(row_key.clone()).or_insert_with(|| {
            let role = primary.as_ref().map(|p| p.role.clone()).or_else(|| nlcs::parse_layer(&layer).ok());
            let mut r = Row { layer, product, material, unstated, klic_detail, ..Default::default() };
            if let Some(p) = role {
                r.status = p.status.code().into();
                r.discipline = p.discipline;
                r.group = p.group;
                r.object = p.object;
                r.element = p.element;
            }
            r
        });
        if let (Some(part), EntityType::Mesh(m)) = (part, e) {
            let body = body(m);
            row.count += 1;
            match part {
                Road::Kerb(_) => {
                    row.length += body.length / f;
                    *row.volume.get_or_insert_default() += body.volume / f.powi(3);
                }
                Road::Layer(_) => {
                    row.area += body.area / (f * f);
                    row.closed += 1;
                    *row.volume.get_or_insert_default() += body.volume / f.powi(3);
                }
                Road::Junction { name, .. } => {
                    row.area += plan_area(m) / (f * f);
                    row.closed += 1;
                    let tin = crate::civiel::terrein::Tin::of_mesh(m);
                    for (other, _) in junctions.iter().filter(|(n, t)| *n != name && crate::civiel::terrein::surfaces_overlap(t, &tin)) {
                        q.overlapping_junctions.push((other.clone(), name.clone()));
                    }
                    junctions.push((name, tin));
                }
                Road::Underside => {}
            }
            continue;
        }
        let key = match e {
            EntityType::Hatch(_) if boundary_hatch(e).is_none() => None,
            EntityType::Insert(i) => Some(block_key(i, f)),
            _ => shape_key(e, f),
        };
        if let Some(key) = &key {
            match seen.entry((c.layer.clone(), key.clone(), hash_of_data(e))) {
                std::collections::hash_map::Entry::Occupied(first) => {
                    row.duplicates += 1;
                    row.duplicate_length += len / f;
                    q.duplicates.push((c.layer.clone(), *first.get(), c.handle));
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(c.handle);
                }
            }
        }
        if let Some(p) = primary {
            let quantity = p.measured(e, f, len, area);
            row.quantity_unit = p.unit().into();
            row.count += 1;
            if p.unit() == "m" { row.length += quantity; }
            if p.unit() == "m2" { row.area += quantity; row.closed += 1; }
            continue;
        }
        if is_symbol(e, &row.element, klic_detail, &fields) {
            let pieces = usize::from(!symbols.continues(e, fields));
            row.count += pieces;
            row.symbols += pieces;
            continue;
        }
        let is_an_area = || matches!(e, EntityType::Hatch(_) | EntityType::Solid(_)) || fills.areas_with_holes.contains(&c.handle) || fills.holes.contains(&c.handle) || !nlcs::is_a_line(&row.group, &row.object);
        if closed && is_an_area() {
            row.perimeter += len / f;
        } else {
            row.length += len / f;
        }
        row.perimeter += fills.without_an_outline.get(&c.handle).unwrap_or(&0.0) / f;
        if fills.holes.contains(&c.handle) {
            continue;
        }
        row.count += 1;
        row.bodies += usize::from(matches!(e, EntityType::Mesh(_)));
        if closed {
            row.closed += 1;
        }
        if key.or_else(|| shape_key(e, f)).is_some_and(|key| counted_areas.before(row_key, areas::hashed(&(key, fills.left_out.get(&c.handle))), area)) {
            on_another += 1;
        } else {
            row.area += (area - fills.hatched_within.get(&c.handle).unwrap_or(&0.0)).max(0.0) / (f * f);
        }
    }
    q.past_edge = things.past_edge;
    q.also_in_3d = bodies.also_flat.len();
    q.on_another = on_another;
    q.rows = rows.into_values().chain(things.rows).collect();
    q.rows.sort_by(|a, b| (!a.nlcs(), &a.group, &a.object, &a.status, &a.element, &a.product, &a.material, &a.unstated).cmp(&(!b.nlcs(), &b.group, &b.object, &b.status, &b.element, &b.product, &b.material, &b.unstated)));
    q
}

pub fn left_out_per_object(q: &Quantities) -> Option<String> {
    const NAMED: usize = 3;
    let layers: BTreeSet<&str> = q.rows.iter().filter(|r| r.is_quantity() && !r.has_an_object()).map(|r| r.layer.as_str()).collect();
    let named = layers.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    let more = if layers.len() > NAMED { format!(" (+{})", layers.len() - NAMED) } else { String::new() };
    (!layers.is_empty()).then(|| tr_format!("Niet in deze lijst, want geen NLCS-laag: {named}{more}. Het CSV-bestand heeft ze wel", "Not in this list, because not on an NLCS layer: {named}{more}. The CSV file does have them"))
}

pub fn per_object(q: &Quantities) -> Vec<Row> {
    let mut m: BTreeMap<_, Row> = BTreeMap::new();
    for r in q.rows.iter().filter(|r| r.has_an_object() && r.is_quantity()) {
        let e = m.entry((!r.nlcs(), r.group.clone(), r.object.clone(), r.status.clone(), r.discipline.clone(), r.quantity_unit.clone(), r.kind.clone(), r.product.clone(), r.material.clone(), r.unstated.clone())).or_insert_with(|| Row {
            layer: if r.is_thing() { r.layer.clone() } else { format!("{}-{}-{}-{}", r.status, r.discipline, r.group, r.object) },
            kind: r.kind.clone(),
            rules: r.rules.clone(),
            status: r.status.clone(),
            discipline: r.discipline.clone(),
            group: r.group.clone(),
            object: r.object.clone(),
            product: r.product.clone(),
            material: r.material.clone(),
            unstated: r.unstated.clone(),
            element: String::new(),
            ..Default::default()
        });
        e.klic_detail |= r.klic_detail;
        e.count += r.count;
        if !r.quantity_unit.is_empty() { e.quantity_unit = r.quantity_unit.clone(); }
        e.length += r.length;
        e.perimeter += r.perimeter;
        e.area += r.area;
        if let Some(v) = r.volume { *e.volume.get_or_insert_default() += v; }
        e.closed += r.closed;
        e.symbols += r.symbols;
        e.bodies += r.bodies;
        e.duplicates += r.duplicates;
        e.duplicate_length += r.duplicate_length;
        if r.element == "A" {
            e.element = "A".into();
        }
    }
    m.into_values().collect()
}

fn without_material(r: &Row) -> String {
    Row { material: String::new(), ..r.clone() }.object_label()
}

pub fn measured_together(rows: &[Row]) -> bool {
    let kind = |r: &Row| (r.label_of_its_kind(), r.status.clone());
    rows.windows(2).all(|pair| kind(&pair[0]) == kind(&pair[1]))
}

pub fn csv(q: &Quantities) -> String {
    let looks = q.looks();
    let dutch = looks.language == "nl";
    let sep = if dutch { ";" } else { "," };
    let field = |s: &str| if s.contains(sep) || s.contains('"') || s.contains('\n') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() };
    let n = |rule: Rule, v: f64| {
        let text = format!("{:.2}", rule.converted(&looks, v));
        if dutch { text.replace('.', ",") } else { text }
    };
    let (m, m2, m3) = if looks.feet() { ("ft", "ft2", "ft3") } else { ("m", "m2", "m3") };
    let header = [
        tr("Laag", "Layer").to_string(),
        "Status".into(),
        tr("Discipline", "Discipline").into(),
        tr("Hoofdgroep", "Main group").into(),
        "Object".into(),
        "Element".into(),
        tr("Aantal", "Count").into(),
        tr("Gesloten", "Closed").into(),
        format!("{} ({m})", tr("Lengte", "Length")),
        format!("{} ({m2})", tr("Oppervlakte", "Area")),
        tr("Dubbel getekend (niet meegeteld)", "Drawn twice (not counted)").into(),
        format!("{} ({m})", tr("Dubbel", "Drawn twice")),
        tr("Materiaal", "Material").into(),
        format!("{} ({m3})", tr("Inhoud", "Volume")),
        format!("{} ({m})", tr("Omtrek", "Perimeter")),
    ];
    let mut out = header.join(sep) + "\n";
    for r in q.rows.iter().filter(|r| r.is_quantity()) {
        let cells = [
            field(&r.layer),
            field(&r.status),
            field(&r.discipline),
            field(&r.group),
            field(&without_material(r)),
            field(&r.element),
            r.count.to_string(),
            r.closed.to_string(),
            n(Rule::Length, r.length),
            n(Rule::Area, r.area),
            r.duplicates.to_string(),
            n(Rule::Length, r.duplicate_length),
            field(&r.material),
            r.volume.map(|v| n(Rule::Area, looks.from_metres(v))).unwrap_or_default(),
            n(Rule::Length, r.perimeter),
        ];
        out.push_str(&cells.join(sep));
        out.push('\n');
    }
    out
}

pub(crate) struct Column {
    pub(crate) narrowest: f64,
    pub(crate) name: String,
    pub(crate) right: bool,
}

pub(crate) struct Line {
    pub(crate) cells: Vec<String>,
    pub(crate) colour: Option<Color>,
}

pub(crate) const TABLE_TEXT: f64 = 2.5;
pub(crate) const SWATCHES: f64 = 4.0;
const ROW: f64 = 2.6;
const SHORTEST_NAME: usize = 5;
pub(crate) const LETTER_WIDTH: f64 = 1.05;
const LONGEST_NAME: usize = 60;

pub(crate) fn table_size(title: &str, columns: &[Column], rows: &[Line], letter: f64) -> [f64; 2] {
    let swatches = if rows.iter().any(|row| row.colour.is_some()) { SWATCHES * letter } else { 0.0 };
    let title = title.chars().count() as f64 * LETTER_WIDTH * larger_text_class(letter) + 2.0 * letter;
    [(column_widths(columns, rows, letter).iter().sum::<f64>() + swatches).max(title), (rows.len() as f64 + 1.0) * ROW * letter + above(letter)]
}

pub(crate) fn above(letter: f64) -> f64 {
    2.0 * larger_text_class(letter)
}

fn column_widths(columns: &[Column], rows: &[Line], letter: f64) -> Vec<f64> {
    columns.iter().enumerate().map(|(at, column)| {
        let letters = rows.iter().filter_map(|row| row.cells.get(at)).chain([&column.name]).map(|text| text.chars().count()).max().unwrap_or(0);
        column.narrowest.max((letters as f64 * LETTER_WIDTH + 2.5) * letter)
    }).collect()
}

fn quantities(rows: &[Row], looks: &Looks) -> (Vec<Column>, Vec<Line>) {
    let none = || "–".to_string();
    let measured = |rule: Rule, of: fn(&Row) -> f64| -> Vec<String> { rows.iter().map(|row| of(row)).map(|v| if v > 0.0 { fixed(rule.converted(looks, v), 2, looks.language) } else { none() }).collect() };
    let columns: [(String, bool, Vec<String>); 6] = [
        (tr("omschrijving", "description").into(), false, rows.iter().map(|row| row.label_within(LONGEST_NAME)).collect()),
        ("status".into(), false, if rows.iter().all(|row| row.status.is_empty()) { Vec::new() } else { rows.iter().map(|row| stated(&row.status).to_owned()).collect() }),
        (tr("aantal", "count").into(), true, rows.iter().map(|row| fixed(row.count as f64, 0, looks.language)).collect()),
        (format!("{} ({})", tr("lengte", "length"), Rule::Length.unit(looks)), true, measured(Rule::Length, |row| row.length)),
        (format!("{} ({})", tr("omtrek", "perimeter"), Rule::Length.unit(looks)), true, measured(Rule::Length, |row| row.perimeter)),
        (format!("{} ({})", tr("oppervlakte", "area"), Rule::Area.unit(looks)), true, measured(Rule::Area, |row| row.area)),
    ];
    let told: Vec<_> = columns.into_iter().filter(|(.., cells)| cells.iter().any(|cell| !cell.is_empty() && *cell != none())).collect();
    let lines = (0..rows.len()).map(|at| Line { cells: told.iter().map(|(.., cells)| cells[at].clone()).collect(), colour: None }).collect();
    (told.into_iter().map(|(name, right, _)| Column { narrowest: 0.0, name, right }).collect(), lines)
}

pub fn table(rows: &[Row], looks: &Looks, at: [f64; 2], k: f64, discipline: &str) -> Vec<(nlcs::LayerSpec, Vec<EntityType>)> {
    let (columns, lines) = quantities(rows, looks);
    drawn_table(tr("HOEVEELHEDENSTAAT", "BILL OF QUANTITIES"), &columns, &lines, at, k, TABLE_TEXT, discipline)
}

pub(crate) fn drawn_table(title: &str, columns: &[Column], rows: &[Line], at: [f64; 2], k: f64, letter: f64, discipline: &str) -> Vec<(nlcs::LayerSpec, Vec<EntityType>)> {
    use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
    use ocs_plugin_api::host::codec::{Text, Vector3};
    let obj = nlcs::object_by_name("AL", "TEKENBLAD_VERKLARING").or_else(|| nlcs::object_by_name("AL", "LEGENDA"));
    let Some(obj) = obj else { return Vec::new() };
    let lines = nlcs::layer(obj, nlcs::Status::B, discipline, nlcs::Element::G);
    let texts = nlcs::layer(obj, nlcs::Status::B, discipline, nlcs::Element::T);
    let row_h = ROW * letter;
    let p = |x: f64, y: f64| Vector3::new(at[0] + x * k, at[1] - y * k, 0.0);
    let mut t = Vec::new();
    let mut text = |x: f64, y: f64, s: &str, mm: f64, right: bool| {
        let mut e = EntityType::Text(Text::with_value(s, p(x, y)).with_height(mm * k).into());
        if let EntityType::Text(tx) = &mut e {
            tx.horizontal_alignment = if right { TextHorizontalAlignment::Right } else { TextHorizontalAlignment::Left };
            tx.vertical_alignment = TextVerticalAlignment::Middle;
            tx.alignment_point = Some(p(x, y));
        }
        if mm <= letter {
            crate::tekenblad::text_pen(&mut e, mm);
        }
        e.common_mut().layer = texts.name.clone();
        t.push(e);
    };
    text(letter, -larger_text_class(letter), title, larger_text_class(letter), false);
    let headings = columns.iter().map(|column| column.name.as_str()).collect::<Vec<_>>();
    let written = std::iter::once(headings).chain(rows.iter().map(|row| row.cells.iter().map(String::as_str).collect()));
    let mut edges = vec![0.0];
    for width in column_widths(columns, rows, letter) {
        edges.push(edges[edges.len() - 1] + width);
    }
    for (line, cells) in written.enumerate() {
        for (at, (cell, column)) in cells.into_iter().zip(columns).enumerate() {
            let x = if column.right { edges[at + 1] - letter } else { edges[at] + letter };
            text(x, (line as f64 + 0.5) * row_h, cell, letter, column.right);
        }
    }
    let (width, bottom) = (edges[edges.len() - 1], (rows.len() as f64 + 1.0) * row_h);
    let line = |from: Vector3, to: Vector3| {
        let mut e = ocs_plugin_api::host::codec::Line::from_points(from, to);
        e.common.layer = lines.name.clone();
        EntityType::Line(e)
    };
    let across = [0.0, row_h, bottom].map(|y| line(p(0.0, y), p(width, y)));
    let [covers, _] = table_size(title, columns, rows, letter);
    let ([left, low], [right, high]) = ([p(0.0, bottom).x, p(0.0, bottom).y], [p(covers, 0.0).x, p(0.0, -above(letter)).y]);
    let paper = crate::emit::paper_under([left, low, right, high], &lines.name);
    let swatches = rows.iter().enumerate().filter_map(|(at, row)| Some((at, row.colour?))).map(|(at, colour)| {
        let y = (at as f64 + 1.5) * row_h;
        let ends = [width + 0.2 * SWATCHES * letter, width + 0.95 * SWATCHES * letter].map(|x| p(x, y)).map(|end| [end.x, end.y]);
        let mut swatch = crate::emit::polyline(&ends, false, false, &lines.name, 1.0, None);
        if let EntityType::LwPolyline(swatch) = &mut swatch {
            swatch.constant_width = 0.6 * row_h * k;
        }
        crate::coloured::make_a_swatch(&mut swatch, colour);
        swatch
    });
    let g = std::iter::once(paper).chain(across).chain(edges.iter().map(|x| line(p(*x, 0.0), p(*x, bottom)))).chain(swatches).collect();
    vec![(lines.clone(), g), (texts, t)]
}

fn larger_text_class(mm: f64) -> f64 {
    crate::nlcs_check::TEXT_CLASSES.iter().copied().find(|class| *class > mm + 0.5).unwrap_or(mm)
}

fn stated(status: &str) -> &str {
    if status.is_empty() { tr("niet vermeld", "not stated") } else { status_label(status) }
}

pub fn status_label(status: &str) -> &str {
    match status {
        "B" => tr("bestaand", "existing"),
        "N" => tr("nieuw", "new"),
        "T" => tr("tijdelijk", "temporary"),
        "V" => tr("te verwijderen", "to be removed"),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::entities::BoundaryPathFlags;
    use ocs_plugin_api::host::codec::{Circle, LwPolyline, Vector2, Vector3};

    fn square(bulge: f64) -> EntityType {
        let mut p = LwPolyline::new();
        for (x, y) in [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)] {
            p.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        p.vertices[0].bulge = bulge;
        p.is_closed = true;
        EntityType::LwPolyline(p)
    }

    #[test]
    fn lengths_and_areas() {
        let (l, a, closed) = measure(&square(0.0));
        assert!((l - 40.0).abs() < 1e-9 && (a - 100.0).abs() < 1e-9 && closed);
        let (l, a, _) = measure(&square(1.0));
        assert!((a - (100.0 + PI * 12.5)).abs() < 1e-6, "{a}");
        assert!((l - (30.0 + PI * 5.0)).abs() < 1e-6, "{l}");
        let (_, a, _) = measure(&square(-1.0));
        assert!((a - (100.0 - PI * 12.5)).abs() < 1e-6, "{a}");
        let (l, a, _) = measure(&EntityType::Circle(Circle::from_center_radius(Vector3::new(0.0, 0.0, 0.0), 2.0)));
        assert!((l - 4.0 * PI).abs() < 1e-9 && (a - 4.0 * PI).abs() < 1e-9);
        let mut two_halves = LwPolyline::new();
        two_halves.add_point_with_bulge(Vector2::new(0.0, 0.0), 1.0);
        two_halves.add_point_with_bulge(Vector2::new(10.0, 0.0), 1.0);
        two_halves.is_closed = true;
        let (l, a, _) = measure(&EntityType::LwPolyline(two_halves));
        assert!((l - 10.0 * PI).abs() < 1e-9 && (a - 25.0 * PI).abs() < 1e-9);
    }

    #[test]
    fn grouped_by_layer_in_metres() {
        let mut doc = CadDocument::new();
        let mut beside = square(0.0);
        if let EntityType::LwPolyline(p) = &mut beside {
            p.vertices.iter_mut().for_each(|v| v.location.x += 20.0);
        }
        for (layer, e) in [("N-WE-VH-GESLOTENVERHARDING_ASFALT-G", square(0.0)), ("N-WE-VH-GESLOTENVERHARDING_ASFALT-G", beside), ("RANDOM", square(0.0))] {
            let mut e = e;
            e.common_mut().layer = layer.into();
            let _ = doc.add_entity(e);
        }
        let q = compute(&doc, 1000.0, None);
        assert_eq!(q.rows.len(), 2);
        let asfalt = &q.rows[0];
        assert_eq!((asfalt.status.as_str(), asfalt.group.as_str(), asfalt.count), ("N", "VH", 2));
        assert!((asfalt.area - 0.0002).abs() < 1e-9, "{}", asfalt.area);
        assert_eq!(asfalt.main().1, "m²");
        assert!(!q.rows[1].nlcs());
        assert!(csv(&q).lines().nth(1).unwrap().starts_with(crate::lang::tr("N-WE-VH-GESLOTENVERHARDING_ASFALT-G;N;WE;VH;Gesloten verharding asfalt;G;2;2;", "N-WE-VH-GESLOTENVERHARDING_ASFALT-G,N,WE,VH,\"Sealed paving, asphalt\",G,2,2,")));
        assert_eq!(per_object(&q).len(), 1);
    }

    #[test]
    fn a_building_with_its_body_in_3d_is_one_building() {
        let building = |mut e: EntityType, layer: &str, field: &str, id: &str| {
            e.common_mut().layer = layer.into();
            e.common_mut().extended_data.add_record(crate::bridge::object_data([(field, id.to_string())]));
            e
        };
        let body = || EntityType::Mesh(ocs_plugin_api::host::codec::entities::Mesh::new().into());
        let (roofs, walls) = ("B-WE-OG-BEBOUWING-G", "B-WE-OG-BEBOUWING_HOOFDGEBOUW-G");
        let mut doc = CadDocument::new();
        for (id, layers) in [("0505100000000001", [roofs, walls, walls]), ("0505100000000002", [walls, roofs, walls])] {
            for layer in layers {
                let _ = doc.add_entity(building(body(), layer, "identificatie", &format!("NL.IMBAG.Pand.{id}")));
            }
        }
        let counted = |doc: &CadDocument| compute(doc, 1.0, None).rows.iter().map(|r| (r.layer.clone(), r.count)).collect::<Vec<_>>();
        assert_eq!(counted(&doc), [(roofs.to_string(), 2)]);
        let _ = doc.add_entity(building(square(0.0), roofs, "bag_pnd", "0505100000000001"));
        assert_eq!(counted(&doc), [(roofs.to_string(), 2)]);
        assert!((compute(&doc, 1.0, None).rows[0].area - 100.0).abs() < 1e-9);
        let _ = doc.add_entity(building(square(0.0), "GIS-PAND", "identificatie", "0505100000000001"));
        assert_eq!(counted(&doc), [(roofs.to_string(), 2), ("GIS-PAND".to_string(), 1)]);
        let _ = doc.add_entity(building(square(20.0), "GIS-PAND", "identificatie", "0505100000000002"));
        assert_eq!(per_object(&compute(&doc, 1.0, None)).iter().map(|r| r.count).sum::<usize>(), 2, "a building outlined outside the NLCS layers stays in the bill of quantities");
    }

    #[test]
    fn sheet_layers_are_annotation() {
        let own = ["B-XX-AL-PROFIELBALK-G", "B-XX-AL-TEKENBLAD_TITELBLOK-T", "B-XX-AL-LEGENDA-T", "B-XX-AL-COORDINAATPUNT-G", "B-XX-AL-VERWIJZING_DOORSNEDE-G", "B-XX-AL-ORIENTATIE-S", "N-XX-ZZ-NAP-G", "B-AL-ZZ-KADER-G"];
        let mut doc = CadDocument::new();
        for (i, layer) in own.iter().chain(["N-WE-VH-BANDEN-G"].iter()).enumerate() {
            let _ = doc.add_entity(line((0.0, i as f64), (10.0, i as f64), layer));
        }
        let q = compute(&doc, 1.0, None);
        for r in &q.rows {
            assert_eq!(r.annotation(), own.contains(&r.layer.as_str()), "{}", r.layer);
        }
        assert_eq!(csv(&q).lines().count(), 2, "the header and the kerbs");
        let objects = per_object(&q);
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].object, "BANDEN");
    }

    #[test]
    fn klic_boundaries_are_quantities() {
        let mut doc = CadDocument::new();
        let _ = doc.add_entity(line((0.0, 0.0), (10.0, 0.0), "B-OI-ZZ-GRENS_WERK-G"));
        let _ = doc.add_entity(line((0.0, 1.0), (10.0, 1.0), "N-XX-ZZ-NAP-G"));
        let rings: Vec<Vec<[f64; 2]>> = vec![vec![[0.0, 0.0], [40.0, 0.0], [40.0, 40.0], [0.0, 40.0], [0.0, 0.0]], vec![[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]];
        for r in &rings {
            let mut p = LwPolyline::new();
            for q in &r[..4] {
                p.add_point_with_bulge(Vector2::new(q[0], q[1]), 0.0);
            }
            p.is_closed = true;
            p.common.layer = "B-OI-ZZ-GRENS-G".into();
            let _ = doc.add_entity(EntityType::LwPolyline(p));
        }
        let mut h = EntityType::Hatch(Box::new(crate::plannen::hatch(&rings, true, 1.0)));
        h.common_mut().layer = "B-OI-ZZ-GRENS-A".into();
        let _ = doc.add_entity(h);
        let q = compute(&doc, 1.0, None);
        let measured: Vec<&str> = q.rows.iter().filter(|r| !r.annotation()).map(|r| r.layer.as_str()).collect();
        assert_eq!(measured.len(), 2, "{measured:?}");
        assert!(measured.contains(&"B-OI-ZZ-GRENS_WERK-G") && measured.contains(&"B-OI-ZZ-GRENS-A"), "{measured:?}");
        let row = q.rows.iter().find(|r| r.layer == "B-OI-ZZ-GRENS-A").unwrap();
        assert!((row.area - 1500.0).abs() < 1e-6, "{row:?}");
        assert!((row.perimeter - 200.0).abs() < 1e-6, "{row:?}");
        let table = csv(&q);
        assert_eq!(table.lines().count(), 3, "the header and both boundaries: {table}");
        let objects: Vec<String> = per_object(&q).into_iter().filter(|r| !r.annotation()).map(|r| r.object).collect();
        assert_eq!(objects, ["GRENS", "GRENS_WERK"]);
        let mut again = EntityType::Hatch(Box::new(crate::plannen::hatch(&[rings[1].clone(), rings[0].clone()], true, 1.0)));
        again.common_mut().layer = "B-OI-ZZ-GRENS-A".into();
        let _ = doc.add_entity(again);
        let q = compute(&doc, 1.0, None);
        let row = q.rows.iter().find(|r| r.layer == "B-OI-ZZ-GRENS-A").unwrap();
        assert!(row.count == 1 && row.duplicates == 1 && (row.area - 1500.0).abs() < 1e-6, "{row:?}");
    }

    #[test]
    fn a_hatch_inside_its_own_outline_counts_once() {
        let at = [105_000.0, 194_000.0];
        let round = |radius: f64, corners: usize| -> Vec<[f64; 2]> {
            (0..corners).map(|i| i as f64 * 2.0 * PI / corners as f64).map(|t| [at[0] + radius * t.cos(), at[1] + radius * t.sin()]).collect()
        };
        let hatched = |rings: &[Vec<[f64; 2]>], layer: &str| {
            let mut h = EntityType::Hatch(Box::new(crate::plannen::hatch(rings, true, 1.0)));
            h.common_mut().layer = layer.into();
            h
        };
        let on = |mut e: EntityType, layer: &str| {
            e.common_mut().layer = layer.into();
            e
        };
        let circle = |radius: f64| EntityType::Circle(Circle::from_center_radius(Vector3::new(at[0], at[1], 0.0), radius));
        let mut ends = LwPolyline::new();
        for (x, y, bulge) in [(-20.0, -5.0, 0.0), (20.0, -5.0, 1.0), (20.0, 5.0, 0.0), (-20.0, 5.0, 1.0)] {
            ends.add_point_with_bulge(Vector2::new(at[0] + x, at[1] + y), bulge);
        }
        ends.is_closed = true;
        let half = |x: f64, from: f64| (0..=32).map(move |i| from + i as f64 * PI / 32.0).map(move |t| [at[0] + x + 5.0 * t.cos(), at[1] + 5.0 * t.sin()]);
        let around: Vec<[f64; 2]> = half(20.0, -PI / 2.0).chain(half(-20.0, PI / 2.0)).collect();
        let square_ring = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        for layer in ["Design path", "N-WE-VH-ASFALT-G"] {
            let cases = [
                (vec![on(square(0.0), layer), hatched(&[square_ring.clone()], layer)], 100.0),
                (vec![on(square(0.0), layer), hatched(&[vec![[0.0, 0.0], [4.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]], layer)], 100.0),
                (vec![on(circle(10.0), layer), hatched(&[round(10.0, 64)], layer)], 100.0 * PI),
                (vec![on(EntityType::LwPolyline(ends.clone()), layer), hatched(&[around.clone()], layer)], 400.0 + 25.0 * PI),
                (vec![on(circle(10.0), layer), on(circle(4.0), layer), hatched(&[round(10.0, 64), round(4.0, 64)], layer)], 84.0 * PI),
            ];
            for (i, (drawn, area)) in cases.into_iter().enumerate() {
                let mut doc = CadDocument::new();
                for e in drawn {
                    let _ = doc.add_entity(e);
                }
                let q = compute(&doc, 1.0, None);
                assert!(q.rows.len() == 1 && q.rows[0].count == 1 && (q.rows[0].area - area).abs() < 1e-6, "{layer} {i}: {:?}", q.rows);
            }
        }
    }

    #[test]
    fn different_areas_that_meet_stay_different() {
        let outline = |ring: &[[f64; 2]]| {
            let mut p = LwPolyline::new();
            ring.iter().for_each(|c| p.add_point_with_bulge(Vector2::new(c[0], c[1]), 0.0));
            p.is_closed = true;
            p.common.layer = "Design path".into();
            EntityType::LwPolyline(p)
        };
        let hatch = |rings: &[Vec<[f64; 2]>]| {
            let mut h = crate::plannen::hatch(rings, true, 1.0);
            for (path, written_by_the_command) in h.paths.iter_mut().zip([7, 22, 6]) {
                path.flags = BoundaryPathFlags::from_bits(written_by_the_command);
            }
            h.common.layer = "Design path".into();
            EntityType::Hatch(Box::new(h))
        };
        let block = |x: f64, y: f64, w: f64, h: f64| vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
        let (here, beside) = (block(0.0, 0.0, 10.0, 10.0), block(10.0, 0.0, 10.0, 10.0));
        let apart = block(30.0, 0.0, 8.0, 10.0);
        let within = block(3.0, 3.0, 4.0, 4.0);
        let pair = |other: &Vec<[f64; 2]>| vec![outline(&here), hatch(&[here.clone()]), outline(other), hatch(&[other.clone()])];
        let cases = [
            ("side by side", pair(&beside), 2, 200.0),
            ("a hatch that leaves a corner of the outline out", vec![outline(&here), hatch(&[vec![[0.0, 0.0], [10.0, 0.0], [10.0, 9.0], [9.0, 10.0], [0.0, 10.0]]])], 2, 100.0),
            ("a hatch over part of an outline", vec![outline(&here), hatch(&[block(0.0, 0.0, 4.0, 10.0)])], 2, 100.0),
            ("a square cut in two", vec![outline(&here), hatch(&[block(0.0, 0.0, 4.0, 10.0)]), hatch(&[block(4.0, 0.0, 6.0, 10.0)])], 3, 100.0),
            ("a hatch that runs past the outline", vec![outline(&here), hatch(&[block(5.0, 0.0, 10.0, 10.0)])], 2, 200.0),
            ("an outline and its hatch within a larger outline", vec![outline(&here), outline(&within), hatch(&[within.clone()])], 2, 100.0),
            ("hatched twice", vec![outline(&here), hatch(&[here.clone()]), hatch(&[here.clone()])], 1, 100.0),
            ("an island", vec![outline(&here), outline(&within), hatch(&[here.clone(), within.clone()])], 1, 84.0),
            ("one hatch over two areas, one hatched before", vec![outline(&here), outline(&apart), hatch(&[here.clone()]), hatch(&[here.clone(), apart.clone()])], 2, 180.0),
            ("hatched around an island, then hatched whole", vec![outline(&here), hatch(&[here.clone(), within.clone()]), hatch(&[here.clone()])], 1, 100.0),
        ];
        for (name, drawn, count, area) in cases {
            let mut doc = CadDocument::new();
            for e in drawn {
                let _ = doc.add_entity(e);
            }
            let q = compute(&doc, 1.0, None);
            assert!(q.rows.len() == 1 && q.rows[0].count == count && (q.rows[0].area - area).abs() < 1e-6, "{name}: {:?}", q.rows);
        }
    }

    #[test]
    fn a_hatch_keeps_its_area_when_a_symbol_is_drawn_along_its_edge() {
        let corners = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        let mut symbol = LwPolyline::from_points(corners.map(|[x, y]| Vector2::new(x, y)).to_vec());
        symbol.is_closed = true;
        symbol.common.layer = "N-WE-VH-GESLOTENVERHARDING_ASFALT-S".into();
        let mut paving = crate::plannen::hatch(&[corners.to_vec()], true, 1.0);
        paving.common.layer = "N-WE-VH-GESLOTENVERHARDING_ASFALT-A".into();
        let mut doc = CadDocument::new();
        for e in [EntityType::LwPolyline(symbol), EntityType::Hatch(Box::new(paving))] {
            let _ = doc.add_entity(e);
        }
        let area: f64 = compute(&doc, 1.0, None).rows.iter().map(|row| row.area).sum();
        assert!((area - 100.0).abs() < 1e-6, "{area}");
    }

    #[test]
    fn both_parts_of_a_divided_area_count() {
        type Bulging = Vec<(f64, f64, f64)>;
        let outline = |ring: &Bulging| {
            let mut p = LwPolyline::new();
            ring.iter().for_each(|(x, y, bulge)| p.add_point_with_bulge(Vector2::new(*x, *y), *bulge));
            p.is_closed = true;
            p.common.layer = "Design path".into();
            EntityType::LwPolyline(p)
        };
        let hatch = |rings: &[Bulging]| {
            let corners: Vec<Vec<[f64; 2]>> = rings.iter().map(|ring| ring.iter().map(|(x, y, _)| [*x, *y]).collect()).collect();
            let mut h = crate::plannen::hatch(&corners, true, 1.0);
            for (path, ring) in h.paths.iter_mut().zip(rings) {
                let Some(BoundaryEdge::Polyline(edge)) = path.edges.first_mut() else { panic!("no boundary") };
                edge.vertices.iter_mut().zip(ring).for_each(|(corner, (_, _, bulge))| corner.z = *bulge);
            }
            h.common.layer = "Design path".into();
            EntityType::Hatch(Box::new(h))
        };
        let circle = || {
            let mut c = EntityType::Circle(Circle::from_center_radius(Vector3::new(0.0, 0.0, 0.0), 5.0));
            c.common_mut().layer = "Design path".into();
            c
        };
        let turned = |ring: &Bulging| -> Bulging { ring.iter().map(|(x, y, bulge)| (-x, -y, *bulge)).collect() };
        let half = vec![(5.0, 0.0, 1.0), (-5.0, 0.0, 0.0)];
        let bed = vec![(0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (0.0, 10.0, 0.0)];
        let around_a_bed = vec![(0.0, 10.0, 0.0), (0.0, 0.0, 0.0), (10.0, 0.0, 0.0), (10.0, 10.0, 0.0), (13.0, 10.0, 0.0), (13.0, -2.5, 0.0), (-3.0, -2.5, 0.0), (-3.0, 10.0, 0.0)];
        let cases = [
            ("two halves of a circle", vec![hatch(&[half.clone()]), hatch(&[turned(&half)])], 2, 25.0 * PI),
            ("a circle cut in two", vec![circle(), hatch(&[half.clone()]), hatch(&[turned(&half)])], 3, 25.0 * PI),
            ("half a circle", vec![circle(), hatch(&[half.clone()])], 2, 25.0 * PI),
            ("two halves, one with an outline", vec![outline(&half), hatch(&[half.clone()]), hatch(&[turned(&half)])], 2, 25.0 * PI),
            ("a bed within an outline around three sides of it", vec![outline(&around_a_bed), hatch(&[around_a_bed.clone()]), hatch(&[bed])], 2, 200.0),
            ("a circle hatched by its arcs, then with straight sides", vec![hatch(&[vec![(5.0, 0.0, 1.0), (-5.0, 0.0, 1.0)]]), hatch(&[(0..72).map(|i| f64::from(i) * PI / 36.0).map(|t| (5.0 * t.cos(), 5.0 * t.sin(), 0.0)).collect()])], 1, 25.0 * PI),
        ];
        for (name, drawn, count, area) in cases {
            let mut doc = CadDocument::new();
            for e in drawn {
                let _ = doc.add_entity(e);
            }
            let q = compute(&doc, 1.0, None);
            assert!(q.rows.len() == 1 && q.rows[0].count == count && (q.rows[0].area - area).abs() < 1e-3, "{name}: {:?}", q.rows);
        }
    }

    #[test]
    fn what_goes_around_an_area_is_no_length_and_a_line_that_closes_stays_one() {
        let around_an_area = ["VH-OPENVERHARDING_STRAATBAKSTEEN", "GK-BESCHOEIING_BETON", "OG-BEBOUWING", "OG-WATER_SLOOT", "KG-GRENS_PERCEEL", "FV-FAUNAPASSAGE_GELEIDING"].map(|object| (object, false));
        let a_line = ["VH-KANTOPSLUITING_TROTTOIRBAND", "VH-GOOT_BSS_VOORKANT", "IE-TERREINAFSCHEIDING_KUNSTMATIG_HEKWERK", "GR-HAAG", "GW-TALUD_TEEN", "BV-GELEIDECONSTRUCTIE_GELEIDERAIL", "KL-CCTV_KABEL", "KL-GAS_HD_PE", "VW-MARKERING_LANGS_STREEP_DOORGETROKKEN_015", "OG-HOOGTELIJN"].map(|object| (object, true));
        for (layer, line_by_nature) in around_an_area.into_iter().chain(a_line).map(|(object, line)| (format!("N-WE-{object}-G"), line)).chain([("PLATEAU".to_string(), false)]) {
            let mut doc = CadDocument::new();
            let mut around = square(0.0);
            around.common_mut().layer = layer.clone();
            let _ = doc.add_entity(around);
            assert_eq!(compute(&doc, 1.0, None).rows[0].main(), (100.0, "m²"), "{layer}");
            let _ = doc.add_entity(line((0.0, 20.0), (1.235, 20.0), &layer));
            let row = &compute(&doc, 1.0, None).rows[0];
            let expected = if line_by_nature { (40.0 + 1.235, 0.0, 100.0) } else { (1.235, 40.0, 100.0) };
            assert_eq!((row.length, row.perimeter, row.area), expected, "{layer}");
        }
    }

    #[test]
    fn a_hatch_has_a_perimeter_with_and_without_a_drawn_outline() {
        let ring = |from: f64, to: f64| vec![[from, from], [to, from], [to, to], [from, to]];
        let outline = |ring: &[[f64; 2]]| {
            let mut p = LwPolyline::new();
            ring.iter().for_each(|at| p.add_point_with_bulge(Vector2::new(at[0], at[1]), 0.0));
            p.is_closed = true;
            EntityType::LwPolyline(p)
        };
        let (outer, inner) = (ring(0.0, 10.0), ring(4.0, 6.0));
        let hatch = EntityType::Hatch(Box::new(crate::plannen::hatch(&[outer.clone(), inner.clone()], true, 1.0)));
        for outlines in [vec![], vec![outline(&outer)], vec![outline(&inner)], vec![outline(&outer), outline(&inner)]] {
            let mut doc = CadDocument::new();
            let drawn = outlines.len();
            for mut e in outlines.into_iter().chain([hatch.clone()]) {
                e.common_mut().layer = "PLATEAU".into();
                let _ = doc.add_entity(e);
            }
            let row = &compute(&doc, 1.0, None).rows[0];
            assert!((row.perimeter - 48.0).abs() < 1e-9 && (row.area - 96.0).abs() < 1e-9 && row.length == 0.0, "{drawn} outlines: {row:?}");
        }
    }

    #[test]
    fn what_is_drawn_in_parts_has_the_perimeter_and_the_length_of_the_whole() {
        let block = |[x0, y0, x1, y1]: [f64; 4]| vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let hatch = |rings: &[[f64; 4]]| EntityType::Hatch(Box::new(crate::plannen::hatch(&rings.iter().map(|ring| block(*ring)).collect::<Vec<_>>(), true, 1.0)));
        let solid = EntityType::Solid(ocs_plugin_api::host::codec::entities::Solid::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(4.0, 0.0, 0.0), Vector3::new(0.0, 3.0, 0.0), Vector3::new(4.0, 3.0, 0.0)).into());
        let triangle = |corners: [[f64; 2]; 3]| {
            let [first, second, third] = corners.map(|[x, y]| Vector3::new(x, y, 0.0));
            EntityType::Solid(ocs_plugin_api::host::codec::entities::Solid::new(first, second, third, third).into())
        };
        let ring = |around: [f64; 4]| crate::emit::polylines(&[(block(around), true)], "0", 1.0, None).remove(0);
        let with_a_hole = |[outer, hole]: [Vec<[f64; 2]>; 2]| {
            let area = crate::gis::vector::AreaId::of([&outer, &hole]);
            let marked = |ring: Vec<[f64; 2]>, part: Part| {
                let mut e = crate::emit::polylines(&[(ring, true)], "0", 1.0, None).remove(0);
                part.mark(&mut e);
                (e, "G")
            };
            vec![marked(outer, Part::Outline(area)), marked(hole, Part::Hole(area))]
        };
        let body = || EntityType::Mesh(ocs_plugin_api::host::codec::entities::Mesh::new().into());
        let (paving, kerb, building) = ("N-WE-VH-OPENVERHARDING_TEGEL", "N-WE-VH-KANTOPSLUITING_TROTTOIRBAND", "N-WE-OG-BEBOUWING");
        let cases = [
            ("two hatches that share an outline", paving, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 4.0, 10.0]]), "A"), (hatch(&[[4.0, 0.0, 10.0, 10.0]]), "A")], (0.0, 40.0, 100.0), "m²"),
            ("a kerb filled around a hole", kerb, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 10.0, 10.0], [4.0, 4.0, 6.0, 6.0]]), "A")], (40.0, 8.0, 96.0), "m²"),
            ("a run of kerb with a filled piece beside it", kerb, vec![(line((0.0, 20.0), (30.0, 20.0), "0"), "G"), (hatch(&[[0.0, 0.0, 2.0, 2.0]]), "A")], (30.0, 8.0, 4.0), "m²"),
            ("a solid", paving, vec![(solid.clone(), "A")], (0.0, 14.0, 12.0), "m²"),
            ("a solid drawn twice", paving, vec![(solid.clone(), "A"), (solid, "A")], (0.0, 14.0, 12.0), "m²"),
            ("two hatches that share an outline, one with a hole", paving, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 4.0, 10.0], [1.0, 4.0, 3.0, 6.0]]), "A"), (hatch(&[[4.0, 0.0, 10.0, 10.0]]), "A")], (0.0, 48.0, 96.0), "m²"),
            ("two hatches that share an outline, and one in the hole", paving, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 4.0, 10.0], [1.0, 4.0, 3.0, 6.0]]), "A"), (hatch(&[[1.0, 4.0, 3.0, 6.0]]), "A"), (hatch(&[[4.0, 0.0, 10.0, 10.0]]), "A")], (0.0, 40.0, 100.0), "m²"),
            ("a kerb filled by two hatches, one with a hole", kerb, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 4.0, 10.0], [1.0, 4.0, 3.0, 6.0]]), "A"), (hatch(&[[4.0, 0.0, 10.0, 10.0]]), "A")], (40.0, 8.0, 96.0), "m²"),
            ("a hatch with an island, and one in the island", paving, vec![(hatch(&[[0.0, 0.0, 10.0, 10.0], [4.0, 4.0, 6.0, 6.0]]), "A"), (hatch(&[[4.0, 4.0, 6.0, 6.0]]), "A")], (0.0, 40.0, 100.0), "m²"),
            ("a drawn outline filled around an island, and one in the island", paving, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 10.0, 10.0], [4.0, 4.0, 6.0, 6.0]]), "A"), (hatch(&[[4.0, 4.0, 6.0, 6.0]]), "A")], (0.0, 40.0, 100.0), "m²"),
            ("a kerb filled around a hole that is drawn as well", kerb, vec![(square(0.0), "G"), (hatch(&[[0.0, 0.0, 10.0, 10.0], [4.0, 4.0, 6.0, 6.0]]), "A"), (ring([4.0, 4.0, 6.0, 6.0]), "G")], (40.0, 8.0, 96.0), "m²"),
            ("a closed fence with a filled piece with an opening in it", "N-WE-IE-TERREINAFSCHEIDING_KUNSTMATIG_HEKWERK", vec![(square(0.0), "G"), (hatch(&[[2.0, 2.0, 8.0, 8.0], [4.0, 4.0, 6.0, 6.0]]), "A")], (40.0, 32.0, 100.0), "m²"),
            ("a paved area with a filled piece with an opening in it", paving, vec![(square(0.0), "G"), (hatch(&[[2.0, 2.0, 8.0, 8.0], [4.0, 4.0, 6.0, 6.0]]), "A")], (0.0, 40.0, 100.0), "m²"),
            ("a garden wall", "N-WE-IE-TERREINAFSCHEIDING_KUNSTMATIG_MUUR", vec![(square(0.0), "G")], (0.0, 40.0, 100.0), "m²"),
            ("a row of piles", "N-WE-GK-BESCHOEIING_HOUT_PERKOENPALENRIJ", vec![(square(0.0), "G")], (0.0, 40.0, 100.0), "m²"),
            ("a triangle drawn twice from another corner", paving, vec![(triangle([[0.0, 0.0], [4.0, 0.0], [0.0, 3.0]]), "A"), (triangle([[4.0, 0.0], [0.0, 3.0], [0.0, 0.0]]), "A")], (0.0, 12.0, 6.0), "m²"),
            ("a closed fence with a filled piece in it", "N-WE-IE-TERREINAFSCHEIDING_KUNSTMATIG_HEKWERK", vec![(square(0.0), "G"), (hatch(&[[4.0, 1.0, 6.0, 3.0]]), "A")], (40.0, 8.0, 100.0), "m²"),
            ("the edges of a gutter", "N-WE-VH-GOOT_BSS_VOORKANT", vec![(square(0.0), "G")], (40.0, 0.0, 100.0), "m²"),
            ("the crest of a slope", "N-WE-GW-TALUD_KRUIN", vec![(square(0.0), "G")], (40.0, 0.0, 100.0), "m²"),
            ("paving of clinkers", "N-WE-VH-OPENVERHARDING_STRAATBAKSTEEN", vec![(square(0.0), "G")], (0.0, 40.0, 100.0), "m²"),
            ("a hedge drawn as an area with an opening", "N-GV-GR-HAAG", with_a_hole([[0.0, 0.0, 20.0, 5.0], [1.0, 1.0, 19.0, 4.0]].map(block)), (0.0, 92.0, 46.0), "m²"),
            ("buildings in 3D with a line", building, vec![(body(), "G"), (body(), "G"), (body(), "G"), (line((0.0, 0.0), (5.0, 0.0), "0"), "G")], (5.0, 0.0, 0.0), "st"),
            ("lines with one building in 3D", building, vec![(body(), "G"), (line((0.0, 0.0), (5.0, 0.0), "0"), "G"), (line((0.0, 1.0), (5.0, 1.0), "0"), "G")], (10.0, 0.0, 0.0), "m"),
        ];
        for (name, object, drawn, expected, unit) in cases {
            let mut doc = CadDocument::new();
            for (mut e, element) in drawn {
                e.common_mut().layer = format!("{object}-{element}");
                let _ = doc.add_entity(e);
            }
            let rows = per_object(&compute(&doc, 1.0, None));
            let [row] = &rows[..] else { panic!("{name}: {rows:?}") };
            let measured = [row.length, row.perimeter, row.area].map(|v| (v * 1e6).round() / 1e6);
            assert_eq!((measured, row.main().1), ([expected.0, expected.1, expected.2], unit), "{name}");
        }
    }

    #[test]
    fn klic_detail_area_is_a_quantity() {
        for layer in ["B-OI-ZZ-DETAIL1-G", "B-XX-ZZ-DETAIL1-G"] {
            let mut doc = CadDocument::new();
            let mut outline = square(0.0);
            outline.common_mut().layer = layer.into();
            outline.common_mut().extended_data.add_record(crate::bridge::object_data([("bron", "KLIC".to_string()), ("meldnummer", "24O0001234".to_string()), ("soort", "extra_detailinfo".to_string())]));
            let detail = doc.add_entity(outline).unwrap();
            let _ = doc.add_entity(line((0.0, 20.0), (10.0, 20.0), layer));
            let _ = doc.add_entity(line((0.0, 30.0), (10.0, 30.0), "B-WE-ZZ-DETAIL3-G"));
            let _ = doc.add_entity(line((0.0, 40.0), (10.0, 40.0), "B-XX-ZZ-NAP-G"));
            let only = HashSet::from([detail]);
            for q in [compute(&doc, 1.0, None), compute(&doc, 1.0, Some(&only))] {
                let row = q.rows.iter().find(|r| r.layer == layer && !r.annotation()).expect("the detail outline");
                assert!((row.perimeter - 40.0).abs() < 1e-9 && (row.area - 100.0).abs() < 1e-9 && row.count == 1, "{row:?}");
                for r in q.rows.iter().filter(|r| !std::ptr::eq(*r, row)) {
                    assert!(r.annotation(), "{r:?}");
                }
                let table = csv(&q);
                assert_eq!(table.lines().count(), 2, "the header and the detail: {table}");
                let objects: Vec<Row> = per_object(&q).into_iter().filter(|r| !r.annotation()).collect();
                assert_eq!(objects.iter().map(|r| r.object.as_str()).collect::<Vec<_>>(), ["DETAIL1"]);
                assert!((objects[0].perimeter - 40.0).abs() < 1e-9 && (objects[0].area - 100.0).abs() < 1e-9, "{:?}", objects[0]);
            }
            let all = compute(&doc, 1.0, None);
            assert_eq!(all.rows.iter().filter(|r| r.annotation()).count(), 3, "the sheet line beside the outline, DETAIL3 and NAP");
        }
    }

    #[test]
    fn untagged_detail_geometry_is_annotation() {
        for layer in ["B-OI-ZZ-DETAIL1-G", "B-XX-ZZ-DETAIL1-G"] {
            let mut doc = CadDocument::new();
            let mut outline = square(0.0);
            outline.common_mut().layer = layer.into();
            let _ = doc.add_entity(outline);
            let _ = doc.add_entity(line((0.0, 20.0), (10.0, 20.0), layer));
            let q = compute(&doc, 1.0, None);
            assert!(q.rows.iter().all(|r| r.annotation()), "{:?}", q.rows);
            assert_eq!(csv(&q).lines().count(), 1, "only the header");
        }
    }

    fn line(a: (f64, f64), b: (f64, f64), layer: &str) -> EntityType {
        let mut l = ocs_plugin_api::host::codec::Line::from_points(Vector3::new(a.0, a.1, 0.0), Vector3::new(b.0, b.1, 0.0));
        l.common.layer = layer.into();
        EntityType::Line(l)
    }

    #[test]
    fn double_drawn_lines_are_found_and_not_counted() {
        const L: &str = "N-WE-VH-BANDEN-G";
        let mut doc = CadDocument::new();
        let mut ring = square(0.0);
        ring.common_mut().layer = L.into();
        let mut copy = LwPolyline::new();
        for (x, y) in [(10.0, 10.0), (10.0, 0.0), (0.0, 0.0), (0.0, 10.0)] {
            copy.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        copy.is_closed = true;
        copy.common.layer = L.into();
        let mut open = LwPolyline::new();
        for (x, y) in [(30.0, 0.0), (20.0, 0.0)] {
            open.add_point_with_bulge(Vector2::new(x, y), 0.0);
        }
        open.common.layer = L.into();
        for e in [
            ring,
            EntityType::LwPolyline(copy),
            line((20.0, 0.0), (30.0, 0.0), L),
            line((30.0, 0.0), (20.0, 0.0), L),
            EntityType::LwPolyline(open),
            line((20.0, 0.0), (30.0004, 0.0), L),
            line((20.0, 0.0), (30.0, 0.0), "OTHER"),
            line((20.0, 0.0), (31.0, 0.0), L),
        ].into_iter().enumerate().map(|(n, mut e)| {
            let mut own = ocs_plugin_api::host::ExtendedDataRecord::new(identity::APP);
            own.add_value(ocs_plugin_api::host::XDataValue::String(format!("oi.part={n}")));
            e.common_mut().extended_data.add_record(own);
            e
        }) {
            let _ = doc.add_entity(e);
        }
        for id in ["KL1010.kabel_1", "KL1010.kabel_2"] {
            let mut cable = line((0.0, 50.0), (10.0, 50.0), L);
            cable.common_mut().extended_data.add_record(crate::bridge::object_data([("id", id.to_string())]));
            let _ = doc.add_entity(cable);
        }
        let q = compute(&doc, 1.0, None);
        let r = q.rows.iter().find(|r| r.layer == L).unwrap();
        assert_eq!((r.count, r.duplicates, q.duplicates.len()), (5, 4, 4), "{r:?}");
        assert!((r.perimeter - 40.0).abs() < 1e-6 && (r.length - (10.0 + 11.0 + 20.0)).abs() < 1e-6, "{r:?}");
        assert!((r.duplicate_length - (40.0 + 10.0 + 10.0 + 10.0004)).abs() < 1e-3, "{}", r.duplicate_length);
        assert!((r.area - 100.0).abs() < 1e-9);
        assert!(q.duplicates_note().unwrap().contains(L));
        assert!(csv(&q).lines().find(|l| l.starts_with(L)).unwrap().contains(crate::lang::tr(";4;70,00;;", ",4,70.00,,")));
        assert_eq!(per_object(&q)[0].duplicates, 4);
    }
}
