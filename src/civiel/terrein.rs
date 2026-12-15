//! Terrain (Road "Terrain"): a TIN from survey points, 3D lines or AHN,
//! drawn as 3D faces on OG-TRIANGULATIE; contours and the boundary from it.
//! Coordinates and heights of a `Tin` are drawing units.

use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{Face3D, Polyline3D};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use super::heights::{HeightReference, HeightReferences};
use super::levering::Delivery;
use super::{record, v3, Ctx, Out};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::nlcs::Element;

pub type P3 = [f64; 3];

#[derive(Clone)]
pub struct Tin {
    pub points: Vec<P3>,
    /// Counter-clockwise vertex indices.
    pub triangles: Vec<[usize; 3]>,
    pub(crate) reference: HeightReference,
    index: Index,
}

/// Triangles per cell of a uniform grid, for height lookups.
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

fn area2(a: P3, b: P3, c: P3) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

impl Tin {
    fn assemble(points: Vec<P3>, mut triangles: Vec<[usize; 3]>) -> Tin {
        for t in triangles.iter_mut() {
            if area2(points[t[0]], points[t[1]], points[t[2]]) < 0.0 {
                t.swap(1, 2);
            }
        }
        let index = Index::build(&points, &triangles);
        Tin { points, triangles, reference: HeightReference::default(), index }
    }

