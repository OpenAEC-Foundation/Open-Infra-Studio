use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::XDataValue;

use super::as_profiel::Alignment;
use super::terrein::TerrainGroups;
use super::{data_value, Ctx};
use crate::gis::crs::{self, XY};
use crate::gis::site::Site;
use crate::lang::{tr, tr_format as trf};
use crate::object_data::{value, DrawingPoint};

const SUPPLIED_IN: &str = "oi.plan.v1.system";
const PUT_AT: &str = "oi.plan.v1.at";
const CONVERTED_FROM: &str = "oi.plan.v1.from";
const MILLIMETRES: f64 = 0.002;

pub(super) fn supplied_in(system: &str, at: XY) -> [(&'static str, String); 2] {
    [(SUPPLIED_IN, listed(&[system.to_owned()])), put_at(at)]
}

pub(super) fn converted_from(system: &str) -> (&'static str, String) {
    (CONVERTED_FROM, system.to_owned())
}

pub(super) fn supplied_system(e: &EntityType) -> Option<&str> {
    value(e, CONVERTED_FROM).or_else(|| value(e, SUPPLIED_IN).filter(|_| came_in_one_system(e)))
}

fn put_at(at: XY) -> (&'static str, String) {
    (PUT_AT, format!("{} {}", at[0], at[1]))
}

fn listed(systems: &[String]) -> String {
    match systems {
        [one] if self::systems(one) == [one.as_str()] => one.clone(),
        several => serde_json::json!(several).to_string(),
    }
}

fn systems(stored: &str) -> Vec<String> {
    serde_json::from_str(stored).ok().filter(|several: &Vec<String>| !several.is_empty()).unwrap_or_else(|| vec![stored.to_owned()])
}

pub(super) fn states_its_system(e: &EntityType) -> bool {
    value(e, SUPPLIED_IN).is_some()
}

fn came_in_one_system(e: &EntityType) -> bool {
    value(e, SUPPLIED_IN).is_none_or(|stored| systems(stored).len() == 1)
}

pub(crate) fn came_in(e: &EntityType, system: &str) -> bool {
    value(e, SUPPLIED_IN).is_some_and(|stored| matches!(systems(stored).as_slice(), [one] if one_plane(one, system)))
}

fn one_plane(a: &str, b: &str) -> bool {
    crs::without_height(a).eq_ignore_ascii_case(&crs::without_height(b))
}

pub(crate) fn now_in_the_project(e: &mut EntityType, project: &Site) {
    if !states_its_system(e) {
        return;
    }
    let Some(mut record) = e.common().extended_data.get_record(crate::bridge::XDATA_APP).cloned() else { return };
    let at = DrawingPoint::read(e).map(|point| point.xy).or_else(|| axis_on_any_layer(e).map(|axis| axis.at(0.0).0)).unwrap_or_else(|| bounds(e)[0]);
    for (key, now) in supplied_in(&crs::without_height(&project.crs), at) {
        for value in &mut record.values {
            if matches!(value, XDataValue::String(pair) if pair.strip_prefix(key).is_some_and(|rest| rest.starts_with('='))) {
                *value = XDataValue::String(format!("{key}={now}").into());
            }
        }
    }
    e.common_mut().extended_data.upsert_record(record);
}

fn files_without_a_system(doc: &CadDocument, wanted: &dyn Fn(Handle) -> bool) -> Vec<String> {
    let files: BTreeSet<String> = doc
        .model_space_entities()
        .filter(|e| wanted(e.common().handle) && value(e, "bron").is_some() && !states_its_system(e))
        .filter(|e| DrawingPoint::is_survey(e) || data_value(e, "terrein").is_some() || axis_on_any_layer(e).is_some())
        .filter_map(|e| data_value(e, "bron"))
        .filter(|file| file.to_lowercase().ends_with(".xml"))
        .collect();
    files.into_iter().collect()
}

fn stands_where_it_was_put(e: &EntityType, now: &[XY], f: f64) -> bool {
    let put: Vec<f64> = value(e, PUT_AT).unwrap_or_default().split(' ').filter_map(|v| v.parse().ok()).collect();
    matches!(put.as_slice(), [x, y] if now.iter().any(|now| (x - now[0]).hypot(y - now[1]) <= MILLIMETRES * f))
}

fn on_an_axis_layer(e: &EntityType) -> bool {
    e.common().layer.contains("-AM-AS-")
}

pub(super) fn drawn_axis(e: &EntityType) -> Option<Alignment> {
    on_an_axis_layer(e).then(|| axis_on_any_layer(e)).flatten()
}

pub(crate) fn axis_on_any_layer(e: &EntityType) -> Option<Alignment> {
    let drawn = matches!(e, EntityType::LwPolyline(_))
        && data_value(e, "as").is_some()
        && !["ontwerpprofiel", "verschuiving_m", "lengteprofiel", "corridor"].iter().any(|k| data_value(e, k).is_some());
    drawn.then(|| Alignment::from_entity(e)).flatten()
}

fn lies_on(e: &EntityType, axis: Handle, name: &str) -> bool {
    super::as_profiel::made_for(e, axis, name)
        || ["hoofdweg", "zijweg"].iter().any(|road| value(e, road) == Some(name))
        || value(e, "assen").is_some_and(|roads| roads.split(';').any(|road| road == name))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Supplied {
    pub system: String,
    pub moved: bool,
    pub points: usize,
    pub surfaces: Vec<String>,
    pub axes: Vec<String>,
    pub others: usize,
    pub axis_on_another_layer: bool,
    pub at: Vec<XY>,
    pub handles: Vec<Handle>,
}

impl Supplied {
    fn holds_more_than_points_and_surfaces_to_erase(&self) -> bool {
        self.others > 0 || self.axis_on_another_layer
    }

    fn stays_when_read_again(&self) -> bool {
        self.points > 0 || !self.surfaces.is_empty() || self.holds_more_than_points_and_surfaces_to_erase()
    }

    pub fn names(&self) -> Vec<String> {
        let points = (self.points > 0).then(|| match self.points {
            1 => tr("1 punt", "1 point").to_owned(),
            n => trf!("{n} punten", "{n} points"),
        });
        let axes = self.axes.iter().map(|name| format!("{} {name}", tr("as", "alignment")));
        let surfaces = self.surfaces.iter().map(|name| format!("{} {name}", tr("oppervlak", "surface")));
        let others = (self.others > 0).then(|| match self.others {
            1 => tr("1 ander object", "1 other object").to_owned(),
            n => trf!("{n} andere objecten", "{n} other objects"),
        });
        axes.chain(surfaces).chain(points).chain(others).collect()
    }
}

#[derive(Default)]
struct Parts(Vec<Supplied>);

impl Parts {
    fn each(&mut self, systems: &[String], moved: bool, handles: &[Handle], at: impl IntoIterator<Item = XY>, name: impl Fn(&mut Supplied)) {
        let at: Vec<XY> = at.into_iter().collect();
        for system in systems {
            let i = self.0.iter().position(|part| part.system == *system && part.moved == moved).unwrap_or_else(|| {
                self.0.push(Supplied { system: system.clone(), moved, points: 0, surfaces: Vec::new(), axes: Vec::new(), others: 0, axis_on_another_layer: false, at: Vec::new(), handles: Vec::new() });
                self.0.len() - 1
            });
            name(&mut self.0[i]);
            self.0[i].at.extend(&at);
            self.0[i].handles.extend(handles);
        }
    }
}

struct Surface<'a> {
    first: &'a EntityType,
    faces: Vec<Handle>,
    wanted: bool,
    corners: [XY; 2],
}

fn corners(points: impl IntoIterator<Item = XY>) -> Option<[XY; 2]> {
    points.into_iter().map(|p| [p; 2]).reduce(|[low, high], [p, _]| {
        [[low[0].min(p[0]), low[1].min(p[1])], [high[0].max(p[0]), high[1].max(p[1])]]
    })
}

fn lies_within(inner: &[XY; 2], outer: &[XY; 2]) -> bool {
    (0..2).all(|axis| inner[0][axis] >= outer[0][axis] && inner[1][axis] <= outer[1][axis])
}

fn supplied_parts(doc: &CadDocument, site: Option<&Site>, f: f64, wanted: &dyn Fn(Handle) -> bool) -> Vec<Supplied> {
    let metres = |p: XY| match site {
        Some(site) => site.metric(site.from_drawing(p, f)).metres(),
        None => [p[0] / f, p[1] / f],
    };
    let mut parts = Parts::default();
    let mut terrains = None;
    let mut keys: HashMap<String, usize> = HashMap::new();
    let mut surfaces: Vec<Surface> = Vec::new();
    let mut borders: Vec<Surface> = Vec::new();
    for e in doc.model_space_entities() {
        let Some(stored) = value(e, SUPPLIED_IN) else { continue };
        let handle = e.common().handle;
        if let Some(point) = DrawingPoint::read(e).filter(|point| point.survey) {
            if wanted(handle) {
                parts.each(&systems(stored), !stands_where_it_was_put(e, &[point.xy], f), &[handle], [metres(point.xy)], |part| part.points += 1);
            }
        } else if let Some(axis) = axis_on_any_layer(e) {
            if wanted(handle) || doc.model_space_entities().any(|other| wanted(other.common().handle) && lies_on(other, handle, &axis.name)) {
                let ends = [0.0, axis.length()].map(|s| axis.at(s).0);
                let along = axis.segs.iter().flat_map(|s| [s.at(0.0).0, s.at(s.length()).0]).map(metres);
                parts.each(&systems(stored), !stands_where_it_was_put(e, &ends, f), &[handle], along, |part| {
                    part.axes.push(axis.name.clone());
                    part.axis_on_another_layer |= !on_an_axis_layer(e);
                });
            }
        } else if let EntityType::Polyline3D(border) = e {
            if let (true, Some(corners)) = (wanted(handle), corners(border.vertices.iter().map(|v| [v.position.x, v.position.y]))) {
                borders.push(Surface { first: e, faces: vec![handle], wanted: true, corners });
            }
        } else if let Some(corners) = corners(super::terrein::triangles_of(e).into_iter().flatten().map(|p| [p[0], p[1]])) {
            let terrains = terrains.get_or_insert_with(|| TerrainGroups::new(doc));
            let key = if super::levering::placed_only(e) { terrains.delivery(e) } else { terrains.key(e) };
            let i = *keys.entry(key).or_insert_with(|| {
                surfaces.push(Surface { first: e, faces: Vec::new(), wanted: false, corners });
                surfaces.len() - 1
            });
            let surface = &mut surfaces[i];
            surface.wanted |= wanted(handle);
            surface.faces.push(handle);
            surface.corners = self::corners(surface.corners.into_iter().chain(corners)).unwrap_or(corners);
        } else if wanted(handle) {
            let [low, high] = bounds(e);
            let around = [low, [high[0], low[1]], high, [low[0], high[1]]];
            parts.each(&systems(stored), !stands_where_it_was_put(e, &around, f), &[handle], around.map(metres), |part| part.others += 1);
        }
    }
    let unmoved = |surface: &Surface| stands_where_it_was_put(surface.first, &surface.corners[..1], f);
    for surface in surfaces.iter().filter(|surface| surface.wanted).chain(&borders) {
        let Surface { first, corners, faces, .. } = surface;
        let key = super::uitwisseling::record_key(first);
        let stands = unmoved(surface) || surfaces.iter().any(|whole| {
            super::uitwisseling::record_key(whole.first) == key && lies_within(corners, &whole.corners) && unmoved(whole)
        });
        let name = value(first, "terrein").unwrap_or(tr("Maaiveld", "Ground"));
        parts.each(&systems(value(first, SUPPLIED_IN).unwrap_or_default()), !stands, faces, corners.map(metres), |part| {
            if !part.surfaces.iter().any(|known| known == name) {
                part.surfaces.push(name.to_owned());
            }
        });
    }
    parts.0
}

fn outside_the_project(parts: Vec<Supplied>, site: Option<&Site>) -> Vec<Supplied> {
    parts.into_iter().filter(|part| site.is_none_or(|site| !super::landxml::stands_in_the_project_system(part, site))).collect()
}

pub(crate) fn unresolved(doc: &CadDocument, site: Option<&Site>, f: f64, wanted: &dyn Fn(Handle) -> bool) -> Vec<Supplied> {
    outside_the_project(supplied_parts(doc, site, f, wanted), site)
}

struct Part {
    supplied: Supplied,
    of_one_system: bool,
    plane: Option<String>,
    around: [XY; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Belongs {
    ToTheProject,
    To(usize),
    Unclear,
}

pub(crate) struct Elsewhere {
    parts: Vec<Part>,
    of: HashMap<Handle, usize>,
    unclear: HashSet<Handle>,
    not_rebuilt: BTreeSet<Handle>,
    confirmed: Option<String>,
}

pub(super) fn lie_further_apart_than(a: &EntityType, b: &EntityType, distance: f64) -> bool {
    apart(&bounds(a), &bounds(b)) > distance
}

fn apart(a: &[XY; 2], b: &[XY; 2]) -> f64 {
    let gap = [0, 1].map(|axis| (a[0][axis] - b[1][axis]).max(b[0][axis] - a[1][axis]).max(0.0));
    gap[0].hypot(gap[1])
}

fn overlap(a: &[XY; 2], b: &[XY; 2]) -> bool {
    apart(a, b) == 0.0
}

fn bounds(e: &EntityType) -> [XY; 2] {
    let b = e.as_entity().bounding_box();
    [[b.min.x, b.min.y], [b.max.x, b.max.y]]
}

pub(crate) enum DrawnBy {
    Command { subject: String },
    File,
}

pub(crate) struct DrawnTogether {
    pub by: DrawnBy,
    pub handles: Vec<Handle>,
}

impl DrawnTogether {
    pub(crate) fn read() -> Vec<DrawnTogether> {
        let drawn = crate::bridge::index_read().into_iter().filter_map(|(kind, key, handles)| {
            let subject = match kind.as_str() {
                super::rerun::KIND => key.split_once(':').map_or(String::new(), |(_, subject)| subject.to_owned()),
                "labels" | "codes" | "grading" => String::new(),
                "kantlijnlabel" => key,
                _ => return None,
            };
            Some(DrawnTogether { by: DrawnBy::Command { subject }, handles })
        });
        let files = crate::bridge::ImportRecord::all().into_iter().filter(|import| import.source == "LandXML");
        drawn.chain(files.map(|import| DrawnTogether { by: DrawnBy::File, handles: import.handles() })).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Source {
    Object(Handle),
    Alignment(String),
    Terrain(Option<char>),
}

fn handle(text: &str) -> Option<Handle> {
    super::api::parse_handle(text).ok()
}

fn terrain_named(word: &str) -> Option<Source> {
    let (status, picked) = word.split_once('-').map_or((word, None), |(status, picked)| (status, Some(picked)));
    let status = matches!(status, "B" | "N" | "T" | "V" | "R" | "G").then(|| status.chars().next()).flatten()?;
    match picked {
        None => Some(Source::Terrain(Some(status))),
        Some(digest) => (digest.len() == 64).then_some(Source::Terrain(None)),
    }
}

fn made_for_spot(e: &EntityType) -> Option<[XY; 2]> {
    let (x, y) = value(e, "plek")?.split_once(',')?;
    Some([[x.parse().ok()?, y.parse().ok()?]; 2])
}

fn sources_in_data(e: &EntityType) -> Vec<Source> {
    let named = |key: &str| value(e, key).map(|name| Source::Alignment(name.to_owned()));
    let mut found = Vec::new();
    if value(e, "label").is_some() {
        found.extend(value(e, "bron").and_then(|source| match source.strip_prefix("tin:") {
            Some(status) => Some(Source::Terrain(status.chars().next())),
            None => handle(source).map(Source::Object),
        }));
    }
    found.extend(value(e, "kavel").and_then(handle).map(Source::Object));
    if axis_on_any_layer(e).is_none() {
        found.extend(value(e, "as_handle").and_then(handle).map(Source::Object).or_else(|| named("as")));
    }
    found.extend(["hoofdweg", "zijweg"].into_iter().filter_map(named));
    found.extend(value(e, "assen").into_iter().flat_map(|roads| roads.split(';')).map(|road| Source::Alignment(road.to_owned())));
    found
}

struct Origins<'a> {
    doc: &'a CadDocument,
    found: &'a Elsewhere,
    groups: Vec<(Option<Vec<Source>>, &'a [Handle])>,
    groups_of: HashMap<Handle, Vec<usize>>,
    axes: Vec<(Handle, String)>,
    faces: Vec<(Handle, char, [XY; 2])>,
    terrains: HashMap<Option<char>, BTreeMap<Belongs, [XY; 2]>>,
    known: HashMap<Handle, Option<Belongs>>,
}

impl<'a> Origins<'a> {
    fn of(doc: &'a CadDocument, found: &'a Elsewhere, drawn_together: &'a [DrawnTogether]) -> Origins<'a> {
        let mut groups_of: HashMap<Handle, Vec<usize>> = HashMap::new();
        let mut groups = Vec::new();
        for DrawnTogether { by, handles } in drawn_together {
            let sources = match by {
                DrawnBy::File => None,
                DrawnBy::Command { subject } => {
                    let words = || subject.split(' ');
                    let objects = words().map_while(|word| handle(word).filter(|h| doc.get_entity(*h).is_some() && !handles.contains(h))).map(Source::Object);
                    let mut sources: Vec<Source> = objects.chain(words().filter_map(terrain_named)).collect();
                    for source in handles.iter().filter_map(|h| doc.get_entity(*h)).flat_map(sources_in_data) {
                        if !sources.contains(&source) { sources.push(source) }
                    }
                    Some(sources)
                }
            };
            for h in handles {
                groups_of.entry(*h).or_default().push(groups.len());
            }
            groups.push((sources, handles.as_slice()));
        }
        Origins {
            doc,
            found,
            groups,
            groups_of,
            axes: doc.model_space_entities().filter_map(|e| Some((e.common().handle, axis_on_any_layer(e)?.name))).collect(),
            faces: doc.model_space_entities().filter_map(|e| Some((e.common().handle, super::terrein::terrain_status(e)?, bounds(e)))).collect(),
            terrains: HashMap::new(),
            known: HashMap::new(),
        }
    }

    fn belongs(&mut self, h: Handle) -> Option<Belongs> {
        if let Some(known) = self.known.get(&h) {
            return *known;
        }
        let e = self.doc.get_entity(h)?;
        self.known.insert(h, None);
        let belongs = self.decided(h, e);
        self.known.insert(h, Some(belongs));
        Some(belongs)
    }

    fn decided(&mut self, h: Handle, e: &EntityType) -> Belongs {
        if let Some(part) = self.found.of.get(&h) {
            return Belongs::To(*part);
        }
        if states_its_system(e) || crate::profielkader::is_profile_graphics(e) {
            return Belongs::ToTheProject;
        }
        let groups = self.groups_of.get(&h).cloned().unwrap_or_default();
        let of_a_file = groups.iter().find(|group| self.groups[**group].0.is_none()).map(|group| self.groups[*group].1);
        let mut sources = sources_in_data(e);
        if sources.is_empty() {
            sources = groups.iter().filter_map(|group| self.groups[*group].0.clone()).flatten().collect();
        }
        let at = made_for_spot(e).unwrap_or_else(|| bounds(e));
        let recorded = !sources.is_empty() || groups.iter().any(|group| self.groups[*group].0.is_some());
        let mut owners: BTreeSet<Belongs> = sources.iter().flat_map(|source| self.owners(source, h, &at)).collect();
        if let (true, Some(file)) = (owners.is_empty(), of_a_file) {
            owners.extend(self.nearest_of(file, &at));
        }
        match (owners.len(), owners.first()) {
            (1, Some(only)) => *only,
            (0, _) if !recorded || !self.found.parts.iter().any(|part| overlap(&part.around, &at)) => Belongs::ToTheProject,
            _ => Belongs::Unclear,
        }
    }

    fn owners(&mut self, source: &Source, of: Handle, at: &[XY; 2]) -> Vec<Belongs> {
        match source {
            Source::Object(h) if *h == of => Vec::new(),
            Source::Object(h) => self.belongs(*h).into_iter().collect(),
            Source::Alignment(name) => {
                let named: Vec<Handle> = self.axes.iter().filter(|(h, known)| known == name && *h != of).map(|(h, _)| *h).collect();
                named.into_iter().filter_map(|h| self.belongs(h)).collect()
            }
            Source::Terrain(status) => {
                let owners = self.terrain(*status);
                let several = owners.len() > 1;
                let under: Vec<Belongs> = owners.into_iter().filter(|(_, ground)| !several || overlap(ground, at)).map(|(owner, _)| owner).collect();
                if several && under.is_empty() { vec![Belongs::Unclear] } else { under }
            }
        }
    }

    fn terrain(&mut self, status: Option<char>) -> BTreeMap<Belongs, [XY; 2]> {
        if let Some(known) = self.terrains.get(&status) {
            return known.clone();
        }
        let mut owners: BTreeMap<Belongs, [XY; 2]> = BTreeMap::new();
        for (face, _, at) in self.faces.clone().into_iter().filter(|(_, of, _)| status.is_none_or(|status| status == *of)) {
            let Some(owner) = self.belongs(face) else { continue };
            let whole = owners.entry(owner).or_insert(at);
            *whole = corners(whole.iter().copied().chain(at)).unwrap_or(at);
        }
        self.terrains.insert(status, owners.clone());
        owners
    }

    fn nearest_of(&self, file: &[Handle], at: &[XY; 2]) -> Option<Belongs> {
        let stamped = file.iter().filter_map(|h| self.doc.get_entity(*h)).filter(|e| states_its_system(e));
        let nearest = stamped.min_by(|a, b| apart(&bounds(a), at).total_cmp(&apart(&bounds(b), at)))?;
        Some(self.found.of.get(&nearest.common().handle).map_or(Belongs::ToTheProject, |part| Belongs::To(*part)))
    }
}

fn on_points_of_the_project(doc: &CadDocument, f: f64) -> HashSet<Handle> {
    let cell = |p: XY| p.map(|v| (v / (MILLIMETRES * f)).round() as i64);
    let points: HashSet<[i64; 2]> = doc.model_space_entities().filter(|e| !states_its_system(e)).filter_map(DrawingPoint::read).filter(|point| point.survey).map(|point| cell(point.xy)).collect();
    let on_one = |p: XY| {
        let [x, y] = cell(p);
        (-1..=1).any(|dx| (-1..=1).any(|dy| points.contains(&[x + dx, y + dy])))
    };
    let stamped = doc.model_space_entities().filter(|e| !points.is_empty() && states_its_system(e));
    let mixed: Vec<(&EntityType, String)> = stamped
        .filter_map(|e| {
            let key = super::uitwisseling::record_key(e);
            let corners: Vec<XY> = match e {
                EntityType::Polyline3D(border) => border.vertices.iter().map(|v| [v.position.x, v.position.y]).collect(),
                _ => super::terrein::triangles_of(e).into_iter().flatten().map(|p| [p[0], p[1]]).collect(),
            };
            corners.into_iter().any(on_one).then_some((e, key))
        })
        .collect();
    let keys: HashSet<&String> = mixed.iter().map(|(_, key)| key).collect();
    doc.model_space_entities()
        .filter(|e| states_its_system(e) && !keys.is_empty() && data_value(e, "terrein").is_some() && keys.contains(&super::uitwisseling::record_key(e)))
        .map(|e| e.common().handle)
        .collect()
}

impl Elsewhere {
    pub(crate) fn find(doc: &CadDocument, site: &Site, f: f64, moved_into: Option<&str>, drawn_together: impl FnOnce() -> Vec<DrawnTogether>) -> Result<Elsewhere, String> {
        let mixed = on_points_of_the_project(doc, f);
        let of_one = |e: &EntityType| came_in_one_system(e) && !mixed.contains(&e.common().handle);
        let outside: Vec<(bool, Supplied)> = [true, false].into_iter().flat_map(|one| {
            let parts = supplied_parts(doc, None, f, &|h| doc.get_entity(h).is_some_and(|e| of_one(e) == one));
            outside_the_project(parts, Some(site)).into_iter().map(move |part| (one, part))
        }).collect();
        let moved: Vec<Supplied> = outside.iter().map(|(_, part)| part).filter(|part| part.moved).cloned().collect();
        let confirmed = moved_into.map(|system| confirm(system, &moved, Some(site))).transpose()?.flatten();
        let mut found = Elsewhere { parts: Vec::new(), of: HashMap::new(), unclear: HashSet::new(), not_rebuilt: BTreeSet::new(), confirmed };
        for (of_one_system, supplied) in outside {
            if supplied.moved && found.confirmed.is_some() { continue }
            let plane = (!supplied.moved && of_one_system).then(|| super::landxml::plane_to_convert_from(&supplied, site)).flatten();
            for handle in &supplied.handles {
                if plane.is_none() || !found.of.contains_key(handle) {
                    found.of.insert(*handle, found.parts.len());
                }
            }
            let around = corners(supplied.handles.iter().filter_map(|h| doc.get_entity(*h)).flat_map(bounds)).unwrap_or_default();
            found.parts.push(Part { supplied, of_one_system, plane, around });
        }
        if !found.parts.is_empty() {
            let drawn_together = drawn_together();
            let mut origins = Origins::of(doc, &found, &drawn_together);
            let belongs: Vec<(Handle, Option<Belongs>)> = doc.model_space_entities().map(|e| e.common().handle).map(|h| (h, origins.belongs(h))).collect();
            for (handle, belongs) in belongs {
                match belongs {
                    Some(Belongs::To(part)) => { found.of.insert(handle, part); }
                    Some(Belongs::Unclear) => { found.unclear.insert(handle); }
                    _ => {}
                }
            }
        }
        Ok(found)
    }

    pub(crate) fn to_convert(&self) -> Vec<(&str, HashSet<Handle>)> {
        let mut planes: BTreeMap<&str, HashSet<Handle>> = BTreeMap::new();
        for (handle, part) in &self.of {
            if let Some(plane) = self.parts[*part].plane.as_deref() {
                planes.entry(plane).or_default().insert(*handle);
            }
        }
        planes.into_iter().collect()
    }

    pub(crate) fn could_not_be_rebuilt(&mut self, handles: impl IntoIterator<Item = Handle>) {
        self.not_rebuilt.extend(handles);
    }

    pub(crate) fn place_not_known(&self) -> HashSet<Handle> {
        let without_a_place = self.of.iter().filter(|(_, part)| self.parts[**part].plane.is_none()).map(|(handle, _)| *handle);
        without_a_place.chain(self.unclear.iter().copied()).chain(self.not_rebuilt.iter().copied()).collect()
    }

    pub(crate) fn told(&self, doc: &CadDocument, site: &Site, f: f64, command: &str, wanted: &dyn Fn(Handle) -> bool) -> String {
        let asked: HashSet<usize> = self.of.iter().filter(|(handle, _)| wanted(**handle)).map(|(_, part)| *part).collect();
        let as_asked = |i: usize| {
            let Part { supplied: whole, .. } = &self.parts[i];
            let handles: HashSet<&Handle> = whole.handles.iter().collect();
            let chosen = supplied_parts(doc, None, f, &|h| wanted(h) && handles.contains(&h));
            chosen.into_iter().find(|part| part.system == whole.system && part.moved == whole.moved).unwrap_or_else(|| whole.clone())
        };
        let those = |fits: &dyn Fn(&Part) -> bool| -> Vec<Supplied> {
            (0..self.parts.len()).filter(|i| asked.contains(i) && fits(&self.parts[*i])).map(as_asked).collect()
        };
        let project = &site.crs;
        let mut said = String::new();
        let converted = those(&|part| part.plane.is_some());
        if !converted.is_empty() {
            said += &trf!(
                " Omgerekend naar {project}, met wat ervan is gemaakt: {}.",
                " Converted to {project}, with what was made from them: {}.",
                named(&converted)
            );
        }
        let moved = those(&|part| part.plane.is_none() && part.supplied.moved);
        if !moved.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want na het inlezen verplaatst en daarom is hun plaats niet bekend: {}. Controleer of ze nu goed liggen in {project}. Zo ja, exporteer dan met: {command} STELSEL={project}.",
                " Not exported, because they were moved after the import and so their place is not known: {}. Check whether they now lie right in {project}. If so, export with: {command} STELSEL={project}.",
                named(&moved)
            );
        }
        let mixed = those(&|part| !part.of_one_system && !part.supplied.moved);
        if !mixed.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want gemaakt van onderdelen uit meer dan één stelsel: {}. {}.",
                " Not exported, because they were made from parts of more than one system: {}. {}.",
                named(&mixed),
                way_back(&mixed.iter().collect::<Vec<_>>())
            );
        }
        let unknown = those(&|part| part.plane.is_none() && part.of_one_system && !part.supplied.moved);
        if !unknown.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want uit hun coördinatenstelsel is geen plaats in {project} te bepalen: {}. {}.",
                " Not exported, because their coordinate system gives no place in {project}: {}. {}.",
                named(&unknown),
                way_back(&unknown.iter().collect::<Vec<_>>())
            );
        }
        let unclear = self.unclear.iter().filter(|handle| wanted(**handle)).count();
        if unclear > 0 {
            said += &trf!(
                " Niet geëxporteerd: {unclear} objecten waarvan niet vaststaat of ze bij het project horen of bij {}. Wis wat bij die onderdelen hoort, lees hun bestanden opnieuw in nu de projectlocatie is ingesteld, en maak het opnieuw; dan gaat de rest mee.",
                " Not exported: {unclear} objects that may belong to the project or to {}. Erase what belongs to those parts, import their files again now that the project location is set, and make it again; then the rest is exported.",
                named(self.parts.iter().map(|part| &part.supplied))
            );
        }
        let not_rebuilt: Vec<String> = self.not_rebuilt.iter().filter(|handle| wanted(**handle)).map(|handle| super::api::handle_text(*handle)).collect();
        if !not_rebuilt.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want niet om te rekenen naar {project}: {} objecten ({}).",
                " Not exported, because they could not be converted to {project}: {} objects ({}).",
                not_rebuilt.len(),
                super::landxml::first_few(&not_rebuilt, ", ")
            );
        }
        let nameless = files_without_a_system(doc, wanted);
        if !nameless.is_empty() {
            said += &trf!(
                " Van {} is geen coördinatenstelsel bekend: wat eruit kwam is geëxporteerd zoals het getekend is, in {project}. Klopt dat niet, wis het dan en lees het bestand opnieuw in.",
                " No coordinate system is known for {}: what came from it is exported as it is drawn, in {project}. If that is not right, erase it and import the file again.",
                super::landxml::first_few(&nameless, ", ")
            );
        }
        if let Some(confirmed) = &self.confirmed {
            said += &format!(" {}{}.", confirmed[..1].to_uppercase(), &confirmed[1..]);
        }
        said
    }
}

