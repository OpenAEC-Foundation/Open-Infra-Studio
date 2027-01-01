use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use super::as_profiel::{Alignment, Pvi, Seg};
use super::landmeten::SurveyPoint;
use super::terrein::{Tin, P3};
use super::{data_value, Ctx, Maaiveld};
use crate::lang::tr;
use crate::gis::crs::XY;

#[derive(Clone, Debug, PartialEq)]
pub struct Crs {
    pub code: String,
    pub epsg: Option<u32>,
    pub name: String,
    pub base: XY,
}

impl Crs {
    pub fn of_site(site: &crate::gis::site::Site) -> Crs {
        let epsg = site.crs.strip_prefix("EPSG:").or(site.crs.strip_prefix("epsg:")).and_then(|c| c.trim().parse().ok());
        Crs {
            code: site.crs.clone(),
            epsg,
            name: if site.crs_name.is_empty() { site.crs.clone() } else { site.crs_name.clone() },
            base: [site.origin_e, site.origin_n],
        }
    }
}

pub(super) const SOURCE_ID: &str = "oi.landxml.v1.id";
const SUPPLIED_IN: &str = "oi.plan.v1.system";
const PUT_AT: &str = "oi.plan.v1.at";

pub(super) fn supplied_in(system: &str, at: XY) -> [(&'static str, String); 2] {
    [(SUPPLIED_IN, system.to_owned()), (PUT_AT, format!("{} {}", at[0], at[1]))]
}

pub(super) fn states_its_system(e: &EntityType) -> bool {
    crate::object_data::value(e, SUPPLIED_IN).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Supplied {
    pub system: String,
    pub points: usize,
    pub surfaces: Vec<String>,
    pub axes: Vec<String>,
    pub at: Vec<XY>,
}

impl Supplied {
    pub fn stays_when_read_again(&self) -> bool {
        self.points > 0 || !self.surfaces.is_empty()
    }

    pub fn names(&self) -> Vec<String> {
        let points = (self.points > 0).then(|| match self.points {
            1 => tr("1 punt", "1 point").to_owned(),
            n => crate::lang::tr_format!("{n} punten", "{n} points"),
        });
        let axes = self.axes.iter().map(|name| format!("{} {name}", tr("as", "alignment")));
        let surfaces = self.surfaces.iter().map(|name| format!("{} {name}", tr("oppervlak", "surface")));
        axes.chain(surfaces).chain(points).collect()
    }
}

pub(super) fn owns_its_id(e: &EntityType, axes: &[EntityType]) -> bool {
    let id = crate::object_data::value(e, SOURCE_ID);
    let same: Vec<Handle> = axes.iter().filter(|other| crate::object_data::value(other, SOURCE_ID) == id).map(|other| other.common().handle).collect();
    let drawn: Vec<Handle> = crate::bridge::index_read().into_iter().filter(|(kind, _, _)| kind == "as").flat_map(|(_, _, drawn)| drawn).collect();
    first_or_drawn(e.common().handle, &same, &drawn)
}

fn first_or_drawn(axis: Handle, same: &[Handle], drawn: &[Handle]) -> bool {
    drawn.contains(&axis) || !same.iter().any(|other| drawn.contains(other)) && same.first() == Some(&axis)
}

fn system_while_unmoved<const N: usize>(e: &EntityType, now: [XY; N], f: f64) -> Option<&str> {
    const MILLIMETRES: f64 = 0.002;
    let system = crate::object_data::value(e, SUPPLIED_IN)?;
    let put: Vec<f64> = crate::object_data::value(e, PUT_AT)?.split(' ').filter_map(|v| v.parse().ok()).collect();
    matches!(put.as_slice(), [x, y] if now.iter().any(|now| (x - now[0]).hypot(y - now[1]) <= MILLIMETRES * f)).then_some(system)
}

#[derive(Clone, Debug, Default)]
pub struct Surface {
    pub name: String,
    pub status: char,
    pub source: String,
    pub points: Vec<P3>,
    pub triangles: Vec<[usize; 3]>,
    pub corridor: Option<String>,
    pub dates: super::levering::Dates,
}

impl Surface {
    pub fn range(&self) -> (f64, f64) {
        self.points.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[2]), hi.max(p[2])))
    }

    pub fn area(&self) -> f64 {
        self.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| self.points[i]);
                ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() / 2.0
            })
            .sum()
    }
}