    /// Delaunay triangulation of the points; triangles with an edge longer
    /// than `max_edge` (drawing units, 0 = no limit) are left out, like
    /// Road's MaxLength, so a concave site keeps its shape.
    pub fn build(points: &[P3], max_edge: f64) -> Result<Tin, String> {
        // Equal positions: keep the first.
        let mut seen = HashSet::new();
        let pts: Vec<P3> = points.iter().copied().filter(|p| seen.insert(((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64))).collect();
        if pts.len() < 3 {
            return Err(format!("een terrein heeft minstens drie punten met een hoogte nodig ({} gevonden)", pts.len()));
        }
        // Around the centre: Delaunay on large RD numbers loses precision.
        let c = [pts.iter().map(|p| p[0]).sum::<f64>() / pts.len() as f64, pts.iter().map(|p| p[1]).sum::<f64>() / pts.len() as f64];
        let d: Vec<delaunator::Point> = pts.iter().map(|p| delaunator::Point { x: p[0] - c[0], y: p[1] - c[1] }).collect();
        let tri = delaunator::triangulate(&d);
        let mut triangles = Vec::with_capacity(tri.triangles.len() / 3);
        for t in tri.triangles.chunks_exact(3) {
            let (a, b, cc) = (pts[t[0]], pts[t[1]], pts[t[2]]);
            if area2(a, b, cc).abs() < 1e-12 {
                continue;
            }
            if max_edge > 0.0 {
                let long = [(a, b), (b, cc), (cc, a)].iter().any(|(p, q)| (q[0] - p[0]).hypot(q[1] - p[1]) > max_edge);
                if long {
                    continue;
                }
            }
            triangles.push([t[0], t[1], t[2]]);
        }
        if triangles.is_empty() {
            return Err("geen driehoeken: liggen de punten op één lijn, of is de maximale ribbe te kort?".into());
        }
        Ok(Tin::assemble(pts, triangles))
    }

    /// A TIN from 3D faces: shared corners become shared vertices again.
    pub fn from_faces(faces: &[[P3; 3]]) -> Option<Tin> {
        Self::from_faces_kept(faces).map(|(tin, _)| tin)
    }

    /// [`Tin::from_faces`], and for each triangle the face it came from.
    pub(crate) fn from_faces_kept(faces: &[[P3; 3]]) -> Option<(Tin, Vec<usize>)> {
        let mut points = Vec::new();
        let mut ids: HashMap<(i64, i64, i64), usize> = HashMap::new();
        let mut triangles = Vec::with_capacity(faces.len());
        let mut kept = Vec::with_capacity(faces.len());
        for (i, f) in faces.iter().enumerate() {
            let t = f.map(|p| {
                let key = ((p[0] * 1000.0).round() as i64, (p[1] * 1000.0).round() as i64, (p[2] * 1000.0).round() as i64);
                *ids.entry(key).or_insert_with(|| {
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

    /// Keep a missing terrain distinct from a conflict. Only the former
    /// permits a caller to fall back to another source of ground heights.
    pub(crate) fn read<'a>(entities: impl Iterator<Item = &'a EntityType>) -> Result<Option<Tin>, String> {
        let mut references = HeightReferences::default();
        let mut faces = Vec::new();
        for e in entities {
            let triangles = triangles_of(e);
            if !triangles.is_empty() {
                references.include(e);
                faces.extend(triangles);
            }
        }
        let reference = references.for_calculation()?;
        Ok(Tin::from_faces(&faces).map(|mut tin| {
            tin.reference = reference;
            tin
        }))
    }

    /// The selected faces as one surface, unchecked: for a design the
    /// designer picks.
    pub fn from_document_with(doc: &CadDocument, only: &HashSet<Handle>) -> Result<Option<Tin>, String> {
        Self::read(doc.model_space_entities().filter(|e| only.contains(&e.common().handle)))
    }

    /// Two independently referenced surfaces must agree before one is
    /// subtracted from the other. A design level has no separate datum.
    pub(super) fn check_against(&self, other: &Tin) -> Result<(), String> {
        self.reference.check_against(&other.reference)
    }

    /// The design surface: the faces on the OG-TRIANGULATIE layers of
    /// status N, joined. Designs may overlap (a corridor through a
    /// grading); the existing ground is read through [`super::levering`].
    pub fn design(doc: &CadDocument) -> Result<Option<Tin>, String> {
        Self::read(doc.model_space_entities().filter(|e| terrain_status(e) == Some('N')))
    }

    /// Height (drawing units) at a point, linear in its triangle.
    pub fn height(&self, p: XY) -> Option<f64> {
        self.at(p).map(|(_, z)| z)
    }

    /// The triangle that gives the height at a point (the first one on an
    /// edge they share), and that height.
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

    /// Contours at `level` (drawing units): every triangle that the level
    /// crosses gives a segment between two of its edges; segments sharing an
    /// edge are chained. Closed rings come back closed.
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
        // Walk from `start` over edge `from` through unused segments.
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
        // Open lines start at an edge on the TIN border (one segment).
        for i in 0..segments.len() {
            if used[i] {
                continue;
            }
            if let Some(&start) = segments[i].iter().find(|e| by_edge[*e].len() == 1) {
                let (chain, _) = walk(i, start, &mut used);
                out.push((chain.into_iter().map(at).collect(), false));
            }
        }
        // What is left are rings.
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

    /// The outline: edges of one triangle only, chained into rings (the
    /// outer border and holes).
    pub fn boundary(&self) -> Vec<Vec<P3>> {
        let mut count: HashMap<(usize, usize), usize> = HashMap::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                *count.entry(if a < b { (a, b) } else { (b, a) }).or_default() += 1;
            }
        }
        let mut next: HashMap<usize, usize> = HashMap::new();
        for t in &self.triangles {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                if count[&(a.min(b), a.max(b))] == 1 {
                    next.insert(a, b);
                }
            }
        }
        let mut rings = Vec::new();
        let mut done = HashSet::new();
        let mut starts: Vec<usize> = next.keys().copied().collect();
        starts.sort();
        for s in starts {
            if done.contains(&s) {
                continue;
            }
            let mut ring = Vec::new();
            let mut v = s;
            while done.insert(v) {
                ring.push(self.points[v]);
                match next.get(&v) {
                    Some(n) => v = *n,
                    None => break,
                }
            }
            if ring.len() >= 3 {
                rings.push(ring);
            }
        }
        rings
    }
}

/// Triangles of a mesh (MESH entity): every face fanned from its first corner.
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

/// The triangles of a terrain entity: 3D faces and meshes.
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

/// Points with a height from the selected entities: points, 3D polylines,
/// lines and polylines at an elevation (contour lines), 3D faces.
pub fn points_from(doc: &CadDocument, selection: &HashSet<Handle>) -> Vec<P3> {
    let f = crate::gis::site::unit_factor_for_insunits(doc.header.insertion_units as i64);
    points_from_in(doc, selection, f, &mut HeightReferences::default())
}

fn points_from_in(doc: &CadDocument, selection: &HashSet<Handle>, f: f64, references: &mut HeightReferences) -> Vec<P3> {
    let mut out = Vec::new();
    for e in doc.model_space_entities() {
        if !selection.contains(&e.common().handle) {
            continue;
        }
        let before = out.len();
        match e {
            EntityType::Point(_) => {
                if let Some(p) = crate::object_data::DrawingPoint::read(e) {
                    if let Some(z) = p.height_drawing(f) {
                        out.push([p.xy[0], p.xy[1], z]);
                    }
                }
            }
            EntityType::Polyline3D(p) => out.extend(p.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z])),
            EntityType::LwPolyline(l) if l.elevation != 0.0 => out.extend(l.vertices.iter().map(|v| [v.location.x, v.location.y, l.elevation])),
            EntityType::Line(l) if l.start.z != 0.0 || l.end.z != 0.0 => {
                if super::landmeten::is_cross(e) {
                    continue;
                }
                out.push([l.start.x, l.start.y, l.start.z]);
                out.push([l.end.x, l.end.y, l.end.z]);
            }
            EntityType::Face3D(f) => {
                for v in [&f.first_corner, &f.second_corner, &f.third_corner, &f.fourth_corner] {
                    out.push([v.x, v.y, v.z]);
                }
            }
            _ => {}
        }
        if out.len() > before {
            references.include(e);
        }
    }
    out
}

/// More than this many triangles makes the drawing slow: ask for a coarser grid.
const MAX_TRIANGLES: usize = 120_000;

static TERRAINS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn next_name() -> String {
    format!("Terrein {}", TERRAINS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
}

/// A TIN as 3D faces on OG-TRIANGULATIE and its outline on OG-GRENS; the
/// object data sits on the first face and the outline. Returns the face layer.
pub fn draw(ctx: &Ctx, tin: &Tin, name: &str, source: &str, max_edge_m: f64, place: &[(&'static str, String)], out: &mut Out) -> Result<(crate::nlcs::LayerSpec, usize), String> {
    draw_referenced(ctx, tin, name, source, max_edge_m, &tin.reference, place, out).map(|(spec, meshes, _)| (spec, meshes))
}

/// `place`: its place in the existing ground and its origin
/// ([`super::levering::Placement::stamp`]). Also returns the terrain ID it
/// wrote: its meshes are known by it once written.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_referenced(
    ctx: &Ctx, tin: &Tin, name: &str, source: &str, max_edge_m: f64, reference: &HeightReference, place: &[(&'static str, String)], out: &mut Out,
) -> Result<(crate::nlcs::LayerSpec, usize, String), String> {
    // A basename, a surface name and equal vertex counts do not identify a
    // delivery. Every tile and boundary gets this same ID.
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
    // One mesh (a few for big terrains), not a face per triangle.
    let mut m = super::model3d::MeshBuilder::default();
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
        let mut e = EntityType::Polyline3D(p);
        let cm = e.common_mut();
        cm.layer = border.name.clone();
        cm.color = ocs_plugin_api::host::codec::Color::ByLayer;
        cm.extended_data.add_record(d.clone());
        out.put(&border, [e]);
    }
    Ok((faces, meshes, id))
}

/// What a TIN is made of.
#[derive(Clone, Debug, PartialEq)]
pub enum TinSource {
    /// The selection, or AHN when nothing is selected.
    Auto,
    Ahn,
    Selection,
    /// The survey points (OG-HOOGTEPUNT) and breaklines (OG-BREUKLIJN) of the drawing.
    Points,
    /// Everything with a height on one layer.
    Layer(String),
    /// The ground points of a point cloud: AHN or a file (BRON=PUNTENWOLK).
    Puntenwolk(super::puntenwolk::TinVraag),
}

/// `CIV_TIN`: a terrain on OG-TRIANGULATIE (status from the settings: B for
/// the existing ground, N for a design).
/// `choice` places it in the existing ground: by default, above or under
/// a delivery, or as the revision that replaces one, in the same undo step.
pub fn create(opt: &super::CivielOptions, source: TinSource, choice: &super::levering::Choice, progress: &dyn Fn(String)) -> Result<String, String> {
    if let TinSource::Puntenwolk(v) = &source {
        return super::puntenwolk::create_tin(opt, v, choice, progress);
    }
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = if source == TinSource::Ahn { ocs_plugin_api::host::codec::CadDocument::new() } else { super::document(&["punten"], &[])? };
    let mut sel: HashSet<Handle> = match &source {
        TinSource::Auto | TinSource::Selection => crate::bridge::selection().unwrap_or_default().into_iter().collect(),
        TinSource::Ahn | TinSource::Puntenwolk(_) => HashSet::new(),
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
    if sel.is_empty() && matches!(source, TinSource::Selection | TinSource::Points | TinSource::Layer(_)) {
        return Err(match source {
            TinSource::Points => "geen meetpunten (OG-HOOGTEPUNT) of breuklijnen in de tekening".into(),
            TinSource::Layer(n) => format!("niets op laag {n}"),
            _ => "niets geselecteerd".into(),
        });
    }
    if source == TinSource::Ahn {
        sel.clear();
    }
    let (points, source, provider, vertical) = if sel.is_empty() {
        let bron = super::hoogtebron(&ctx)?;
        progress(format!("{} ophalen…", bron.label()));
        let pts = bron.grid_points(&ctx, opt.ahn_spacing.max(0.5), progress)?;
        (pts, format!("{} om de {} m", bron.label(), opt.ahn_spacing), Some((bron.src.short(), bron.attribution())), bron.reference())
    } else {
        let mut references = HeightReferences::default();
        let points = points_from_in(&doc, &sel, ctx.f, &mut references);
        let reference = references.for_calculation().map_err(|why| format!("{why}. {}", crate::lang::tr(
            "Selecteer punten met dezelfde hoogtereferentie.", "Select points with a common height reference.",
        )))?;
        (points, format!("{} geselecteerde elementen", sel.len()), None, reference)
    };
    progress(format!("Driehoeken maken van {} punten…", points.len()));
    let max_edge = if sel.is_empty() { opt.ahn_spacing * 3.0 } else { opt.max_edge } * ctx.f;
    let tin = Tin::build(&points, max_edge)?;
    if tin.triangles.len() > MAX_TRIANGLES {
        return Err(format!("{} driehoeken is te veel voor de tekening; kies een grotere puntafstand of een kleiner gebied", tin.triangles.len()));
    }
    // Fetched from a source of the catalogue: a model; else measured.
    use super::levering::{Origin, Placement};
    let origin = if provider.is_some() { Origin::Model } else { Origin::Survey };
    let placement = Placement::plan(choice, opt.nlcs.status, origin, &[(&tin, Default::default())])?;
    let name = next_name();
    let mut out = Out::default();
    let (faces, meshes, _) = draw_referenced(&ctx, &tin, &name, &source, max_edge / ctx.f, &vertical, &placement.stamp(0), &mut out)?;
    let (zmin, zmax) = tin.range();
    super::api::note("terrein", name.clone());
    super::api::note("driehoeken", tin.triangles.len());
    super::api::note("punten", tin.points.len());
    super::api::note("laag", faces.name.clone());
    super::api::note("hoogte_min", zmin / ctx.f);
    super::api::note("hoogte_max", zmax / ctx.f);
    progress("Terrein tekenen…".into());
    // From AHN (or Terrain Tiles) in that source's layer group (#143). One
    // undo step with the drawing's index and the group.
    let status = faces.name.chars().next().unwrap_or('B').to_string();
    let handles = crate::bridge::with_import_undo(&name, || {
        let handles = match provider {
            Some((group, _)) => out.write_from(&name, group)?,
            None => out.write_handles(&name)?,
        };
        let new = &handles[..meshes.min(handles.len())];
        crate::bridge::index_add("tin", &status, new, false);
        let replaced = placement.apply(&name, new)?;
        Ok((handles, replaced))
    })?;
    let (handles, replaced) = handles;
    let written = handles.len();
    if let Some((_, attribution)) = provider {
        crate::bridge::note_source(attribution);
    }
    Ok(format!(
        "{name}: {} punten, {} driehoeken, {} tot {} m ({source}) — {written} elementen op {}.{}",
        tin.points.len(),
        tin.triangles.len(),
        nap(zmin / ctx.f, 2),
        nap(zmax / ctx.f, 2),
        faces.name,
        placement.report(replaced, &handles[..meshes.min(handles.len())]),
    ))
}

/// `CIV_CONTOURS`: contours of the selected faces, or of the TIN on
/// the triangulation layers.
/// Which surface a command works on: the selected faces (else the existing
/// ground), or the faces of one drawing status (B bestaand, N nieuw).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    Auto,
    Status(char),
}

pub(crate) fn terrain_status(e: &EntityType) -> Option<char> {
    let layer = &e.common().layer;
    let (prefix, _) = layer.split_once('-')?;
    if prefix.len() == 1 && layer.contains("-OG-TRIANGULATIE-") { prefix.chars().next() } else { None }
}

fn selected_faces(doc: &CadDocument) -> HashSet<Handle> {
    let sel: HashSet<Handle> = crate::bridge::selection().unwrap_or_default().into_iter().collect();
    doc.model_space_entities()
        .filter(|e| matches!(e, EntityType::Face3D(_) | EntityType::Mesh(_)) && sel.contains(&e.common().handle))
        .map(|e| e.common().handle)
        .collect()
}

/// Which terrain a tool worked on: the status of its surface, and the
/// faces a selection chose (sorted; empty for the whole surface). A tool
/// run again on the same subject replaces its result; on another, its
/// result stays beside it.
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

    /// A short name for keys and layer names: the status (`B`), with a
    /// selection a hash of its faces (`B-3F09A2`).
    pub fn tag(&self) -> String {
        if self.faces.is_empty() {
            return self.status.to_string();
        }
        // FNV-1a over the handles: the same faces, the same tag.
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

/// The whole terrain a tool works on: the selected faces (on any layer),
/// else the current existing ground, else the other terrains (a design,
/// status T) but never a superseded one; with `OPPERVLAK=`,
/// the selected faces of that status, else all of it. As one surface, the
/// delivery on top counting where they overlap. With it, what it says
/// about the deliveries when several show, and which subject it is.
/// Different height references among them stop the tool.
pub(super) fn surface_tin(doc: &CadDocument, which: Surface) -> Result<Option<(Tin, String, Subject)>, String> {
    use super::levering::{surface, Composite, Scope};
    let checked = |c: Option<Composite>, subject: Subject| -> Result<Option<(Tin, String, Subject)>, String> {
        let Some(mut c) = c else { return Ok(None) };
        c.check_all()?;
        let said = c.said();
        Ok(Some((c.tin, said, subject)))
    };
    let design = || -> Result<Option<(Tin, String, Subject)>, String> { Ok(Tin::design(doc)?.map(|t| (t, String::new(), Subject::of('N', [])))) };
    let faces = selected_faces(doc);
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
                // The status the selected faces share; else read as existing.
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
                    // The status they share (a design, N); else read as a design.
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

pub fn contours(opt: &super::CivielOptions, which: Surface, progress: &dyn Fn(String)) -> Result<String, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    let doc = super::document(&["tin"], &[])?;
    let (tin, said, _) = surface_tin(&doc, which)?.ok_or("geen terrein: maak eerst een TIN (Oppervlak → TIN maken) of selecteer 3D-vlakken")?;
    let (lo, hi) = tin.range();
    let (lo, hi) = (lo / ctx.f, hi / ctx.f);
    let interval = opt.interval.max(0.01);
    let levels = crate::gis::ahn::levels((lo, hi), interval);
    if levels.len() > 2000 {
        return Err(format!("{} hoogtelijnen is te veel: kies een groter interval", levels.len()));
    }
    progress(format!("{} hoogtelijnen berekenen…", levels.len()));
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
        let d = record(&[("bron", "TIN".into()), ("hoogte", format!("{level:.3}")), ("interval", format!("{interval}"))]);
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
        return Err(format!("geen hoogtelijnen met interval {interval} m (hoogteverschil {:.2} m)", hi - lo));
    }
    let written = out.write("Hoogtelijnen terrein")?;
    Ok(format!("{count} hoogtelijnen van het terrein ({} driehoeken){said}, {} tot {} m om de {} m — {written} elementen.", tin.triangles.len(), nap(lo, 2), nap(hi, 2), interval))
}

pub(crate) const TERRAIN_ID: &str = "oi.terrain.v1.id";

/// A large TIN can span several meshes. COPY duplicates their entire
/// record, including the delivery ID. A mesh with an identity
/// ([`crate::identity`]) is a tile of the object it names: the delivery, or
/// one copy of it, however its tiles were copied. For meshes from before
/// identities: handles only grow, so the first tiles that add up to the
/// recorded total are the delivery itself. A later complete set is one
/// copy. Anything else stays a separate mesh. No drawing metadata is
/// rewritten.
pub(crate) struct TerrainGroups {
    copies: HashMap<Handle, String>,
    /// The object of each mesh with an identity.
    objects: HashMap<Handle, uuid::Uuid>,
}

impl TerrainGroups {
    pub(crate) fn new(doc: &CadDocument) -> Self {
        let ids = crate::identity::Identities::read(doc, uuid::Uuid::nil());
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

    /// The delivery, or copy of it, a mesh is a tile of.
    pub(crate) fn key(&self, e: &EntityType) -> String {
        match self.objects.get(&e.common().handle) {
            Some(object) => format!("{}\u{1f}{object}", super::uitwisseling::record_key(e)),
            None => self.counted(e),
        }
    }

    /// [`Self::key`] by the triangle count alone, as for meshes from before
    /// identities: what the IFC export groups by before it tells objects
    /// apart itself, so a tile it has stamped groups as before.
    pub(crate) fn counted(&self, e: &EntityType) -> String {
        self.copies.get(&e.common().handle).cloned().unwrap_or_else(|| super::uitwisseling::record_key(e))
    }

    /// The delivery of a triangulated mesh or face, as `deliveries` groups it.
    /// Faces without object data are one delivery per layer: faces of
    /// another status, or on another layer, are another terrain. What the
    /// order writes on them (their place, their successor) keeps them so.
    /// A superseded one has the identity it got when it was replaced: two
    /// replaced from one layer stay two on the V layer.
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
        // In the order they were read: the oldest first.
        out.sort_by_key(|d| u64::from(d.first));
        Ok(out)
    }
}

/// Only neighbouring tiles can be joined without making an implicit
/// choice between surveys. Shared edges and corners have no plan area.
/// The declarations of every joined survey are returned, unchecked: a
/// system named on one side can be linked to its datum by the other.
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
            // A volume cannot count the same area twice, even at equal
            // heights; designs have no order to decide which counts.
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

/// Two selected surveys compared with each other.
pub(super) struct Pair {
    /// The ground's first face (hex), and its name.
    pub ground: String,
    pub ground_name: String,
    /// The ground is the superseded one, not the lower in the order.
    pub superseded: bool,
    pub design_name: String,
}

/// Two selected surveys: say which one is the ground, which the design,
/// why, and how to swap.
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

/// What the existing ground is compared with.
pub(super) enum Against {
    /// The selection, else the design surface (N), else nothing.
    Selection,
    /// A surface made by the command itself, e.g. the combined gradings.
    Surface(Tin),
    /// No surface: a level.
    Level,
}

pub(super) struct Comparison {
    pub ground: Tin,
    pub design: Option<Tin>,
    pub selected: bool,
    /// Two existing surveys: which one served as the ground.
    pub order: Option<Pair>,
    /// The deliveries of the existing ground in order, when several show:
    /// ` (bestaand maaiveld: A boven B)`.
    pub said: String,
    pub ground_faces: Option<Vec<Handle>>,
    pub design_faces: Option<Vec<Handle>>,
}

/// A selection can narrow either side of B against N. Two imported
/// deliveries can both be on B, or one replaced the other. `GROND=` names
/// the ground then. Without it the superseded one of two selected
/// deliveries is the ground, else the lower in the order, and a single
/// selected delivery is compared against the ones left unselected. The
/// ground side is the existing ground as one surface: where deliveries
/// overlap, the one on top counts.
/// Agreement of the height references is checked here, over the
/// declarations of every contributing survey.
pub(super) fn volume_surfaces(doc: &CadDocument, against: Against, ground: Option<Handle>) -> Result<Comparison, String> {
    use crate::lang::tr;
    let auto = matches!(against, Against::Selection);
    let picked = if auto { selected_faces(doc) } else { HashSet::new() };
    let groups = TerrainGroups::new(doc);
    let face = |e: &&EntityType| matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_));
    // Older terrains have no delivery ID: only their selected faces count.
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
    // A superseded survey is existing ground that was replaced: selected,
    // it takes part in a pair like a current one.
    let (mut base, mut design): (Vec<_>, Vec<_>) = doc.model_space_entities()
        .filter(|e| face(e) && chosen(e))
        .partition(|e| terrain_status(e) == Some('B') || super::levering::superseded_by(e).is_some());
    let existing = || doc.model_space_entities().filter(|e| terrain_status(e) == Some('B'));
    // Two selected surveys of the same ground, and nothing else selected: a
    // volume between them, whatever design lies elsewhere. The ground: the
    // superseded one, else the lower in the order.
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
        .ok_or("geen bestaand terrein (B-…-OG-TRIANGULATIE): maak eerst een TIN")?;
    // Both sides agree, so the common reference describes either.
    references.extend(&design_refs.unwrap_or_default());
    let reference = references.for_calculation()?;
    ground.reference = reference.clone();
    if let Some(d) = design.as_mut() {
        d.reference = reference;
    }
    Ok(Comparison { ground, design, selected, order, said, ground_faces, design_faces })
}

/// A filled quadrilateral in plan (SOLID) on `layer`.
pub(super) fn solid(pts: [XY; 4], layer: &str) -> EntityType {
    use ocs_plugin_api::host::codec::entities::Solid;
    // SOLID corners run 1-2-4-3: the third is opposite the second.
    let mut e = EntityType::Solid(Solid::new(v3(pts[0], 0.0), v3(pts[1], 0.0), v3(pts[3], 0.0), v3(pts[2], 0.0)));
    let c = e.common_mut();
    c.layer = layer.to_string();
    c.color = ocs_plugin_api::host::codec::Color::ByLayer;
    e
}

/// Cut and fill on a grid: volumes (m³) and areas (m²).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Earthwork {
    pub cut: f64,
    pub fill: f64,
    pub cut_area: f64,
    pub fill_area: f64,
}

/// Earthwork between a design and the existing ground on a grid of `cell`
/// (drawing units); heights in drawing units, results in metres.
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

fn tin_bbox(t: &Tin) -> [f64; 4] {
    t.points.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

pub fn m3(v: f64) -> String {
    let s = format!("{:.0}", v);
    let digits: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, c) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(*c);
    }
    out
}