pub(super) fn made_from(ctx: &Ctx, doc: &CadDocument, sources: &HashSet<Handle>, at: XY) -> Vec<(&'static str, String)> {
    let parts = supplied_parts(doc, ctx.site.as_ref(), ctx.f, &|h| sources.contains(&h));
    let mut systems: Vec<String> = Vec::new();
    for part in &parts {
        if !systems.iter().any(|known| one_plane(known, &part.system)) {
            systems.push(part.system.clone());
        }
    }
    if systems.is_empty() {
        return Vec::new();
    }
    let of_the_project = |e: &EntityType| !states_its_system(e) && (DrawingPoint::is_survey(e) || data_value(e, "terrein").is_some() || matches!(e, EntityType::Line(_) | EntityType::LwPolyline(_) | EntityType::Polyline3D(_)));
    if let Some(site) = ctx.site.as_ref().filter(|site| !systems.iter().any(|known| one_plane(known, &site.crs)) && sources.iter().filter_map(|h| doc.get_entity(*h)).any(of_the_project)) {
        systems.push(site.crs.clone());
    }
    let outside = outside_the_project(parts, ctx.site.as_ref());
    let moved = !outside.is_empty() && outside.iter().all(|part| part.moved);
    std::iter::once((SUPPLIED_IN, listed(&systems))).chain((!moved).then(|| put_at(at))).collect()
}

