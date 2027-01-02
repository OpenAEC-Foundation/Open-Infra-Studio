use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{Face3D, Polyline3D};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use super::afgeleid::{self, Source};
use super::heights::{HeightReference, HeightReferences};
use super::levering::Delivery;
use super::{record, v3, Ctx, Out};
use crate::lang::{tr, tr_format};
use crate::gis::crs::XY;
use crate::gis::ground_claim::GroundClaim;
use crate::hoogte::nap;
use crate::nlcs::Element;

pub(super) mod observations;
mod roles;
mod spline;

pub use observations::HeightOptions;

pub type P3 = [f64; 3];

#[derive(Clone)]
pub struct Tin {
    pub points: Vec<P3>,
    pub triangles: Vec<[usize; 3]>,
    pub(crate) reference: HeightReference,
    index: Index,
}

#[derive(Clone)]
struct Index {
    origin: XY,
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl Index {
    fn build(points: &[P3], triangles: &[[usize; 3]]) -> Index {
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in points {
            lo = [lo[0].min(p[0]), lo[1].min(p[1])];
            hi = [hi[0].max(p[0]), hi[1].max(p[1])];
        }
        let n = (triangles.len() as f64).sqrt().ceil().max(1.0);
        let size = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-9);
        let cell = size / n;
        let cols = ((hi[0] - lo[0]) / cell).floor() as usize + 1;
        let rows = ((hi[1] - lo[1]) / cell).floor() as usize + 1;
        let mut cells = vec![Vec::new(); cols * rows];
        for (t, tri) in triangles.iter().enumerate() {
            let xs = tri.map(|i| points[i][0]);
            let ys = tri.map(|i| points[i][1]);
            let c0 = ((xs.iter().cloned().fold(f64::MAX, f64::min) - lo[0]) / cell).floor() as usize;
            let c1 = ((xs.iter().cloned().fold(f64::MIN, f64::max) - lo[0]) / cell).floor() as usize;
            let r0 = ((ys.iter().cloned().fold(f64::MAX, f64::min) - lo[1]) / cell).floor() as usize;
            let r1 = ((ys.iter().cloned().fold(f64::MIN, f64::max) - lo[1]) / cell).floor() as usize;
            for r in r0..=r1.min(rows - 1) {
                for c in c0..=c1.min(cols - 1) {
                    cells[r * cols + c].push(t as u32);
                }
            }
        }
        Index { origin: lo, cell, cols, rows, cells }
    }

    fn candidates(&self, p: XY) -> &[u32] {
        let c = ((p[0] - self.origin[0]) / self.cell).floor();
        let r = ((p[1] - self.origin[1]) / self.cell).floor();
        if c < 0.0 || r < 0.0 || c as usize >= self.cols || r as usize >= self.rows {
            return &[];
        }
        &self.cells[r as usize * self.cols + c as usize]
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum VertexJoin {
    #[default]
    Millimetre,
    Micrometre,
}

impl VertexJoin {
    pub(super) fn key(self, p: P3) -> [i64; 3] {
        let scale = match self {
            Self::Millimetre => 1000.0,
            Self::Micrometre => 1_000_000.0,
        };
        p.map(|x| (x * scale).round() as i64)
    }

    pub(super) fn of(e: &EntityType) -> Self {
        if crate::object_data::value(e, TERRAIN_ID).is_some() { Self::Micrometre } else { Self::Millimetre }
    }
}

const STEPS_PER_METRE: f64 = 100_000.0;
const STEPS_PER_MILLIMETRE: f64 = STEPS_PER_METRE / 1000.0;
const MICROMETRES_PER_STEP: f64 = 1_000_000.0 / STEPS_PER_METRE;
const STEPS_LOST_BY_ROUNDING_BOTH_ENDS: f64 = 2.0;

struct Plan {
    first: XY,
    steps: f64,
}

impl Plan {
    fn of(points: &[P3], units_per_metre: f64) -> Plan {
        Plan { first: points.first().map_or([0.0; 2], |p| [p[0], p[1]]), steps: STEPS_PER_METRE / units_per_metre }
    }

    fn at(&self, p: P3) -> XY {
        [0, 1].map(|i| {
            let micrometres = ((p[i] - self.first[i]) * self.steps * MICROMETRES_PER_STEP).round();
            (micrometres / MICROMETRES_PER_STEP).round()
        })
    }

    fn millimetre(at: XY) -> [i64; 2] {
        at.map(|x| (x / STEPS_PER_MILLIMETRE).round() as i64)
    }

    fn keeps(&self, corners: [XY; 3], max_edge: f64) -> bool {
        let [a, b, c] = corners;
        let longest = max_edge * self.steps + STEPS_LOST_BY_ROUNDING_BOTH_ENDS;
        area2(a, b, c) != 0.0 && (max_edge <= 0.0 || [(a, b), (b, c), (c, a)].iter().all(|(p, q)| (q[0] - p[0]).hypot(q[1] - p[1]) <= longest))
    }
}

fn area2<const N: usize>(a: [f64; N], b: [f64; N], c: [f64; N]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

impl Tin {
    pub(crate) fn of_mesh(m: &ocs_plugin_api::host::codec::entities::Mesh) -> Tin {
        let corners = mesh_triangles(m);
        let triangles = (0..corners.len()).map(|i| [3 * i, 3 * i + 1, 3 * i + 2]).collect();
        Tin::assemble(corners.into_iter().flatten().collect(), triangles)
    }

    fn assemble(points: Vec<P3>, mut triangles: Vec<[usize; 3]>) -> Tin {
        for t in triangles.iter_mut() {
            if area2(points[t[0]], points[t[1]], points[t[2]]) < 0.0 {
                t.swap(1, 2);
            }
        }
        let index = Index::build(&points, &triangles);
        Tin { points, triangles, reference: HeightReference::default(), index }
    }

    pub fn build(points: &[P3], max_edge: f64, units_per_metre: f64) -> Result<Tin, String> {
        Self::build_counting(points, max_edge, units_per_metre, &mut 0)
    }

    fn build_counting(points: &[P3], max_edge: f64, units_per_metre: f64, conflicts: &mut usize) -> Result<Tin, String> {
        let plan = Plan::of(points, units_per_metre);
        let mut seen = HashMap::new();
        let (pts, at): (Vec<P3>, Vec<XY>) = points.iter().map(|&p| (p, plan.at(p))).filter(|(p, at)| {
            match seen.entry(Plan::millimetre(*at)) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(p[2]);
                    true
                }
                std::collections::hash_map::Entry::Occupied(slot) => {
                    *conflicts += usize::from(observations::different(p[2] - *slot.get(), units_per_metre));
                    false
                }
            }
        }).unzip();
        if pts.len() < 3 {
            return Err(tr_format!("een terrein heeft minstens drie punten met een hoogte nodig ({} gevonden)", "a terrain needs at least three points with a level ({} found)", pts.len()));
        }
        let d: Vec<delaunator::Point> = at.iter().map(|&[x, y]| delaunator::Point { x, y }).collect();
        let triangles: Vec<[usize; 3]> = delaunator::triangulate(&d).triangles.as_chunks::<3>().0.iter().copied().filter(|t| plan.keeps(t.map(|i| at[i]), max_edge)).collect();
        if triangles.is_empty() {
            return Err(tr("geen driehoeken: liggen de punten op één lijn, of is de maximale ribbe te kort?", "no triangles: are the points on one line, or is the longest edge too short?").into());
        }
        Ok(Tin::assemble(pts, triangles))
    }

    pub(super) fn plan_area(&self) -> f64 {
        self.triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| self.points[i]);
            area2(a, b, c) / 2.0
        }).sum()
    }

    pub fn cut_to(&self, rect: [f64; 4]) -> Option<Tin> {
        let mut faces = Vec::with_capacity(self.triangles.len());
        for t in 0..self.triangles.len() {
            let corners = self.corners(t);
            let mut poly = xy3(corners).to_vec();
            for g in [|p: XY, r: [f64; 4]| p[0] - r[0], |p: XY, r: [f64; 4]| r[2] - p[0], |p: XY, r: [f64; 4]| p[1] - r[1], |p: XY, r: [f64; 4]| r[3] - p[1]] {
                poly = clip_half(&poly, 1e-9, |p| g(p, rect));
                if poly.len() < 3 {
                    break;
                }
            }
            if poly.len() < 3 || area_centroid(&poly).0.abs() < 1e-9 {
                continue;
            }
            let plane = Plane::of(corners);
            let at = |p: XY| [p[0], p[1], plane.z(p)];
            for i in 1..poly.len() - 1 {
                faces.push([at(poly[0]), at(poly[i]), at(poly[i + 1])]);
            }
        }
        Tin::from_faces(&faces)
    }

    pub fn from_faces(faces: &[[P3; 3]]) -> Option<Tin> {
        Self::joined(faces, VertexJoin::Millimetre)
    }

    pub(super) fn joined(faces: &[[P3; 3]], join: VertexJoin) -> Option<Tin> {
        Self::from_faces_kept(faces, join).map(|(tin, _)| tin)
    }

    pub(super) fn from_faces_kept(faces: &[[P3; 3]], join: VertexJoin) -> Option<(Tin, Vec<usize>)> {
        let mut points = Vec::new();
        let mut ids = HashMap::new();
        let mut triangles = Vec::with_capacity(faces.len());
        let mut kept = Vec::with_capacity(faces.len());
        for (i, f) in faces.iter().enumerate() {
            let t = f.map(|p| {
                *ids.entry(join.key(p)).or_insert_with(|| {
                    points.push(p);
                    points.len() - 1
                })
            });
            if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                triangles.push(t);
                kept.push(i);
            }
        }
        (!triangles.is_empty()).then(|| (Tin::assemble(points, triangles), kept))
    }

    pub(crate) fn read<'a>(entities: impl Iterator<Item = &'a EntityType>) -> Result<Option<Tin>, String> {
        let mut references = HeightReferences::default();
        let mut faces = Vec::new();
        let mut join = VertexJoin::Micrometre;
        for e in entities {
            let triangles = triangles_of(e);
            if !triangles.is_empty() {
                if matches!(VertexJoin::of(e), VertexJoin::Millimetre) { join = VertexJoin::Millimetre; }
                references.include(e);
                faces.extend(triangles);
            }
        }
        let reference = references.for_calculation()?;
        Ok(Tin::joined(&faces, join).map(|mut tin| {
            tin.reference = reference;
            tin
        }))
    }

    pub fn from_document_with(doc: &CadDocument, only: &HashSet<Handle>) -> Result<Option<Tin>, String> {
        Self::read(doc.model_space_entities().filter(|e| only.contains(&e.common().handle)))
    }

    pub(super) fn check_against(&self, other: &Tin) -> Result<(), String> {
        self.reference.check_against(&other.reference)
    }

    pub fn design(doc: &CadDocument) -> Result<Option<Tin>, String> {
        Self::read(doc.model_space_entities().filter(|e| terrain_status(e) == Some('N')))
    }

    pub fn height(&self, p: XY) -> Option<f64> {
        self.at(p).map(|(_, z)| z)
    }

    pub(crate) fn at(&self, p: XY) -> Option<(usize, f64)> {
        for &t in self.index.candidates(p) {
            let [a, b, c] = self.triangles[t as usize].map(|i| self.points[i]);
            let d = area2(a, b, c);
            let q = [p[0], p[1], 0.0];
            let (u, v, w) = (area2(q, b, c) / d, area2(a, q, c) / d, area2(a, b, q) / d);
            let eps = -1e-9;
            if u >= eps && v >= eps && w >= eps {
                return Some((t as usize, u * a[2] + v * b[2] + w * c[2]));
            }
        }
        None
    }

    pub fn range(&self) -> (f64, f64) {
        self.points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[2]), hi.max(p[2])))
    }

    pub fn contour(&self, level: f64) -> Vec<(Vec<XY>, bool)> {
        type Edge = (usize, usize);
        let key = |a: usize, b: usize| -> Edge { if a < b { (a, b) } else { (b, a) } };
        let above = |i: usize| self.points[i][2] >= level;
        let mut segments: Vec<[Edge; 2]> = Vec::new();
        for t in &self.triangles {
            let cut: Vec<Edge> = [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])].into_iter().filter(|(a, b)| above(*a) != above(*b)).map(|(a, b)| key(a, b)).collect();
            if cut.len() == 2 {
                segments.push([cut[0], cut[1]]);
            }
        }
        let at = |e: Edge| -> XY {
            let (a, b) = (self.points[e.0], self.points[e.1]);
            let t = (level - a[2]) / (b[2] - a[2]);
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
        };
        let mut by_edge: HashMap<Edge, Vec<usize>> = HashMap::new();
        for (i, s) in segments.iter().enumerate() {
            for e in s {
                by_edge.entry(*e).or_default().push(i);
            }
        }
        let mut used = vec![false; segments.len()];
        let mut out = Vec::new();
        let walk = |start: usize, from: Edge, used: &mut Vec<bool>| -> (Vec<Edge>, bool) {
            let mut chain = vec![from];
            let (mut seg, mut edge) = (start, from);
            loop {
                used[seg] = true;
                let s = segments[seg];
                let next = if s[0] == edge { s[1] } else { s[0] };
                chain.push(next);
                match by_edge[&next].iter().copied().find(|&j| !used[j]) {
                    Some(j) => {
                        seg = j;
                        edge = next;
                    }
                    None => return (chain.clone(), chain.len() > 3 && chain[0] == next),
                }
            }
        };
        for i in 0..segments.len() {
            if used[i] {
                continue;
            }
            if let Some(&start) = segments[i].iter().find(|e| by_edge[*e].len() == 1) {
                let (chain, _) = walk(i, start, &mut used);
                out.push((chain.into_iter().map(at).collect(), false));
            }
        }
        for i in 0..segments.len() {
            if !used[i] {
                let (mut chain, closed) = walk(i, segments[i][0], &mut used);
                if closed {
                    chain.pop();
                }
                out.push((chain.into_iter().map(at).collect(), closed));
            }
        }
        out
    }

    pub fn boundary(&self) -> Vec<Vec<P3>> {
        let mut count: HashMap<(usize, usize), usize> = HashMap::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *count.entry(if a < b { (a, b) } else { (b, a) }).or_default() += 1;
            }
        }
        let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                if count[&(a.min(b), a.max(b))] == 1 {
                    next.entry(a).or_default().push(b);
                }
            }
        }
        let mut starts: Vec<usize> = next.keys().copied().collect();
        starts.sort();
        let mut rings: Vec<Vec<usize>> = Vec::new();
        for start in starts {
            let mut path = vec![start];
            let mut passed = HashMap::from([(start, 0)]);
            while let Some(v) = path.last().and_then(|at| next.get_mut(at)).and_then(Vec::pop) {
                if let Some(&at) = passed.get(&v) {
                    let ring = path.split_off(at);
                    ring.iter().for_each(|corner| { passed.remove(corner); });
                    rings.push(ring);
                }
                passed.insert(v, path.len());
                path.push(v);
            }
            rings.push(path);
        }
        rings.retain(|ring| ring.len() >= 3);
        rings.into_iter().map(|ring| ring.into_iter().map(|corner| self.points[corner]).collect()).collect()
    }
}