/// `CIV_VOLUME`: cut and fill between the selected 3D faces (design) and the
/// TIN on the triangulation layers, or between that TIN and the level of the
/// settings when nothing is selected. Drawn as cut (GW-ONTGRAVINGSVAK-WERK)
/// and fill (GW-OPHOGING-WERK) areas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Design {
    /// The selected faces, else the design surface (status N), else the level.
    Auto,
    Level,
}

pub fn volume(opt: &super::CivielOptions, design: Design, ground: Option<Handle>, progress: &dyn Fn(String)) -> Result<String, String> {
    let opt = opt.clone();
    let ctx = Ctx::new(&opt)?;
    // A named ground need not be indexed or selected.
    let doc = super::document(&["tin"], ground.as_slice())?;
    let against = if design == Design::Auto { Against::Selection } else { Against::Level };
    let Comparison { ground, design: picked, selected, order, said, .. } = volume_surfaces(&doc, against, ground)?;
    let f = ctx.f;
    let level = opt.level * f;
    let what = if picked.is_some() {
        match &order {
            Some(pair) => pair_label(pair),
            None => if selected { "ontwerp (selectie) t.o.v. terrein" } else { "ontwerpoppervlak (N) t.o.v. bestaand terrein (B)" }.to_string(),
        }
    } else {
        format!("terrein t.o.v. peil {} m", nap(opt.level, 2))
    } + &said;
    let bbox = match &picked {
        Some(d) => tin_bbox(d),
        None => tin_bbox(&ground),
    };
    let cell = opt.volume_cell.max(0.1) * f;
    let cells = ((bbox[2] - bbox[0]) / cell) * ((bbox[3] - bbox[1]) / cell);
    if cells > 4.0e6 {
        return Err(format!("{cells:.0} rastercellen is te veel: kies een grotere cel dan {} m", opt.volume_cell));
    }
    progress("Grondverzet berekenen…".into());
    let design_at = |p: XY| match &picked {
        Some(d) => d.height(p),
        None => Some(level),
    };
    let w = earthwork(bbox, cell, f, |p| ground.height(p), design_at);
    // The map: runs of cut or fill per row on a coarser grid.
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
        format!("Grondverzet — {what}"),
        format!("Afgraven {} m³ over {} m²", m3(w.cut), m3(w.cut_area)),
        format!("Ophogen {} m³ over {} m²", m3(w.fill), m3(w.fill_area)),
        format!("Netto {} {} m³ · raster {} m", if w.fill >= w.cut { "tekort" } else { "overschot" }, m3((w.fill - w.cut).abs()), opt.volume_cell),
    ];
    for (i, l) in lines.iter().enumerate() {
        let mut t = ctx.text([bbox[0], bbox[3] + (6.0 + (lines.len() - 1 - i) as f64 * 4.0) * k], l, if i == 0 { 2.5 } else { 1.8 }, 0.0, &text_l, None);
        if let EntityType::Text(tx) = &mut t {
            tx.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
        }
        out.put(&text_l, [t]);
    }
    let n = out.write("Grondverzet")?;
    super::api::note("afgraven_m3", w.cut);
    super::api::note("ophogen_m3", w.fill);
    super::api::note("afgraven_m2", w.cut_area);
    super::api::note("ophogen_m2", w.fill_area);
    super::api::note("vergelijking", what.clone());
    Ok(format!("{}: afgraven {} m³, ophogen {} m³ — {n} elementen.", lines[0], m3(w.cut), m3(w.fill)))
}