fn named<'a>(parts: impl IntoIterator<Item = &'a Supplied>) -> String {
    parts.into_iter().map(|part| format!("{} ({})", part.system, super::landxml::first_few(&part.names(), ", "))).collect::<Vec<_>>().join("; ")
}

fn way_back(parts: &[&Supplied]) -> String {
    let (local, mapped): (Vec<&Supplied>, Vec<&Supplied>) = parts.iter().partition(|part| super::landxml::local_name(&part.system));
    let again = (!mapped.is_empty()).then(|| if mapped.iter().any(|part| part.holds_more_than_points_and_surfaces_to_erase()) {
        trf!("Ontgrendel hun lagen, wis deze onderdelen en wat ervan is gemaakt, lees hun bestanden opnieuw in nu de projectlocatie is ingesteld, en maak het opnieuw", "Unlock their layers, erase these parts and what was made from them, import their files again now that the project location is set, and make it again")
    } else if mapped.iter().any(|part| part.stays_when_read_again()) {
        trf!("Ontgrendel hun lagen, wis deze punten en oppervlakken en wat ervan is gemaakt, lees hun bestanden opnieuw in nu de projectlocatie is ingesteld, en maak het opnieuw", "Unlock their layers, erase these points and surfaces and what was made from them, import their files again now that the project location is set, and make it again")
    } else {
        trf!("Lees hun bestanden opnieuw in, nu de projectlocatie is ingesteld", "Import their files again, now that the project location is set")
    });
    let to_move = (!local.is_empty()).then(|| trf!("Verplaats de onderdelen met lokale coördinaten met bekende punten", "Move the parts with local coordinates using known points"));
    again.into_iter().chain(to_move).collect::<Vec<_>>().join(". ")
}

