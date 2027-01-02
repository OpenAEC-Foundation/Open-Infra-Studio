use std::collections::{BTreeSet, HashMap, HashSet};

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
const MILLIMETRES: f64 = 0.002;

pub(super) fn supplied_in(system: &str, at: XY) -> [(&'static str, String); 2] {
    [(SUPPLIED_IN, listed(&[system.to_owned()])), put_at(at)]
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

pub(crate) fn now_in_the_project(e: &mut EntityType) {
    let Some(mut record) = e.common().extended_data.get_record(crate::bridge::XDATA_APP).cloned() else { return };
    record.values.retain(|value| !matches!(value, XDataValue::String(pair) if [SUPPLIED_IN, PUT_AT].iter().any(|key| pair.strip_prefix(key).is_some_and(|rest| rest.starts_with('=')))));
    e.common_mut().extended_data.upsert_record(record);
}

fn files_without_a_system(doc: &CadDocument, wanted: &dyn Fn(Handle) -> bool) -> Vec<String> {
    let files: BTreeSet<String> = doc
        .model_space_entities()
        .filter(|e| wanted(e.common().handle) && value(e, "bron").is_some() && !states_its_system(e))
        .filter(|e| DrawingPoint::is_survey(e) || data_value(e, "terrein").is_some() || drawn_axis(e).is_some())
        .filter_map(|e| data_value(e, "bron"))
        .filter(|file| file.to_lowercase().ends_with(".xml"))
        .collect();
    files.into_iter().collect()
}

fn stands_where_it_was_put(e: &EntityType, now: &[XY], f: f64) -> bool {
    let put: Vec<f64> = value(e, PUT_AT).unwrap_or_default().split(' ').filter_map(|v| v.parse().ok()).collect();
    matches!(put.as_slice(), [x, y] if now.iter().any(|now| (x - now[0]).hypot(y - now[1]) <= MILLIMETRES * f))
}

pub(super) fn drawn_axis(e: &EntityType) -> Option<Alignment> {
    let drawn = matches!(e, EntityType::LwPolyline(_))
        && e.common().layer.contains("-AM-AS-")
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
    pub at: Vec<XY>,
    pub handles: Vec<Handle>,
}

impl Supplied {
    fn stays_when_read_again(&self) -> bool {
        self.points > 0 || !self.surfaces.is_empty()
    }

    pub fn names(&self) -> Vec<String> {
        let points = (self.points > 0).then(|| match self.points {
            1 => tr("1 punt", "1 point").to_owned(),
            n => trf!("{n} punten", "{n} points"),
        });
        let axes = self.axes.iter().map(|name| format!("{} {name}", tr("as", "alignment")));
        let surfaces = self.surfaces.iter().map(|name| format!("{} {name}", tr("oppervlak", "surface")));
        axes.chain(surfaces).chain(points).collect()
    }
}

#[derive(Default)]
struct Parts(Vec<Supplied>);

impl Parts {
    fn each(&mut self, systems: &[String], moved: bool, handles: &[Handle], at: impl IntoIterator<Item = XY>, name: impl Fn(&mut Supplied)) {
        let at: Vec<XY> = at.into_iter().collect();
        for system in systems {
            let i = self.0.iter().position(|part| part.system == *system && part.moved == moved).unwrap_or_else(|| {
                self.0.push(Supplied { system: system.clone(), moved, points: 0, surfaces: Vec::new(), axes: Vec::new(), at: Vec::new(), handles: Vec::new() });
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
        } else if let Some(axis) = drawn_axis(e) {
            if wanted(handle) || doc.model_space_entities().any(|other| wanted(other.common().handle) && lies_on(other, handle, &axis.name)) {
                let ends = [0.0, axis.length()].map(|s| axis.at(s).0);
                let along = axis.segs.iter().flat_map(|s| [s.at(0.0).0, s.at(s.length()).0]).map(metres);
                parts.each(&systems(stored), !stands_where_it_was_put(e, &ends, f), &[handle], along, |part| part.axes.push(axis.name.clone()));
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
}

pub(crate) struct Elsewhere {
    parts: Vec<Part>,
    of: HashMap<Handle, usize>,
    on_two_grounds: HashSet<Handle>,
}

type Place = (Option<usize>, [XY; 2]);

fn apart(a: &[XY; 2], b: &[XY; 2]) -> f64 {
    let gap = [0, 1].map(|axis| (a[0][axis] - b[1][axis]).max(b[0][axis] - a[1][axis]).max(0.0));
    gap[0].hypot(gap[1])
}

fn nearest<'a>(to: &[XY; 2], among: impl IntoIterator<Item = &'a Place>) -> Option<Option<usize>> {
    among.into_iter().min_by(|(_, a), (_, b)| apart(a, to).total_cmp(&apart(b, to))).map(|(part, _)| *part)
}

fn bounds(e: &EntityType) -> [XY; 2] {
    let b = e.as_entity().bounding_box();
    [[b.min.x, b.min.y], [b.max.x, b.max.y]]
}

pub(crate) struct DrawnTogether {
    pub key: String,
    pub on_ground: bool,
    pub handles: Vec<Handle>,
}

impl DrawnTogether {
    pub(crate) fn read() -> Vec<DrawnTogether> {
        let runs = crate::bridge::index_read().into_iter().filter(|(kind, _, _)| matches!(kind.as_str(), super::rerun::KIND | "labels"));
        let runs = runs.map(|(kind, key, handles)| DrawnTogether { key, on_ground: kind == super::rerun::KIND, handles });
        let files = crate::bridge::ImportRecord::all().into_iter().filter(|import| import.source == "LandXML");
        runs.chain(files.map(|import| DrawnTogether { key: String::new(), on_ground: false, handles: import.handles() })).collect()
    }
}

impl Elsewhere {
    pub(crate) fn find(doc: &CadDocument, site: &Site, f: f64, drawn_together: impl FnOnce() -> Vec<DrawnTogether>) -> Elsewhere {
        let outside: Vec<(bool, Supplied)> = [true, false].into_iter().flat_map(|one| {
            let parts = supplied_parts(doc, None, f, &|h| doc.get_entity(h).is_some_and(|e| came_in_one_system(e) == one));
            outside_the_project(parts, Some(site)).into_iter().map(move |part| (one, part))
        }).collect();
        let mut found = Elsewhere { parts: Vec::new(), of: HashMap::new(), on_two_grounds: HashSet::new() };
        if outside.is_empty() {
            return found;
        }
        for (of_one_system, supplied) in outside {
            let plane = (!supplied.moved && of_one_system).then(|| super::landxml::plane_to_convert_from(&supplied, site)).flatten();
            for handle in &supplied.handles {
                if plane.is_none() || !found.of.contains_key(handle) {
                    found.of.insert(*handle, found.parts.len());
                }
            }
            found.parts.push(Part { supplied, of_one_system, plane });
        }
        found.follow(doc, &drawn_together());
        found
    }

    fn follow(&mut self, doc: &CadDocument, drawn_together: &[DrawnTogether]) {
        let axes: Vec<(Handle, String)> = doc.model_space_entities().filter_map(|e| Some((e.common().handle, drawn_axis(e)?.name))).collect();
        let mut places: HashMap<Handle, Place> = doc.model_space_entities()
            .filter(|e| states_its_system(e) || axes.iter().any(|(axis, _)| *axis == e.common().handle))
            .map(|e| (e.common().handle, (self.of.get(&e.common().handle).copied(), bounds(e))))
            .collect();
        for e in doc.model_space_entities() {
            let handle = e.common().handle;
            if places.contains_key(&handle) { continue }
            let on = axes.iter().filter(|(axis, name)| lies_on(e, *axis, name)).map(|(axis, _)| &places[axis]);
            if let Some(part) = nearest(&bounds(e), on) {
                places.insert(handle, (part, bounds(e)));
                self.of.extend(part.map(|part| (handle, part)));
            }
        }
        let grounds = self.grounds(doc);
        for DrawnTogether { key, on_ground, handles } in drawn_together {
            let words: Vec<&str> = key.split(|c: char| !c.is_ascii_alphanumeric()).collect();
            let named: Vec<&Place> = axes.iter().filter(|(axis, _)| words.contains(&super::api::handle_text(*axis).as_str())).map(|(axis, _)| &places[axis]).collect();
            let among = if named.is_empty() { handles.iter().filter_map(|h| places.get(h)).collect() } else { named };
            for e in handles.iter().filter(|h| !places.contains_key(h)).filter_map(|h| doc.get_entity(*h)) {
                let (handle, at) = (e.common().handle, bounds(e));
                match nearest(&at, among.iter().copied()) {
                    Some(part) => self.of.extend(part.map(|part| (handle, part))),
                    None if *on_ground => {
                        let mut under = grounds.iter().filter(|(_, ground)| lies_within(&at, ground)).map(|(part, _)| *part);
                        match (under.next(), under.next()) {
                            (Some(_), Some(_)) => { self.on_two_grounds.insert(handle); }
                            (Some(Some(part)), None) => { self.of.insert(handle, part); }
                            _ => {}
                        }
                    }
                    None => {}
                }
            }
        }
    }

    fn grounds(&self, doc: &CadDocument) -> Vec<Place> {
        let mut grounds: Vec<Place> = Vec::new();
        for e in doc.model_space_entities() {
            let Some(at) = corners(super::terrein::triangles_of(e).into_iter().flatten().map(|p| [p[0], p[1]])) else { continue };
            let part = self.of.get(&e.common().handle).copied();
            match grounds.iter_mut().find(|(known, _)| *known == part) {
                Some((_, whole)) => *whole = corners(whole.iter().copied().chain(at)).unwrap_or(at),
                None => grounds.push((part, at)),
            }
        }
        grounds
    }

    pub(crate) fn confirm(&mut self, given: &str, site: &Site) -> Result<Option<String>, String> {
        let moved: Vec<Supplied> = self.parts.iter().map(|part| &part.supplied).filter(|part| part.moved).cloned().collect();
        let confirmed = confirm(given, &moved, Some(site))?;
        self.of.retain(|_, part| !self.parts[*part].supplied.moved);
        Ok(confirmed)
    }

    pub(crate) fn to_convert(&self) -> Vec<(&str, HashSet<Handle>)> {
        let mut planes: Vec<(&str, HashSet<Handle>)> = Vec::new();
        for (handle, part) in &self.of {
            let Some(plane) = self.parts[*part].plane.as_deref() else { continue };
            match planes.iter_mut().find(|(known, _)| *known == plane) {
                Some((_, handles)) => { handles.insert(*handle); }
                None => planes.push((plane, HashSet::from([*handle]))),
            }
        }
        planes.sort_by_key(|(plane, _)| *plane);
        planes
    }

    pub(crate) fn place_not_known(&self) -> HashSet<Handle> {
        self.of.iter().filter(|(_, part)| self.parts[**part].plane.is_none()).map(|(handle, _)| *handle).chain(self.on_two_grounds.iter().copied()).collect()
    }

    pub(crate) fn told(&self, doc: &CadDocument, site: &Site, f: f64, command: &str, wanted: &dyn Fn(Handle) -> bool) -> String {
        let asked: HashSet<usize> = self.of.iter().filter(|(handle, _)| wanted(**handle)).map(|(_, part)| *part).collect();
        let chosen = [true, false].map(|one| {
            let asked_for = |h| wanted(h) && doc.get_entity(h).is_some_and(|e| came_in_one_system(e) == one);
            if asked.is_empty() { Vec::new() } else { supplied_parts(doc, None, f, &asked_for) }
        });
        let as_asked = |i: &usize| {
            let Part { supplied: whole, of_one_system, .. } = &self.parts[*i];
            chosen[usize::from(!of_one_system)].iter().find(|part| part.system == whole.system && part.moved == whole.moved).unwrap_or(whole)
        };
        let those = |fits: &dyn Fn(&Part) -> bool| -> Vec<&Supplied> {
            (0..self.parts.len()).filter(|i| asked.contains(i) && fits(&self.parts[*i])).map(|i| as_asked(&i)).collect()
        };
        let project = &site.crs;
        let mut said = String::new();
        let converted = those(&|part| part.plane.is_some());
        if !converted.is_empty() {
            said += &trf!(
                " Omgerekend naar {project}, met wat ervoor is getekend: {}.",
                " Converted to {project}, with what was drawn for them: {}.",
                named(converted)
            );
        }
        let moved = those(&|part| part.plane.is_none() && part.supplied.moved);
        if !moved.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want na het inlezen verplaatst en daarom is hun plaats niet bekend: {}. Controleer of ze nu goed liggen in {project}. Zo ja, exporteer dan met: {command} STELSEL={project}.",
                " Not exported, because they were moved after the import and so their place is not known: {}. Check whether they now lie right in {project}. If so, export with: {command} STELSEL={project}.",
                named(moved)
            );
        }
        let unknown = those(&|part| part.plane.is_none() && !part.supplied.moved);
        if !unknown.is_empty() {
            said += &trf!(
                " Niet geëxporteerd, want uit hun coördinatenstelsel is geen plaats in {project} te bepalen: {}. {}.",
                " Not exported, because their coordinate system gives no place in {project}: {}. {}.",
                named(unknown.iter().copied()),
                way_back(&unknown)
            );
        }
        let on_two_grounds = self.on_two_grounds.iter().filter(|handle| wanted(**handle)).count();
        if on_two_grounds > 0 {
            said += &trf!(
                " Niet geëxporteerd: {on_two_grounds} objecten die op een terrein zijn getekend, want daar liggen terreinen uit twee stelsels op dezelfde getallen. {}.",
                " Not exported: {on_two_grounds} objects drawn on a terrain, because terrains from two systems have the same numbers there. {}.",
                way_back(&self.parts.iter().map(|part| &part.supplied).filter(|part| !part.surfaces.is_empty()).collect::<Vec<_>>())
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
        said
    }
}

pub(super) fn made_from(ctx: &Ctx, doc: &CadDocument, sources: &HashSet<Handle>, at: XY) -> Vec<(&'static str, String)> {
    let parts = supplied_parts(doc, ctx.site.as_ref(), ctx.f, &|h| sources.contains(&h));
    let mut systems: Vec<String> = Vec::new();
    for part in &parts {
        if !systems.contains(&part.system) {
            systems.push(part.system.clone());
        }
    }
    if systems.is_empty() {
        return Vec::new();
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
    let again = (!mapped.is_empty()).then(|| if mapped.iter().any(|part| part.stays_when_read_again()) {
        trf!("Wis deze punten en oppervlakken, lees hun bestanden opnieuw in nu de projectlocatie is ingesteld, en maak opnieuw wat ervan is gemaakt", "Erase these points and surfaces, import their files again now that the project location is set, and make again what was made from them")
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