// ── TIN to TIN: exact volumes from the overlay of two triangulations ────────
//
// Inside one triangle of each TIN both surfaces are planes, so their
// difference is linear over every convex piece where two triangles overlap.
// Splitting a piece where the difference changes sign and integrating a
// linear function (area × value at the centroid) gives the prismoidal
// volume exactly, whatever the two triangulations look like.

/// A triangle's plane: z = z0 + gx·(x − x0) + gy·(y − y0), with its own
/// corner as origin so large project coordinates keep their precision.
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

    /// A level plane.
    pub fn level(z: f64) -> Plane {
        Plane { o: [0.0, 0.0, z], gx: 0.0, gy: 0.0 }
    }

    pub fn z(&self, p: XY) -> f64 {
        self.o[2] + self.gx * (p[0] - self.o[0]) + self.gy * (p[1] - self.o[1])
    }

    /// Slope (rise per unit run) and the direction it rises to (radians).
    pub fn gradient(&self) -> (f64, f64) {
        (self.gx.hypot(self.gy), self.gy.atan2(self.gx))
    }
}

/// Signed area of a polygon (counter-clockwise > 0) and its centroid.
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

/// The part of a convex polygon where the linear function `g` is ≥ 0.
/// Values within `eps` of zero count as on the line (no slivers).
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