fn mesh_triangles(m: &ocs_plugin_api::host::codec::entities::Mesh) -> Vec<[P3; 3]> {
    let p = |i: usize| m.vertices.get(i).map(|v| [v.x, v.y, v.z]);
    let mut out = Vec::new();
    for f in &m.faces {
        for k in 1..f.vertices.len().saturating_sub(1) {
            if let (Some(a), Some(b), Some(c)) = (p(f.vertices[0]), p(f.vertices[k]), p(f.vertices[k + 1])) {
                out.push([a, b, c]);
            }
        }
    }
    out
}

pub(super) fn triangles_of(e: &EntityType) -> Vec<[P3; 3]> {
    match e {
        EntityType::Face3D(f) => face_triangles(f),
        EntityType::Mesh(m) => mesh_triangles(m),
        _ => Vec::new(),
    }
}

fn face_triangles(f: &Face3D) -> Vec<[P3; 3]> {
    let p = |v: &ocs_plugin_api::host::codec::Vector3| [v.x, v.y, v.z];
    let (a, b, c, d) = (p(&f.first_corner), p(&f.second_corner), p(&f.third_corner), p(&f.fourth_corner));
    let mut out = vec![[a, b, c]];
    if d != c {
        out.push([a, c, d]);
    }
    out
}

pub fn points_from(doc: &CadDocument, selection: &HashSet<Handle>) -> Vec<P3> {
    let f = crate::gis::site::unit_factor_for_insunits(doc.header.insertion_units as i64);
    selected_heights(doc, selection, f, &HeightOptions::default(), &mut HeightReferences::default()).points
}

fn is_contour(layer: &str) -> bool {
    ["-OG-HOOGTELIJN-G", "-OG-HOOGTELIJN_MAJOR-G", "-OG-HOOGTELIJN_MINOR-G"].iter().any(|suffix| layer.ends_with(suffix))
}

fn recorded_zero_contour(e: &EntityType) -> bool {
    is_contour(&e.common().layer) && ["hoogte", "hoogte_nap", "height_m"].iter()
        .find_map(|key| crate::object_data::value(e, key)).and_then(|v| v.parse::<f64>().ok()) == Some(0.0)
}

fn is_symbol(e: &EntityType) -> bool {
    use crate::object_data::{fields, value, Part, PointRecord};
    let layer = &e.common().layer;
    matches!(layer.as_str(), "OI-WATERDRUPPEL" | "OI-STROOMGEBIED-AFVOERPUNT" | "MEETPUNT" | "HOOGTEPUNT")
        || Part::of(e) == Some(Part::Symbol)
        || crate::nlcs::parse_layer(layer).is_ok_and(|p| p.element == "S")
        || PointRecord::read(layer, fields(e)).is_survey()
        || fields(e).any(|(key, _)| matches!(key, "puntnummer" | "riooltoets"))
        || (value(e, "toets").is_some() && value(e, "controle").is_some())
        || (value(e, "afvoerpunt").is_some() && value(e, "stroomgebied").is_some())
        || value(e, "rol") == Some("put")
        || super::riool::is_manhole(e)
        || crate::basisdata::active_bgt(e)
        || crate::nlcs::is_klic_detail(layer, &crate::object_data::data(e))
}

fn round_contour(e: &EntityType, tolerance: f64) -> Option<Vec<P3>> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let (c, r, start, end, normal) = match e {
        EntityType::Arc(a) => (a.center, a.radius, a.start_angle, a.end_angle, a.normal),
        EntityType::Circle(c) => (c.center, c.radius, 0.0, TAU, c.normal),
        _ => return None,
    };
    let step = super::grading::arc_step(r, tolerance).min(FRAC_PI_2);
    if !r.is_finite() || r <= 0.0 || !start.is_finite() || !end.is_finite() || (end - start).abs().max(TAU) / step > MAX_TRIANGLES as f64 {
        return None;
    }
    let mut pts = crate::geoexport::arc_points_in_steps([c.x, c.y, c.z], r, start, end, step);
    if matches!(e, EntityType::Circle(_)) {
        pts.pop();
    }
    Some(super::grading::world_vertices(normal, pts))
}

type Counts = HashMap<Option<GroundClaim>, HashSet<[i64; 2]>>;

#[derive(Default)]
struct Selected<'a> {
    points: Vec<P3>,
    shots: observations::Shots<'a>,
    counted: Counts,
    zeros: LayerCounts<'a>,
    symbols: LayerCounts<'a>,
    contours: LayerCounts<'a>,
    invalid_arcs: LayerCounts<'a>,
    invalid: usize,
}

type LayerCounts<'a> = std::collections::BTreeMap<&'a str, usize>;

fn layer_counts(counts: &LayerCounts<'_>) -> (usize, String) {
    let mut layers = counts.iter().take(3).map(|(layer, n)| format!("{layer} ({n})")).collect::<Vec<_>>().join(", ");
    if counts.len() > 3 {
        let more = counts.len() - 3;
        layers += &tr_format!(" en nog {more}", " and {more} more");
    }
    (counts.values().sum(), layers)
}

impl Selected<'_> {
    fn report(&self, zero: bool) -> String {
        let mut report = String::new();
        if self.invalid > 0 {
            report += &tr_format!(" Onleesbare splines overgeslagen: {}.", " Skipped unreadable splines: {}.", self.invalid);
        }
        if !self.contours.is_empty() {
            let (count, layers) = layer_counts(&self.contours);
            report += &tr_format!(" Losse bogen en cirkels als hoogtelijn gebruikt: {count}. Lagen: {layers}.", " Used {count} separate arcs and circles as contours. Layers: {layers}.");
        }
        if !self.symbols.is_empty() {
            let (count, layers) = layer_counts(&self.symbols);
            report += &tr_format!(" Bogen en cirkels van symbolen overgeslagen: {count}. Lagen: {layers}.", " Skipped {count} symbol arcs and circles. Layers: {layers}.");
        }
        if !self.invalid_arcs.is_empty() {
            let (count, layers) = layer_counts(&self.invalid_arcs);
            report += &tr_format!(" Onleesbare bogen en cirkels overgeslagen: {count}. Lagen: {layers}.", " Skipped {count} unreadable arcs and circles. Layers: {layers}.");
        }
        if !self.zeros.is_empty() {
            let (count, layers) = layer_counts(&self.zeros);
            report += &if zero {
                tr_format!(" Lijnen op Z=0 zonder vastgelegde hoogte meegenomen: {count}. Lagen: {layers}.", " Included {count} lines at Z=0 without a recorded height. Layers: {layers}.")
            } else {
                tr_format!(" Lijnen op Z=0 zonder vastgelegde hoogte overgeslagen: {count}. Lagen: {layers}. Selecteer de bedoelde lijnen met de andere hoogten en gebruik >CIV_TIN BRON=SELECTIE NULHOOGTE=JA.",
                    " Skipped {count} lines at Z=0 without a recorded height. Layers: {layers}. Select the intended lines with the other heights and use >CIV_TIN BRON=SELECTIE ZEROHEIGHT=YES.")
            };
        }
        report
    }
}

fn selected_heights<'a>(doc: &'a CadDocument, selection: &HashSet<Handle>, f: f64, options: &HeightOptions, references: &mut HeightReferences) -> Selected<'a> {
    let mut out = Selected::default();
    let tolerance = 0.01 * f;
    let mut entities: Vec<_> = doc.model_space_entities().filter(|e| selection.contains(&e.common().handle)).collect();
    if options.survey_first() {
        entities.sort_by_cached_key(|e| !crate::object_data::DrawingPoint::is_survey(e));
    }
    for e in entities {
        let points: Vec<P3> = match e {
            EntityType::Point(_) => {
                let Some(p) = crate::object_data::DrawingPoint::read(e) else { continue };
                let Some(z) = p.height_drawing(f) else { continue };
                if p.survey {
                    out.shots.add(out.points.len(), &p, e.common().handle);
                }
                vec![[p.xy[0], p.xy[1], z]]
            }
            EntityType::Spline(s) => match spline::samples(s, f) {
                Some(points) => points,
                None => {
                    out.invalid += 1;
                    continue;
                }
            },
            EntityType::Arc(_) | EntityType::Circle(_) => {
                if is_symbol(e) {
                    *out.symbols.entry(&e.common().layer).or_default() += 1;
                    continue;
                }
                let Some(points) = round_contour(e, tolerance) else {
                    *out.invalid_arcs.entry(&e.common().layer).or_default() += 1;
                    continue;
                };
                points
            }
            EntityType::Line(l) if !super::landmeten::is_cross(e) => [l.start, l.end].map(|v| [v.x, v.y, v.z]).into(),
            EntityType::Face3D(f) => [f.first_corner, f.second_corner, f.third_corner, f.fourth_corner].map(|v| [v.x, v.y, v.z]).into(),
            _ => {
                let Some((points, _)) = super::grading::polyline(e, |r, sweep| (sweep / super::grading::arc_step(r, tolerance)).ceil() as usize) else { continue };
                points
            }
        };
        if points.is_empty() {
            continue;
        }
        if matches!(e, EntityType::LwPolyline(_) | EntityType::Polyline2D(_) | EntityType::Line(_) | EntityType::Spline(_) | EntityType::Arc(_) | EntityType::Circle(_))
            && points.iter().all(|p| p[2] == 0.0) && !recorded_zero_contour(e) {
            *out.zeros.entry(&e.common().layer).or_default() += 1;
            if !options.zero {
                continue;
            }
        }
        if matches!(e, EntityType::Arc(_) | EntityType::Circle(_)) {
            *out.contours.entry(&e.common().layer).or_default() += 1;
        }
        references.include(e);
        let middle = [0, 1].map(|i| (points.iter().map(|p| p[i]).sum::<f64>() / points.len() as f64 / f * 1000.0).round() as i64);
        out.counted.entry(GroundClaim::of_heights(e)).or_default().insert(middle);
        out.points.extend(points);
    }
    out
}