pub(crate) fn why_no_system(parts: &[Supplied], site: Option<&Site>, command: &str) -> String {
    let all = named(parts);
    match (site.map(|site| &site.crs), parts) {
        (Some(project), _) => {
            let (moved, standing): (Vec<&Supplied>, Vec<&Supplied>) = parts.iter().partition(|part| part.moved);
            if standing.is_empty() {
                return trf!(
                    "het coördinatenstelsel staat niet in het bestand, want deze onderdelen kwamen binnen in een ander stelsel en zijn daarna verplaatst: {all}. Controleer of ze nu goed liggen in {project}. Zo ja, exporteer dan met: {command} STELSEL={project}",
                    "the file does not state its coordinate system, because these parts came in from another system and were moved after the import: {all}. Check whether they now lie right in {project}. If so, export with: {command} STELSEL={project}"
                );
            }
            let also = if moved.is_empty() { String::new() } else {
                trf!(" Na het inlezen verplaatst: {}.", " Moved after the import: {}.", named(moved.iter().copied()))
            };
            trf!(
                "het coördinatenstelsel staat niet in het bestand, want niet alles staat in {project}. Binnengekomen in een ander stelsel en niet omgerekend: {}.{also} {}. Of selecteer de andere onderdelen en exporteer die",
                "the file does not state its coordinate system, because not everything is in {project}. Came in from another system and was not converted: {}.{also} {}. Or select the other parts and export those",
                named(standing.iter().copied()),
                way_back(&standing)
            )
        }
        (None, []) => trf!(
            "het coördinatenstelsel staat niet in het bestand, want de tekening heeft geen projectlocatie; stel die in met het stelsel van deze coördinaten (GIS → Locatie, of GIS_SITE) en exporteer opnieuw",
            "the file does not state its coordinate system, because the drawing has no project location; set it in the system of these coordinates (GIS → Location, or GIS_SITE) and export again"
        ),
        (None, [one]) if super::landxml::local_name(&one.system) => trf!(
            "het coördinatenstelsel staat niet in het bestand, want de coördinaten zijn lokaal: {all}. Verplaats de onderdelen met bekende punten naar hun plaats op de kaart, stel de projectlocatie in (GIS → Locatie, of GIS_SITE) en exporteer opnieuw",
            "the file does not state its coordinate system, because the coordinates are local: {all}. Move the parts to their place on the map using known points, set the project location (GIS → Location, or GIS_SITE) and export again"
        ),
        (None, [_]) => trf!(
            "het coördinatenstelsel staat niet in het bestand, want de tekening heeft geen projectlocatie; stel die in met het stelsel van deze coördinaten (GIS → Locatie, of GIS_SITE) en exporteer opnieuw. Binnengekomen in {all}",
            "the file does not state its coordinate system, because the drawing has no project location; set it in the system of these coordinates (GIS → Location, or GIS_SITE) and export again. Came in from {all}"
        ),
        (None, _) => trf!(
            "het coördinatenstelsel staat niet in het bestand, want de tekening heeft geen projectlocatie en de coördinaten komen uit verschillende stelsels: {all}. Stel de projectlocatie in (GIS → Locatie, of GIS_SITE) en exporteer opnieuw; het antwoord noemt dan wat je opnieuw moet inlezen",
            "the file does not state its coordinate system, because the drawing has no project location and its coordinates come from different systems: {all}. Set the project location (GIS → Location, or GIS_SITE) and export again; the answer then names what to import again"
        ),
    }
}