/// Signed distance to the line through `a`–`b`, positive on its left.
fn left_of(a: XY, b: XY) -> impl Fn(XY) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy).max(1e-300);
    move |p: XY| (dx * (p[1] - a[1]) - dy * (p[0] - a[0])) / len
}

/// The edges of a triangle, oriented so its inside is on their left.
fn ccw_edges(t: [XY; 3]) -> [(XY, XY); 3] {
    let [a, b, c] = t;
    let ccw = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]) >= 0.0;
    if ccw { [(a, b), (b, c), (c, a)] } else { [(a, c), (c, b), (b, a)] }
}

/// A convex polygon cut to a triangle.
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

/// A convex polygon minus a triangle: at most three convex pieces.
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
    /// The corners of triangle `t`.
    pub fn corners(&self, t: usize) -> [P3; 3] {
        self.triangles[t].map(|i| self.points[i])
    }

    /// Plan extent [xmin, ymin, xmax, ymax].
    pub fn extent(&self) -> [f64; 4] {
        tin_bbox(self)
    }

    /// The side of a cell of its index: about one triangle's size.
    pub(crate) fn cell(&self) -> f64 {
        self.index.cell
    }

    /// Triangles whose index cells touch the box `lo`–`hi`.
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

/// Tolerances for clipping in drawing units: a length and an area.
fn overlay_eps(a: &Tin, b: &Tin) -> (f64, f64) {
    let e = tin_bbox(a);
    let g = tin_bbox(b);
    let size = (e[2] - e[0]).max(e[3] - e[1]).max(g[2] - g[0]).max(g[3] - g[1]).max(1e-9);
    (size * 1e-11, size * size * 1e-16)
}