#[derive(Clone, Debug)]
pub struct Axis {
    pub name: String,
    pub id: Option<String>,
    pub start: f64,
    pub segs: Vec<Seg>,
    pub ground: Option<(String, Vec<(f64, f64)>)>,
    pub design: Option<Vec<Pvi>>,
}

impl Axis {
    pub fn length(&self) -> f64 {
        self.segs.iter().map(Seg::length).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineKind {
    Axis,
    Pavement,
    Shoulder,
    Crest,
    Toe,
    Top,
    Other,
}

impl LineKind {
    pub fn from_layer(layer: &str) -> LineKind {
        let l = layer.to_ascii_uppercase();
        if l.contains("-AM-AS-") {
            LineKind::Axis
        } else if l.contains("VERHARDING") {
            LineKind::Pavement
        } else if l.contains("GRAS_BERM") {
            LineKind::Shoulder
        } else if l.contains("DIJK_KRUIN") {
            LineKind::Crest
        } else if l.contains("TALUD_TEEN") {
            LineKind::Toe
        } else if l.contains("TALUD_KRUIN") {
            LineKind::Top
        } else {
            LineKind::Other
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LineKind::Axis => tr("As", "Axis"),
            LineKind::Pavement => tr("Kant verharding", "Pavement edge"),
            LineKind::Shoulder => tr("Berm", "Shoulder"),
            LineKind::Crest => tr("Kruin", "Crest"),
            LineKind::Toe => tr("Teen talud", "Toe of slope"),
            LineKind::Top => tr("Insteek talud", "Top of slope"),
            LineKind::Other => tr("Kantlijn", "Feature line"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FeatureLine {
    pub name: String,
    pub kind: LineKind,
    pub offset: Option<f64>,
    pub pts: Vec<P3>,
}

#[derive(Clone, Debug, Default)]
pub struct Corridor {
    pub name: String,
    pub axis: String,
    pub template: String,
    pub lines: Vec<FeatureLine>,
    pub surface: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Model {
    pub name: String,
    pub crs: Option<Crs>,
    pub supplied: Vec<Supplied>,
    pub height_references: super::heights::HeightReferences,
    pub ground_warning: Option<String>,
    pub left_out: Vec<String>,
    pub points: Vec<SurveyPoint>,
    pub surfaces: Vec<Surface>,
    pub axes: Vec<Axis>,
    pub corridors: Vec<Corridor>,
}

impl Model {
    fn supplied_part(&mut self, system: &str) -> &mut Supplied {
        let i = self.supplied.iter().position(|part| part.system == system).unwrap_or_else(|| {
            self.supplied.push(Supplied { system: system.to_owned(), points: 0, surfaces: Vec::new(), axes: Vec::new(), at: Vec::new() });
            self.supplied.len() - 1
        });
        &mut self.supplied[i]
    }

    fn warn(&mut self, warning: String) {
        self.ground_warning = Some(match self.ground_warning.take() {
            Some(said) => format!("{said}. {warning}"),
            None => warning,
        });
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty() && self.surfaces.is_empty() && self.axes.is_empty() && self.corridors.is_empty()
    }
}

pub(super) fn map_segment(s: &Seg, point: impl Fn(XY) -> XY, scale: f64) -> Seg {
    match *s {
        Seg::Line { a, b } => Seg::Line { a: point(a), b: point(b) },
        Seg::Arc { c, r, a0, sweep } => Seg::Arc { c: point(c), r: r * scale, a0, sweep },
        Seg::Spiral { a, dir, len, k0, k1 } => Seg::Spiral { a: point(a), dir, len: len * scale, k0: k0 / scale, k1: k1 / scale },
    }
}

pub fn seg_to_project(ctx: &Ctx, s: &Seg) -> Seg {
    map_segment(s, |p| ctx.metric_at(p).metres(), 1.0 / ctx.f)
}

pub struct Scope {
    pub all: bool,
    pub selection: HashSet<Handle>,
}

impl Scope {
    pub fn everything() -> Scope {
        Scope { all: true, selection: HashSet::new() }
    }

    pub fn wants<'a>(&self, handles: impl IntoIterator<Item = &'a Handle>) -> bool {
        self.all || self.selection.is_empty() || handles.into_iter().any(|h| self.selection.contains(h))
    }
}

pub(crate) fn record_key(e: &EntityType) -> String {
    e.common()
        .extended_data
        .get_record(crate::bridge::XDATA_APP)
        .map(|r| {
            r.values
                .iter()
                .filter_map(|v| match v {
                    ocs_plugin_api::host::XDataValue::String(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\u{1f}")
        })
        .unwrap_or_default()
}

fn unique(name: &str, taken: &mut HashSet<String>) -> String {
    let mut n = name.to_string();
    let mut i = 2;
    while !taken.insert(n.clone()) {
        n = format!("{name} ({i})");
        i += 1;
    }
    n
}

pub fn gather(ctx: &Ctx, all: bool, progress: &dyn Fn(String)) -> Result<Model, String> {
    progress(tr("Tekening lezen…", "Reading the drawing…").into());
    let doc = super::document(&["tin", "as", "lengteprofiel", "ontwerpprofiel", "corridor", "punten"], &[])?;
    let selection: HashSet<Handle> = if all { HashSet::new() } else { crate::bridge::selection()?.into_iter().collect() };
    let index = crate::bridge::index_read();
    let scope = Scope { all, selection };
    let mut ground_warning = None;
    let terrains = super::levering::Terrains::of(&doc);
    let mut ground = Ground::new(Box::new(|laid_on| match laid_on.clone().and_then(|was| Maaiveld::find_again(ctx, &terrains, &was)) {
        Ok(g) => Some(g),
        Err(why) => {
            ground_warning = Some(format!("{} ({why})", tr("Maaiveldprofiel weggelaten", "Ground profile omitted")));
            None
        }
    }));
    let mut model = gather_from(ctx, &doc, &scope, &index, &mut ground, progress)?;
    drop(ground);
    model.ground_warning = [ground_warning, model.ground_warning.take()].into_iter().flatten().reduce(|a, b| format!("{a}. {b}"));
    model.name = ctx.site.as_ref().map(|s| s.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(crate::bridge::drawing_name);
    Ok(model)
}

pub struct Ground<'a> {
    make: Make<'a>,
    made: Vec<(LaidAlong, Option<Maaiveld>)>,
}

type LaidAlong = Result<super::LaidOn, String>;
type Make<'a> = Box<dyn FnMut(&LaidAlong) -> Option<Maaiveld> + 'a>;

impl<'a> Ground<'a> {
    pub fn new(make: Make<'a>) -> Ground<'a> {
        Ground { make, made: Vec::new() }
    }

    pub fn along(&mut self, axis: Handle) -> Option<&mut Maaiveld> {
        let laid_on = super::graaf::laid_along(axis);
        let known = self.made.iter().position(|(was, _)| *was == laid_on).unwrap_or_else(|| {
            let ground = (self.make)(&laid_on);
            self.made.push((laid_on, ground));
            self.made.len() - 1
        });
        self.made[known].1.as_mut()
    }
}

pub fn gather_from(
    ctx: &Ctx,
    doc: &CadDocument,
    scope: &Scope,
    index: &[(String, String, Vec<Handle>)],
    ground: &mut Ground,
    progress: &dyn Fn(String),
) -> Result<Model, String> {
    let f = ctx.f;
    let mut model = Model { crs: ctx.site.as_ref().map(Crs::of_site), ..Default::default() };
    let to_project = |p: P3| -> P3 {
        let q = ctx.metric_at([p[0], p[1]]);
        [q[0], q[1], p[2] / f]
    };

    let survey: HashSet<Handle> = doc
        .model_space_entities()
        .filter(|e| scope.wants([&e.common().handle]))
        .filter_map(|e| {
            let point = crate::object_data::DrawingPoint::read(e).filter(|p| p.survey)?;
            if point.height_drawing(f).is_some() {
                model.height_references.include(e);
            }
            if let Some(system) = system_while_unmoved(e, [point.xy], f) {
                let part = model.supplied_part(system);
                part.points += 1;
                part.at.push(ctx.metric_at(point.xy).metres());
            }
            Some(e.common().handle)
        })
        .collect();
    if !survey.is_empty() {
        model.points = super::landmeten::collect(doc, ctx, &survey);
        for p in &mut model.points {
            [p.e, p.n] = ctx.metric([p.e, p.n]).metres();
        }
    }

    progress(tr("Oppervlakken lezen…", "Reading surfaces…").into());
    let terrains = super::terrein::TerrainGroups::new(doc);
    let mut groups: Vec<(char, String, Vec<Handle>, &EntityType)> = Vec::new();
    for e in doc.model_space_entities() {
        let layer = &e.common().layer;
        if !matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) || !layer.contains("-OG-TRIANGULATIE-") {
            continue;
        }
        let status = layer.chars().next().unwrap_or('B').to_ascii_uppercase();
        let key = if super::levering::placed_only(e) { terrains.delivery(e) } else { terrains.key(e) };
        match groups.iter_mut().find(|g| g.0 == status && g.1 == key) {
            Some(g) => g.2.push(e.common().handle),
            None => groups.push((status, key, vec![e.common().handle], e)),
        }
    }
    let mut taken = HashSet::new();
    let mut surface_handles: Vec<Vec<Handle>> = Vec::new();
    let mut surface_axes: Vec<Option<Handle>> = Vec::new();
    let mut surface_systems: Vec<Option<(&str, [XY; 2])>> = Vec::new();
    let mut unnamed = 0;
    for (status, _, handles, first) in &groups {
        let faces = handles.iter().filter_map(|h| doc.get_entity(*h)).flat_map(super::terrein::triangles_of).collect::<Vec<_>>();
        let Some(tin) = Tin::joined(&faces, super::terrein::VertexJoin::of(first)) else { continue };
        let corridor = data_value(first, "corridor");
        let name = data_value(first, "terrein").or_else(|| corridor.clone()).unwrap_or_else(|| {
            unnamed += 1;
            format!("{} {unnamed}", if *status == 'N' { tr("Ontwerp", "Design") } else { tr("Maaiveld", "Ground") })
        });
        let source = data_value(first, "bron").or_else(|| data_value(first, "sjabloon").map(|s| format!("corridor, {} {s}", tr("sjabloon", "assembly")))).unwrap_or_default();
        model.surfaces.push(Surface {
            name: unique(&name, &mut taken),
            status: *status,
            source,
            points: tin.points.iter().map(|p| to_project(*p)).collect(),
            triangles: tin.triangles.clone(),
            corridor,
            dates: super::levering::Dates {
                survey: data_value(first, super::levering::DATE),
                delivered: data_value(first, super::levering::DELIVERED),
            },
        });
        let [left, bottom, right, top] = tin.extent();
        surface_systems.push(system_while_unmoved(first, [[left, bottom]], f).map(|system| (system, [[left, bottom], [right, top]])));
        surface_handles.push(handles.clone());
        let drawn_here = index.iter().any(|(_, _, drawn)| drawn.iter().any(|h| handles.contains(h)));
        surface_axes.push(data_value(first, "as_handle").filter(|_| drawn_here).and_then(|h| super::api::parse_handle(&h).ok()));
    }

    let mut taken = HashSet::new();
    let mut axes_drawing: HashMap<String, Alignment> = HashMap::new();
    let mut axes_by_handle: HashMap<Handle, (Alignment, Option<String>)> = HashMap::new();
    let drawn_axes: Vec<Handle> = index.iter().filter(|(kind, _, _)| kind == "as").flat_map(|(_, _, drawn)| drawn.iter().copied()).collect();
    let mut with_id: HashMap<String, Vec<Handle>> = HashMap::new();
    for e in doc.model_space_entities() {
        if let Some(id) = data_value(e, SOURCE_ID) {
            with_id.entry(id).or_default().push(e.common().handle);
        }
    }
    let mut ids_written = HashSet::new();
    let has_b_tin = model.surfaces.iter().any(|s| s.status == 'B');
    for e in doc.model_space_entities() {
        if !matches!(e, EntityType::LwPolyline(_)) || !e.common().layer.contains("-AM-AS-") {
            continue;
        }
        if data_value(e, "as").is_none() || ["ontwerpprofiel", "verschuiving_m", "lengteprofiel", "corridor"].iter().any(|k| data_value(e, k).is_some()) {
            continue;
        }
        let Some(al) = Alignment::from_entity(e) else { continue };
        axes_drawing.entry(al.name.clone()).or_insert_with(|| al.clone());
        axes_by_handle.insert(e.common().handle, (al.clone(), None));
        if !scope.wants([&e.common().handle]) {
            continue;
        }
        let raw = if al.name.is_empty() { "As".to_string() } else { al.name.clone() };
        let name = unique(&raw, &mut taken);
        axes_by_handle.insert(e.common().handle, (al.clone(), Some(name.clone())));
        let framed = doc.model_space_entities().any(|x| data_value(x, "lengteprofiel").is_some() && super::as_profiel::made_for(x, e.common().handle, &al.name));
        let mut profile = None;
        if has_b_tin || framed {
            if let Some(g) = ground.along(e.common().handle) {
                progress(format!("{} {name}…", tr("Maaiveld langs", "Ground along")));
                let step = ctx.opt.step.max(0.5) * f;
                if let Maaiveld::Tin(t) = g {
                    t.reset();
                }
                let mut pts = Vec::new();
                for s in al.stations(step, true) {
                    if let Some(z) = g.height(al.at(s).0, f) {
                        pts.push((s / f, z));
                    }
                }
                let label = match g {
                    Maaiveld::Tin(t) => t.names(),
                    Maaiveld::Bron(b) => b.label(),
                    Maaiveld::Puntenwolk(p) => p.label(),
                };
                if let Err(why) = g.confirm() {
                    pts.clear();
                    let warning = format!("{} {name}: {why}", tr("Maaiveldprofiel weggelaten bij", "Ground profile omitted for"));
                    model.warn(warning);
                }
                if pts.len() >= 2 {
                    model.height_references.add(g.reference());
                    profile = Some((label, pts));
                }
            }
        }
        let segs = || al.segs.iter().map(|s| seg_to_project(ctx, s));
        let ends = [0.0, al.length()].map(|s| al.at(s).0);
        if let Some(system) = system_while_unmoved(e, ends, f) {
            let part = model.supplied_part(system);
            part.axes.push(name.clone());
            part.at.extend(segs().flat_map(|s| [s.at(0.0).0, s.at(s.length()).0]));
        }
        let design = super::as_profiel::design_line(doc, e.common().handle, &al.name).and_then(|line| match super::as_profiel::design_of(line) {
            Ok(pvis) => {
                let reference = super::heights::HeightReference::from_object(line);
                model.height_references.add(if reference.known() { reference } else { super::heights::HeightReference::as_ground() });
                Some(pvis)
            }
            Err(why) => {
                model.warn(why);
                None
            }
        });
        model.axes.push(Axis {
            id: data_value(e, SOURCE_ID).filter(|id| first_or_drawn(e.common().handle, &with_id[id], &drawn_axes) && ids_written.insert(id.clone())),
            name,
            start: al.start,
            segs: segs().collect(),
            ground: profile,
            design,
        });
    }

    let mut corridors: Vec<(String, Option<Handle>, Vec<Handle>)> = Vec::new();
    let mut add = |name: &str, axis: Option<Handle>, hs: &[Handle]| match corridors.iter_mut().find(|(n, a, _)| n == name && *a == axis) {
        Some((_, _, v)) => v.extend_from_slice(hs),
        None => corridors.push((name.to_string(), axis, hs.to_vec())),
    };
    for (_, key, hs) in index.iter().filter(|(k, _, _)| k == "corridor") {
        let (name, axis) = super::corridor::from_index_key(key);
        add(name, axis, hs);
    }
    for (s, axis) in model.surfaces.iter().zip(&surface_axes) {
        if let Some(c) = &s.corridor {
            add(c, *axis, &[]);
        }
    }
    let mut taken = HashSet::new();
    for (name, axis, handles) in corridors {
        let surface = model.surfaces.iter().zip(&surface_axes).position(|(s, a)| s.corridor.as_deref() == Some(name.as_str()) && *a == axis);
        let mut mine: Vec<&Handle> = handles.iter().collect();
        if let Some(i) = surface {
            mine.extend(surface_handles[i].iter());
        }
        if !scope.wants(mine) {
            continue;
        }
        let lines: Vec<&EntityType> = handles.iter().filter_map(|h| doc.get_entity(*h)).filter(|e| matches!(e, EntityType::Polyline3D(_))).collect();
        let axis_line = lines.iter().find(|e| data_value(e, "corridor").is_some());
        let mesh = surface.and_then(|i| surface_handles[i].first()).and_then(|h| doc.get_entity(*h));
        let info = |k: &str| axis_line.and_then(|e| data_value(e, k)).or_else(|| mesh.and_then(|e| data_value(e, k))).unwrap_or_default();
        let (al, axis_name) = match axis.and_then(|h| axes_by_handle.get(&h)) {
            Some((al, exported)) => (Some(al), exported.clone().unwrap_or_else(|| al.name.clone())),
            None => (axes_drawing.get(&info("as")), info("as")),
        };
        let name = unique(&name, &mut taken);
        let mut c = Corridor { name: name.clone(), axis: axis_name, template: info("sjabloon"), surface, ..Default::default() };
        let mut count: HashMap<(LineKind, i8), usize> = HashMap::new();
        for e in &lines {
            let EntityType::Polyline3D(p) = e else { continue };
            let pts: Vec<P3> = p.vertices.iter().map(|v| [v.position.x, v.position.y, v.position.z]).collect();
            if pts.len() < 2 {
                continue;
            }
            let kind = LineKind::from_layer(&e.common().layer);
            let offset = al.map(|a| a.station_offset([pts[0][0], pts[0][1]]).1 / f);
            let side: i8 = match offset {
                Some(o) if o < -1e-3 => -1,
                Some(o) if o > 1e-3 => 1,
                _ => 0,
            };
            let n = count.entry((kind, side)).or_insert(0);
            *n += 1;
            let mut label = format!("{} {}", name, kind.label());
            if side != 0 {
                label.push(' ');
                label.push_str(if side < 0 { tr("links", "left") } else { tr("rechts", "right") });
            }
            if *n > 1 {
                label.push_str(&format!(" {n}"));
            }
            c.lines.push(FeatureLine { name: label, kind, offset, pts: pts.into_iter().map(to_project).collect() });
        }
        model.corridors.push(c);
    }
    let selected = |hs: &[Handle]| !scope.all && hs.iter().any(|h| scope.selection.contains(h));
    let wanted: Vec<bool> = (0..model.surfaces.len())
        .map(|i| {
            let old = surface_handles[i].first().and_then(|h| doc.get_entity(*h)).is_some_and(|e| super::levering::superseded_by(e).is_some());
            if old && !selected(&surface_handles[i]) {
                if scope.wants(&surface_handles[i]) {
                    model.left_out.push(model.surfaces[i].name.clone());
                }
                return false;
            }
            scope.wants(&surface_handles[i]) || model.corridors.iter().any(|c| c.surface == Some(i))
        })
        .collect();
    let mut keep = Vec::new();
    let mut new_index = vec![None; model.surfaces.len()];
    for (i, s) in std::mem::take(&mut model.surfaces).into_iter().enumerate() {
        if wanted[i] {
            if let Some(first) = surface_handles[i].first().and_then(|h| doc.get_entity(*h)) {
                model.height_references.include(first);
            }
            if let Some((system, corners)) = surface_systems[i] {
                let part = model.supplied_part(system);
                part.surfaces.push(s.name.clone());
                part.at.extend(corners.map(|p| ctx.metric_at(p).metres()));
            }
            new_index[i] = Some(keep.len());
            keep.push(s);
        }
    }
    model.surfaces = keep;
    for c in model.corridors.iter_mut() {
        c.surface = c.surface.and_then(|i| new_index[i]);
    }
    if model.corridors.iter().any(|c| !c.lines.is_empty()) {
        model.height_references.add(super::heights::HeightReference::as_ground());
    }

    if let Some(site) = &ctx.site {
        model.supplied.retain(|part| !super::landxml::stands_in_the_project_system(part, site));
        if !model.supplied.is_empty() {
            model.crs = None;
        }
    }

    Ok(model)
}

#[cfg(test)]
pub(crate) fn sample_model() -> Model {
    let o = [104_885.0, 425_320.0];
    let at = |x: f64, y: f64, z: f64| [o[0] + x, o[1] + y, z];
    let al = Alignment::from_pis(&[[o[0] - 80.0, o[1] - 20.0], [o[0], o[1] - 20.0], [o[0] + 60.0, o[1] + 40.0]], &[50.0]).unwrap();
    let len = al.length();
    Model {
        name: "Dordrecht & co".into(),
        supplied: Vec::new(),
        crs: Some(Crs { code: "EPSG:28992".into(), epsg: Some(28992), name: "Amersfoort / RD New".into(), base: o }),
        height_references: super::heights::HeightReference::nap().into(),
        ground_warning: None,
        left_out: Vec::new(),
        points: vec![
            SurveyPoint { name: "101".into(), e: o[0] + 1.25, n: o[1] - 3.5, z: Some(1.2345), code: "PUT".into() },
            SurveyPoint { name: "101".into(), e: o[0] + 2.0, n: o[1] + 4.0, z: None, code: String::new() },
        ],
        surfaces: vec![Surface {
            name: "Terrein 1".into(),
            status: 'B',
            source: "AHN4 <5 m>".into(),
            points: vec![at(-100.0, -50.0, 0.5), at(100.0, -50.0, 1.0), at(100.0, 50.0, 1.5), at(-100.0, 50.0, 0.75)],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            corridor: None,
            dates: Default::default(),
        }],
        axes: vec![Axis {
            name: "As 1".into(),
            id: None,
            start: 100.0,
            segs: al.segs.clone(),
            ground: Some(("Terrein 1".into(), vec![(0.0, 0.6), (len / 2.0, 0.9), (len, 1.2)])),
            design: Some(super::as_profiel::fit_curves(&[(0.0, 1.5), (60.0, 2.5), (len, 1.0)], 30.0)),
        }],
        corridors: vec![Corridor {
            name: "Corridor As 1".into(),
            axis: "As 1".into(),
            template: "weg".into(),
            lines: vec![FeatureLine { name: "Corridor As 1 Kant verharding links".into(), kind: LineKind::Pavement, offset: Some(-3.25), pts: vec![at(-80.0, -16.75, 1.4), at(-40.0, -16.75, 1.6)] }],
            ..Default::default()
        }],
    }
}
#[cfg(test)]
mod tests {

    use super::*;
    use ocs_plugin_api::host::codec::entities::Polyline3D;
    use ocs_plugin_api::host::codec::{LwPolyline, Vector2, Vector3};

    fn ctx() -> Ctx {
        let mut site = crate::gis::site::Site::default();
        site.set_origin(104_885.0, 425_320.0).unwrap();
        site.absolute = false;
        Ctx { f: 1000.0, k: 1.0, site: Some(site), opt: super::super::CivielOptions::default() }
    }

    fn put(doc: &mut CadDocument, mut e: EntityType, layer: &str, data: &[(&str, &str)]) -> Handle {
        let c = e.common_mut();
        c.layer = layer.into();
        if !data.is_empty() {
            c.extended_data.add_record(super::super::record(&data.iter().map(|(k, v)| (*k, v.to_string())).collect::<Vec<_>>()));
        }
        if !doc.layers.iter().any(|l| l.name == layer) {
            let _ = doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(layer));
        }
        doc.add_entity(e).unwrap()
    }

    #[test]
    fn reads_a_drawing_into_project_metres() {
        let ctx = ctx();
        let mut doc = CadDocument::new();
        let mut m = super::super::model3d::MeshBuilder::default();
        let p = |x: f64, y: f64| [x * 1000.0, y * 1000.0, 1000.0];
        m.tri(p(0.0, 0.0), p(100.0, 0.0), p(100.0, 100.0));
        m.tri(p(0.0, 0.0), p(100.0, 100.0), p(0.0, 100.0));
        let mesh = m.finish("B-GR-OG-TRIANGULATIE-G", None, None).remove(0);
        let tin = put(&mut doc, mesh, "B-GR-OG-TRIANGULATIE-G", &[("terrein", "Terrein 1"), ("bron", "test")]);
        let mut lw = LwPolyline::new();
        lw.add_point_with_bulge(Vector2::new(10_000.0, 50_000.0), 0.0);
        lw.add_point_with_bulge(Vector2::new(90_000.0, 50_000.0), 0.0);
        let axis = put(&mut doc, EntityType::LwPolyline(lw), "B-GR-AM-AS-G", &[("as", "As 1"), ("beginstation", "100")]);
        put(&mut doc, EntityType::LwPolyline(LwPolyline::new()), "B-GR-AM-AS-G", &[("ontwerpprofiel", "Ontwerpprofiel As 1"), ("as", "As 1"), ("pvi", "0:1.5;40:2.5;80:1.5"), ("boog_m", "20")]);
        let line = Polyline3D::from_points(vec![Vector3::new(10_000.0, 53_000.0, 1500.0), Vector3::new(90_000.0, 53_000.0, 1500.0)]);
        let edge = put(&mut doc, EntityType::Polyline3D(line.into()), "N-GR-VH-GESLOTENVERHARDING_ASFALT-G", &[]);
        let line = Polyline3D::from_points(vec![Vector3::new(10_000.0, 50_000.0, 1600.0), Vector3::new(90_000.0, 50_000.0, 1600.0)]);
        let axis3 = put(&mut doc, EntityType::Polyline3D(line.into()), "N-GR-AM-AS-G", &[("corridor", "Corridor As 1"), ("as", "As 1"), ("sjabloon", "weg")]);
        let index = vec![("tin".to_string(), "B".to_string(), vec![tin]), ("corridor".to_string(), "Corridor As 1".to_string(), vec![edge, axis3])];
        let existing = super::super::levering::Ground::read(&doc, &['B']).unwrap();
        let mut existing = Some(existing);
        let mut ground = Ground::new(Box::new(move |_| existing.take().map(Maaiveld::Tin)));
        let m = gather_from(&ctx, &doc, &Scope::everything(), &index, &mut ground, &|_| {}).unwrap();
        assert_eq!(m.surfaces.len(), 1);
        let s = &m.surfaces[0];
        assert_eq!((s.name.as_str(), s.status, s.triangles.len()), ("Terrein 1", 'B', 2));
        assert!(s.points.iter().any(|p| (p[0] - 104_985.0).abs() < 1e-9 && (p[1] - 425_420.0).abs() < 1e-9 && (p[2] - 1.0).abs() < 1e-9));
        assert!((s.area() - 10_000.0).abs() < 1e-6);
        assert_eq!(m.axes.len(), 1);
        let a = &m.axes[0];
        assert_eq!((a.name.as_str(), a.start), ("As 1", 100.0));
        assert!((a.length() - 80.0).abs() < 1e-9);
        assert_eq!(a.segs[0], Seg::Line { a: [104_895.0, 425_370.0], b: [104_975.0, 425_370.0] });
        let (gname, gpts) = a.ground.as_ref().unwrap();
        assert_eq!(gname, "Terrein 1");
        assert!(gpts.len() >= 80 && gpts.iter().all(|(_, z)| (z - 1.0).abs() < 1e-9));
        assert_eq!(a.design.as_ref().unwrap().len(), 3);
        assert_eq!(m.corridors.len(), 1);
        let c = &m.corridors[0];
        assert_eq!((c.axis.as_str(), c.template.as_str(), c.lines.len()), ("As 1", "weg", 2));
        assert_eq!(c.lines[1].kind, LineKind::Axis);
        assert_eq!(c.lines[0].kind, LineKind::Pavement);
        assert!((c.lines[0].offset.unwrap() + 3.0).abs() < 1e-9, "left is negative");
        assert_eq!(c.lines[0].name, format!("Corridor As 1 {} {}", tr("Kant verharding", "Pavement edge"), tr("links", "left")));
        let only = Scope { all: false, selection: [axis].into_iter().collect() };
        let m = gather_from(&ctx, &doc, &only, &index, &mut Ground::new(Box::new(|_| None)), &|_| {}).unwrap();
        assert_eq!((m.axes.len(), m.surfaces.len(), m.corridors.len()), (1, 0, 0));
    }

    #[test]
    fn names_stay_unique() {
        let mut t = HashSet::new();
        assert_eq!(unique("As 1", &mut t), "As 1");
        assert_eq!(unique("As 1", &mut t), "As 1 (2)");
        assert_eq!(unique("As 1", &mut t), "As 1 (3)");
        assert_eq!(LineKind::from_layer("N-GR-GW-TALUD_TEEN-G"), LineKind::Toe);
        assert_eq!(LineKind::from_layer("N-GR-AM-AS-G"), LineKind::Axis);
    }
}