pub(crate) fn confirm(given: &str, parts: &[Supplied], site: Option<&Site>) -> Result<Option<String>, String> {
    let Some(site) = site else {
        return Err(trf!("STELSEL={given}: stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE)", "STELSEL={given}: set the project location first (GIS → Location, or GIS_SITE)"));
    };
    let project = &site.crs;
    if !crs::without_height(given.trim()).eq_ignore_ascii_case(&crs::without_height(project)) {
        return Err(trf!(
            "STELSEL={given}: je bevestigt hiermee dat verplaatste onderdelen nu in het projectstelsel liggen, en dat is {project}. Er is niets geëxporteerd",
            "STELSEL={given}: this confirms that moved parts now lie in the project's system, and that is {project}. Nothing was exported"
        ));
    }
    let standing: Vec<&Supplied> = parts.iter().filter(|part| !part.moved).collect();
    if !standing.is_empty() {
        return Err(trf!(
            "STELSEL={given} geldt alleen voor onderdelen die na het inlezen zijn verplaatst. Deze staan nog zoals ze binnenkwamen: {}. {}. Er is niets geëxporteerd",
            "STELSEL={given} only goes for parts that were moved after the import. These still stand as they came in: {}. {}. Nothing was exported",
            named(standing.iter().copied()),
            way_back(&standing)
        ));
    }
    Ok((!parts.is_empty()).then(|| trf!(
        "na het inlezen verplaatst en met STELSEL bevestigd in {project}: {}",
        "moved after the import and confirmed with STELSEL to lie in {project}: {}",
        named(parts)
    )))
}