/// Every convex piece where a triangle of `a` and a triangle of `b` overlap:
/// the piece (plan, counter-clockwise) and both triangle indices.
pub fn overlay(a: &Tin, b: &Tin, mut each: impl FnMut(&[XY], usize, usize)) {
    any_overlay(a, b, |piece, ta, tb| {
        each(piece, ta, tb);
        false
    });
}

/// Check for duplicate ground only where the design covers it. The
/// triangle index excludes empty areas between patches of a surface.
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

/// Cut and fill between two TINs, exact: volumes in m³, areas in m².
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TinVolume {
    pub cut: f64,
    pub fill: f64,
    /// Plan area where the design lies below (cut) or above (fill) the ground.
    pub cut_area: f64,
    pub fill_area: f64,
    /// Plan area where both surfaces exist.
    pub area: f64,
    /// Plan area of the design surface (part of it may lie off the ground).
    pub design_area: f64,
}

impl TinVolume {
    pub fn net(&self) -> f64 {
        self.fill - self.cut
    }
}

/// Every overlay piece of design over ground, with the height difference
/// (design − ground), which is linear over the piece.
pub fn overlay_difference(ground: &Tin, design: &Tin, mut each: impl FnMut(&[XY], &dyn Fn(XY) -> f64)) {
    overlay(design, ground, |poly, td, tg| {
        let (pd, pg) = (Plane::of(design.corners(td)), Plane::of(ground.corners(tg)));
        let d = move |p: XY| pd.z(p) - pg.z(p);
        each(poly, &d);
    });
}