fn selection_source(selection: &HashSet<Handle>, counted: Counts, all_survey: bool, options: &HeightOptions) -> String {
    let label = if all_survey { tr("meetpunten in de tekening", "survey points in drawing") } else { tr("geselecteerde elementen", "selected objects") };
    let mut source = format!("{} {}", selection.len(), label);
    options.label(&mut source);
    let Some(claim) = [GroundClaim::MoreThanGround, GroundClaim::Unstated].into_iter().find(|c| counted.contains_key(&Some(*c))) else { return source };
    let kinds = [Some(GroundClaim::MoreThanGround), Some(GroundClaim::Unstated), Some(GroundClaim::Ground), None];
    let counts: Vec<String> = kinds.iter().filter_map(|kind| Some(format!("{} {}", counted.get(kind)?.len(), kind.map_or(tr("andere", "others"), GroundClaim::heights)))).collect();
    claim.after(format!("{source}: {}", counts.join(", ")))
}

const MAX_TRIANGLES: usize = 275_000;

static TERRAINS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn next_name() -> String {
    format!("{} {}", tr("Terrein", "Terrain"), TERRAINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
}

pub fn draw(ctx: &Ctx, tin: &Tin, name: &str, source: &str, max_edge_m: f64, place: &[(&'static str, String)], out: &mut Out) -> Result<(crate::nlcs::LayerSpec, usize), String> {
    draw_referenced(ctx, tin, name, source, max_edge_m, &tin.reference, place, out).map(|(spec, meshes, _)| (spec, meshes))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_referenced(
    ctx: &Ctx, tin: &Tin, name: &str, source: &str, max_edge_m: f64, reference: &HeightReference, place: &[(&'static str, String)], out: &mut Out,
) -> Result<(crate::nlcs::LayerSpec, usize, String), String> {
    let id = uuid::Uuid::new_v4().to_string();
    let mut pairs = vec![
        ("terrein", name.to_string()),
        (TERRAIN_ID, id.clone()),
        ("bron", source.to_string()),
        ("punten", tin.points.len().to_string()),
        ("driehoeken", tin.triangles.len().to_string()),
    ];
    if max_edge_m > 0.0 {
        pairs.push(("max_ribbe_m", format!("{max_edge_m:.1}")));
    }
    pairs.extend(place.iter().cloned());
    reference.write(&mut pairs);
    let d = record(&pairs);
    let faces = ctx.layer("OG", "TRIANGULATIE", Element::G)?;
    let border = ctx.layer("OG", "GRENS", Element::G)?;
    let mut m = super::model3d::MeshBuilder::terrain();
    for t in &tin.triangles {
        let [a, b, c] = t.map(|i| tin.points[i]);
        m.tri(a, b, c);
    }
    let ents = m.finish(&faces.name, None, Some(&d));
    let meshes = ents.len();
    out.put(&faces, ents);
    for ring in tin.boundary() {
        let mut p = Polyline3D::from_points(ring.iter().map(|p| v3([p[0], p[1]], p[2])).collect());
        p.flags.closed = true;
        let mut e = EntityType::Polyline3D(p.into());
        let cm = e.common_mut();
        cm.layer = border.name.clone();
        cm.color = ocs_plugin_api::host::codec::Color::ByLayer;
        cm.extended_data.add_record(d.clone());
        out.put(&border, [e]);
    }
    Ok((faces, meshes, id))
}

#[derive(Clone, Debug, PartialEq)]
pub enum TinSource {
    Auto,
    Ahn,
    Selection,
    Points,
    Coded { selected: bool, roles: String, table: Option<std::path::PathBuf> },
    Layer(String),
    Puntenwolk(super::puntenwolk::TinVraag),
    Form(Box<Heights>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Heights {
    pub form: crate::sources::form::Form,
    pub layer: Option<String>,
    pub area: Option<[f64; 4]>,
    pub of: Option<crate::sources::fetch::Area>,
    pub resolution: Option<f64>,
}

pub(crate) const FORM: &str = "oi.terrain.v1.form";
pub(crate) const CLAIMS: &str = "oi.terrain.v1.claims";
const CHOSEN_TRIANGLES: usize = MAX_TRIANGLES / 12 * 11;
const CLOSE_ENOUGH_M: f64 = 0.01;
const BRIDGED_CELLS: f64 = 3.0;

fn cells_as_tin(points: &[P3], widest: f64, f: f64) -> Result<(Tin, Option<crate::sources::heights::Note>), String> {
    if points.len() <= CHOSEN_TRIANGLES / 2 {
        return Ok((Tin::build(points, widest * BRIDGED_CELLS * f, f)?, None));
    }
    let chosen = super::puntenwolk::dunnen::greedy_tin(points, CLOSE_ENOUGH_M * f, CHOSEN_TRIANGLES, widest * BRIDGED_CELLS / 2.0 * f)?;
    let faces: Vec<[P3; 3]> = chosen.triangles.iter().map(|t| t.map(|i| chosen.points[i])).collect();
    let tin = Tin::from_faces(&faces).ok_or_else(|| crate::lang::tr("geen driehoeken", "no triangles").to_owned())?;
    let note = crate::sources::heights::Note::Kept { of: points.len(), points: tin.points.len(), usual: chosen.usual_error / f, most: chosen.max_error / f, at: chosen.worst_at.map_or([0.0, 0.0], |p| [p[0], p[1]]) };
    Ok((tin, Some(note)))
}

#[derive(Default)]
struct Bridged {
    square_metres: f64,
    farthest_metres: f64,
}

fn bridged(points: &[P3], own: &crate::sources::heights::OwnCells, tin: &Tin, rect: [f64; 4]) -> Bridged {
    #[derive(Clone, Copy, PartialEq)]
    enum Cell {
        Bare,
        Height,
        Counted,
    }
    let first = own.heights.iter().fold([f64::MAX; 2], |b, h| [b[0].min(h[0]), b[1].min(h[1])]);
    let cell_of = |h: &[f64; 3]| [0, 1].map(|axis| ((h[axis] - first[axis]) / own.step[axis]).round() as i64);
    let [columns, rows] = own.heights.iter().map(cell_of).fold([0, 0], |most, at| [most[0].max(at[0] + 1), most[1].max(at[1] + 1)]);
    let index = |column: i64, row: i64| (row * columns + column) as usize;
    let mut cells = vec![Cell::Bare; (columns * rows) as usize];
    let place = |p: &P3| [p[0].to_bits(), p[1].to_bits()];
    let mut cell_at: HashMap<[u64; 2], [i64; 2]> = tin.points.iter().map(|p| (place(p), [-1, -1])).collect();
    for (p, h) in points.iter().zip(&own.heights) {
        let at = cell_of(h);
        cells[index(at[0], at[1])] = Cell::Height;
        if let Some(known) = cell_at.get_mut(&place(p)) {
            *known = at;
        }
    }
    let [wide, high] = own.step_in_metres;
    let [columns_around, rows_around] = own.step_in_metres.map(|step| (BRIDGED_CELLS * wide.max(high) / step).ceil() as i64 + 1);
    let mut found = Bridged::default();
    for t in 0..tin.triangles.len() {
        let drawn = tin.corners(t);
        let corners = drawn.map(|p| cell_at[&place(&p)]);
        let side = |a: [i64; 2], b: [i64; 2], p: [i64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let whole = side(corners[0], corners[1], corners[2]);
        if whole == 0 {
            continue;
        }
        let span = |axis: usize| {
            let along = corners.map(|c| c[axis]);
            along.into_iter().min().unwrap_or(0)..=along.into_iter().max().unwrap_or(-1)
        };
        for row in span(1) {
            for column in span(0) {
                let here = [column, row];
                let shares = [side(corners[1], corners[2], here), side(corners[2], corners[0], here), side(corners[0], corners[1], here)].map(|s| s * whole.signum());
                if shares.iter().any(|&s| s < 0) || cells[index(column, row)] != Cell::Bare {
                    continue;
                }
                let along = |axis: usize| (0..3).map(|i| drawn[i][axis] * shares[i] as f64).sum::<f64>() / whole.abs() as f64;
                if !crate::gis::vector::inside([along(0), along(1)], rect) {
                    continue;
                }
                cells[index(column, row)] = Cell::Counted;
                let nearest = (-rows_around..=rows_around)
                    .flat_map(|down| (-columns_around..=columns_around).map(move |right| (right, down)))
                    .filter(|(right, down)| (0..columns).contains(&(column + right)) && (0..rows).contains(&(row + down)))
                    .filter(|(right, down)| cells[index(column + right, row + down)] == Cell::Height)
                    .map(|(right, down)| (right as f64 * wide).hypot(down as f64 * high))
                    .fold(f64::INFINITY, f64::min);
                found.square_metres += wide * high;
                found.farthest_metres = found.farthest_metres.max(nearest.min((BRIDGED_CELLS + 1.0) * wide.max(high)));
            }
        }
    }
    found
}

pub fn create(opt: &super::CivielOptions, source: TinSource, large: bool, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    create_with_heights(opt, source, large, choice, &HeightOptions::default(), progress)
}

pub fn create_with_heights(opt: &super::CivielOptions, source: TinSource, large: bool, choice: &super::levering::Choice, options: &HeightOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let source = if options.zero {
        match source {
            TinSource::Auto | TinSource::Selection => TinSource::Selection,
            _ => return Err(tr("NULHOOGTE=JA geldt alleen voor geselecteerde lijnen. Gebruik BRON=SELECTIE.", "ZEROHEIGHT=YES only applies to selected lines. Use BRON=SELECTIE.").into()),
        }
    } else {
        source
    };
    if let TinSource::Puntenwolk(v) = &source {
        return super::puntenwolk::create_tin(opt, v, choice, progress).map(|reply| reply + options.external_note());
    }
    let ctx = Ctx::new(opt)?;
    if let Some((site, wish)) = to_fetch(&ctx, opt, &source, large)? {
        return crate::sources::heights::lay_with(opt, &site, wish, choice, progress).map(|reply| reply + options.external_note());
    }
    let made = made(&ctx, opt, source, None, options, progress)?.ok_or_else(nothing_inside)?;
    let detail = made.detail;
    draw_made(&ctx, opt, vec![made], detail, choice, progress)
}

fn to_fetch(ctx: &Ctx, opt: &super::CivielOptions, source: &TinSource, large: bool) -> Result<Option<(crate::gis::site::Site, crate::sources::heights::Wish)>, String> {
    if !crate::settings::things() {
        return Ok(None);
    }
    let bron = match source {
        TinSource::Form(h) => super::Hoogtebron::of_form(ctx, &h.form, h.layer.as_deref())?,
        TinSource::Ahn => super::hoogtebron_ahn(ctx)?,
        TinSource::Auto if crate::bridge::selection()?.is_empty() => super::hoogtebron(ctx)?,
        _ => return Ok(None),
    };
    let resolution = match source {
        TinSource::Form(h) => h.resolution,
        _ => Some(opt.ahn_spacing),
    };
    let site = ctx.site.clone().ok_or_else(|| tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)").to_owned())?;
    let (form, layer) = bron.source().form_and_layer();
    let area = crate::sources::fetch::Area { crs: site.crs.clone(), bbox: site.bbox() };
    Ok(Some((site, crate::sources::heights::Wish { form, layer: Some(layer), area, resolution, large })))
}

pub(crate) fn create_adjoining(opt: &super::CivielOptions, pieces: Vec<Heights>, detail: crate::sources::detail::Detail, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let of = pieces.len();
    let mut all = Vec::with_capacity(of);
    let mut counted_from = None;
    for piece in pieces {
        let piece = made(&ctx, opt, TinSource::Form(Box::new(piece)), counted_from, &HeightOptions::default(), progress)?;
        counted_from = counted_from.or(piece.as_ref().and_then(|piece| piece.counted_from));
        all.extend(piece);
    }
    let empty = of - all.len();
    let last = all.last_mut().ok_or_else(nothing_inside)?;
    if empty > 0 {
        last.notes.push(crate::sources::heights::Note::Empty { pieces: empty, of });
    }
    draw_made(&ctx, opt, all, Some(detail), choice, progress)
}

fn nothing_inside() -> String {
    tr("de bron heeft geen hoogtes binnen het projectgebied", "the source has no heights inside the project area").to_owned()
}

struct Made {
    tin: Tin,
    source: String,
    provider: Option<(String, String, crate::gis::crs::Position)>,
    vertical: HeightReference,
    max_edge: f64,
    form: Option<String>,
    placed: Option<crate::sources::detail::Placed>,
    detail: Option<crate::sources::detail::Detail>,
    notes: Vec<crate::sources::heights::Note>,
    claims: Vec<crate::sources::heights::Note>,
    gaps: String,
    counted_from: Option<XY>,
    systems: Vec<(&'static str, String)>,
}

fn made(ctx: &Ctx, opt: &super::CivielOptions, source: TinSource, counted_from: Option<XY>, options: &HeightOptions, progress: &dyn Fn(String)) -> Result<Option<Made>, String> {
    let fetched = matches!(source, TinSource::Ahn | TinSource::Form(_));
    let doc = if fetched { ocs_plugin_api::host::codec::CadDocument::new() } else { super::document(&["punten"], &[])? };
    let mut sel: HashSet<Handle> = match &source {
        TinSource::Auto | TinSource::Selection => crate::bridge::selection()?.into_iter().collect(),
        TinSource::Ahn | TinSource::Form(_) | TinSource::Puntenwolk(_) => HashSet::new(),
        TinSource::Coded { selected, .. } => {
            let only = if *selected { Some(crate::bridge::selection()?.into_iter().collect::<HashSet<_>>()) } else { None };
            doc.model_space_entities()
                .filter(|e| only.as_ref().is_none_or(|set| set.contains(&e.common().handle)) && crate::object_data::DrawingPoint::is_survey(e))
                .map(|e| e.common().handle).collect()
        }
        TinSource::Points => doc
            .model_space_entities()
            .filter(|e| {
                let l = &e.common().layer;
                crate::object_data::DrawingPoint::is_survey(e) || l.contains("-OG-BREUKLIJN-")
            })
            .map(|e| e.common().handle)
            .collect(),
        TinSource::Layer(name) => doc.model_space_entities().filter(|e| e.common().layer.eq_ignore_ascii_case(name)).map(|e| e.common().handle).collect(),
    };
    if sel.is_empty() && matches!(source, TinSource::Selection | TinSource::Coded { selected: true, .. }) {
        return Err(tr("Selecteer de objecten voor het terrein en voer CIV_TIN opnieuw uit.", "Select the objects for the terrain and run CIV_TIN again.").into());
    }
    if sel.is_empty() && matches!(source, TinSource::Coded { .. }) {
        return Err(crate::lang::tr("geen meetpunten voor ROLLEN", "no survey points for ROLLEN").into());
    }
    if sel.is_empty() && matches!(source, TinSource::Points | TinSource::Layer(_)) {
        return Err(match source {
            TinSource::Points => tr("geen meetpunten (OG-HOOGTEPUNT) of breuklijnen in de tekening", "no survey points (OG-HOOGTEPUNT) or breaklines in the drawing").into(),
            TinSource::Layer(n) => tr_format!("niets op laag {n}", "nothing on layer {n}"),
            _ => tr("niets geselecteerd", "nothing selected").into(),
        });
    }
    if fetched {
        sel.clear();
    }
    let mut stamp_form = None;
    let mut notes = Vec::new();
    let mut placed = None;
    let mut detail = None;
    let mut claims = Vec::new();
    let mut spacing = opt.ahn_spacing;
    let mut site_edge = None;
    let mut own = None;
    let mut gaps = String::new();
    let mut lines = Vec::new();
    let (points, source, provider, vertical) = if sel.is_empty() {
        let (bron, area) = match &source {
            TinSource::Form(h) => (super::Hoogtebron::of_form(ctx, &h.form, h.layer.as_deref())?, h.area),
            TinSource::Ahn => (super::hoogtebron_ahn(ctx)?, None),
            _ => (super::hoogtebron(ctx)?, None),
        };
        let area = match area {
            Some(a) => a,
            None => ctx.site.as_ref().map(|s| s.bbox()).ok_or(tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?,
        };
        let asked = match &source {
            TinSource::Form(h) => h.resolution,
            _ => Some(opt.ahn_spacing),
        };
        let pts = if crate::settings::things() {
            let site = ctx.site.as_ref().ok_or(tr("stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "set the project location first (GIS → Location, or GIS_SITE)"))?;
            let (reading, seen) = bron.source().reading(site, area, asked)?;
            progress(format!("{}: {}", bron.label(), seen.says()));
            super::api::note("detail", serde_json::to_value(seen).unwrap_or_default());
            spacing = seen.used;
            detail = Some(seen);
            if let TinSource::Form(h) = &source {
                let (_, layer) = bron.source().form_and_layer();
                placed = Some(crate::sources::detail::Placed {
                    form: bron.source().reference(),
                    layer: Some(layer),
                    alternative: None,
                    area: h.of.clone().unwrap_or_else(|| crate::sources::fetch::Area { crs: site.crs.clone(), bbox: area }),
                    resolution: h.resolution,
                    used: seen.used,
                    fade: 0,
                    legend: false,
                    points: None,
                });
            }
            let (points, cells) = bron.own_points(area, reading, counted_from, progress)?;
            if points.len() < 3 {
                return Ok(None);
            }
            notes.extend(cells.coarser.clone());
            own = Some(cells);
            points
        } else {
            let b = bron.in_source(area)?;
            spacing = opt.ahn_spacing;
            let used = spacing.max(0.5);
            let cell = used / bron.source().unit_in_metres();
            let expected = ((b[2] - b[0]) / cell).ceil() * ((b[3] - b[1]) / cell).ceil();
            progress(format!("{}: {expected:.0} {} {used} m…", bron.label(), crate::lang::tr("punten om de", "points every")));
            let (points, without_height) = bron.grid_points_in(ctx, area, used, progress)?;
            gaps = without_height;
            points
        };
        if matches!(source, TinSource::Form(_)) {
            stamp_form = Some(bron.source().reference());
        }
        if crate::settings::things() {
            claims = bron.source().claims_said();
        }
        gaps.push_str(options.external_note());
        site_edge = crate::settings::things().then(|| bron.drawing_rect_of(area));
        let every = if detail.is_some() { crate::sources::detail::size(spacing) } else { format!("{spacing} m") };
        (pts, bron.source().claim().after(format!("{} {} {every}", bron.label(), crate::lang::tr("om de", "every"))), Some((bron.source().short().to_owned(), bron.attribution().to_owned(), bron.position())), bron.reference())
    } else {
        let mut references = HeightReferences::default();
        let (points, counted) = if let TinSource::Coded { roles, table, .. } = &source {
            let input = roles::survey(&doc, &sel, ctx.f, &mut references, roles, table.as_deref(), options)?;
            lines = input.lines;
            gaps = input.report;
            (input.points, input.counted)
        } else {
            let mut selected = selected_heights(&doc, &sel, ctx.f, options, &mut references);
            gaps = selected.report(options.zero);
            let report = selected.shots.resolve(&mut selected.points, ctx.f, options)
                .map_err(|why| if gaps.is_empty() { why } else { format!("{why}\n{gaps}") })?;
            gaps.push_str(&report);
            (selected.points, selected.counted)
        };
        let reference = references.for_calculation().map_err(|why| format!("{why}. {}{gaps}", crate::lang::tr(
            "Selecteer punten met dezelfde hoogtereferentie.", "Select points with a common height reference.",
        )))?;
        let label = selection_source(&sel, counted, matches!(source, TinSource::Coded { selected: false, .. }), options);
        (points, label, None, reference)
    };
    progress(tr_format!("Driehoeken maken van {} punten…", "Making triangles from {} points…", points.len()));
    let max_edge = if sel.is_empty() { spacing * 3.0 } else { opt.max_edge } * ctx.f;
    let widest = spacing * own.as_ref().map_or(1.0, |cells| cells.stretch);
    let tin = if detail.is_some() {
        let (tin, kept) = cells_as_tin(&points, widest, ctx.f)?;
        notes.extend(kept);
        tin
    } else if lines.is_empty() {
        let mut conflicts = 0;
        let result = Tin::build_counting(&points, max_edge, ctx.f, &mut conflicts);
        if conflicts > 0 {
            gaps += &tr_format!(" Punten op dezelfde plek die meer dan 5 cm afwijken van de eerste hoogte: {conflicts}. De eerste hoogte is gebruikt.",
                " Points at the same position differing from the first height by more than 5 cm: {conflicts}. Used the first height.");
        }
        result.map_err(|why| format!("{why}{gaps}"))?
    } else {
        roles::constrained(&points, &lines, max_edge, ctx.f)?
    };
    let counted_from = own.as_ref().and_then(|cells| cells.origin);
    let filled = own.zip(site_edge).map(|(own, rect)| bridged(&points, &own, &tin, rect));
    let tin = match site_edge {
        Some(rect) => match tin.cut_to(rect) {
            Some(tin) => tin,
            None => return Ok(None),
        },
        None => tin,
    };
    if let (Some(_), Some(rect)) = (&detail, site_edge) {
        let covered: f64 = (0..tin.triangles.len()).map(|t| area_centroid(&xy3(tin.corners(t))).0.abs()).sum();
        let empty = ((rect[2] - rect[0]) * (rect[3] - rect[1]) - covered) / (ctx.f * ctx.f);
        if empty >= 1.0 {
            notes.push(crate::sources::heights::Note::Open { square_metres: empty, wider_than: widest * BRIDGED_CELLS });
        }
    }
    if let Some(filled) = filled.filter(|filled| filled.square_metres > 0.0) {
        notes.push(crate::sources::heights::Note::Bridged { square_metres: filled.square_metres, within: filled.farthest_metres });
    }
    if tin.triangles.len() > MAX_TRIANGLES {
        return Err(tr_format!("{} driehoeken is te veel voor de tekening; kies een grotere puntafstand of een kleiner gebied", "{} triangles is too many for the drawing; choose a larger point spacing or a smaller area", tin.triangles.len()));
    }
    let systems = if sel.is_empty() { Vec::new() } else {
        let [left, bottom, ..] = tin.extent();
        let surfaces = doc.model_space_entities().any(|e| !matches!(e, EntityType::Point(_)) && sel.contains(&e.common().handle) && super::herkomst::states_its_system(e));
        let whole = surfaces.then(|| super::document(&["punten", "tin"], &[])).transpose()?;
        super::herkomst::made_from(ctx, whole.as_ref().unwrap_or(&doc), &sel, [left, bottom])
    };
    Ok(Some(Made { tin, source, provider, vertical, max_edge: max_edge / ctx.f, form: stamp_form, placed, detail, notes, claims, gaps, counted_from, systems }))
}

fn draw_made(ctx: &Ctx, opt: &super::CivielOptions, all: Vec<Made>, detail: Option<crate::sources::detail::Detail>, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    use super::levering::{Dates, Origin, Placement};
    let provided = all.iter().any(|made| made.provider.is_some());
    let origin = if provided { Origin::Model } else { Origin::Survey };
    let today = provided.then(|| chrono::Local::now().format("%Y-%m-%d").to_string());
    let arriving: Vec<(&Tin, Dates)> = all.iter().map(|made| (&made.tin, Dates { survey: None, delivered: today.clone() })).collect();
    let placement = Placement::plan(choice, opt.nlcs.status, origin, &arriving)?;
    let names: Vec<String> = all.iter().map(|_| next_name()).collect();
    let mut drawings = Vec::with_capacity(all.len());
    for (i, (made, name)) in all.iter().zip(&names).enumerate() {
        let mut stamp = placement.stamp(i);
        stamp.extend(made.systems.iter().cloned());
        stamp.extend(made.form.clone().map(|form| (FORM, form)));
        stamp.extend(made.placed.iter().flat_map(|placed| placed.pairs()));
        if !made.claims.is_empty() {
            stamp.push((CLAIMS, made.claims.iter().map(|n| n.says()).collect::<Vec<_>>().join(" ")));
        }
        let mut out = Out::default();
        let (faces, meshes, _) = draw_referenced(ctx, &made.tin, name, &made.source, made.max_edge, &made.vertical, &stamp, &mut out)?;
        drawings.push((faces, meshes, out));
    }
    let claims: &[_] = all.first().map_or(&[], |made| &made.claims);
    let notes: Vec<_> = all.iter().flat_map(|made| &made.notes).collect();
    if let Some(form) = all.iter().find_map(|made| made.form.clone()) {
        super::api::note("formulier", form);
    }
    if !notes.is_empty() {
        super::api::note("notes", serde_json::to_value(&notes).unwrap_or_default());
    }
    if !claims.is_empty() {
        super::api::note("bewijs", serde_json::to_value(claims).unwrap_or_default());
    }
    if let Some(detail) = detail {
        super::api::note("detail", serde_json::to_value(detail).unwrap_or_default());
    }
    let ranges: Vec<(f64, f64)> = all.iter().map(|made| made.tin.range()).collect();
    super::api::note("terrein", names.join("; "));
    super::api::note("driehoeken", all.iter().map(|made| made.tin.triangles.len()).sum::<usize>());
    super::api::note("punten", all.iter().map(|made| made.tin.points.len()).sum::<usize>());
    super::api::note("laag", drawings.first().map(|(faces, ..)| faces.name.clone()).unwrap_or_default());
    super::api::note("hoogte_min", ranges.iter().map(|r| r.0).fold(f64::INFINITY, f64::min) / ctx.f);
    super::api::note("hoogte_max", ranges.iter().map(|r| r.1).fold(f64::NEG_INFINITY, f64::max) / ctx.f);
    progress(tr("Terrein tekenen…", "Drawing the terrain…").into());
    let label = names.join(", ");
    let credits: std::collections::BTreeSet<String> = all.iter().filter_map(|made| made.provider.as_ref()).map(|(_, attribution, _)| attribution.clone()).collect();
    let (said, written, replaced) = crate::bridge::credited(&label, credits, || {
        if provided {
            crate::things::unless_stopping()?;
        }
        let (mut said, mut written) = (Vec::with_capacity(all.len()), crate::bridge::Refreshed::default());
        for (((made, name), (faces, meshes, out)), (zmin, zmax)) in all.iter().zip(&names).zip(drawings).zip(&ranges) {
            let handles = match &made.provider {
                Some((group, _, position)) => {
                    written.position.include(position.clone());
                    out.write_from(name, group.as_str(), position.clone())?.drawn
                }
                None => out.write_handles(name)?,
            };
            let ground = &handles[..meshes.min(handles.len())];
            let status = faces.name.chars().next().unwrap_or('B').to_string();
            crate::bridge::index_add("tin", &status, ground, false);
            written.drawn.extend_from_slice(ground);
            let datum = if crate::settings::things() && made.vertical.known() && made.vertical.datum != "NAP" { format!(" {}", made.vertical.datum) } else { String::new() };
            said.push(tr_format!(
                "{name}: {} punten, {} driehoeken, {} tot {} m{datum} ({}) — {} elementen op {}.{}{}",
                "{name}: {} points, {} triangles, {} to {} m{datum} ({}) — {} elements on {}.{}{}",
                made.tin.points.len(),
                made.tin.triangles.len(),
                nap(zmin / ctx.f, 2),
                nap(zmax / ctx.f, 2),
                made.source,
                handles.len(),
                faces.name,
                made.notes.iter().map(|note| format!(" {}", note.says())).collect::<String>(),
                made.gaps,
            ));
        }
        let replaced = placement.apply(&label, &written.drawn)?;
        Ok((said, written, replaced))
    })?;
    let whole = detail.iter().map(|d| d.says()).chain(claims.iter().map(|n| n.says())).map(|said| format!(" {said}")).collect::<String>();
    Ok(written.tell(format!("{}{}{whole}", said.join(" "), placement.report(replaced, &written.drawn))))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    Auto,
    Status(char),
}

pub(crate) const TRIANGULATION: &str = "-OG-TRIANGULATIE-";

pub(crate) fn terrain_status(e: &EntityType) -> Option<char> {
    let layer = &e.common().layer;
    let (prefix, _) = layer.split_once('-')?;
    if prefix.len() == 1 && layer.contains(TRIANGULATION) { prefix.chars().next() } else { None }
}

fn selected_faces(doc: &CadDocument) -> Result<HashSet<Handle>, String> {
    let sel: HashSet<Handle> = crate::bridge::selection()?.into_iter().collect();
    Ok(doc
        .model_space_entities()
        .filter(|e| matches!(e, EntityType::Face3D(_) | EntityType::Mesh(_)) && sel.contains(&e.common().handle))
        .map(|e| e.common().handle)
        .collect())
}

pub(super) struct Subject {
    pub status: char,
    pub faces: Vec<Handle>,
}

impl Subject {
    pub fn of(status: char, faces: impl IntoIterator<Item = Handle>) -> Subject {
        let mut faces: Vec<Handle> = faces.into_iter().collect();
        faces.sort_by_key(|h| u64::from(*h));
        Subject { status, faces }
    }

    pub fn tag(&self) -> String {
        if self.faces.is_empty() {
            return self.status.to_string();
        }
        let hash = self.faces.iter().fold(0x811c_9dc5u32, |h, f| u64::from(*f).to_le_bytes().iter().fold(h, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)));
        format!("{}-{:06X}", self.status, hash & 0xFF_FFFF)
    }

    pub fn key(&self) -> String {
        if self.faces.is_empty() {
            return self.status.to_string();
        }
        format!("{}-{}", self.status, digest(&self.faces))
    }
}

pub(super) fn digest(handles: &[Handle]) -> String {
    let mut sorted: Vec<u64> = handles.iter().map(|h| u64::from(*h)).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let text = sorted.iter().map(|h| format!("{h:X}")).collect::<Vec<_>>().join(" ");
    ring::digest::digest(&ring::digest::SHA256, text.as_bytes()).as_ref().iter().map(|b| format!("{b:02X}")).collect()
}

pub(super) fn surface_tin(doc: &CadDocument, which: Surface) -> Result<Option<(Tin, String, Subject)>, String> {
    use super::levering::{surface, Composite, Scope};
    let checked = |c: Option<Composite>, subject: Subject| -> Result<Option<(Tin, String, Subject)>, String> {
        let Some(mut c) = c else { return Ok(None) };
        c.check_all()?;
        let said = c.said();
        Ok(Some((c.tin, said, subject)))
    };
    let design = || -> Result<Option<(Tin, String, Subject)>, String> { Ok(Tin::design(doc)?.map(|t| (t, String::new(), Subject::of('N', [])))) };
    let faces = selected_faces(doc)?;
    match which {
        Surface::Status('N') => design(),
        Surface::Status(c) => {
            let mine: HashSet<Handle> = faces.into_iter().filter(|h| doc.get_entity(*h).and_then(terrain_status) == Some(c)).collect();
            if mine.is_empty() {
                checked(surface(doc, c, Scope::All)?, Subject::of(c, []))
            } else {
                checked(surface(doc, c, Scope::Faces(&mine))?, Subject::of(c, mine.iter().copied()))
            }
        }
        Surface::Auto => {
            if !faces.is_empty() {
                let statuses: HashSet<Option<char>> = faces.iter().map(|h| doc.get_entity(*h).and_then(terrain_status)).collect();
                let status = match statuses.into_iter().collect::<Vec<_>>().as_slice() {
                    [Some(c)] => *c,
                    _ => 'B',
                };
                return checked(surface(doc, 'B', Scope::Faces(&faces))?, Subject::of(status, faces.iter().copied()));
            }
            match surface(doc, 'B', Scope::All)? {
                Some(c) => checked(Some(c), Subject::of('B', [])),
                None => {
                    let other: Vec<&EntityType> = doc.model_space_entities().filter(|e| terrain_status(e).is_some() && super::levering::superseded_by(e).is_none()).collect();
                    let statuses: HashSet<char> = other.iter().filter_map(|e| terrain_status(e)).collect();
                    let status = match statuses.into_iter().collect::<Vec<_>>().as_slice() {
                        [c] => *c,
                        _ => 'N',
                    };
                    Ok(Tin::read(other.into_iter())?.map(|t| (t, String::new(), Subject::of(status, []))))
                }
            }
        }
    }
}

pub fn contour_choices() -> Result<Vec<(String, Vec<Handle>)>, String> {
    let doc = super::document(&["tin"], &[])?;
    let selected = selected_faces(&doc)?;
    let mut choices = Vec::new();
    if !selected.is_empty() {
        choices.push((tr("Geselecteerde vlakken", "Selected faces").into(), selected.into_iter().collect()));
    }
    let terrains = super::levering::Deliveries::read(&doc)?;
    for terrain in terrains.all.into_iter().filter(|t| !t.superseded()) {
        choices.push((terrain.label(), terrain.faces));
    }
    if choices.is_empty() {
        return Err(tr("Maak eerst een terrein of selecteer 3D-vlakken.", "Create a terrain first or select 3D faces.").into());
    }
    Ok(choices)
}

pub fn contours(opt: &super::CivielOptions, which: Surface, progress: &dyn Fn(String)) -> Result<String, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&["tin"], &[])?;
    let (tin, said, subject) = surface_tin(&doc, which)?.ok_or(tr("geen terrein: maak eerst een TIN (Oppervlak → TIN maken) of selecteer 3D-vlakken", "no terrain: make a TIN first (Surface → Make TIN) or select 3D faces"))?;
    let caveat = GroundClaim::read(&said).and_then(GroundClaim::caveat);
    let (lo, hi) = tin.range();
    let (lo, hi) = (lo / ctx.f, hi / ctx.f);
    let interval = opt.interval.max(0.01);
    let levels = crate::gis::terrain::levels((lo, hi), interval)?;
    progress(tr_format!("{} hoogtelijnen berekenen…", "Computing {} contours…", levels.len()));
    let minor = ctx.layer("OG", "HOOGTELIJN_MINOR", Element::G)?;
    let major = ctx.layer("OG", "HOOGTELIJN_MAJOR", Element::G)?;
    let major_t = ctx.layer("OG", "HOOGTELIJN_MAJOR", Element::T)?;
    let major_step = interval * opt.major_every.max(1) as f64;
    let is_major = |l: f64| ((l / major_step).round() * major_step - l).abs() < interval * 0.01;
    let mut out = Out::default();
    let mut count = 0;
    let k = ctx.k;
    for level in levels {
        let big = is_major(level);
        let spec = if big { &major } else { &minor };
        let mut fields = vec![("bron", "TIN".into()), ("hoogte", format!("{level:.3}")), ("interval", format!("{interval}"))];
        tin.reference.write(&mut fields);
        fields.extend(caveat.map(|c| ("hoogtemodel", c.to_owned())));
        let d = record(&fields);
        for (pts, closed) in tin.contour(level * ctx.f) {
            if pts.len() < 2 {
                continue;
            }
            let mut ents = crate::emit::polylines(&[(pts.clone(), closed)], &spec.name, k, Some(&d));
            for e in ents.iter_mut() {
                if let EntityType::LwPolyline(l) = e {
                    l.elevation = level * ctx.f;
                }
            }
            out.put(spec, ents);
            count += 1;
            let len: f64 = pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
            if big && ctx.opt.nlcs.labels && len > 40.0 * k {
                if let Some((at, angle)) = crate::emit::label_spot(&pts) {
                    let mut t = ctx.text(at, &nap(level, 2), 1.8, crate::emit::readable(angle), &major_t, Some(&d));
                    if let EntityType::Text(tx) = &mut t {
                        tx.insertion_point.z = level * ctx.f;
                        if let Some(a) = tx.alignment_point.as_mut() {
                            a.z = level * ctx.f;
                        }
                    }
                    out.put(&major_t, [t]);
                }
            }
        }
    }
    if count == 0 {
        return Err(tr_format!("geen hoogtelijnen met interval {interval} m (hoogteverschil {:.2} m)", "no contours at an interval of {interval} m (height difference {:.2} m)", hi - lo));
    }
    let run = super::rerun::key("hoogtelijnen", &subject.key());
    let title = tr("Hoogtelijnen terrein", "Terrain contours");
    let written = super::rerun::replace(title, Some(&run), Ok, || out.write(title))?.0;
    Ok(tr_format!("{count} hoogtelijnen van het terrein ({} driehoeken){said}, {} tot {} m om de {} m — {written} elementen.", "{count} contours of the terrain ({} triangles){said}, {} to {} m every {} m — {written} elements.", tin.triangles.len(), nap(lo, 2), nap(hi, 2), interval))
}

pub(crate) const TERRAIN_ID: &str = "oi.terrain.v1.id";

pub(crate) struct TerrainGroups {
    copies: HashMap<Handle, String>,
    objects: HashMap<Handle, uuid::Uuid>,
}

impl TerrainGroups {
    pub(crate) fn new(doc: &CadDocument) -> Self {
        Self::with(doc, &crate::identity::Identities::read(doc, uuid::Uuid::nil()))
    }

    pub(crate) fn with(doc: &CadDocument, ids: &crate::identity::Identities) -> Self {
        let mut copies = HashMap::new();
        let mut objects = HashMap::new();
        let mut records = HashMap::<String, (usize, Vec<(Handle, usize)>)>::new();
        for e in doc.model_space_entities() {
            let EntityType::Mesh(mesh) = e else { continue };
            let Some(expected) = crate::object_data::value(e, "driehoeken").and_then(|n| n.parse::<usize>().ok()) else { continue };
            let h = e.common().handle;
            if e.common().extended_data.get_record(crate::identity::APP).is_some() {
                objects.insert(h, ids.get(h).object);
            }
            let tiles = &mut records.entry(super::uitwisseling::record_key(e)).or_insert((expected, Vec::new())).1;
            tiles.push((h, mesh.faces.len()));
        }
        for (key, (expected, mut tiles)) in records {
            if tiles.iter().map(|t| t.1).sum::<usize>() <= expected {
                continue;
            }
            tiles.sort_by_key(|t| u64::from(t.0));
            let (mut run, mut faces, mut complete) = (Vec::new(), 0, 0);
            for (handle, n) in tiles {
                run.push(handle);
                faces += n;
                if faces < expected {
                    continue;
                }
                if faces == expected {
                    if complete > 0 {
                        copies.extend(run.iter().map(|h| (*h, format!("{key}\u{1f}copy:{:?}", run[0]))));
                    }
                    complete += 1;
                } else {
                    copies.extend(run.iter().map(|h| (*h, format!("mesh:{h:?}"))));
                }
                run.clear();
                faces = 0;
            }
            copies.extend(run.iter().map(|h| (*h, format!("mesh:{h:?}"))));
        }
        Self { copies, objects }
    }

    pub(crate) fn key(&self, e: &EntityType) -> String {
        match self.objects.get(&e.common().handle) {
            Some(object) => format!("{}\u{1f}{object}", super::uitwisseling::record_key(e)),
            None => self.counted(e),
        }
    }

    pub(crate) fn counted(&self, e: &EntityType) -> String {
        self.copies.get(&e.common().handle).cloned().unwrap_or_else(|| super::uitwisseling::record_key(e))
    }

    pub(crate) fn delivery(&self, e: &EntityType) -> String {
        if matches!(e, EntityType::Mesh(_)) && crate::object_data::value(e, "driehoeken").is_none() {
            return format!("mesh:{:?}", e.common().handle);
        }
        if super::levering::placed_only(e) {
            return match crate::identity::stored_id(e).filter(|_| super::levering::superseded_by(e).is_some()) {
                Some(id) => format!("plain:{}:{id}", e.common().layer),
                None => format!("plain:{}", e.common().layer),
            };
        }
        self.key(e)
    }

    pub(super) fn deliveries<'a>(&self, entities: impl Iterator<Item = &'a EntityType>) -> Result<Vec<Delivery>, String> {
        let mut groups = std::collections::BTreeMap::<String, Vec<&EntityType>>::new();
        for e in entities.filter(|e| matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_))) {
            groups.entry(self.delivery(e)).or_default().push(e);
        }
        let mut out: Vec<Delivery> = groups.into_iter().filter_map(|(key, parts)| Delivery::read(key, parts).transpose()).collect::<Result<_, _>>()?;
        out.sort_by_key(|d| u64::from(d.first));
        Ok(out)
    }
}

fn comparison_side(mut surfaces: Vec<Delivery>, opposite: &[&Tin]) -> Result<Option<(Tin, HeightReferences)>, String> {
    use crate::lang::tr;
    if !opposite.is_empty() && surfaces.len() > 1 {
        surfaces.retain(|d| opposite.iter().any(|other| surfaces_overlap(other, &d.tin)));
        if surfaces.is_empty() {
            return Err(tr("Het ontwerp overlapt het terrein nergens.", "The design does not overlap the ground.").into());
        }
    }
    for (i, a) in surfaces.iter().enumerate() {
        for b in &surfaces[..i] {
            let conflict = if opposite.is_empty() {
                surfaces_overlap(&a.tin, &b.tin)
            } else {
                opposite.iter().any(|region| overlap_within(region, &a.tin, &b.tin))
            };
            if conflict {
                return Err(format!("{} {} {} {}", crate::lang::tr("Ontwerpen overlappen elkaar:", "Designs overlap:"), b.label(), crate::lang::tr("en", "and"), a.label())
                    + crate::lang::tr(
                    ". Selecteer één bestaand terrein (B) en één ontwerp (N), of wijs de ondergrond aan met GROND=<handle>.",
                    ". Select one existing surface (B) and one design (N), or name the ground with GROND=<handle>.",
                ));
            }
        }
    }
    let mut refs = HeightReferences::default();
    if surfaces.len() < 2 {
        return Ok(surfaces.pop().map(|d| {
            refs.add(d.tin.reference.clone());
            (d.tin, refs)
        }));
    }
    let mut points = Vec::new();
    let mut triangles = Vec::new();
    for tin in surfaces.into_iter().map(|d| d.tin) {
        refs.add(tin.reference);
        let offset = points.len();
        points.extend(tin.points);
        triangles.extend(tin.triangles.into_iter().map(|t| t.map(|i| i + offset)));
    }
    Ok(Some((Tin::assemble(points, triangles), refs)))
}

pub(super) struct Pair {
    pub ground: String,
    pub ground_name: String,
    pub superseded: bool,
    pub design_name: String,
}

pub(super) fn pair_label(pair: &Pair) -> String {
    let Pair { ground, ground_name, superseded, design_name } = pair;
    super::api::note("ondergrond", ground.to_owned());
    let why = match superseded {
        true => crate::lang::tr("de vervangen meting", "the superseded survey"),
        false => crate::lang::tr("de onderste in de volgorde", "the lower in the order"),
    };
    crate::lang::tr_format!(
        "{} t.o.v. {} ({}, {}, als grond); omkeren met GROND=<handle>",
        "{} against {} ({}, {}, as the ground); swap with GROND=<handle>",
        design_name, ground_name, why, ground
    )
}

pub(super) enum Against {
    Selection,
    Surface(Tin),
    Level,
}

pub(super) struct Comparison {
    pub ground: Tin,
    pub design: Option<Tin>,
    pub selected: bool,
    pub order: Option<Pair>,
    pub said: String,
    pub ground_faces: Option<Vec<Handle>>,
    pub design_faces: Option<Vec<Handle>>,
}

impl Comparison {
    pub(super) fn design_subject(&self) -> Option<Subject> {
        let side = if self.order.is_some() && self.design_faces.is_some() { 'B' } else { 'N' };
        self.design.as_ref().map(|_| Subject::of(side, self.design_faces.iter().flatten().copied()))
    }

    pub(super) fn keys(&self) -> (String, String) {
        let design = self.design_subject().map_or("PEIL".to_string(), |subject| subject.key());
        let ground = self.ground_faces.as_ref().map_or("B".to_string(), |faces| Subject::of('G', faces.iter().copied()).key());
        (design, ground)
    }

    pub(super) fn sources(&self) -> Vec<Source<'_>> {
        fn of(faces: &Option<Vec<Handle>>, status: char) -> Source<'_> {
            faces.as_ref().map_or(Source::AllSurfaces(status), |hs| Source::Surfaces(hs))
        }
        let ground = of(&self.ground_faces, 'B');
        self.design.iter().map(|_| of(&self.design_faces, 'N')).chain([ground]).collect()
    }
}

pub(super) fn volume_surfaces(doc: &CadDocument, against: Against, ground: Option<Handle>) -> Result<Comparison, String> {
    use crate::lang::tr;
    let auto = matches!(against, Against::Selection);
    let picked = if auto { selected_faces(doc)? } else { HashSet::new() };
    let groups = TerrainGroups::new(doc);
    let face = |e: &&EntityType| matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_));
    let delivery = |e: &EntityType| crate::object_data::value(e, TERRAIN_ID).map(|_| groups.key(e));
    let named = match ground {
        Some(h) => {
            let e = doc.model_space_entities().filter(face).find(|e| e.common().handle == h)
                .ok_or(tr("GROND: geen terrein met deze handle", "GROND: no surface with this handle"))?;
            Some((h, delivery(e)))
        }
        None => None,
    };
    let is_ground = |e: &EntityType| named.as_ref().is_some_and(|(h, id)| {
        e.common().handle == *h || id.as_ref().is_some_and(|id| delivery(e).as_ref() == Some(id))
    });
    let ids: HashSet<_> = doc.model_space_entities()
        .filter(|e| picked.contains(&e.common().handle))
        .filter_map(delivery)
        .collect();
    let chosen = |e: &EntityType| !is_ground(e) && (picked.contains(&e.common().handle)
        || (!ids.is_empty() && delivery(e).is_some_and(|id| ids.contains(&id))));
    let (mut base, mut design): (Vec<_>, Vec<_>) = doc.model_space_entities()
        .filter(|e| face(e) && chosen(e))
        .partition(|e| terrain_status(e) == Some('B') || super::levering::superseded_by(e).is_some());
    let existing = || doc.model_space_entities().filter(|e| terrain_status(e) == Some('B'));
    let pair = match groups.deliveries(base.iter().copied())?.as_slice() {
        [a, b] if named.is_none() && design.is_empty() && surfaces_overlap(&a.tin, &b.tin) => {
            Some(if super::levering::lies_under(a, b) { (a, b) } else { (b, a) })
                .map(|(g, d)| (g.key.clone(), g.name.clone(), g.superseded(), d.name.clone()))
        }
        _ => None,
    };
    let mut order = None;
    let handles = |es: &[&EntityType]| Some(es.iter().map(|e| e.common().handle).collect::<Vec<_>>());
    let (ground, ground_faces) = if named.is_some() {
        design.append(&mut base);
        let mine: Vec<&EntityType> = doc.model_space_entities().filter(|e| is_ground(e)).collect();
        (groups.deliveries(mine.iter().copied())?, handles(&mine))
    } else if let Some((under, ground_name, superseded, design_name)) = pair {
        let (lower, upper): (Vec<_>, Vec<_>) = base.iter().copied().partition(|e| groups.delivery(e) == under);
        order = lower.iter().map(|e| u64::from(e.common().handle)).min()
            .map(|h| Pair { ground: format!("{h:X}"), ground_name, superseded, design_name });
        design = upper;
        let faces = handles(&lower);
        (groups.deliveries(lower.into_iter())?, faces)
    } else if design.is_empty() && !base.is_empty()
        && !doc.model_space_entities().any(|e| terrain_status(e) == Some('N'))
    {
        design = base;
        let rest: Vec<&EntityType> = existing().filter(|e| !chosen(e)).collect();
        (groups.deliveries(rest.iter().copied())?, handles(&rest))
    } else if base.is_empty() {
        (groups.deliveries(existing())?, None)
    } else {
        let faces = handles(&base);
        (groups.deliveries(base.into_iter())?, faces)
    };
    let selected = !design.is_empty();
    let design_faces = if selected && matches!(against, Against::Selection) { handles(&design) } else { None };
    let design = match against {
        Against::Surface(t) => {
            let references = HeightReferences::from(t.reference.clone());
            Some((t, references))
        }
        Against::Level => None,
        Against::Selection if selected => {
            let t = comparison_side(groups.deliveries(design.into_iter())?, &ground.iter().map(|d| &d.tin).collect::<Vec<_>>())?;
            Some(t.ok_or(tr("geen bruikbare driehoeken in de selectie", "no usable triangles in the selection"))?)
        }
        Against::Selection => comparison_side(
            groups.deliveries(doc.model_space_entities().filter(|e| terrain_status(e) == Some('N') && !is_ground(e)))?,
            &ground.iter().map(|d| &d.tin).collect::<Vec<_>>(),
        )?,
    };
    let (mut design, design_refs) = design.unzip();
    let (mut ground, mut references, said) = super::levering::ground_side(ground, &design.iter().collect::<Vec<_>>())?
        .ok_or(tr("geen bestaand terrein (B-…-OG-TRIANGULATIE): maak eerst een TIN", "no existing terrain (B-…-OG-TRIANGULATIE): make a TIN first"))?;
    references.extend(&design_refs.unwrap_or_default());
    let reference = references.for_calculation()?;
    ground.reference = reference.clone();
    if let Some(d) = design.as_mut() {
        d.reference = reference;
    }
    Ok(Comparison { ground, design, selected, order, said, ground_faces, design_faces })
}

pub(super) fn solid(pts: [XY; 4], layer: &str) -> EntityType {
    use ocs_plugin_api::host::codec::entities::Solid;
    let mut e = EntityType::Solid(Solid::new(v3(pts[0], 0.0), v3(pts[1], 0.0), v3(pts[3], 0.0), v3(pts[2], 0.0)).into());
    let c = e.common_mut();
    c.layer = layer.to_string();
    c.color = ocs_plugin_api::host::codec::Color::ByLayer;
    e
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Earthwork {
    pub cut: f64,
    pub fill: f64,
    pub cut_area: f64,
    pub fill_area: f64,
}

pub fn earthwork(bbox: [f64; 4], cell: f64, f: f64, mut ground: impl FnMut(XY) -> Option<f64>, mut design: impl FnMut(XY) -> Option<f64>) -> Earthwork {
    let mut w = Earthwork::default();
    let area = (cell / f) * (cell / f);
    let mut y = bbox[1] + cell / 2.0;
    while y < bbox[3] {
        let mut x = bbox[0] + cell / 2.0;
        while x < bbox[2] {
            if let (Some(g), Some(d)) = (ground([x, y]), design([x, y])) {
                let dz = (d - g) / f;
                if dz > 0.0 {
                    w.fill += dz * area;
                    w.fill_area += area;
                } else if dz < 0.0 {
                    w.cut -= dz * area;
                    w.cut_area += area;
                }
            }
            x += cell;
        }
        y += cell;
    }
    w
}

pub(super) fn tin_bbox(t: &Tin) -> [f64; 4] {
    t.points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

pub fn m3(v: f64) -> String {
    crate::lang::grouped(v, 0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Design {
    Auto,
    Level,
}

pub fn volume(opt: &super::CivielOptions, design: Design, ground: Option<Handle>, progress: &dyn Fn(String)) -> Result<String, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&["tin"], ground.as_slice())?;
    let against = if design == Design::Auto { Against::Selection } else { Against::Level };
    let compared = volume_surfaces(&doc, against, ground)?;
    let sources = afgeleid::sources(&super::levering::Terrains::of(&doc), &compared.sources());
    let (design_key, ground_key) = compared.keys();
    let run = super::rerun::key("grondverzet", &format!("{design_key} {ground_key}"));
    let Comparison { ground, design: picked, selected, order, said, .. } = compared;
    let f = ctx.f;
    let level = opt.level * f;
    let what = if picked.is_some() {
        match &order {
            Some(pair) => pair_label(pair),
            None => if selected { tr("ontwerp (selectie) t.o.v. terrein", "design (selection) against terrain") } else { tr("ontwerpoppervlak (N) t.o.v. bestaand terrein (B)", "design surface (N) against existing terrain (B)") }.to_string(),
        }
    } else {
        tr_format!("terrein t.o.v. peil {} m", "terrain against level {} m", nap(opt.level, 2))
    } + &said;
    let bbox = match &picked {
        Some(d) => tin_bbox(d),
        None => tin_bbox(&ground),
    };
    let cell = opt.volume_cell.max(0.1) * f;
    let cells = ((bbox[2] - bbox[0]) / cell) * ((bbox[3] - bbox[1]) / cell);
    if cells > 4.0e6 {
        return Err(tr_format!("{cells:.0} rastercellen is te veel: kies een grotere cel dan {} m", "{cells:.0} grid cells is too many: choose a cell larger than {} m", opt.volume_cell));
    }
    progress(tr("Grondverzet berekenen…", "Computing the earthwork…").into());
    let design_at = |p: XY| match &picked {
        Some(d) => d.height(p),
        None => Some(level),
    };
    let w = earthwork(bbox, cell, f, |p| ground.height(p), design_at);
    let extent = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]);
    let dcell = cell.max(extent / 150.0);
    let cut_l = ctx.layer("GW", "ONTGRAVINGSVAK-WERK", Element::A)?;
    let fill_l = ctx.layer("GW", "OPHOGING-WERK", Element::A)?;
    let text_l = ctx.layer("GW", "ONTGRAVINGSVAK-WERK", Element::T)?;
    let mut out = Out::default();
    let mut y = bbox[1];
    while y < bbox[3] {
        let mut x = bbox[0];
        let mut run: Option<(i8, f64)> = None;
        let flush = |run: &mut Option<(i8, f64)>, x_end: f64, out: &mut Out| {
            if let Some((sign, x0)) = run.take() {
                let l = if sign < 0 { &cut_l } else { &fill_l };
                out.put(l, [solid([[x0, y], [x_end, y], [x_end, y + dcell], [x0, y + dcell]], &l.name)]);
            }
        };
        while x < bbox[2] {
            let c = [x + dcell / 2.0, y + dcell / 2.0];
            let sign = match (ground.height(c), design_at(c)) {
                (Some(g), Some(d)) if (d - g).abs() > 0.005 * f => if d > g { 1 } else { -1 },
                _ => 0,
            };
            if run.map(|r| r.0) != Some(sign) {
                flush(&mut run, x, &mut out);
                if sign != 0 {
                    run = Some((sign, x));
                }
            }
            x += dcell;
        }
        flush(&mut run, x, &mut out);
        y += dcell;
    }
    let k = ctx.k;
    let lines = [
        tr_format!("Grondverzet — {what}", "Earthwork — {what}"),
        tr_format!("Afgraven {} m³ over {} m²", "Cut {} m³ over {} m²", m3(w.cut), m3(w.cut_area)),
        tr_format!("Ophogen {} m³ over {} m²", "Fill {} m³ over {} m²", m3(w.fill), m3(w.fill_area)),
        tr_format!("Netto {} {} m³ · raster {} m", "Net {} {} m³ · grid {} m", if w.fill >= w.cut { tr("tekort", "shortage") } else { tr("overschot", "surplus") }, m3((w.fill - w.cut).abs()), opt.volume_cell),
    ];
    for (i, l) in lines.iter().enumerate() {
        let mut t = ctx.text([bbox[0], bbox[3] + (6.0 + (lines.len() - 1 - i) as f64 * 4.0) * k], l, if i == 0 { 2.5 } else { 1.8 }, 0.0, &text_l, None);
        if let EntityType::Text(tx) = &mut t {
            tx.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
        }
        out.put(&text_l, [t]);
    }
    let title = tr("Grondverzet", "Earthwork");
    let draw = || {
        let handles = out.write_handles(title)?;
        afgeleid::register(afgeleid::EARTHWORK, lines[0].as_str(), handles.first(), &[], sources)
    };
    let n = super::rerun::replace(title, Some(&run), Ok, draw)?.1.len();
    super::api::note("afgraven_m3", w.cut);
    super::api::note("ophogen_m3", w.fill);
    super::api::note("afgraven_m2", w.cut_area);
    super::api::note("ophogen_m2", w.fill_area);
    super::api::note("vergelijking", what.clone());
    Ok(tr_format!("{}: afgraven {} m³, ophogen {} m³ — {n} elementen.", "{}: cut {} m³, fill {} m³ — {n} elements.", lines[0], m3(w.cut), m3(w.fill)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    o: P3,
    gx: f64,
    gy: f64,
}

impl Plane {
    pub fn of(t: [P3; 3]) -> Plane {
        let [a, b, c] = t;
        let (ux, uy, uz) = (b[0] - a[0], b[1] - a[1], b[2] - a[2]);
        let (vx, vy, vz) = (c[0] - a[0], c[1] - a[1], c[2] - a[2]);
        let d = ux * vy - uy * vx;
        if d.abs() < 1e-18 {
            return Plane { o: a, gx: 0.0, gy: 0.0 };
        }
        Plane { o: a, gx: (uz * vy - uy * vz) / d, gy: (ux * vz - uz * vx) / d }
    }

    pub fn level(z: f64) -> Plane {
        Plane { o: [0.0, 0.0, z], gx: 0.0, gy: 0.0 }
    }

    pub fn z(&self, p: XY) -> f64 {
        self.o[2] + self.gx * (p[0] - self.o[0]) + self.gy * (p[1] - self.o[1])
    }

    pub fn gradient(&self) -> (f64, f64) {
        (self.gx.hypot(self.gy), self.gy.atan2(self.gx))
    }
}

pub fn area_centroid(poly: &[XY]) -> (f64, XY) {
    if poly.len() < 3 {
        return (0.0, poly.first().copied().unwrap_or([0.0, 0.0]));
    }
    let o = poly[0];
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 1..poly.len() - 1 {
        let (p, q) = ([poly[i][0] - o[0], poly[i][1] - o[1]], [poly[i + 1][0] - o[0], poly[i + 1][1] - o[1]]);
        let cr = p[0] * q[1] - q[0] * p[1];
        a += cr;
        cx += (p[0] + q[0]) * cr;
        cy += (p[1] + q[1]) * cr;
    }
    if a.abs() < 1e-300 {
        return (0.0, o);
    }
    (a / 2.0, [o[0] + cx / (3.0 * a), o[1] + cy / (3.0 * a)])
}

pub fn clip_half(poly: &[XY], eps: f64, g: impl Fn(XY) -> f64) -> Vec<XY> {
    let n = poly.len();
    if n < 3 {
        return Vec::new();
    }
    let v: Vec<f64> = poly.iter().map(|p| {
        let x = g(*p);
        if x.abs() <= eps { 0.0 } else { x }
    }).collect();
    let mut out = Vec::with_capacity(n + 2);
    for i in 0..n {
        let j = (i + 1) % n;
        let (p, q, a, b) = (poly[i], poly[j], v[i], v[j]);
        if a >= 0.0 {
            out.push(p);
        }
        if (a > 0.0 && b < 0.0) || (a < 0.0 && b > 0.0) {
            let t = a / (a - b);
            out.push([p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]);
        }
    }
    out
}

fn left_of(a: XY, b: XY) -> impl Fn(XY) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy).max(1e-300);
    move |p: XY| (dx * (p[1] - a[1]) - dy * (p[0] - a[0])) / len
}

fn ccw_edges(t: [XY; 3]) -> [(XY, XY); 3] {
    let [a, b, c] = t;
    let ccw = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]) >= 0.0;
    if ccw { [(a, b), (b, c), (c, a)] } else { [(a, c), (c, b), (b, a)] }
}

pub fn clip_to_triangle(poly: &[XY], t: [XY; 3], eps: f64) -> Vec<XY> {
    let mut out = poly.to_vec();
    for (a, b) in ccw_edges(t) {
        out = clip_half(&out, eps, left_of(a, b));
        if out.len() < 3 {
            return Vec::new();
        }
    }
    out
}

pub fn minus_triangle(poly: &[XY], t: [XY; 3], eps: f64, min_area: f64) -> Vec<Vec<XY>> {
    let mut rest = poly.to_vec();
    let mut out = Vec::new();
    for (a, b) in ccw_edges(t) {
        let side = left_of(a, b);
        let outside = clip_half(&rest, eps, |p| -side(p));
        if area_centroid(&outside).0.abs() > min_area {
            out.push(outside);
        }
        rest = clip_half(&rest, eps, &side);
        if area_centroid(&rest).0.abs() <= min_area {
            return out;
        }
    }
    out
}

fn xy3(t: [P3; 3]) -> [XY; 3] {
    t.map(|p| [p[0], p[1]])
}

impl Tin {
    pub fn corners(&self, t: usize) -> [P3; 3] {
        self.triangles[t].map(|i| self.points[i])
    }

    pub fn extent(&self) -> [f64; 4] {
        tin_bbox(self)
    }

    pub(crate) fn cell(&self) -> f64 {
        self.index.cell
    }

    pub fn triangles_near(&self, lo: XY, hi: XY) -> Vec<usize> {
        let ix = &self.index;
        let cell = |v: f64, o: f64, n: usize| (((v - o) / ix.cell).floor().max(0.0) as usize).min(n.saturating_sub(1));
        if hi[0] < ix.origin[0] || hi[1] < ix.origin[1] || lo[0] > ix.origin[0] + ix.cols as f64 * ix.cell || lo[1] > ix.origin[1] + ix.rows as f64 * ix.cell {
            return Vec::new();
        }
        let (c0, c1) = (cell(lo[0], ix.origin[0], ix.cols), cell(hi[0], ix.origin[0], ix.cols));
        let (r0, r1) = (cell(lo[1], ix.origin[1], ix.rows), cell(hi[1], ix.origin[1], ix.rows));
        let mut out: Vec<usize> = Vec::new();
        for r in r0..=r1 {
            for c in c0..=c1 {
                out.extend(ix.cells[r * ix.cols + c].iter().map(|t| *t as usize));
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

fn overlay_eps(a: &Tin, b: &Tin) -> (f64, f64) {
    let e = tin_bbox(a);
    let g = tin_bbox(b);
    let size = (e[2] - e[0]).max(e[3] - e[1]).max(g[2] - g[0]).max(g[3] - g[1]).max(1e-9);
    (size * 1e-11, size * size * 1e-16)
}

pub fn overlay(a: &Tin, b: &Tin, mut each: impl FnMut(&[XY], usize, usize)) {
    any_overlay(a, b, |piece, ta, tb| {
        each(piece, ta, tb);
        false
    });
}

pub(crate) fn overlap_within(footprint: &Tin, a: &Tin, b: &Tin) -> bool {
    let (eps, min_area) = overlay_eps(footprint, b);
    any_overlay(footprint, a, |piece, _, _| {
        let lo = [0, 1].map(|i| piece.iter().map(|p| p[i]).fold(f64::MAX, f64::min));
        let hi = [0, 1].map(|i| piece.iter().map(|p| p[i]).fold(f64::MIN, f64::max));
        b.triangles_near(lo, hi).into_iter().any(|i| {
            let common = clip_to_triangle(piece, xy3(b.corners(i)), eps);
            common.len() >= 3 && area_centroid(&common).0 > min_area
        })
    })
}

pub(crate) fn surfaces_overlap(a: &Tin, b: &Tin) -> bool {
    any_overlay(a, b, |_, _, _| true)
}

fn any_overlay(a: &Tin, b: &Tin, mut accept: impl FnMut(&[XY], usize, usize) -> bool) -> bool {
    let [ax, ay, ar, at] = a.extent();
    let [bx, by, br, bt] = b.extent();
    if ax >= br || bx >= ar || ay >= bt || by >= at {
        return false;
    }
    let (eps, min_area) = overlay_eps(a, b);
    for ta in 0..a.triangles.len() {
        let t = xy3(a.corners(ta));
        let poly: Vec<XY> = ccw_edges(t).iter().map(|e| e.0).collect();
        let lo = [t.iter().map(|p| p[0]).fold(f64::MAX, f64::min), t.iter().map(|p| p[1]).fold(f64::MAX, f64::min)];
        let hi = [t.iter().map(|p| p[0]).fold(f64::MIN, f64::max), t.iter().map(|p| p[1]).fold(f64::MIN, f64::max)];
        for tb in b.triangles_near(lo, hi) {
            let u = xy3(b.corners(tb));
            if u.iter().all(|p| p[0] < lo[0]) || u.iter().all(|p| p[0] > hi[0]) || u.iter().all(|p| p[1] < lo[1]) || u.iter().all(|p| p[1] > hi[1]) {
                continue;
            }
            let piece = clip_to_triangle(&poly, u, eps);
            if piece.len() >= 3 && area_centroid(&piece).0 > min_area && accept(&piece, ta, tb) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TinVolume {
    pub cut: f64,
    pub fill: f64,
    pub cut_area: f64,
    pub fill_area: f64,
    pub area: f64,
    pub design_area: f64,
}

impl TinVolume {
    pub fn net(&self) -> f64 {
        self.fill - self.cut
    }
}

pub fn overlay_difference(ground: &Tin, design: &Tin, mut each: impl FnMut(&[XY], &dyn Fn(XY) -> f64)) {
    overlay(design, ground, |poly, td, tg| {
        let (pd, pg) = (Plane::of(design.corners(td)), Plane::of(ground.corners(tg)));
        let d = move |p: XY| pd.z(p) - pg.z(p);
        each(poly, &d);
    });
}

pub fn volume_between(ground: &Tin, design: &Tin, f: f64) -> TinVolume {
    let mut v = TinVolume::default();
    let (eps, _) = overlay_eps(ground, design);
    let flat = 1e-4 * f;
    overlay_difference(ground, design, |poly, d| {
        let (a, _) = area_centroid(poly);
        v.area += a;
        for sign in [1.0, -1.0] {
            let part = clip_half(poly, eps, |p| sign * d(p));
            let (ap, c) = area_centroid(&part);
            if ap <= 0.0 {
                continue;
            }
            let mean = d(c);
            if sign * mean <= 0.0 {
                continue;
            }
            if sign > 0.0 {
                v.fill += ap * mean;
                if mean > flat {
                    v.fill_area += ap;
                }
            } else {
                v.cut -= ap * mean;
                if -mean > flat {
                    v.cut_area += ap;
                }
            }
        }
    });
    v.design_area = (0..design.triangles.len()).map(|t| area_centroid(&xy3(design.corners(t))).0.abs()).sum();
    let (f2, f3) = (f * f, f * f * f);
    TinVolume { cut: v.cut / f3, fill: v.fill / f3, cut_area: v.cut_area / f2, fill_area: v.fill_area / f2, area: v.area / f2, design_area: v.design_area / f2 }
}

pub fn level_tin(bbox: [f64; 4], z: f64) -> Option<Tin> {
    let pts = [[bbox[0], bbox[1], z], [bbox[2], bbox[1], z], [bbox[2], bbox[3], z], [bbox[0], bbox[3], z]];
    Tin::from_faces(&[[pts[0], pts[1], pts[2]], [pts[0], pts[2], pts[3]]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp() -> Tin {
        let mut pts = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                let (x, y) = (i as f64 * 10.0, j as f64 * 10.0);
                pts.push([x, y, x / 10.0]);
            }
        }
        Tin::build(&pts, 0.0, 1.0).unwrap()
    }

    #[test]
    fn tin_heights_and_contours() {
        let t = ramp();
        assert_eq!(t.triangles.len(), 32);
        assert!((t.height([12.5, 31.0]).unwrap() - 1.25).abs() < 1e-9);
        assert_eq!(t.height([-1.0, 5.0]), None);
        let c = t.contour(2.5);
        assert_eq!(c.len(), 1);
        assert!(!c[0].1);
        assert!(c[0].0.iter().all(|p| (p[0] - 25.0).abs() < 1e-9));
        let ys: Vec<f64> = c[0].0.iter().map(|p| p[1]).collect();
        assert!(ys.iter().cloned().fold(f64::MAX, f64::min) < 1e-9 && ys.iter().cloned().fold(f64::MIN, f64::max) > 40.0 - 1e-9);
        let b = t.boundary();
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].len(), 16);
    }

    #[test]
    fn a_hill_gives_closed_rings_and_faces_round_trip() {
        let mut pts = Vec::new();
        for i in -4..=4 {
            for j in -4..=4 {
                let (x, y) = (i as f64 * 5.0, j as f64 * 5.0);
                pts.push([x, y, 10.0 - (x * x + y * y).sqrt() / 5.0]);
            }
        }
        let t = Tin::build(&pts, 0.0, 1.0).unwrap();
        let rings = t.contour(8.0);
        assert_eq!(rings.len(), 1);
        assert!(rings[0].1, "a contour around a hill top is closed");
        let faces: Vec<[P3; 3]> = t.triangles.iter().map(|tr| tr.map(|i| t.points[i])).collect();
        let again = Tin::from_faces(&faces).unwrap();
        assert_eq!(again.triangles.len(), t.triangles.len());
        assert_eq!(again.points.len(), t.points.len());
        assert!((again.height([1.0, 2.0]).unwrap() - t.height([1.0, 2.0]).unwrap()).abs() < 1e-9);
    }

    #[test]
    fn earthwork_on_a_ramp() {
        let t = ramp();
        let w = earthwork([0.0, 0.0, 40.0, 40.0], 0.5, 1.0, |p| t.height(p), |_| Some(2.0));
        assert!((w.cut - 800.0).abs() < 1.0 && (w.fill - 800.0).abs() < 1.0, "{w:?}");
        assert!((w.cut_area - 800.0).abs() < 1.0);
        assert_eq!(m3(1234567.4), tr("1.234.567", "1,234,567"));
    }

    #[test]
    fn long_edges_are_dropped() {
        let mut pts = Vec::new();
        for i in 0..6 {
            pts.push([i as f64 * 10.0, 0.0, 0.0]);
            pts.push([i as f64 * 10.0, 10.0, 0.0]);
            pts.push([0.0, i as f64 * 10.0, 0.0]);
            pts.push([10.0, i as f64 * 10.0, 0.0]);
        }
        let all = Tin::build(&pts, 0.0, 1.0).unwrap();
        let cut = Tin::build(&pts, 15.0, 1.0).unwrap();
        assert!(cut.triangles.len() < all.triangles.len());
        assert_eq!(cut.height([40.0, 40.0]), None);
    }

    fn grid_tin(x0: f64, y0: f64, n: usize, step: f64, h: impl Fn(f64, f64) -> f64) -> Tin {
        let mut pts = Vec::new();
        for i in 0..=n {
            for j in 0..=n {
                let (x, y) = (x0 + i as f64 * step, y0 + j as f64 * step);
                pts.push([x, y, h(x, y)]);
            }
        }
        Tin::build(&pts, 0.0, 1.0).unwrap()
    }

    #[test]
    fn tin_volume_of_a_box() {
        let ground = grid_tin(0.0, 0.0, 7, 20.0 / 7.0, |_, _| 0.0);
        let design = grid_tin(5.0, 5.0, 3, 10.0 / 3.0, |_, _| 2.0);
        let v = volume_between(&ground, &design, 1.0);
        assert!((v.fill - 200.0).abs() < 1e-6 && v.cut.abs() < 1e-9, "{v:?}");
        assert!((v.fill_area - 100.0).abs() < 1e-6 && (v.area - 100.0).abs() < 1e-6 && v.cut_area == 0.0);
        let pit = grid_tin(5.0, 5.0, 3, 10.0 / 3.0, |_, _| -1.5);
        let v = volume_between(&ground, &pit, 1.0);
        assert!((v.cut - 150.0).abs() < 1e-6 && v.fill.abs() < 1e-9, "{v:?}");
        let g = grid_tin(0.0, 0.0, 7, 20_000.0 / 7.0, |_, _| 0.0);
        let d = grid_tin(5000.0, 5000.0, 3, 10_000.0 / 3.0, |_, _| 2000.0);
        let v = volume_between(&g, &d, 1000.0);
        assert!((v.fill - 200.0).abs() < 1e-6 && (v.fill_area - 100.0).abs() < 1e-6, "{v:?}");
        let off = grid_tin(15.0, 5.0, 3, 10.0 / 3.0, |_, _| 2.0);
        let v = volume_between(&ground, &off, 1.0);
        assert!((v.fill - 100.0).abs() < 1e-6 && (v.area - 50.0).abs() < 1e-6 && (v.design_area - 100.0).abs() < 1e-6, "{v:?}");
    }

    #[test]
    fn tin_volume_of_a_pyramid() {
        let (x0, y0) = (104_000.0, 425_000.0);
        let c = [[x0, y0, 0.0], [x0 + 12.0, y0, 0.0], [x0 + 12.0, y0 + 12.0, 0.0], [x0, y0 + 12.0, 0.0]];
        let apex = [x0 + 6.0, y0 + 6.0, 3.0];
        let faces: Vec<[P3; 3]> = (0..4).map(|i| [c[i], c[(i + 1) % 4], apex]).collect();
        let pyramid = Tin::from_faces(&faces).unwrap();
        let ground = grid_tin(x0 - 1.0, y0 - 1.0, 5, 14.0 / 5.0, |_, _| 0.0);
        let v = volume_between(&ground, &pyramid, 1.0);
        assert!((v.fill - 144.0).abs() < 1e-6 && v.cut.abs() < 1e-9, "{v:?}");
        let w = earthwork(pyramid.extent(), 0.5, 1.0, |p| ground.height(p), |p| pyramid.height(p));
        assert!((w.fill - 144.0).abs() < 2.0 && (w.fill - 144.0).abs() > 1e-6, "{w:?}");
    }

    #[test]
    fn tin_volume_of_a_tilted_plane() {
        let ground = ramp();
        let level = level_tin(ground.extent(), 2.0).unwrap();
        let v = volume_between(&ground, &level, 1.0);
        assert!((v.cut - 800.0).abs() < 1e-6 && (v.fill - 800.0).abs() < 1e-6, "{v:?}");
        assert!((v.cut_area - 800.0).abs() < 1e-6 && (v.fill_area - 800.0).abs() < 1e-6, "{v:?}");
        let plane = |x: f64, y: f64| 0.3 * x - 0.2 * y + 5.0;
        let a = grid_tin(0.0, 0.0, 6, 10.0 / 6.0, plane);
        let mut pts = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        for k in 0..40 {
            let t = k as f64;
            pts.push([(t * 7.31).rem_euclid(10.0), (t * 3.77 + 1.3).rem_euclid(10.0)]);
        }
        let b = Tin::build(&pts.iter().map(|p| [p[0], p[1], plane(p[0], p[1])]).collect::<Vec<_>>(), 0.0, 1.0).unwrap();
        let v = volume_between(&a, &b, 1.0);
        assert!(v.cut < 1e-9 && v.fill < 1e-9 && (v.area - 100.0).abs() < 1e-6, "{v:?}");
        let c = grid_tin(0.0, 0.0, 3, 10.0 / 3.0, |x, y| plane(x, y) + 0.1 * x);
        let v = volume_between(&b, &c, 1.0);
        assert!((v.fill - 50.0).abs() < 1e-6 && v.cut < 1e-9, "{v:?}");
    }

    #[test]
    fn convex_pieces() {
        let square = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];
        let tri = [[0.0, 0.0], [2.0, 0.0], [0.0, 2.0]];
        assert!((area_centroid(&clip_to_triangle(&square, tri, 1e-12)).0 - 2.0).abs() < 1e-12);
        let rest = minus_triangle(&square, tri, 1e-12, 1e-12);
        assert!((rest.iter().map(|p| area_centroid(p).0).sum::<f64>() - 2.0).abs() < 1e-12);
        let beside = [[2.0, 0.0], [4.0, 0.0], [2.0, 2.0]];
        let rest = minus_triangle(&square, beside, 1e-12, 1e-12);
        assert_eq!(rest.len(), 1);
        assert!((area_centroid(&rest[0]).0 - 4.0).abs() < 1e-12);
        let p = Plane::of([[1.0, 1.0, 1.0], [3.0, 1.0, 2.0], [1.0, 5.0, 3.0]]);
        assert!((p.z([3.0, 5.0]) - 4.0).abs() < 1e-12);
    }
}