/// `design` against `ground` (heights and coordinates in drawing units,
/// `f` drawing units per metre).
pub fn volume_between(ground: &Tin, design: &Tin, f: f64) -> TinVolume {
    let mut v = TinVolume::default();
    let (eps, _) = overlay_eps(ground, design);
    // Height differences under 0.1 mm count as equal.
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

/// A level surface (two triangles) over a box, for volumes against a level.
pub fn level_tin(bbox: [f64; 4], z: f64) -> Option<Tin> {
    let pts = [[bbox[0], bbox[1], z], [bbox[2], bbox[1], z], [bbox[2], bbox[3], z], [bbox[0], bbox[3], z]];
    Tin::from_faces(&[[pts[0], pts[1], pts[2]], [pts[0], pts[2], pts[3]]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cone-free test field: z = x / 10 on a 5 × 5 grid of 10 m.
    fn ramp() -> Tin {
        let mut pts = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                let (x, y) = (i as f64 * 10.0, j as f64 * 10.0);
                pts.push([x, y, x / 10.0]);
            }
        }
        Tin::build(&pts, 0.0).unwrap()
    }

    #[test]
    fn tin_heights_and_contours() {
        let t = ramp();
        assert_eq!(t.triangles.len(), 32);
        assert!((t.height([12.5, 31.0]).unwrap() - 1.25).abs() < 1e-9);
        assert_eq!(t.height([-1.0, 5.0]), None);
        // One straight contour across the field at x = 25.
        let c = t.contour(2.5);
        assert_eq!(c.len(), 1);
        assert!(!c[0].1);
        assert!(c[0].0.iter().all(|p| (p[0] - 25.0).abs() < 1e-9));
        let ys: Vec<f64> = c[0].0.iter().map(|p| p[1]).collect();
        assert!(ys.iter().cloned().fold(f64::MAX, f64::min) < 1e-9 && ys.iter().cloned().fold(f64::MIN, f64::max) > 40.0 - 1e-9);
        // The outline is one ring around the square.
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
        let t = Tin::build(&pts, 0.0).unwrap();
        let rings = t.contour(8.0);
        assert_eq!(rings.len(), 1);
        assert!(rings[0].1, "a contour around a hill top is closed");
        // Back from faces: the same triangles and heights.
        let faces: Vec<[P3; 3]> = t.triangles.iter().map(|tr| tr.map(|i| t.points[i])).collect();
        let again = Tin::from_faces(&faces).unwrap();
        assert_eq!(again.triangles.len(), t.triangles.len());
        assert_eq!(again.points.len(), t.points.len());
        assert!((again.height([1.0, 2.0]).unwrap() - t.height([1.0, 2.0]).unwrap()).abs() < 1e-9);
    }

    #[test]
    fn earthwork_on_a_ramp() {
        // Ground z = x / 10 over 40 × 40 m; level 2: cut where x > 20, fill
        // where x < 20, each a wedge of 20 m × 2 m / 2 × 40 m = 800 m³.
        let t = ramp();
        let w = earthwork([0.0, 0.0, 40.0, 40.0], 0.5, 1.0, |p| t.height(p), |_| Some(2.0));
        assert!((w.cut - 800.0).abs() < 1.0 && (w.fill - 800.0).abs() < 1.0, "{w:?}");
        assert!((w.cut_area - 800.0).abs() < 1.0);
        assert_eq!(m3(1234567.4), "1.234.567");
    }

    #[test]
    fn long_edges_are_dropped() {
        // An L-shape: the triangles across the inner corner are long.
        let mut pts = Vec::new();
        for i in 0..6 {
            pts.push([i as f64 * 10.0, 0.0, 0.0]);
            pts.push([i as f64 * 10.0, 10.0, 0.0]);
            pts.push([0.0, i as f64 * 10.0, 0.0]);
            pts.push([10.0, i as f64 * 10.0, 0.0]);
        }
        let all = Tin::build(&pts, 0.0).unwrap();
        let cut = Tin::build(&pts, 15.0).unwrap();
        assert!(cut.triangles.len() < all.triangles.len());
        assert_eq!(cut.height([40.0, 40.0]), None);
    }

    /// A surface on a grid of n × n cells of `step`, heights from `h`.
    fn grid_tin(x0: f64, y0: f64, n: usize, step: f64, h: impl Fn(f64, f64) -> f64) -> Tin {
        let mut pts = Vec::new();
        for i in 0..=n {
            for j in 0..=n {
                let (x, y) = (x0 + i as f64 * step, y0 + j as f64 * step);
                pts.push([x, y, h(x, y)]);
            }
        }
        Tin::build(&pts, 0.0).unwrap()
    }

    #[test]
    fn tin_volume_of_a_box() {
        // Ground at 0 over 20 × 20 m (7 × 7 cells), a plateau 2 m high over
        // 10 × 10 m (3 × 3 cells): 200 m³ of fill, whatever the triangles.
        let ground = grid_tin(0.0, 0.0, 7, 20.0 / 7.0, |_, _| 0.0);
        let design = grid_tin(5.0, 5.0, 3, 10.0 / 3.0, |_, _| 2.0);
        let v = volume_between(&ground, &design, 1.0);
        assert!((v.fill - 200.0).abs() < 1e-6 && v.cut.abs() < 1e-9, "{v:?}");
        assert!((v.fill_area - 100.0).abs() < 1e-6 && (v.area - 100.0).abs() < 1e-6 && v.cut_area == 0.0);
        // Below the ground: all cut.
        let pit = grid_tin(5.0, 5.0, 3, 10.0 / 3.0, |_, _| -1.5);
        let v = volume_between(&ground, &pit, 1.0);
        assert!((v.cut - 150.0).abs() < 1e-6 && v.fill.abs() < 1e-9, "{v:?}");
        // A millimetre drawing: the same m³ and m².
        let g = grid_tin(0.0, 0.0, 7, 20_000.0 / 7.0, |_, _| 0.0);
        let d = grid_tin(5000.0, 5000.0, 3, 10_000.0 / 3.0, |_, _| 2000.0);
        let v = volume_between(&g, &d, 1000.0);
        assert!((v.fill - 200.0).abs() < 1e-6 && (v.fill_area - 100.0).abs() < 1e-6, "{v:?}");
        // Half off the ground: only the overlap counts.
        let off = grid_tin(15.0, 5.0, 3, 10.0 / 3.0, |_, _| 2.0);
        let v = volume_between(&ground, &off, 1.0);
        assert!((v.fill - 100.0).abs() < 1e-6 && (v.area - 50.0).abs() < 1e-6 && (v.design_area - 100.0).abs() < 1e-6, "{v:?}");
    }

    #[test]
    fn tin_volume_of_a_pyramid() {
        // Base 12 × 12 m, apex 3 m: V = a²h/3 = 144 m³, on RD-sized coordinates.
        let (x0, y0) = (104_000.0, 425_000.0);
        let c = [[x0, y0, 0.0], [x0 + 12.0, y0, 0.0], [x0 + 12.0, y0 + 12.0, 0.0], [x0, y0 + 12.0, 0.0]];
        let apex = [x0 + 6.0, y0 + 6.0, 3.0];
        let faces: Vec<[P3; 3]> = (0..4).map(|i| [c[i], c[(i + 1) % 4], apex]).collect();
        let pyramid = Tin::from_faces(&faces).unwrap();
        let ground = grid_tin(x0 - 1.0, y0 - 1.0, 5, 14.0 / 5.0, |_, _| 0.0);
        let v = volume_between(&ground, &pyramid, 1.0);
        assert!((v.fill - 144.0).abs() < 1e-6 && v.cut.abs() < 1e-9, "{v:?}");
        // The grid method only gets close.
        let w = earthwork(pyramid.extent(), 0.5, 1.0, |p| ground.height(p), |p| pyramid.height(p));
        assert!((w.fill - 144.0).abs() < 2.0 && (w.fill - 144.0).abs() > 1e-6, "{w:?}");
    }

    #[test]
    fn tin_volume_of_a_tilted_plane() {
        // Ground z = x / 10 over 40 × 40 m against level 2: a wedge of 800 m³
        // cut and one of 800 m³ fill, each over 800 m².
        let ground = ramp();
        let level = level_tin(ground.extent(), 2.0).unwrap();
        let v = volume_between(&ground, &level, 1.0);
        assert!((v.cut - 800.0).abs() < 1e-6 && (v.fill - 800.0).abs() < 1e-6, "{v:?}");
        assert!((v.cut_area - 800.0).abs() < 1e-6 && (v.fill_area - 800.0).abs() < 1e-6, "{v:?}");
        // The same plane triangulated twice, differently: no volume at all.
        let plane = |x: f64, y: f64| 0.3 * x - 0.2 * y + 5.0;
        let a = grid_tin(0.0, 0.0, 6, 10.0 / 6.0, plane);
        let mut pts = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        for k in 0..40 {
            let t = k as f64;
            pts.push([(t * 7.31).rem_euclid(10.0), (t * 3.77 + 1.3).rem_euclid(10.0)]);
        }
        let b = Tin::build(&pts.iter().map(|p| [p[0], p[1], plane(p[0], p[1])]).collect::<Vec<_>>(), 0.0).unwrap();
        let v = volume_between(&a, &b, 1.0);
        assert!(v.cut < 1e-9 && v.fill < 1e-9 && (v.area - 100.0).abs() < 1e-6, "{v:?}");
        // A tilted design over tilted ground: the difference is the plane
        // z = 0.1·x over 10 × 10 → 50 m³ fill.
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
        // A triangle sharing an edge with the square takes nothing away.
        let beside = [[2.0, 0.0], [4.0, 0.0], [2.0, 2.0]];
        let rest = minus_triangle(&square, beside, 1e-12, 1e-12);
        assert_eq!(rest.len(), 1);
        assert!((area_centroid(&rest[0]).0 - 4.0).abs() < 1e-12);
        let p = Plane::of([[1.0, 1.0, 1.0], [3.0, 1.0, 2.0], [1.0, 5.0, 3.0]]);
        assert!((p.z([3.0, 5.0]) - 4.0).abs() < 1e-12);
    }
}
