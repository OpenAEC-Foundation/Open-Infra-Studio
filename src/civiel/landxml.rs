use std::f64::consts::PI;
use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, EntityType};

use super::as_profiel::{curves_overlap, supply_design, Alignment, Pvi, Seg, SuppliedDesign};
use super::landmeten::SurveyPoint;
use super::stationing::{Equation, Equations, Stationing};
use super::terrein::{area_centroid, Tin, VertexJoin, P3};
use super::uitwisseling::map_segment;
use crate::gis::site::{Metric, Site};
use super::{Ctx, Out};
use ocs_plugin_api::host::codec::Handle;
use crate::gis::crs::{self, XY};
use crate::gis::files;
use crate::gis::vector::segment_distance;
use crate::lang::DecimalMark;
use crate::nlcs::Element;
use super::puntenwolk::trf;

#[derive(Debug, Default)]
pub struct LandXml {
    join: VertexJoin,
    pub unit: f64,
    pub elevation_unit: Option<f64>,
    pub stated_systems: Vec<String>,
    converted_from: Option<String>,
    pub vertical: super::heights::HeightReference,
    pub points: Vec<SurveyPoint>,
    pub surfaces: Vec<(String, Vec<[P3; 3]>)>,
    pub alignments: Vec<XmlAlignment>,
    pub warnings: Vec<String>,
    pub dates: super::levering::Dates,
    pub surface_dates: Vec<super::levering::Dates>,
    pub proposed: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct XmlAlignment {
    pub name: String,
    pub id: Option<String>,
    pub start: f64,
    pub segs: Vec<Seg>,
    pub spirals: usize,
    pub design: Option<XmlDesign>,
    pub equations: Vec<Equation>,
}

impl XmlAlignment {
    fn stationing(&self) -> Stationing {
        Stationing::of_file(&self.name, self.start, self.segs.iter().map(Seg::length).sum(), &self.equations)
    }
}

#[derive(Debug, Clone)]
pub struct XmlDesign {
    pub name: String,
    pub pvis: Vec<Pvi>,
}

fn local<'a>(n: &roxmltree::Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && local(c) == name)
}

fn children<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    n.children().filter(move |c| c.is_element() && local(c) == name)
}

fn text_of(n: roxmltree::Node) -> String {
    n.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect()
}

fn by_number(id: &str) -> &str {
    let id = id.trim();
    let digits = id.strip_prefix('+').unwrap_or(id);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return id;
    }
    let number = digits.trim_start_matches('0');
    if number.is_empty() { "0" } else { number }
}

fn numbers(s: &str, unit: f64, elevation: Option<f64>) -> Result<Vec<f64>, String> {
    s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).enumerate().map(|(i, t)| {
        let unit = if i == 2 { elevation.unwrap_or(unit) } else { unit };
        let value = t.parse::<f64>().map_err(|_| crate::lang::tr_format!("ongeldig getal '{t}'", "invalid number '{t}'"))? * unit;
        if !value.is_finite() { return Err(crate::lang::tr_format!("niet-eindig getal '{t}' na eenhedenconversie", "number '{t}' is not finite after unit conversion")); }
        Ok(value)
    }).collect()
}

#[derive(Default)]
struct NamedPoints<'a, 'i> {
    elevation: Option<f64>,
    first: HashMap<String, roxmltree::Node<'a, 'i>>,
    at_two_places: HashSet<String>,
}

impl<'a, 'i> NamedPoints<'a, 'i> {
    fn of(survey_points: &[roxmltree::Node<'a, 'i>], unit: f64, elevation: Option<f64>) -> Self {
        let named = || survey_points.iter().filter_map(|p| Some((p.attribute("name").or(p.attribute("oID"))?.trim().to_string(), *p)));
        let mut points = NamedPoints { elevation, ..Default::default() };
        for (name, p) in named() {
            points.first.entry(name).or_insert(p);
        }
        let place = |p| point_values(p, unit, &points, 0).ok();
        let at_two_places = named().filter(|(name, p)| place(*p).is_some_and(|here| place(points.first[name]).is_some_and(|first| first != here))).map(|(name, _)| name).collect();
        NamedPoints { at_two_places, ..points }
    }
}

fn point_values<'a, 'i>(n: roxmltree::Node<'a, 'i>, unit: f64, points: &NamedPoints<'a, 'i>, depth: usize) -> Result<Vec<f64>, String> {
    let text = text_of(n);
    if !text.trim().is_empty() { return numbers(&text, unit, points.elevation); }
    if depth > 64 { return Err(crate::lang::tr("puntverwijzing te diep of cyclisch", "point reference too deep or cyclic").into()); }
    if let Some(reference) = n.attribute("pntRef") {
        let reference = reference.trim();
        if points.at_two_places.contains(reference) {
            return Err(trf!("het bestand geeft puntnaam {} twee verschillende plaatsen", "the file gives point name {} two different places", reference));
        }
        let target = points.first.get(reference).ok_or_else(|| crate::lang::tr_format!("onbekende puntverwijzing '{reference}'", "unknown point reference '{reference}'"))?;
        return point_values(*target, unit, points, depth + 1);
    }
    Ok(Vec::new())
}

fn en<'a, 'i>(n: Option<roxmltree::Node<'a, 'i>>, unit: f64, points: &NamedPoints<'a, 'i>) -> Result<Option<XY>, String> {
    let Some(n) = n else { return Ok(None) };
    let v = point_values(n, unit, points, 0)?;
    if !(2..=3).contains(&v.len()) { return Err(crate::lang::tr_format!("{} verwacht twee of drie coördinaten", "{} needs two or three coordinates", local(&n))); }
    Ok(Some([v[1], v[0]]))
}

fn number_attr(n: roxmltree::Node, name: &str, unit: f64) -> Result<Option<f64>, String> {
    n.attribute(name).map(|text| {
        let value = text.trim().parse::<f64>().map_err(|_| crate::lang::tr_format!("ongeldig {name}: '{text}'", "invalid {name}: '{text}'"))? * unit;
        if !value.is_finite() { return Err(crate::lang::tr_format!("niet-eindig {name}", "{name} is not finite")); }
        Ok(value)
    }).transpose()
}

fn unit_of(name: &str) -> Result<f64, String> {
    crate::gis::units::length_in_metres(name).ok_or_else(|| crate::lang::tr_format!("LandXML: onbekende lengte-eenheid '{name}'; er is niets ingelezen, want de maten zouden niet kloppen", "LandXML: unknown unit of length '{name}'; nothing was read, because the sizes would be wrong"))
}

fn file_dates(root: roxmltree::Node) -> super::levering::Dates {
    let surveys = root.descendants().filter(|n| n.is_element() && matches!(local(n), "Survey" | "SurveyHeader"));
    let survey = surveys.clone().flat_map(|n| ["date", "startTime", "endTime"].into_iter().filter_map(move |a| n.attribute(a))).filter_map(super::levering::survey_date).max();
    let submitted = surveys.filter_map(|n| n.attribute("submissionDate")).filter_map(super::levering::survey_date).max();
    super::levering::Dates { survey, delivered: submitted.or_else(|| root.attribute("date").and_then(super::levering::survey_date)) }
}

fn surface_dates(surf: roxmltree::Node, file: &super::levering::Dates) -> super::levering::Dates {
    let property = |label: &str, file: &Option<String>| {
        let stated = children(surf, "Feature").flat_map(|f| children(f, "Property")).find(|p| p.attribute("label").is_some_and(|l| l.eq_ignore_ascii_case(label)));
        match stated {
            Some(p) => p.attribute("value").and_then(super::levering::survey_date),
            None => file.clone(),
        }
    };
    super::levering::Dates { survey: property("surveyDate", &file.survey), delivered: property("deliveryDate", &file.delivered) }
}

fn stated_systems(system: roxmltree::Node) -> Vec<String> {
    let generic = system.attribute("name").is_some_and(|name| matches!(name.trim().to_ascii_uppercase().as_str(), "INTERNATIONAL" | "WCS"));
    let of_plan = system.attribute("datum").is_some_and(|v| v.trim().eq_ignore_ascii_case("OfPlan"));
    ["epsgCode", "ogcWktCode", "horizontalCoordinateSystemName", "projectedCoordinateSystemName", "name", "horizontalDatum", "datum", "desc"]
        .into_iter()
        .filter_map(|key| Some((key, system.attribute(key)?.trim())))
        .filter(|(_, said)| !said.is_empty())
        .filter(|(key, said)| !generic || !(*key == "name" || *key == "desc" && said.parse::<u32>().is_ok()))
        .filter(|(key, said)| *key != "desc" || !of_plan || matches!(files::named_system(said), Ok(Some(_))))
        .map(|(key, said)| if key == "epsgCode" && said.bytes().all(|b| b.is_ascii_digit()) { format!("EPSG:{said}") } else { said.to_owned() })
        .collect()
}

fn plane_code(code: &str) -> Option<String> {
    (crs::supported(code) && !crs::is_geographic(code)).then(|| crs::without_height(code))
}

fn plane_system(said: &str, site: &Site) -> Option<String> {
    if said.eq_ignore_ascii_case(&site.crs) {
        return Some(crs::without_height(&site.crs));
    }
    plane_code(&files::named_system(said).ok()??)
}

pub(super) fn local_name(name: &str) -> bool {
    ["Local", "Assumed", "Arbitrary", "Site", "OfPlan"].iter().any(|label| name.eq_ignore_ascii_case(label))
}

impl LandXml {
    fn local_system(&self) -> Option<&str> {
        self.stated_systems.iter().rev().map(String::as_str).find(|name| local_name(name))
    }

    fn locations(&self) -> impl Iterator<Item = XY> + '_ {
        let points = self.points.iter().map(|p| [p.e, p.n]);
        let surfaces = self.surfaces.iter().flat_map(|(_, triangles)| triangles.iter().flatten().map(|p| [p[0], p[1]]));
        let axes = self.alignments.iter().flat_map(|a| a.segs.iter().flat_map(|s| [s.at(0.0).0, s.at(s.length()).0]));
        points.chain(surfaces).chain(axes)
    }

    fn source_plane(&self, site: &Site) -> files::Statement {
        plane_named(&self.stated_systems, self.unit, || self.locations(), site)
    }

    fn stated_planes(&self) -> Option<String> {
        let mut planes: Vec<String> = Vec::new();
        for code in self.stated_systems.iter().filter_map(|said| plane_code(&files::named_system(said).ok()??)) {
            if !planes.iter().any(|known| crs::same_plane(known, &code, self.locations())) {
                planes.push(code);
            }
        }
        (!planes.is_empty()).then(|| planes.join(" / "))
    }

    fn system_as_placed(&self, site: Option<&Site>, given: Option<&str>) -> Option<String> {
        let converted = given.zip(site).is_some_and(|(given, site)| crs::without_height(given) != crs::without_height(&site.crs));
        if let Some(local) = self.local_system().filter(|_| !converted) {
            return Some(local.to_owned());
        }
        match site {
            Some(site) => Some(site.crs.clone()),
            None => self.stated_planes().or_else(|| self.stated_systems.first().cloned()),
        }
    }
}

fn plane_named<L: Iterator<Item = XY>>(stated: &[String], unit: f64, locations: impl Fn() -> L, site: &Site) -> files::Statement {
    let Some(name) = stated.first() else { return Ok(None) };
    let mut planes = stated.iter().filter_map(|said| plane_system(said, site));
    if let Some(first) = planes.next() {
        if let Some(other) = planes.find(|code| !crs::same_plane(&first, code, locations())) {
            return Err(files::Unresolved::conflicting(&first, &other, unit));
        }
        return Ok(Some(first));
    }
    let (names_plane, mut candidates) = match crs::code_for_name(name) {
        Some(code) if crs::is_geographic(&code) => (false, crs::planes_on(&code)),
        _ if matches!(crs::file_key(name).as_str(), "RDNAPTRANS2008" | "RDNAPTRANS2018") => (false, vec!["EPSG:28992"]),
        _ => (true, crs::codes_for_name(name).into_iter().filter(|c| plane_code(c).is_some()).collect()),
    };
    candidates.retain(|c| crs::covers_metres(c, locations()));
    let project = crs::without_height(&site.crs);
    let area = |code: &str| crs::area_at(code, site.lon, site.lat);
    candidates.sort_by(|a, b| area(a).total_cmp(&area(b)));
    match candidates.as_slice() {
        ["EPSG:28991"] if !names_plane && project != "EPSG:28991" => Err(files::Unresolved::local_numbers(name, unit)),
        [one] if (names_plane || crs::same_plane(one, &project, locations())) && locations().next().is_some() && crs::supported(one) => Ok(Some(one.to_string())),
        [] => {
            let mut said = files::named_system(name).err().unwrap_or_else(|| files::Unresolved::named(Some(name.to_owned()), None));
            said.metres_per_unit.get_or_insert(unit);
            Err(said)
        }
        _ => Err(files::Unresolved::ambiguous(name, candidates)),
    }
}

pub(super) fn stands_in_the_project_system(part: &super::herkomst::Supplied, site: &Site) -> bool {
    let locations = || part.at.iter().copied();
    !local_name(&part.system)
        && plane_named(std::slice::from_ref(&part.system), 1.0, locations, site).ok().flatten()
            .is_some_and(|plane| crs::same_plane(&plane, &crs::without_height(&site.crs), locations()))
}

pub(super) fn plane_to_convert_from(part: &super::herkomst::Supplied, site: &Site) -> Option<String> {
    let locations = || part.at.iter().copied();
    let plane = (!local_name(&part.system)).then(|| plane_named(std::slice::from_ref(&part.system), 1.0, locations, site).ok().flatten()).flatten()?;
    let unit = crs::plane_unit_in_metres(&plane);
    let to_site = crs::Transformer::new(&plane, &site.crs).ok()?;
    (crs::covers_metres(&plane, locations()) && locations().all(|p| to_site.apply(p.map(|v| v / unit)).is_ok())).then_some(plane)
}

fn carried(seg: &Seg, place: &dyn Fn(XY) -> Result<XY, String>) -> Result<Seg, String> {
    let (start, end) = (seg.at(0.0).0, seg.at(seg.length()).0);
    let anchor = match seg {
        Seg::Line { a, b } => return Ok(Seg::Line { a: place(*a)?, b: place(*b)? }),
        Seg::Arc { c, sweep, .. } if sweep.abs() > PI => *c,
        _ => end,
    };
    let (placed, placed_anchor) = (place(start)?, place(anchor)?);
    let (was, is) = ([anchor[0] - start[0], anchor[1] - start[1]], [placed_anchor[0] - placed[0], placed_anchor[1] - placed[1]]);
    let scale = is[0].hypot(is[1]) / was[0].hypot(was[1]);
    let turn = (was[0] * is[1] - was[1] * is[0]).atan2(was[0] * is[0] + was[1] * is[1]);
    Ok(match *seg {
        Seg::Line { .. } => unreachable!("a line is placed by its ends"),
        Seg::Arc { r, a0, sweep, .. } => {
            let (r, a0) = (r * scale, a0 + turn);
            Seg::Arc { c: [placed[0] - r * a0.cos(), placed[1] - r * a0.sin()], r, a0, sweep }
        }
        Seg::Spiral { dir, len, k0, k1, .. } => Seg::Spiral { a: placed, dir: dir + turn, len: len * scale, k0: k0 / scale, k1: k1 / scale },
    })
}

pub(crate) fn alignment_placed_by(e: &EntityType, drawn_in: f64, f: f64, place: &dyn Fn(XY) -> Result<XY, String>) -> Result<EntityType, String> {
    let (EntityType::LwPolyline(drawn), Some(was)) = (e, Alignment::from_entity(e)) else { return Err(crate::lang::tr("geen as", "no alignment").into()) };
    let segs = was.segs.iter().map(|seg| carried(seg, place)).collect::<Result<Vec<_>, _>>()?;
    let lengths: Vec<[f64; 2]> = was.segs.iter().zip(&segs).map(|(was, is)| [was.length() / drawn_in, is.length() / f]).collect();
    let mut al = Alignment { segs, ..was };
    for equation in &mut al.equations.list {
        equation.s = along_the_new_line(&lengths, equation.s);
    }
    let (line, spirals) = al.clone().in_the_pieces_of(Some(e)).to_polyline_data(JOINED * f);
    let changes = |key: &str| key == "lengte_m" || key == super::stationing::EQUATIONS || key == super::stationing::LINE || super::as_profiel::names_a_spiral(key);
    let mut pairs: Vec<(&str, String)> = crate::object_data::fields(e).filter(|(key, _)| !changes(key)).map(|(key, value)| (key, value.to_owned())).collect();
    pairs.push(("lengte_m", format!("{:.3}", al.length() / f)));
    pairs.extend(spirals.iter().map(|(key, value)| (key.as_str(), value.clone())));
    let mut placed = drawn.clone();
    placed.vertices = line.vertices;
    let equations = super::stationing::records_of(&al, &placed_without_data(&placed), &pairs)?;
    pairs.extend(equations.iter().map(|(key, value)| (key.as_str(), value.clone())));
    placed.common.extended_data.upsert_record(super::whole_record(&pairs)?);
    Ok(EntityType::LwPolyline(placed))
}

fn placed_without_data(line: &ocs_plugin_api::host::codec::LwPolyline) -> ocs_plugin_api::host::codec::LwPolyline {
    let mut line = line.clone();
    line.common.extended_data = Default::default();
    line
}

fn along_the_new_line(lengths: &[[f64; 2]], s: f64) -> f64 {
    let lengths: Vec<[f64; 2]> = lengths.iter().copied().filter(|[was, _]| *was > 0.0).collect();
    let (mut was_at, mut is_at) = (0.0, 0.0);
    for (i, [was, is]) in lengths.iter().enumerate() {
        if s <= was_at + was || i + 1 == lengths.len() {
            return is_at + (s - was_at) * is / was;
        }
        was_at += was;
        is_at += is;
    }
    s
}

const COMMAND: &str = "CIV_LANDXML ";

fn convert_to(site: &Site, given: Option<&str>, path: &std::path::Path, typed: Option<&str>, x: &mut LandXml) -> Result<crs::Position, String> {
    if let Some(local) = x.local_system() {
        if given.is_none() {
            let other = x.stated_systems.iter().find_map(|name| plane_system(name, site))
                .or_else(|| x.stated_systems.first().filter(|name| !local_name(name)).cloned());
            let stated = match other {
                Some(code) => trf!("Het bestand noemt zowel lokale coördinaten («{local}») als {code}.", "The file names both local coordinates («{local}») and {code}."),
                None => trf!("Het bestand gebruikt lokale coördinaten («{local}»), zonder plaats op de kaart.", "The file uses local site coordinates («{local}») with no position on the map."),
            };
            let command = typed.map(str::to_owned).unwrap_or_else(|| format!("{COMMAND}\"{}\"", path.display()));
            return Err(trf!("{stated} Neem de getallen ongewijzigd over met: {command} {}", "{stated} To place the numbers as supplied: {command} {}", site.crs));
        }
        if given.is_some_and(|code| crs::without_height(code) == crs::without_height(&site.crs)) {
            return Ok(local_position(local));
        }
    }
    let system = match given {
        Some(code) => Some(plane_code(code).or_else(|| plane_system(code, site)).ok_or_else(|| trf!("{} is geen bekend vlak coördinatenstelsel", "{} is not a known plane coordinate system", code))?),
        None => x.source_plane(site).map_err(|said| said.question(&crate::bridge::file_name(path), typed, &site.crs))?,
    };
    let Some(system) = system else {
        let said = trf!("Het bestand noemt geen coördinatenstelsel; gelezen als het projectstelsel {}.", "The file states no coordinate system; read as the project's own, {}.", site.crs);
        return Ok(crs::Position::said(format!("{said} {}", trf!("Is het een ander stelsel, geef het dan mee: {} EPSG:code.", "If it is another system, give it: {} EPSG:code.", crate::import::with_file(COMMAND)))));
    };
    let retry = || format!("{} {system}", typed.map(str::to_owned).unwrap_or_else(|| crate::import::with_file(COMMAND)));
    let chosen_height = given.and_then(crs::vertical_part);
    let height = chosen_height.or_else(|| x.stated_systems.iter().filter_map(|name| files::named_system(name).ok().flatten()).find_map(|code| crs::vertical_part(&code)));
    let label = x.vertical.name();
    if given.is_none() {
        use crate::datum::Datum;
        let stated = files::height_code(label).as_deref().and_then(Datum::coded).or_else(|| Datum::coded(label));
        if let (Some(a), Some(b)) = (stated, height) {
            if Datum::coded(b).is_some_and(|other| other != a) {
                return Err(trf!(
                    "Twee hoogtestelsels: {label} en {b}. Hoogten ongewijzigd overnemen: {}",
                    "Two height systems: {label} and {b}. To keep the supplied heights: {}", retry()
                ));
            }
        }
        if Datum::resembles_code(label) && stated.is_none() {
            let unit = crate::gis::units::foot_name(x.unit).map(|name| format!(" ({name})")).unwrap_or_default();
            return Err(trf!(
                "Horizontaal {system}{unit}. Hoogtestelsel «{label}» is niet herkend. Controleer het peil. Hoogten ongewijzigd overnemen: {}",
                "Horizontal system {system}{unit}. Height system «{label}» is not recognised. Check the datum. To keep the supplied heights: {}", retry()
            ));
        }
    }
    if let Some(height) = height.filter(|_| !x.vertical.known() || chosen_height.is_some()) {
        x.vertical = if height == "EPSG:5709" {
            super::heights::HeightReference::nap()
        } else {
            super::heights::HeightReference::new(&crs::known_frame(height).unwrap_or_default(), height)?
        };
    }
    let unit = crs::plane_unit_in_metres(&system);
    let feet = crate::gis::units::foot_name(x.unit).zip(crate::gis::units::foot_name(unit));
    if let Some((file, plane)) = feet.filter(|(a, b)| a != b) {
        if given.is_none() {
            return Err(trf!(
                "De lengte-eenheden verschillen. LandXML gebruikt {file}, {system} gebruikt {plane}. Controleer de eenheid. Voor {plane}: {}",
                "Length units disagree. LandXML uses {file}, {system} uses {plane}. Check the unit. To use {plane}: {}", retry()
            ));
        }
        let scale = x.unit;
        x.elevation_unit.get_or_insert(scale);
        x.unit = unit;
        for axis in &mut x.alignments {
            axis.start *= unit / scale;
        }
        return converted(site, &system, x, scale).map(|p| p.followed_by(&trf!(
            "Ligging gelezen in {plane} in plaats van {file}, zoals opgegeven",
            "Plan read in {plane} instead of {file}, as requested"
        )));
    }
    if crs::same_plane(&system, &crs::without_height(&site.crs), x.locations()) {
        return Ok(match given {
            Some(_) => crs::Position::said(trf!("Gelezen als {system}, zoals opgegeven.", "Read as {system}, as given.")),
            None => crs::position(&site.crs, &site.crs),
        });
    }
    let way_out = if given.is_some() { String::new() } else { crate::import::way_out(COMMAND, &system, site) };
    converted(site, &system, x, unit).map(|position| position.followed_by(&way_out)).map_err(|e| crate::import::followed_by(e, &way_out))
}

fn local_position(local: &str) -> crs::Position {
    crs::Position::said(trf!(
        "Lokale coördinaten («{local}») ongewijzigd overgenomen. Het plan ligt nog niet op zijn plaats op de kaart. Verplaats het met bekende punten.",
        "Local coordinates («{local}») placed as supplied. The plan is not yet in its map position. Move it using known points."
    ))
}

fn position_without_a_project(x: &LandXml) -> crs::Position {
    if let Some(local) = x.local_system() { return local_position(local); }
    match x.stated_systems.first() {
        Some(said) => crs::Position::said(trf!(
            "Het bestand noemt '{}'; zonder projectlocatie is er niet omgerekend.",
            "The file names '{}'; without a project location nothing was converted.",
            said.chars().take(80).collect::<String>()
        )),
        None => crs::Position::not_known(),
    }
}

fn converted(site: &Site, system: &str, x: &mut LandXml, unit: f64) -> Result<crs::Position, String> {
    let placement = crs::Placement::start();
    let to_site = placement.transformer(system, &site.crs)?;
    let place = |p: XY| to_site.apply(p.map(|v| v / unit)).map(|q| site.metric(q).metres());
    for p in &mut x.points {
        [p.e, p.n] = place([p.e, p.n])?;
        placement.end_object(true);
    }
    for (_, faces) in &mut x.surfaces {
        for corner in faces.iter_mut().flatten() {
            [corner[0], corner[1]] = place([corner[0], corner[1]])?;
        }
        placement.end_object(true);
    }
    for alignment in &mut x.alignments {
        let segs = alignment.segs.iter().map(|seg| carried(seg, &place)).collect::<Result<Vec<_>, _>>()?;
        let lengths: Vec<[f64; 2]> = alignment.segs.iter().zip(&segs).map(|(was, is)| [was.length(), is.length()]).collect();
        for pvi in alignment.design.iter_mut().flat_map(|design| &mut design.pvis) {
            let [begins, at, ends] = [pvi.s - pvi.l / 2.0, pvi.s, pvi.s + pvi.l / 2.0].map(|s| along_the_new_line(&lengths, s));
            (pvi.s, pvi.l) = (at, ends - begins);
        }
        for equation in &mut alignment.equations {
            equation.s = along_the_new_line(&lengths, equation.s);
        }
        alignment.segs = segs;
        placement.end_object(true);
    }
    x.converted_from = Some(system.to_owned());
    Ok(placement.position(system, &site.crs))
}

struct RevisionWithoutASystem<'a> {
    site: &'a Site,
    command: String,
}

impl<'a> RevisionWithoutASystem<'a> {
    fn of(x: &LandXml, site: Option<&'a Site>, given: Option<&str>, typed: Option<&str>) -> Option<Self> {
        let site = site.filter(|_| given.is_none() && x.stated_systems.is_empty())?;
        Some(Self { site, command: typed.map(str::to_owned).unwrap_or_else(|| crate::import::with_file(COMMAND)) })
    }

    fn refuse_another_place(&self, name: &str, (standing, was): (&EntityType, &Alignment), (revised, is): (&EntityType, &Alignment)) -> Result<(), String> {
        let (project, command) = (&self.site.crs, &self.command);
        let ends = [0.0, was.length()].map(|s| was.at(s).0);
        let supplied = super::herkomst::supplied_system(standing)
            .and_then(|said| plane_system(said, self.site))
            .filter(|plane| !crs::same_plane(plane, &crs::without_height(project), ends.into_iter()));
        if let Some(supplied) = supplied {
            return Err(trf!(
                "Niets veranderd. Het bestand noemt geen coördinatenstelsel, en as {name} in de tekening kwam uit een bestand in {supplied}, niet in het projectstelsel {project}. Kies: {command} {supplied} (dit bestand is ook in {supplied}) of {command} {project} (dit bestand is in het projectstelsel)",
                "Nothing was changed. The file states no coordinate system, and alignment {name} in the drawing came from a file in {supplied}, not in the project's own {project}. Choose: {command} {supplied} (this file is in {supplied} too) or {command} {project} (this file is in the project's system)"
            ));
        }
        if super::herkomst::lie_further_apart_than(standing, revised, was.length().max(is.length())) {
            return Err(trf!(
                "Niets veranderd. Het bestand noemt geen coördinatenstelsel. Gelezen in het projectstelsel {project} ligt as {name} ver van de plaats waar hij in de tekening staat. Kies: {command} EPSG:code (het stelsel van het bestand) of {command} {project} (de nieuwe plaats klopt)",
                "Nothing was changed. The file states no coordinate system. Read in the project's own {project}, alignment {name} lies far from where it stands in the drawing. Choose: {command} EPSG:code (the system of the file) or {command} {project} (the new place is right)"
            ));
        }
        Ok(())
    }
}

const JOINED: f64 = 0.001;
const SHARP_BEND: f64 = 0.02;
const STEPS_LOST_TO_ROUNDING: f64 = 3.0;
const NAMED: usize = 5;

pub(super) fn first_few<T: AsRef<str>>(items: &[T], between: &str) -> String {
    let named = items.iter().take(NAMED).map(AsRef::as_ref).collect::<Vec<_>>().join(between);
    match items.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named}{between}{}", trf!("en nog {}", "and {} more", more)),
    }
}

fn visible_triangles<'a, 'i>(surf: roxmltree::Node<'a, 'i>, unit: f64, points: &NamedPoints<'a, 'i>, join: VertexJoin) -> Result<(Vec<[P3; 3]>, Vec<String>), String> {
    use crate::lang::tr;
    let def = child(surf, "Definition").ok_or(tr("er staan geen driehoeken in (Definition)", "it holds no triangles (Definition)"))?;
    let mut corners: HashMap<&str, P3> = HashMap::new();
    let mut two_places: HashMap<&str, [P3; 2]> = HashMap::new();
    let mut unreadable: HashMap<&str, String> = HashMap::new();
    let place = |p| match point_values(p, unit, points, 0)?[..] {
        [n, e, z] => Ok([e, n, z]),
        _ => Err(tr("een TIN-punt verwacht drie coördinaten", "a TIN point needs three coordinates").to_string()),
    };
    for p in children(def, "Pnts").flat_map(|pnts| children(pnts, "P")) {
        let Some(id) = p.attribute("id").map(by_number) else { continue };
        let [e, n, z] = match place(p) {
            Ok(place) => place,
            Err(why) => {
                unreadable.insert(id, why);
                continue;
            }
        };
        let first = *corners.entry(id).or_insert([e, n, z]);
        if first != [e, n, z] {
            two_places.entry(id).or_insert([first, [e, n, z]]);
        }
    }
    let mut faces = Vec::new();
    let mut drawn = HashSet::new();
    let (mut double, mut flat) = (0, 0);
    let mut doubtful = BTreeSet::new();
    let mut unknown = BTreeSet::new();
    for f in children(def, "Faces").flat_map(|group| children(group, "F")).filter(|f| f.attribute("i").map(by_number) != Some("1")) {
        let text = text_of(f);
        let named: Vec<&str> = text.split_whitespace().map(by_number).collect();
        let Ok(triangle) = <[&str; 3]>::try_from(named.as_slice()) else {
            return Err(trf!("vlak '{}' heeft {} punten in plaats van drie", "face '{}' has {} points instead of three", named.join(" "), named.len()));
        };
        if let Some(why) = triangle.iter().find_map(|id| unreadable.get(id)) {
            return Err(why.clone());
        }
        doubtful.extend(triangle.into_iter().filter(|id| two_places.contains_key(id)).map(str::to_string));
        unknown.extend(triangle.into_iter().filter(|id| !corners.contains_key(id)).map(str::to_string));
        if let [Some(a), Some(b), Some(c)] = triangle.map(|id| corners.get(id)) {
            let mut place = [*a, *b, *c].map(|p| join.key(p));
            place.sort_unstable();
            if place[0] == place[1] || place[1] == place[2] {
                flat += 1;
            } else if drawn.insert(place) {
                faces.push([*a, *b, *c]);
            } else {
                double += 1;
            }
        }
    }
    if !doubtful.is_empty() {
        let named: Vec<String> = doubtful.into_iter().map(|id| match two_places[id.as_str()] {
            [a, b] if a[2] != b[2] => trf!("{} (hoogte {} en {} m)", "{} (height {} and {} m)", id, n4(a[2]).with_decimal_mark(), n4(b[2]).with_decimal_mark()),
            _ => id,
        }).collect();
        return Err(trf!("het bestand geeft een puntnummer twee verschillende plaatsen: {}", "the file gives one point number two different places: {}", first_few(&named, ", ")));
    }
    if !unknown.is_empty() {
        let named: Vec<String> = unknown.into_iter().collect();
        return Err(trf!("driehoeken verwijzen naar een punt dat niet in het bestand staat: {}", "triangles refer to a point that is not in the file: {}", first_few(&named, ", ")));
    }
    if faces.is_empty() {
        return Err(tr("er staan geen zichtbare driehoeken in", "it holds no visible triangles").into());
    }
    let mut notes = Vec::new();
    if double > 0 {
        notes.push(trf!("dubbele driehoeken, één keer geteld: {}", "double triangles, counted once: {}", double));
    }
    if flat > 0 {
        notes.push(trf!("vlakken zonder oppervlakte, weggelaten: {}", "faces without an area, left out: {}", flat));
    }
    Ok((faces, notes))
}

fn ring_of(boundary: roxmltree::Node, unit: f64) -> Result<Vec<XY>, String> {
    let (list, size) = match (child(boundary, "PntList2D"), child(boundary, "PntList3D")) {
        (Some(list), _) => (list, 2),
        (None, Some(list)) => (list, 3),
        (None, None) => return Err(crate::lang::tr("er staan geen punten in", "it holds no points").into()),
    };
    let values = numbers(&text_of(list), unit, None)?;
    if values.len() % size != 0 {
        return Err(crate::lang::tr("er ontbreekt een coördinaat", "a coordinate is missing").into());
    }
    let ring: Vec<XY> = values.chunks_exact(size).map(|p| [p[1], p[0]]).collect();
    if ring.iter().map(|p| p.map(f64::to_bits)).collect::<HashSet<_>>().len() < 3 {
        return Err(crate::lang::tr("er zijn minstens drie verschillende punten nodig", "it needs at least three different points").into());
    }
    Ok(ring)
}

fn bounds(points: &[XY]) -> [XY; 2] {
    points.iter().fold([[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]], |[low, high], p| [[low[0].min(p[0]), low[1].min(p[1])], [high[0].max(p[0]), high[1].max(p[1])]])
}

fn pieces_in_voids(triangle: &[XY; 3], voids: &[Vec<XY>], islands: &[Vec<XY>]) -> Vec<(XY, f64)> {
    let from = triangle[0];
    let near = move |p: &XY| [p[0] - from[0], p[1] - from[1]];
    let [[left, bottom], [right, top]] = bounds(&triangle.map(|p| near(&p)));
    let sides: Vec<(usize, XY, XY)> = std::iter::once(&triangle[..]).chain(voids.iter().chain(islands).map(Vec::as_slice)).enumerate()
        .flat_map(|(ring, points)| points.iter().zip(points.iter().cycle().skip(1)).map(move |(a, b)| (ring, near(a), near(b))))
        .filter(|(_, a, b)| a[0].max(b[0]) > left && a[0].min(b[0]) < right && a[1].min(b[1]) <= top)
        .collect();
    let beside: Vec<&(usize, XY, XY)> = sides.iter().filter(|(_, a, b)| a[1].max(b[1]) > bottom).collect();
    let mut cuts = vec![left, right];
    for (i, (_, a, b)) in beside.iter().enumerate() {
        cuts.extend([a[0], b[0]]);
        for (_, c, d) in &beside[i + 1..] {
            let (r, s) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
            let t = ((c[0] - a[0]) * s[1] - (c[1] - a[1]) * s[0]) / (r[0] * s[1] - r[1] * s[0]);
            if (0.0..=1.0).contains(&t) {
                cuts.push(a[0] + r[0] * t);
            }
        }
    }
    cuts.retain(|x| (left..=right).contains(x));
    cuts.sort_by(f64::total_cmp);
    let mut pieces = Vec::new();
    for strip in cuts.windows(2).filter(|strip| strip[1] > strip[0]) {
        let middle = (strip[0] + strip[1]) / 2.0;
        let mut crossed: Vec<(f64, usize)> = sides.iter()
            .filter(|(_, a, b)| (a[0] > middle) != (b[0] > middle))
            .map(|(ring, a, b)| (a[1] + (b[1] - a[1]) * (middle - a[0]) / (b[0] - a[0]), *ring))
            .collect();
        crossed.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut inside = vec![false; 1 + voids.len() + islands.len()];
        for piece in crossed.windows(2) {
            let [(low, ring), (high, _)] = piece else { continue };
            inside[*ring] = !inside[*ring];
            let (of_voids, of_islands) = inside[1..].split_at(voids.len());
            if high > low && inside[0] && of_voids.contains(&true) && !of_islands.contains(&true) {
                pieces.push(([middle + from[0], (low + high) / 2.0 + from[1]], (high - low) * (strip[1] - strip[0])));
            }
        }
    }
    pieces
}

fn on_the_edge(p: XY, ring: &[XY]) -> bool {
    const ROUNDING: f64 = 0.005;
    ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| segment_distance(p, *a, *b) < ROUNDING)
}

fn covered_voids(surf: roxmltree::Node, faces: &[[P3; 3]], unit: f64) -> Vec<String> {
    let (mut voids, mut islands, mut notes) = (Vec::new(), Vec::new(), Vec::new());
    for boundary in children(surf, "SourceData").flat_map(|d| children(d, "Boundaries")).flat_map(|b| children(b, "Boundary")) {
        let rings = match boundary.attribute("bndType") {
            Some("void") => &mut voids,
            Some("island") => &mut islands,
            _ => continue,
        };
        match ring_of(boundary, unit) {
            Ok(ring) => rings.push(ring),
            Err(why) => notes.push(trf!("een uitsparing is niet te lezen en dus niet gecontroleerd: {}", "a void cannot be read, so it is not checked: {}", why)),
        }
    }
    let outlines: Vec<[XY; 3]> = faces.iter().map(|face| face.map(|p| [p[0], p[1]])).collect();
    let covered_in = |voids: &[Vec<XY>]| {
        let boxes: Vec<[XY; 2]> = voids.iter().map(|void| bounds(void)).collect();
        outlines.iter()
            .filter(|outline| {
                let [low, high] = bounds(*outline);
                boxes.iter().any(|[from, to]| (0..2).all(|axis| from[axis] < high[axis] && to[axis] > low[axis]))
            })
            .flat_map(|outline| pieces_in_voids(outline, voids, &islands))
            .collect::<Vec<_>>()
    };
    voids.retain(|void| {
        let pieces = covered_in(std::slice::from_ref(void));
        pieces.iter().map(|(_, area)| area).sum::<f64>() > area_centroid(void).0.abs() / 2.0
            || pieces.iter().any(|(middle, _)| !std::iter::once(void).chain(&islands).any(|ring| on_the_edge(*middle, ring)))
    });
    if !voids.is_empty() {
        let covered: f64 = covered_in(&voids).iter().map(|(_, area)| area).sum();
        notes.push(trf!(
            "het bestand geeft een uitsparing op die nog door driehoeken is bedekt; die {} m² telt mee in het volume",
            "the file gives a void that triangles still cover; those {} m² count in the volume",
            super::corridor::num(covered, if covered < 1.0 { 3 } else { 1 })
        ));
    }
    notes
}

fn station_equation(e: roxmltree::Node, start: f64, unit: f64) -> Result<(Equation, Option<f64>), String> {
    let needed = |name: &str| number_attr(e, name, unit)?.ok_or_else(|| trf!("{} ontbreekt", "{} is missing", name));
    let down = match e.attribute("staIncrement").map(str::trim) {
        None | Some("increasing") => false,
        Some("decreasing") => true,
        Some(other) => return Err(trf!("ongeldig staIncrement: '{}'", "invalid staIncrement: '{}'", other)),
    };
    Ok((Equation { s: needed("staInternal")? - start, ahead: needed("staAhead")?, down }, number_attr(e, "staBack", unit)?))
}

fn equations_of(al: roxmltree::Node, name: &str, [start, length]: [f64; 2], joints: &[Joint], unit: f64) -> Result<Vec<Equation>, String> {
    const SAME_STATION: f64 = 0.01;
    let mut read = children(al, "StaEquation").map(|e| station_equation(e, start, unit)).collect::<Result<Vec<_>, _>>()?;
    read.sort_by(|a, b| a.0.s.total_cmp(&b.0.s));
    let equations: Vec<Equation> = read.iter().map(|(equation, _)| *equation).collect();
    let filled_before = |s: f64| joints.iter().fold(0.0, |filled, joint| if joint.station - start - filled <= s + JOINED { filled + joint.gap } else { filled });
    if let Some((after, missing)) = equations.iter().map(|one| (one, filled_before(one.s))).find(|(_, missing)| *missing > SAME_STATION) {
        return Err(trf!(
            "vóór staInternal {} ontbreekt {} m van de lijn. Een rechte vult dat gat, en het bestand zegt niet of de stations die meters meetellen",
            "before staInternal {} the line misses {} m. A straight line fills that gap, and the file does not say whether the stations count those metres",
            super::station(start + after.s),
            n4(missing).with_decimal_mark()
        ));
    }
    if let Some(outside) = equations.iter().find(|one| one.s < 0.0 || one.s > length - JOINED) {
        return Err(trf!("staInternal {} ligt niet op de as", "staInternal {} is not on the alignment", super::station(start + outside.s)));
    }
    if let Some(pair) = equations.windows(2).find(|pair| pair[1].s - pair[0].s < JOINED) {
        return Err(trf!("er staan er twee op dezelfde plaats (staInternal {})", "two are at the same place (staInternal {})", super::station(start + pair[0].s)));
    }
    let stations = Stationing::of_file(name, start, length, &equations);
    for ((_, back, equation), (_, written)) in stations.equations().into_iter().zip(&read) {
        if let Some(written) = written.filter(|written| (written - back).abs() > SAME_STATION) {
            return Err(trf!(
                "bij staInternal {} staat staBack {}, maar de stations lopen daar tot {}",
                "at staInternal {} staBack is {}, but the stations run up to {} there",
                super::station(start + equation.s),
                super::station(written),
                super::station(back)
            ));
        }
    }
    Ok(equations)
}

fn profile_point(n: roxmltree::Node, unit: f64, elevation: f64) -> Result<(f64, f64), String> {
    let text = text_of(n);
    match text.split_whitespace().map(|v| v.parse::<f64>().ok().filter(|v| v.is_finite())).collect::<Option<Vec<_>>>().as_deref() {
        Some([station, height]) => Ok((station * unit, height * elevation)),
        _ => Err(trf!("{} '{}' is geen station met een hoogte", "{} '{}' is not a station with a height", local(&n), text.trim())),
    }
}

fn chosen_design<'a, 'i>(al: roxmltree::Node<'a, 'i>) -> Option<roxmltree::Node<'a, 'i>> {
    let designs = || children(al, "Profile").flat_map(|profile| children(profile, "ProfAlign"));
    designs().find(|design| design.attribute("state").is_some_and(|state| state.eq_ignore_ascii_case("proposed"))).or_else(|| designs().next())
}

fn design_from(profile: roxmltree::Node, (stations, length): (&Stationing, f64), unit: f64, elevation: f64) -> Result<(XmlDesign, Vec<String>), String> {
    let start = stations.raw(0.0);
    let mut pvis: Vec<Pvi> = Vec::new();
    let mut curves_left_out = Vec::new();
    for n in profile.children().filter(|n| matches!(local(n), "PVI" | "ParaCurve" | "CircCurve" | "UnsymParaCurve")) {
        let (station, z) = profile_point(n, unit, elevation)?;
        let l = match local(&n) {
            "ParaCurve" => number_attr(n, "length", unit)?.filter(|l| *l >= 0.0).ok_or_else(|| trf!("de boog op {} heeft geen geldige lengte", "the curve at {} has no valid length", stations.shown_at(station)))?,
            "CircCurve" => {
                curves_left_out.push(trf!("cirkelboog op {}", "circular curve at {}", stations.shown_at(station)));
                0.0
            }
            "UnsymParaCurve" => {
                curves_left_out.push(trf!("ongelijke boog op {}", "unsymmetrical curve at {}", stations.shown_at(station)));
                0.0
            }
            _ => 0.0,
        };
        pvis.push(Pvi { s: station - start, z, l });
    }
    if pvis.len() < 2 {
        return Err(crate::lang::tr("er staan geen twee punten in", "it does not hold two points").into());
    }
    let at = |p: &Pvi| stations.shown(p.s);
    if let Some(pair) = pvis.windows(2).find(|pair| pair[1].s - pair[0].s < JOINED) {
        return Err(trf!("de stations lopen niet op: na {} komt {}", "the stations do not increase: after {} comes {}", at(&pair[0]), at(&pair[1])));
    }
    let last = pvis.len() - 1;
    (pvis[0].l, pvis[last].l) = (0.0, 0.0);
    if let Some((a, b)) = curves_overlap(&pvis) {
        return Err(trf!("de bogen op {} en {} overlappen", "the curves at {} and {} overlap", at(a), at(b)));
    }
    if pvis[last].s < JOINED || pvis[0].s > length - JOINED {
        return Err(trf!("het loopt van {} tot {}, naast de as", "it runs from {} to {}, outside the alignment", at(&pvis[0]), at(&pvis[last])));
    }
    Ok((XmlDesign { name: profile.attribute("name").unwrap_or_default().trim().to_owned(), pvis }, curves_left_out))
}

fn left_out_of(al: roxmltree::Node, geom: roxmltree::Node) -> Vec<String> {
    use crate::lang::tr;
    let mut unsupported: Vec<String> = geom.children()
        .filter(|g| g.is_element() && !matches!(local(g), "Line" | "Curve" | "Spiral" | "Feature"))
        .map(|g| trf!("een deel van de lijn ({})", "a part of the line ({})", local(&g)))
        .collect();
    unsupported.sort();
    unsupported.dedup();
    let mut said = Vec::new();
    let other_spirals: BTreeSet<&str> = children(geom, "Spiral").filter_map(|g| g.attribute("spiType")).map(str::trim).filter(|kind| !kind.eq_ignore_ascii_case("clothoid")).collect();
    if !other_spirals.is_empty() {
        said.push(trf!("overgangsboog van een ander type ({}) gelezen als clothoïde; de lijn wijkt daar iets af", "transition curve of another type ({}) read as a clothoid; the line differs a little there", other_spirals.into_iter().collect::<Vec<_>>().join(", ")));
    }
    for profile in children(al, "Profile") {
        for (element, what) in [("ProfAlign", tr("ontwerpprofiel", "design profile")), ("ProfSurf", tr("maaiveldprofiel", "ground profile"))] {
            unsupported.extend(children(profile, element).filter(|p| chosen_design(al) != Some(*p)).map(|p| format!("{what} {}", p.attribute("name").unwrap_or_default()).trim_end().to_string()));
        }
    }
    for (element, what) in [("CrossSects", tr("dwarsprofielen", "cross sections")), ("Superelevation", tr("verkanting", "superelevation")), ("Cant", tr("spoorverkanting", "cant"))] {
        if child(al, element).is_some() {
            unsupported.push(what.into());
        }
    }
    if !unsupported.is_empty() {
        said.insert(0, trf!("niet ingelezen, want dat kan nog niet: {}", "not read, because that is not supported yet: {}", unsupported.join(", ")));
    }
    said
}

fn rounded_to(values: &[f64], unit: f64) -> f64 {
    (2..=5).map(|decimals| 10f64.powi(-decimals)).find(|step| values.iter().all(|v| {
        let steps = v / unit / step;
        (steps - steps.round()).abs() < 1e-3
    })).map_or(0.0, |step| step * unit)
}

struct Joint {
    station: f64,
    gap: f64,
    bend: f64,
    bend_shows: bool,
    turns_against: bool,
}

fn joints_in(segs: &[Seg], start: f64, rounding: f64) -> Vec<Joint> {
    let mut station = start;
    segs.windows(2).map(|pair| {
        let ((end, heading), (next, next_heading)) = (pair[0].at(pair[0].length()), pair[1].at(0.0));
        let gap = (next[0] - end[0]).hypot(next[1] - end[1]);
        let turn = next_heading - heading;
        let bend = turn.sin().atan2(turn.cos()).abs();
        let beside_spiral = pair.iter().any(|seg| matches!(seg, Seg::Spiral { .. }));
        station += pair[0].length();
        let bend_shows = beside_spiral && bend * pair[0].length().min(pair[1].length()) > rounding.max(SHARP_BEND);
        let turns_against = beside_spiral && pair[0].curvature(pair[0].length()) * pair[1].curvature(0.0) < 0.0;
        let joint = Joint { station, gap, bend, bend_shows, turns_against };
        station += gap;
        joint
    }).collect()
}

fn spiral_of<'a, 'i>(g: roxmltree::Node<'a, 'i>, a: XY, b: XY, before: Option<&Seg>, fits_within: f64, unit: f64, points: &NamedPoints<'a, 'i>) -> Result<(Seg, f64), String> {
    let len = number_attr(g, "length", unit)?.unwrap_or_else(|| (b[0] - a[0]).hypot(b[1] - a[1]));
    if !len.is_finite() || len <= 0.0 { return Err(crate::lang::tr("ongeldige spiraallengte", "invalid spiral length").into()); }
    let left = if g.attribute("rot") == Some("cw") { -1.0 } else { 1.0 };
    let k = |attr: &str| -> Result<f64, String> {
        match g.attribute(attr).map(str::trim) {
            None => Ok(0.0),
            Some(v) if v.eq_ignore_ascii_case("INF") || v.eq_ignore_ascii_case("-INF") || v.eq_ignore_ascii_case("+INF") => Ok(0.0),
            Some(_) => Ok(number_attr(g, attr, unit)?.filter(|r| r.abs() > 1e-9).map(|r| left / r).unwrap_or(0.0)),
        }
    };
    let (k0, k1) = (k("radiusStart")?, k("radiusEnd")?);
    let reach = super::as_profiel::clothoid_local(k0, (k1 - k0) / len, len);
    let chord = [b[0] - a[0], b[1] - a[1]];
    let to_end = chord[1].atan2(chord[0]) - reach[1].atan2(reach[0]);
    if !to_end.is_finite() || !k0.is_finite() || !k1.is_finite() { return Err(crate::lang::tr("niet-eindige spiraalgegevens", "spiral data is not finite").into()); }
    let from_end = |dir: f64| {
        let (sin, cos) = dir.sin_cos();
        (reach[0] * cos - reach[1] * sin - chord[0]).hypot(reach[0] * sin + reach[1] * cos - chord[1])
    };
    let along_tangent = en(child(g, "PI"), unit, points)?.map(|pi| [pi[0] - a[0], pi[1] - a[1]]).filter(|to_pi| to_pi[0].hypot(to_pi[1]) > 1e-9).map(|to_pi| {
        let toward_pi = to_pi[1].atan2(to_pi[0]);
        let dir = if (toward_pi - to_end).cos() >= 0.0 { toward_pi } else { toward_pi + PI };
        (dir, (dir - to_end).sin().abs() * to_pi[0].hypot(to_pi[1]).min(len))
    });
    let toward_pi = along_tangent.map(|(dir, _)| dir).filter(|dir| from_end(*dir) <= fits_within);
    let dir = match (toward_pi, before.map(|seg| seg.at(seg.length()).1)) {
        (Some(toward_pi), Some(heading)) if (toward_pi - heading).cos() >= (to_end - heading).cos() => toward_pi,
        _ => to_end,
    };
    let misfit = along_tangent.map_or(0.0, |(_, beside)| beside).max(from_end(to_end));
    Ok((Seg::Spiral { a, dir, len, k0, k1 }, misfit))
}

pub fn parse(text: &str) -> Result<LandXml, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| crate::lang::tr_format!("geen geldige XML: {e}", "not valid XML: {e}"))?;
    let root = doc.root_element();
    if local(&root) != "LandXML" {
        return Err(crate::lang::tr("geen LandXML-bestand", "not a LandXML file").into());
    }
    let by_open_infra = child(root, "Application").is_some_and(|program| program.attribute("name") == Some("Open Infra"));
    let join = if by_open_infra { VertexJoin::Micrometre } else { VertexJoin::Millimetre };
    let mut out = LandXml { join, unit: 1.0, dates: file_dates(root), ..Default::default() };
    if let Some(units) = child(root, "Units") {
        if let Some(u) = units.children().find(|c| c.is_element()) {
            out.unit = unit_of(u.attribute("linearUnit").unwrap_or("meter"))?;
            out.elevation_unit = u.attribute("elevationUnit").filter(|s| !s.trim().is_empty()).map(unit_of).transpose()?;
        }
    }
    let unit = out.unit;
    let survey_points: Vec<_> = children(root, "CgPoints").flat_map(|set| set.descendants().filter(|n| n.is_element() && local(n) == "CgPoint")).collect();
    let points = NamedPoints::of(&survey_points, unit, out.elevation_unit);
    let mut unread_points = Vec::new();
    for p in survey_points {
        let parsed = (|| -> Result<(), String> {
        let v = point_values(p, unit, &points, 0)?;
        if !(2..=3).contains(&v.len()) {
            return Err(crate::lang::tr("CgPoint verwacht twee of drie coördinaten", "CgPoint needs two or three coordinates").into());
        }
        let name = p.attribute("name").or(p.attribute("oID")).unwrap_or("").to_string();
        if p.attribute("pntRef").is_some() && name.is_empty() && text_of(p).trim().is_empty() { return Ok(()); }
        let code = p.attribute("code").or(p.attribute("desc")).unwrap_or("").to_string();
        out.points.push(SurveyPoint {
            name: if name.is_empty() { (out.points.len() + 1).to_string() } else { name },
            e: v[1],
            n: v[0],
            z: v.get(2).copied(),
            code,
        });
        Ok(())
        })();
        if let Err(error) = parsed { unread_points.push(format!("{} ({error})", p.attribute("name").or(p.attribute("pntRef")).unwrap_or(crate::lang::tr("zonder naam", "without a name")))); }
    }
    for surf in root.descendants().filter(|n| n.is_element() && local(n) == "Surface") {
        let name = surf.attribute("name");
        let (faces, notes) = match visible_triangles(surf, unit, &points, join) {
            Ok(read) => read,
            Err(error) => {
                out.warnings.push(trf!("oppervlak {} overgeslagen: {}", "surface {} skipped: {}", name.unwrap_or(crate::lang::tr("zonder naam", "without a name")), error));
                continue;
            }
        };
        let name = name.unwrap_or("Oppervlak").to_string();
        let notes = notes.into_iter().chain(covered_voids(surf, &faces, unit));
        out.warnings.extend(notes.map(|note| trf!("oppervlak {}: {}", "surface {}: {}", name, note)));
        if surf.attribute("state").is_some_and(|s| s.eq_ignore_ascii_case("proposed")) {
            out.proposed.push(name.clone());
        }
        out.surface_dates.push(surface_dates(surf, &out.dates));
        out.surfaces.push((name, faces));
    }
    for al in root.descendants().filter(|n| n.is_element() && local(n) == "Alignment") {
        let parsed = (|| -> Result<(), String> {
        let geom = child(al, "CoordGeom").ok_or(crate::lang::tr("er staat geen lijn in (CoordGeom)", "it holds no line (CoordGeom)"))?;
        let mut segs = Vec::new();
        let mut spirals = 0;
        let named_places: Vec<XY> = geom.children().filter(|g| matches!(local(g), "Line" | "Curve" | "Spiral"))
            .flat_map(|g| ["Start", "PI", "Center", "End"].map(|place| en(child(g, place), unit, &points).ok().flatten())).flatten().collect();
        let rounding = STEPS_LOST_TO_ROUNDING * rounded_to(named_places.as_flattened(), unit);
        let fits_within = rounding.max(JOINED);
        let mut doubtful: Vec<usize> = Vec::new();
        let mut misfits: Vec<(f64, f64)> = Vec::new();
        let mut turned_one_way: Vec<f64> = Vec::new();
        for g in geom.children().filter(|c| c.is_element()) {
            if !matches!(local(&g), "Line" | "Curve" | "Spiral") { continue; }
            let start = en(child(g, "Start"), unit, &points)?;
            let end = en(child(g, "End"), unit, &points)?;
            if start.is_none() || end.is_none() { return Err(crate::lang::tr_format!("{} zonder Start of End", "{} without Start or End", local(&g))); }
            match (local(&g), start, end) {
                ("Line", Some(a), Some(b)) => segs.push(Seg::Line { a, b }),
                ("Curve", Some(a), Some(b)) => {
                    let c = en(child(g, "Center"), unit, &points)?.ok_or(crate::lang::tr("Curve zonder Center", "Curve without Center"))?;
                    let r = (a[0] - c[0]).hypot(a[1] - c[1]);
                    if !r.is_finite() || r <= 0.0 { return Err(crate::lang::tr("ongeldige boogstraal", "invalid curve radius").into()); }
                    let a0 = (a[1] - c[1]).atan2(a[0] - c[0]);
                    let a1 = (b[1] - c[1]).atan2(b[0] - c[0]);
                    let ccw = g.attribute("rot") != Some("cw");
                    let mut sweep = a1 - a0;
                    if ccw && sweep <= 0.0 {
                        sweep += 2.0 * PI;
                    } else if !ccw && sweep >= 0.0 {
                        sweep -= 2.0 * PI;
                    }
                    segs.push(Seg::Arc { c, r, a0, sweep });
                }
                ("Spiral", Some(a), Some(b)) => {
                    let (spiral, misfit) = spiral_of(g, a, b, segs.last(), fits_within, unit, &points)?;
                    if let Seg::Spiral { len, k0, k1, .. } = spiral {
                        let turn = if k0 * k1 >= 0.0 { (k0 + k1).abs() / 2.0 * len } else { (k0 * k0 + k1 * k1) / (2.0 * (k0.abs() + k1.abs())) * len };
                        if turn > 2.0 * PI { return Err(crate::lang::tr("overgangsboog draait meer dan een volle slag", "spiral turns more than a full circle").into()); }
                    }
                    let along: f64 = segs.iter().map(Seg::length).sum();
                    let bends_one_way = matches!(spiral, Seg::Spiral { k0, k1, .. } if k0 * k1 > 0.0);
                    if by_open_infra && bends_one_way && (child(g, "PI").is_none() || misfit > fits_within) {
                        turned_one_way.push(along);
                        doubtful.push(segs.len());
                    } else if misfit > fits_within {
                        misfits.push((along, misfit));
                        doubtful.push(segs.len());
                    }
                    segs.push(spiral);
                    spirals += 1;
                }
                _ => {}
            }
        }
        if segs.is_empty() { return Err(crate::lang::tr("er staat geen rechte, boog of overgangsboog in", "it holds no line, curve or spiral").into()); }
        let name = al.attribute("name").map_or("As", str::trim).to_string();
        let start = number_attr(al, "staStart", unit)?.unwrap_or(0.0);
        out.warnings.extend(left_out_of(al, geom).into_iter().map(|what| trf!("as {}: {}", "alignment {}: {}", name, what)));
        let along: f64 = segs.iter().map(Seg::length).sum();
        let joints = joints_in(&segs, start, rounding);
        let equations = equations_of(al, &name, [start, along], &joints, unit).unwrap_or_else(|why| {
            out.warnings.push(trf!(
                "as {}: stationssprongen niet gebruikt, de stations tellen door vanaf het begin: {}",
                "alignment {}: station equations not used, the stations count on from the start: {}",
                name,
                why
            ));
            Vec::new()
        });
        let stations = Stationing::of_file(&name, start, along, &equations);
        if !misfits.is_empty() {
            let named: Vec<String> = misfits.iter().map(|(along, off)| trf!("{} m bij {}", "{} m at {}", format!("{off:.3}").with_decimal_mark(), stations.shown(*along))).collect();
            out.warnings.push(trf!(
                "as {}: een overgangsboog past niet op zijn eigen punten, dus de getekende lijn kan ernaast liggen: {}; controleer de stralen en de draairichting (rot) in het bestand",
                "alignment {}: a transition curve does not fit its own points, so the line drawn can lie beside the right one: {}; check the radii and the direction (rot) in the file",
                name,
                first_few(&named, ", ")
            ));
        }
        if !turned_one_way.is_empty() {
            out.warnings.push(trf!(
                "as {}: de overgangsboog bij {} komt uit een oudere versie van Open Infra, die niet meeschreef dat de boog van richting wisselt; de getekende lijn klopt daar niet. Exporteer het bestand opnieuw uit de tekening",
                "alignment {}: the transition curve at {} comes from an older version of Open Infra, which did not write that the curve changes direction; the line drawn is wrong there. Export the file from the drawing again",
                name,
                first_few(&turned_one_way.iter().map(|along| stations.shown(*along)).collect::<Vec<_>>(), ", ")
            ));
        }
        let against: Vec<String> = joints.iter().filter(|joint| joint.turns_against).map(|joint| stations.shown_at(joint.station)).collect();
        if !against.is_empty() {
            out.warnings.push(trf!(
                "as {}: een overgangsboog draait bij {} de andere kant op dan de boog waar hij op aansluit, dus de getekende lijn ligt daar waarschijnlijk naast de goede; controleer het teken van de stralen en de draairichting (rot) in het bestand",
                "alignment {}: at {} a transition curve turns the other way than the curve it joins, so the line drawn there probably lies beside the right one; check the sign of the radii and the direction (rot) in the file",
                name,
                first_few(&against, ", ")
            ));
        }
        let beside_doubtful = |joint: usize| doubtful.contains(&joint) || doubtful.contains(&(joint + 1));
        let bends: Vec<String> = joints.iter().enumerate().filter(|(i, joint)| joint.bend_shows && !beside_doubtful(*i)).map(|(_, joint)| trf!("{}° bij {}", "{}° at {}", format!("{:.2}", joint.bend.to_degrees()).with_decimal_mark(), stations.shown_at(joint.station))).collect();
        if !bends.is_empty() {
            out.warnings.push(trf!(
                "as {}: de lijn knikt aan het begin of einde van een overgangsboog: {}; controleer de stralen en de draairichting (rot) in het bestand",
                "alignment {}: the line bends sharply at the start or end of a transition curve: {}; check the radii and the direction (rot) in the file",
                name,
                first_few(&bends, ", ")
            ));
        }
        let gaps: Vec<String> = joints.iter().filter(|joint| joint.gap > JOINED).map(|joint| trf!("{} m op {}", "{} m at {}", n4(joint.gap).with_decimal_mark(), stations.shown_at(joint.station))).collect();
        if !gaps.is_empty() {
            out.warnings.push(trf!("as {}: de delen sluiten niet aan; een rechte vult het gat: {}", "alignment {}: the parts do not meet; a straight line fills the gap: {}", name, first_few(&gaps, ", ")));
        }
        let id = al.attribute("oID").map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned);
        let design = chosen_design(al).and_then(|profile| {
            let named = trf!("as {}: ontwerpprofiel {}", "alignment {}: design profile {}", name, profile.attribute("name").unwrap_or_default());
            let named = named.trim_end();
            match design_from(profile, (&stations, along), unit, out.elevation_unit.unwrap_or(unit)) {
                Ok((design, left_out)) => {
                    if !left_out.is_empty() {
                        out.warnings.push(trf!(
                            "{named}: niet ingelezen, want dat kan nog niet: {}. Het profiel heeft daar een punt zonder boog, dus de hoogten wijken daar af van het bestand",
                            "{named}: not read, because that is not supported yet: {}. The profile has a point without a curve there, so its heights there differ from the file",
                            left_out.join(", ")
                        ));
                    }
                    Some(design)
                }
                Err(why) => {
                    out.warnings.push(trf!("{named} niet gebruikt: {}", "{named} not used: {}", why));
                    None
                }
            }
        });
        out.alignments.push(XmlAlignment { name, id, start, segs, spirals, design, equations });
        Ok(())
        })();
        if let Err(error) = parsed { out.warnings.push(crate::lang::tr_format!("as {} overgeslagen: {error}", "alignment {} skipped: {error}", al.attribute("name").unwrap_or(crate::lang::tr("zonder naam", "without a name")))); }
    }
    let feature_lines: Vec<&str> = root.descendants().filter(|n| n.is_element() && local(n) == "PlanFeature").map(|n| n.attribute("name").unwrap_or(crate::lang::tr("zonder naam", "without a name"))).collect();
    if !feature_lines.is_empty() {
        out.warnings.push(trf!("lijnen die nog niet worden gelezen (PlanFeature): {}", "lines that are not read yet (PlanFeature): {}", first_few(&feature_lines, ", ")));
    }
    if !unread_points.is_empty() {
        out.warnings.push(trf!("punten overgeslagen: {}", "points skipped: {}", first_few(&unread_points, ", ")));
    }
    if out.points.is_empty() && out.surfaces.is_empty() && out.alignments.is_empty() {
        return Err(if out.warnings.is_empty() {
            crate::lang::tr("geen punten, oppervlakken of assen in dit LandXML-bestand", "no points, surfaces or alignments in this LandXML file").into()
        } else {
            trf!("er is niets ingelezen: {}", "nothing was read: {}", out.warnings.join("; "))
        });
    }
    if let Some(crs) = child(root, "CoordinateSystem") {
        out.stated_systems = stated_systems(crs);
        if !out.points.is_empty() || !out.surfaces.is_empty() || out.alignments.iter().any(|a| a.design.is_some()) {
            out.vertical = super::heights::HeightReference::new(
                crs.attribute("verticalDatum").unwrap_or_default(),
                crs.attribute("verticalCoordinateSystemName").unwrap_or_default(),
            )?;
        }
    }
    for header in root.descendants().filter(|n| n.is_element() && local(n) == "SurveyHeader") {
        out.stated_systems.extend(children(header, "CoordinateSystem").flat_map(stated_systems));
    }
    Ok(out)
}

fn left_out_note(warnings: &[String]) -> String {
    if warnings.is_empty() { String::new() } else { trf!(" Let op: {}.", " Note: {}.", warnings.join("; ")) }
}

fn borders_of<'a>(doc: &'a CadDocument, terrain: &super::levering::Delivery) -> impl Iterator<Item = Handle> + 'a {
    const SAME_PLACE: f64 = 0.001;
    let record = doc.get_entity(terrain.first).map(super::uitwisseling::record_key);
    let [left, bottom, right, top] = terrain.tin.extent();
    let inside = move |x: f64, y: f64| (left - SAME_PLACE..=right + SAME_PLACE).contains(&x) && (bottom - SAME_PLACE..=top + SAME_PLACE).contains(&y);
    doc.model_space_entities()
        .filter(move |e| matches!(e, EntityType::Polyline3D(line) if line.vertices.iter().all(|v| inside(v.position.x, v.position.y))) && Some(super::uitwisseling::record_key(e)) == record)
        .map(|e| e.common().handle)
}

fn state_system<S: Iterator<Item = (&'static str, String)>>(label: &str, standing: &[(Handle, XY)], supplied: &impl Fn(XY) -> S) -> Result<(), String> {
    let handles: Vec<Handle> = standing.iter().map(|(h, _)| *h).collect();
    let mut stated = Vec::new();
    for (e, (_, at)) in crate::bridge::entities(&handles)?.into_iter().zip(standing) {
        let Some(mut e) = e.filter(|e| !super::herkomst::states_its_system(e)) else { continue };
        let mut pairs = super::grading::data_pairs(&e);
        let known = pairs.len();
        pairs.extend(supplied(*at).map(|(key, value)| (key.to_owned(), value)));
        if pairs.len() == known { continue }
        e.common_mut().extended_data.upsert_record(crate::bridge::object_data(pairs.iter().map(|(key, value)| (key.as_str(), value.clone()))));
        stated.push(e);
    }
    if !stated.is_empty() {
        crate::bridge::update_drawn(label, stated)?;
    }
    Ok(())
}

fn surfaces_of(ctx: &Ctx, x: &LandXml, design: &[String]) -> Vec<(String, Tin, bool, super::levering::Dates)> {
    let f = ctx.f;
    x.surfaces
        .iter()
        .enumerate()
        .filter_map(|(i, (name, faces))| {
            let d: Vec<[P3; 3]> = faces.iter().map(|t| t.map(|p| {
                let q = ctx.drawn_at(Metric::from_metres([p[0], p[1]]));
                [q[0], q[1], p[2] * f]
            })).collect();
            let is_design = design.iter().any(|n| n.eq_ignore_ascii_case(name)) || x.proposed.contains(name);
            let dates = x.surface_dates.get(i).cloned().unwrap_or_else(|| x.dates.clone());
            Tin::joined(&d, x.join).map(|t| (name.clone(), t, is_design, dates))
        })
        .collect()
}

pub fn import(path: &std::path::Path, opt: &super::CivielOptions, choice: &super::levering::Choice, design: &[String], progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    progress(crate::lang::tr("LandXML lezen…", "Reading LandXML…").into());
    let mut x = parse(&text)?;
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(n) = design.iter().find(|n| !x.surfaces.iter().any(|(s, _)| s.eq_ignore_ascii_case(n))) {
        return Err(trf!(
            "ONTWERP: geen oppervlak '{}' in dit bestand (wel: {}){}",
            "ONTWERP: no surface '{}' in this file (there are: {}){}",
            n,
            x.surfaces.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(", "),
            left_out_note(&x.warnings)
        ));
    }
    let given = ctx.given_system()?;
    let position = ctx.site.as_ref().map(|site| convert_to(site, given, path, opt.typed.as_deref(), &mut x)).transpose()?.unwrap_or_else(|| position_without_a_project(&x));
    let system = x.system_as_placed(ctx.site.as_ref(), given);
    let supplied = |at: XY| system.as_deref().map(|system| super::herkomst::supplied_in(system, at)).into_iter().flatten();
    let without_a_system = RevisionWithoutASystem::of(&x, ctx.site.as_ref(), given, opt.typed.as_deref());
    let existing_status = ctx.opt.nlcs.status;
    let design_ctx = if existing_status != crate::nlcs::Status::N {
        let mut o = opt.clone();
        o.nlcs.status = crate::nlcs::Status::N;
        Some(Ctx::new(&o)?)
    } else {
        None
    };
    let mut surfaces_new = surfaces_of(&ctx, &x, design);
    let mut standing = Vec::new();
    let mut without_system: Vec<(Handle, XY)> = Vec::new();
    if *choice == super::levering::Choice::Default && !surfaces_new.is_empty() {
        let doc = super::document(&["tin"], &[])?;
        let there = super::levering::Deliveries::read(&doc)?;
        surfaces_new.retain(|(name, tin, is_design, _)| {
            let status = if *is_design { crate::nlcs::Status::N } else { existing_status };
            let Some(found) = there.standing(status, &file, Some(name), tin) else { return true };
            let [left, bottom, ..] = tin.extent();
            without_system.extend(found.faces.iter().copied().chain(borders_of(&doc, found)).map(|part| (part, [left, bottom])));
            standing.push(crate::lang::tr_format!("oppervlak {name} (staat er al, ongewijzigd)", "surface {name} (already here, unchanged)"));
            false
        });
    }
    let ground: Vec<(&Tin, super::levering::Dates)> = surfaces_new.iter().filter(|s| !s.2 || design_ctx.is_none()).map(|s| (&s.1, s.3.clone())).collect();
    let placement = super::levering::Placement::plan(choice, existing_status, super::levering::Origin::Survey, &ground)?;
    let own: Vec<(&str, &str, &str)> = {
        let b: Vec<_> = surfaces_new.iter().filter(|s| !s.2 || design_ctx.is_none()).collect();
        let mut pairs = Vec::new();
        for (i, a) in b.iter().enumerate() {
            for (j, c) in b.iter().enumerate().skip(i + 1) {
                if super::terrein::surfaces_overlap(&a.1, &c.1) {
                    let top = if placement.above(i, j) { a } else { c };
                    pairs.push((a.0.as_str(), c.0.as_str(), top.0.as_str()));
                }
            }
        }
        if existing_status == crate::nlcs::Status::B { pairs } else { Vec::new() }
    };
    let mut out = Out::default();
    let mut parts = standing;
    let mut n_points = 0;
    if !x.points.is_empty() {
        for p in &mut x.points {
            [p.e, p.n] = ctx.coordinates(Metric::from_metres([p.e, p.n]));
        }
        let systems: Vec<Vec<(String, String)>> = x.points.iter().map(|p| supplied(ctx.to_drawing([p.e, p.n])).map(|(key, value)| (key.to_owned(), value)).collect()).collect();
        n_points = super::landmeten::draw_observations(&ctx, x.points.iter().zip(systems.iter().map(Vec::as_slice)), &file, &x.vertical, &mut out)?;
        parts.push(crate::lang::tr_format!("{} punten", "{} points", x.points.len()));
    }
    let mut surfaces: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    for (name, tin, is_design, _) in &surfaces_new {
        let (c, mut place) = match (&design_ctx, is_design) {
            (Some(n), true) => (n, Vec::new()),
            _ => {
                i += 1;
                (&ctx, placement.stamp(i - 1))
            }
        };
        let [left, bottom, ..] = tin.extent();
        place.extend(supplied([left, bottom]));
        let (spec, _, id) = super::terrein::draw_referenced(c, tin, name, &file, 0.0, &x.vertical, &place, &mut out)?;
        surfaces.push((spec.name.chars().next().unwrap_or('B').to_string(), id));
        let what = if *is_design && design_ctx.is_some() { trf!("ontwerp", "design") } else { String::new() };
        parts.push(crate::lang::tr_format!("oppervlak {name}{} ({} driehoeken)", "surface {name}{} ({} triangles)", if what.is_empty() { String::new() } else { format!(" ({what})") }, tin.triangles.len()));
    }
    let axis_on = ctx.layer("AM", "AS", Element::G)?;
    let axis_text = ctx.layer("AM", "AS", Element::T)?;
    let axes_doc = if x.alignments.is_empty() { None } else { Some(super::document(&["as"], &[])?) };
    let mut revised: Vec<((Handle, Alignment), EntityType, EntityType, String, Out)> = Vec::new();
    let mut axis_handles: Vec<Option<Handle>> = Vec::new();
    let supplied_axes = {
        let asked: Vec<(&str, Option<&str>)> = x.alignments.iter().map(|a| (a.name.as_str(), a.id.as_deref())).collect();
        axes_doc.as_ref().map(|doc| super::as_profiel::axes_supplied(doc, &asked, ctx.opt.nlcs.status)).transpose()?.unwrap_or_default()
    };
    use super::as_profiel::Supplied;
    let mut placed_axes: Vec<(Alignment, Alignment)> = Vec::new();
    for (a, supplied_axis) in x.alignments.iter().zip(supplied_axes) {
        let mut al = Alignment { name: a.name.clone(), start: a.start, segs: a.segs.iter().map(|s| map_segment(s, |p| ctx.drawn_at(Metric::from_metres(p)), ctx.f)).collect(), equations: Equations { list: a.equations.clone(), of_another_line: false } };
        let found = match supplied_axis {
            Supplied::Again(h, standing) => Some((h, standing)),
            Supplied::New => None,
            Supplied::BesideItsId { named, standing, layer } => {
                x.warnings.push(crate::lang::tr_format!(
                    "as {} heeft hetzelfde oID ({}) als as {named} ({standing}) in de tekening. Dat bewijst hier niet dat het dezelfde as is, dus {named} staat er nog in, naast de nieuwe. Vervangt de nieuwe {named}, ontgrendel dan eerst laag {layer} en wis {standing}",
                    "alignment {} has the same oID ({}) as alignment {named} ({standing}) in the drawing. That does not prove here that it is the same alignment, so {named} is still there, beside the new one. If the new one replaces {named}, unlock layer {layer} first and then erase {standing}",
                    a.name,
                    a.id.as_deref().unwrap_or_default()
                ));
                None
            }
            Supplied::OneOfSeveral { claims, standing, layer } => {
                let said = crate::lang::tr_format!(
                    "{claims} assen {} in het bestand kunnen de as {} ({standing}) in de tekening zijn: welke is niet te weten. {standing} houdt daarom zijn lijn en ontwerpprofiel, en de nieuwe staan ernaast. Vervangt een van de nieuwe de oude, ontgrendel dan eerst laag {layer} en wis {standing}",
                    "{claims} alignments {} in the file can be alignment {} ({standing}) in the drawing: which one cannot be known. So {standing} keeps its line and design profile, and the new ones stand beside it. If one of the new ones replaces the old one, unlock layer {layer} first and then erase {standing}",
                    a.name,
                    a.name
                );
                if !x.warnings.contains(&said) {
                    x.warnings.push(said);
                }
                None
            }
            Supplied::BesideNamesakes { standing, .. } if standing.is_empty() => {
                x.warnings.push(crate::lang::tr_format!(
                    "het bestand heeft meer assen {} dan de tekening: een ervan heeft de bestaande as herzien, deze is als nieuwe as getekend",
                    "the file has more alignments {} than the drawing: one of them revised the alignment that was there, this one is drawn as a new one",
                    a.name
                ));
                None
            }
            Supplied::BesideNamesakes { standing, layers } => {
                x.warnings.push(crate::lang::tr_format!(
                    "de tekening had al een andere as {} ({standing}) met een ander of zonder oID: die staat er nog in, naast de nieuwe. Vervangt de nieuwe de oude, ontgrendel dan eerst laag {layers} en wis {standing}",
                    "the drawing already had another alignment {} ({standing}), and the oIDs do not match: it is still there, beside the new one. If the new one replaces the old one, unlock layer {layers} first and then erase {standing}",
                    a.name
                ));
                None
            }
        };
        if let Some((_, standing)) = found.as_ref().filter(|(_, standing)| !standing.name.is_empty()) {
            al.name.clone_from(&standing.name);
        }
        let old = match &found {
            Some((h, _)) => crate::bridge::entities(&[*h])?.into_iter().flatten().next(),
            None => None,
        };
        let (poly, spiral_data) = al.clone().in_the_pieces_of(old.as_ref()).to_polyline_data(JOINED * ctx.f);
        let mut pairs = vec![("as", al.name.clone()), ("beginstation", format!("{:.3}", a.start)), ("lengte_m", format!("{:.3}", al.length() / ctx.f)), ("bron", file.clone())];
        pairs.extend(spiral_data.iter().map(|(k, v)| (k.as_str(), v.clone())));
        pairs.extend(a.id.clone().map(|id| (super::uitwisseling::SOURCE_ID, id)));
        for (key, value) in al.segs.first().into_iter().flat_map(|first| supplied(first.at(0.0).0)) {
            pairs.push((key, value));
        }
        pairs.extend(x.converted_from.as_deref().map(super::herkomst::converted_from));
        let equations = super::stationing::records_of(&al, &poly, &pairs)?;
        pairs.extend(equations.iter().map(|(key, value)| (key.as_str(), value.clone())));
        let d = super::whole_record(&pairs)?;
        let mut e = EntityType::LwPolyline(poly);
        let c = e.common_mut();
        c.layer = axis_on.name.clone();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        c.linetype_scale = ctx.k;
        c.extended_data.add_record(d);
        match (old, found) {
            (Some(old), Some(found)) => {
                let h = found.0;
                if let Some(revision) = &without_a_system {
                    revision.refuse_another_place(&al.name, (&old, &found.1), (&e, &al))?;
                }
                let marks = super::as_profiel::axis_marks(&ctx, &al)?;
                if !super::stationing::same_equations(&found.1, &al) && !found.1.equations.list.is_empty() {
                    x.warnings.push(if al.equations.list.is_empty() {
                        format!("{} {}: {}", crate::lang::tr("as", "alignment"), al.name, super::stationing::dropped_said(&found.1, &al, ctx.f).trim().trim_end_matches('.'))
                    } else {
                        trf!(
                            "as {}: de stationssprongen uit het bestand vervangen die van de tekening ({})",
                            "alignment {}: the station equations of the file replace those of the drawing ({})",
                            al.name,
                            super::stationing::said_all(&found.1, ctx.f)
                        )
                    });
                }
                placed_axes.push((al.clone(), found.1.clone()));
                revised.push((found, super::as_profiel::revise_axis(&old, e), old, al.name.clone(), marks));
                axis_handles.push(Some(h));
            }
            _ => {
                placed_axes.push((al.clone(), al.clone()));
                out.put(&axis_on, [e]);
                axis_handles.push(None);
            }
        }
        parts.push(crate::lang::tr_format!(
            "as {} ({:.0} m{}{}{})", "alignment {} ({:.0} m{}{}{})",
            a.name,
            al.length() / ctx.f,
            if a.spirals > 0 { crate::lang::tr_format!(", {} overgangsbogen", ", {} transition curves", a.spirals) } else { String::new() },
            if a.equations.is_empty() { String::new() } else { trf!(", stationssprongen {}", ", station equations {}", super::stationing::said_all(&al, ctx.f)) },
            match axis_handles.last() {
                Some(Some(h)) if al.name != a.name => trf!(", herzien: {}, heet hier {}", ", revised: {}, called {} here", super::api::handle_text(*h), al.name),
                Some(Some(h)) => trf!(", herzien: {}", ", revised: {}", super::api::handle_text(*h)),
                _ => String::new(),
            }
        ));
    }
    let label = format!("LandXML {file}");
    let mut replaced = None;
    let mut new_ground = Vec::new();
    let mut writes: Vec<String> = Vec::new();
    for (_, new, old, _, marks) in &revised {
        writes.push(old.common().layer.clone());
        writes.push(new.common().layer.clone());
        writes.extend(marks.layers.iter().map(|(spec, _)| spec.name.clone()));
    }
    let mut designs: Vec<Option<Result<SuppliedDesign, String>>> = Vec::new();
    let mut not_stated = None;
    let refreshed = crate::bridge::with_import_undo(&label, || {
        if !writes.is_empty() {
            crate::bridge::refuse_locked(&label, &writes)?;
        }
        let mut revised_so_far: Vec<EntityType> = Vec::new();
        let (written, drawn) = crate::bridge::collect_drawn(|| -> Result<crate::bridge::Refreshed, String> {
            for (axis, new, old, name, marks) in revised.iter_mut() {
                super::as_profiel::revise_in_place(&ctx, name, (&axis_on, &axis_text), axis, Some(old), Some(new.clone()), std::mem::take(marks), true)?;
                revised_so_far.push(old.clone());
            }
            let mesh_places: Vec<(usize, String)> = out.entities().enumerate()
                .filter(|(_, e)| matches!(e, EntityType::Mesh(_)))
                .filter_map(|(at, e)| Some((at, crate::object_data::value(e, super::terrein::TERRAIN_ID)?.to_string())))
                .collect();
            let delivery = crate::bridge::Delivery {
                apart: |e| [super::terrein::TERRAIN_ID, "as"].iter().any(|key| crate::object_data::value(e, key).is_some()),
                ..super::landmeten::from_a_file(&file, true, ctx.opt.point_labels, position.clone())
            };
            let refreshed = out.refresh(&label, "LandXML", &delivery)?;
            let handles = &refreshed.placed;
            super::landmeten::index_points(handles, n_points);
            if !surfaces.is_empty() {
                let meshes: Vec<(Handle, &str)> = mesh_places.iter().filter_map(|(at, id)| Some((*handles.get(*at)?, id.as_str()))).collect();
                for (status, id) in &surfaces {
                    let mine: Vec<Handle> = meshes.iter().filter(|(_, m)| m == id).map(|(h, _)| *h).collect();
                    crate::bridge::index_add("tin", status, &mine, false);
                    if status == "B" {
                        new_ground.extend_from_slice(&mine);
                    }
                }
                replaced = placement.apply(&label, &new_ground)?;
            }
            let fresh = axis_handles.iter().filter(|h| h.is_none()).count();
            let mut new_axes = handles[handles.len().saturating_sub(fresh)..].iter();
            for (a, h) in x.alignments.iter().zip(axis_handles.iter_mut()) {
                if h.is_none() {
                    *h = new_axes.next().copied();
                    if let Some(h) = h {
                        crate::bridge::index_add("as", &a.name, &[*h], false);
                    }
                }
            }
            not_stated = state_system(&label, &without_system, &supplied).err();
            if x.alignments.iter().any(|a| a.design.is_some()) {
                let doc = super::document(&["ontwerpprofiel", "lengteprofiel"], &axis_handles.iter().flatten().copied().collect::<Vec<_>>())?;
                let clear = placed_axes.iter().map(|(al, _)| super::as_profiel::clear_area(&ctx, al))
                    .chain(x.locations().map(|p| ctx.drawn_at(Metric::from_metres(p))).map(|[e, n]| [e, n, e, n]))
                    .fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |all, one| [all[0].min(one[0]), all[1].min(one[1]), all[2].max(one[2]), all[3].max(one[3])]);
                designs = x.alignments.iter().zip(&placed_axes).zip(&axis_handles).map(|((a, (al, was)), axis)| {
                    let (design, axis) = a.design.as_ref().zip(*axis)?;
                    Some(supply_design(&ctx, &doc, axis, (al, was), clear, &design.pvis, (&file, &x.vertical)))
                }).collect();
            }
            Ok(refreshed)
        });
        if written.is_err() {
            let present: Vec<(Handle, String)> = crate::bridge::entities(&drawn).unwrap_or_default().into_iter().flatten().map(|e| (e.common().handle, e.common().layer.clone())).collect();
            let _ = crate::bridge::remove_drawn(&label, &present);
            crate::bridge::index_forget(&drawn.iter().copied().collect());
            if !revised_so_far.is_empty() {
                let _ = crate::bridge::update_drawn(&label, revised_so_far);
            }
        }
        written
    })?;
    let of_designs: usize = designs.iter().flatten().map(|design| match design {
        Ok(SuppliedDesign::Drawn(n) | SuppliedDesign::Revised(n)) => *n,
        _ => 0,
    }).sum();
    let n = refreshed.in_drawing() + revised.len() + of_designs;
    super::api::note("punten", x.points.len());
    super::api::note("oppervlakken", x.surfaces.iter().map(|(n, f)| serde_json::json!({"naam": n, "driehoeken": f.len()})).collect::<Vec<_>>());
    super::api::note("assen", x.alignments.iter().zip(&axis_handles).map(|(a, h)| {
        let mut axis = serde_json::json!({"naam": a.name, "handle": h.map(super::api::handle_text).unwrap_or_default(), "beginstation": a.start});
        if !a.equations.is_empty() {
            axis["stationssprongen"] = a.stationing().listed().into();
        }
        axis
    }).collect::<Vec<_>>());
    x.warnings.extend(not_stated.map(|why| trf!("het stelsel van de ongewijzigde oppervlakken is niet vastgelegd: {why}", "the coordinate system of the unchanged surfaces was not recorded: {why}")));
    let mut stale = Vec::new();
    for ((h, _), new, old, name, _) in &revised {
        let design = axis_handles.iter().position(|axis| *axis == Some(*h)).and_then(|at| designs.get(at)?.as_ref());
        if matches!(design, Some(Ok(SuppliedDesign::Revised(_)))) || super::labels::entity_fingerprint(new) != super::labels::entity_fingerprint(old) {
            let design_current = matches!(design, Some(Ok(SuppliedDesign::Drawn(_) | SuppliedDesign::Revised(_) | SuppliedDesign::AlreadyHere)));
            let drawn = super::as_profiel::drawn_on(*h, &super::api::handle_text(*h), name);
            stale.extend(drawn.into_iter().filter(|what| !design_current || *what != super::as_profiel::design_out_of_date()));
        }
    }
    for ((a, (al, _)), design) in x.alignments.iter().zip(&placed_axes).zip(&designs) {
        let (Some(supplied), Some(design)) = (&a.design, design) else { continue };
        let named = format!("{} {}", crate::lang::tr("ontwerpprofiel", "design profile"), supplied.name);
        let named = named.trim_end();
        let axis = &al.name;
        match design {
            Ok(SuppliedDesign::Drawn(_)) => parts.push(trf!("{named} op {axis} ({} PVI's)", "{named} on {axis} ({} PVIs)", supplied.pvis.len())),
            Ok(SuppliedDesign::Revised(_)) => parts.push(trf!("{named} op {axis} ({} PVI's, herzien)", "{named} on {axis} ({} PVIs, revised)", supplied.pvis.len())),
            Ok(SuppliedDesign::AlreadyHere) => parts.push(trf!("{named} op {axis} (staat er al, ongewijzigd)", "{named} on {axis} (already here, unchanged)")),
            Ok(SuppliedDesign::OwnKept) => x.warnings.push(trf!(
                "as {axis} heeft een ontwerpprofiel dat in deze tekening is gemaakt; dat is gebleven en {named} uit het bestand is niet gebruikt. Wil je dat uit het bestand, wis dan het ontwerpprofiel in de tekening en lees het bestand opnieuw in",
                "alignment {axis} has a design profile made in this drawing; it was kept and {named} of the file was not used. To use the one of the file, erase the design profile in the drawing and import the file again"
            )),
            Ok(SuppliedDesign::ChangedByHandKept(why)) => x.warnings.push(trf!(
                "as {axis}: {named} uit het bestand is niet gebruikt, want {why}. Wil je toch dat uit het bestand, wis dan die lijn en lees het bestand opnieuw in",
                "alignment {axis}: {named} of the file was not used, because {why}. To use the one of the file, erase that line and import the file again"
            )),
            Err(why) => x.warnings.push(trf!("as {axis}: {named} niet getekend: {why}", "alignment {axis}: {named} not drawn: {why}")),
        }
    }
    super::api::note("herzien", revised.iter().map(|((h, _), _, _, _, _)| super::api::handle_text(*h)).collect::<Vec<_>>());
    super::api::note("verouderd", stale.clone());
    let hint = if x.alignments.is_empty() { "" } else { crate::lang::tr(" Selecteer een as en klik op As voor de stationering.", " Select an axis and click Axis for the stationing.") };
    let hint = if stale.is_empty() { hint.to_string() } else { format!("{hint} {} {}.", trf!("Op de herziene as getekend, nu verouderd:", "Drawn on the revised alignment, now out of date:"), stale.join(", ")) };
    let mut after = placement.report(replaced, &new_ground);
    if let Some(unit) = crate::gis::units::foot_name(x.unit) {
        after.push(' ');
        after.push_str(&trf!("Lengte-eenheid: {unit}.", "Length unit: {unit}."));
    }
    if let Some(scale) = x.elevation_unit.filter(|z| *z != x.unit) {
        let unit = crate::gis::units::foot_name(scale).map(str::to_owned).unwrap_or_else(|| format!("{scale} m"));
        after.push(' ');
        after.push_str(&trf!("Hoogte-eenheid: {unit}.", "Height unit: {unit}."));
    }
    if x.vertical.known() {
        after.push(' ');
        let label = if x.vertical.system.contains("EPSG:") { &x.vertical.system } else { x.vertical.name() };
        after.push_str(&files::height_note(label));
    }
    if !own.is_empty() {
        super::api::note("eigen_overlap", own.iter().map(|(a, b, _)| vec![a.to_string(), b.to_string()]).collect::<Vec<_>>());
        after.push_str(&trf!(
            " In dit bestand overlappen {}. Is een ervan het ontwerp, lees het dan in met ONTWERP=<naam>.",
            " In this file {} overlap. Is one of them the design, read it with ONTWERP=<name>.",
            own.iter().map(|(a, b, top)| trf!("{} en {} ({} ligt boven)", "{} and {} ({} lies on top)", a, b, top)).collect::<Vec<_>>().join(", ")
        ));
    }
    super::api::note("waarschuwingen", x.warnings.clone());
    after.push_str(&left_out_note(&x.warnings));
    let told = refreshed.tell(crate::lang::tr_format!("{file}: {} — {n} elementen.{hint}{after}", "{file}: {} — {n} entities.{hint}{after}", parts.join(", ")));
    Ok(if refreshed.in_drawing() == 0 && !revised.is_empty() { position.follow(told) } else { told })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub handle: String,
    pub label: String,
    pub alike: bool,
    pub incoming: Vec<(String, bool)>,
}

pub fn revision_candidates(path: &std::path::Path, opt: &super::CivielOptions) -> Vec<Candidate> {
    let Ok(ctx) = Ctx::new(opt) else { return Vec::new() };
    if ctx.opt.nlcs.status != crate::nlcs::Status::B {
        return Vec::new();
    }
    let Some(mut x) = std::fs::read_to_string(path).ok().and_then(|t| parse(&t).ok()) else { return Vec::new() };
    let Ok(given) = ctx.given_system() else { return Vec::new() };
    if ctx.site.as_ref().is_some_and(|site| crs::Placement::for_interactive_step(|| convert_to(site, given, path, opt.typed.as_deref(), &mut x)).is_err()) {
        return Vec::new();
    }
    let new: Vec<(String, Tin, super::levering::Dates)> = surfaces_of(&ctx, &x, &[]).into_iter().filter(|s| !s.2).map(|(n, t, _, d)| (n, t, d)).collect();
    if new.is_empty() {
        return Vec::new();
    }
    let Ok(doc) = super::document(&["tin"], &[]) else { return Vec::new() };
    super::levering::candidates(&doc, &new, super::levering::Origin::Survey)
        .into_iter()
        .map(|(h, label, alike, incoming)| Candidate { handle: super::api::handle_text(h), label, alike, incoming })
        .collect()
}

pub struct Stamp {
    pub date: String,
    pub time: String,
}

impl Stamp {
    pub fn now() -> Stamp {
        let t = chrono::Local::now();
        Stamp { date: t.format("%Y-%m-%d").to_string(), time: t.format("%H:%M:%S").to_string() }
    }
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn n4(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn n6(v: f64) -> String {
    let s = format!("{:.6}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

fn ne(p: XY) -> String {
    format!("{} {}", n6(p[1]), n6(p[0]))
}

fn nez(p: P3) -> String {
    format!("{} {} {}", n4(p[1]), n4(p[0]), n4(p[2]))
}

fn coord_geom_segment(out: &mut String, seg: &Seg, station: f64) {
    match seg {
        Seg::Line { a, b } => {
            out.push_str(&format!(
                "        <Line staStart=\"{}\" length=\"{}\"><Start>{}</Start><End>{}</End></Line>\n",
                n4(station),
                n4(seg.length()),
                ne(*a),
                ne(*b)
            ));
        }
        Seg::Spiral { len, k0, k1, .. } => {
            let (start, end) = (seg.at(0.0), seg.at(*len));
            let radius = |k: f64| if k.abs() < 1e-12 { "INF".to_string() } else { n6(1.0 / k.abs()) };
            let k = if k1.abs() >= k0.abs() { *k1 } else { *k0 };
            let (d0, d1) = ([start.1.cos(), start.1.sin()], [end.1.cos(), end.1.sin()]);
            let det = d0[0] * d1[1] - d0[1] * d1[0];
            let pi = (det.abs() > 1e-9).then(|| {
                let (dx, dy) = (end.0[0] - start.0[0], end.0[1] - start.0[1]);
                let t = (dx * d1[1] - dy * d1[0]) / det;
                [start.0[0] + t * d0[0], start.0[1] + t * d0[1]]
            });
            out.push_str(&format!(
                "        <Spiral length=\"{}\" radiusStart=\"{}\" radiusEnd=\"{}\" rot=\"{}\" spiType=\"clothoid\" staStart=\"{}\"><Start>{}</Start>{}<End>{}</End></Spiral>\n",
                n6(*len),
                radius(*k0),
                radius(*k1),
                if k > 0.0 { "ccw" } else { "cw" },
                n4(station),
                ne(start.0),
                pi.map(|p| format!("<PI>{}</PI>", ne(p))).unwrap_or_default(),
                ne(end.0)
            ));
        }
        Seg::Arc { c, r, sweep, .. } => {
            let start = seg.at(0.0);
            let end = seg.at(seg.length());
            let delta = sweep.abs();
            let pi = (delta < PI - 1e-6).then(|| {
                let t = r * (delta / 2.0).tan();
                [start.0[0] + t * start.1.cos(), start.0[1] + t * start.1.sin()]
            });
            out.push_str(&format!(
                "        <Curve rot=\"{}\" crvType=\"arc\" radius=\"{}\" length=\"{}\" delta=\"{}\" chord=\"{}\" staStart=\"{}\"><Start>{}</Start><Center>{}</Center><End>{}</End>{}</Curve>\n",
                if *sweep > 0.0 { "ccw" } else { "cw" },
                n4(*r),
                n4(seg.length()),
                n4(delta.to_degrees()),
                n4((end.0[0] - start.0[0]).hypot(end.0[1] - start.0[1])),
                n4(station),
                ne(start.0),
                ne(*c),
                ne(end.0),
                pi.map(|p| format!("<PI>{}</PI>", ne(p))).unwrap_or_default()
            ));
        }
    }
}

fn spiral_in(written: &str) -> Result<Seg, String> {
    let doc = crate::xmldoc::parse(written, false)?;
    let (g, nowhere) = (doc.root_element(), NamedPoints::default());
    match (en(child(g, "Start"), 1.0, &nowhere)?, en(child(g, "End"), 1.0, &nowhere)?) {
        (Some(a), Some(b)) => spiral_of(g, a, b, None, JOINED, 1.0, &nowhere).map(|(spiral, _)| spiral),
        _ => Err(crate::lang::tr("begin- of eindpunt ontbreekt", "the start or end point is missing").into()),
    }
}

fn largest_shift(was: &Seg, is: &Seg) -> f64 {
    const STEPS: usize = 64;
    let along = |seg: &Seg, i: usize| seg.at(seg.length() * i as f64 / STEPS as f64).0;
    (0..=STEPS).map(|i| (along(was, i), along(is, i))).map(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1])).fold((was.length() - is.length()).abs(), f64::max)
}

fn coord_geom(axis: &super::uitwisseling::Axis) -> Result<String, String> {
    let mut geometry = String::new();
    let mut station = axis.start;
    for seg in &axis.segs {
        let mut written = String::new();
        if n4(seg.length()) != "0" {
            coord_geom_segment(&mut written, seg, station);
        }
        if matches!(seg, Seg::Spiral { .. }) && !written.is_empty() {
            let refused = |why: String| trf!(
                "as {}: de overgangsboog van {} m bij {} kan niet goed in LandXML worden geschreven ({}); er is niets geschreven. Exporteer de andere onderdelen door ze te selecteren",
                "alignment {}: the transition curve of {} m at {} cannot be written right in LandXML ({}); nothing was written. Export the other parts by selecting them",
                axis.name,
                n4(seg.length()).with_decimal_mark(),
                axis.stationing().shown_at(station),
                why
            );
            let shift = largest_shift(seg, &spiral_in(&written).map_err(refused)?);
            if shift > JOINED {
                return Err(refused(trf!("de lijn zou {} m verschuiven", "the line would shift {} m", format!("{shift:.3}").with_decimal_mark())));
            }
        }
        geometry.push_str(&written);
        station += seg.length();
    }
    Ok(geometry)
}

pub fn write(m: &super::uitwisseling::Model, stamp: &Stamp) -> Result<String, String> {
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x.push_str(&format!(
        "<LandXML xmlns=\"http://www.landxml.org/schema/LandXML-1.2\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
         xsi:schemaLocation=\"http://www.landxml.org/schema/LandXML-1.2 http://www.landxml.org/schema/LandXML-1.2/LandXML-1.2.xsd\" \
         date=\"{}\" time=\"{}\" version=\"1.2\" readOnly=\"false\">\n",
        stamp.date, stamp.time
    ));
    x.push_str("  <Units><Metric areaUnit=\"squareMeter\" linearUnit=\"meter\" volumeUnit=\"cubicMeter\" temperatureUnit=\"celsius\" pressureUnit=\"milliBars\" angularUnit=\"decimal degrees\" directionUnit=\"decimal degrees\"/></Units>\n");
    let vertical = m.height_references.common().unwrap_or_default();
    if m.crs.is_some() || vertical.known() {
        let mut a = String::new();
        if let Some(c) = &m.crs {
            a.push_str(&format!(" name=\"{}\"", esc(&c.name)));
            if let Some(code) = c.epsg {
                a.push_str(&format!(" epsgCode=\"{code}\""));
            }
            a.push_str(&format!(" horizontalCoordinateSystemName=\"{}\"", esc(&c.code)));
        }
        if !vertical.datum.is_empty() {
            a.push_str(&format!(" verticalDatum=\"{}\"", esc(&vertical.datum)));
        }
        if !vertical.system.is_empty() {
            a.push_str(&format!(" verticalCoordinateSystemName=\"{}\"", esc(&vertical.system)));
        }
        x.push_str(&format!("  <CoordinateSystem{a}/>\n"));
    }
    if !m.name.is_empty() {
        x.push_str(&format!("  <Project name=\"{}\"/>\n", esc(&m.name)));
    }
    x.push_str(&format!(
        "  <Application name=\"Open Infra\" desc=\"Civiel (Open CAD Studio)\" manufacturer=\"OpenAEC Foundation\" version=\"{}\" manufacturerURL=\"https://github.com/OpenAEC-Foundation/Open-Infra\" timeStamp=\"{}T{}\"/>\n",
        env!("CARGO_PKG_VERSION"),
        stamp.date,
        stamp.time
    ));
    if !m.points.is_empty() {
        x.push_str("  <CgPoints name=\"Meetpunten\">\n");
        let mut taken = std::collections::HashSet::new();
        for p in &m.points {
            let mut name = p.name.clone();
            let mut i = 2;
            while !taken.insert(name.clone()) {
                name = format!("{}-{i}", p.name);
                i += 1;
            }
            let code = if p.code.is_empty() { String::new() } else { format!(" code=\"{}\"", esc(&p.code)) };
            let at = match p.z {
                Some(z) => nez([p.e, p.n, z]),
                None => ne([p.e, p.n]),
            };
            x.push_str(&format!("    <CgPoint name=\"{}\"{code}>{at}</CgPoint>\n", esc(&name)));
        }
        x.push_str("  </CgPoints>\n");
    }
    let surfaces: Vec<&super::uitwisseling::Surface> = m.surfaces.iter().filter(|s| s.points.len() >= 3 && !s.triangles.is_empty()).collect();
    if !surfaces.is_empty() {
        x.push_str("  <Surfaces>\n");
        for s in surfaces {
            let (lo, hi) = s.range();
            let state = if s.status == 'N' { "proposed" } else { "existing" };
            let desc = if s.source.is_empty() { String::new() } else { format!(" desc=\"{}\"", esc(&s.source)) };
            x.push_str(&format!("    <Surface name=\"{}\" state=\"{state}\"{desc}>\n", esc(&s.name)));
            let breaklines: Vec<&super::uitwisseling::FeatureLine> =
                m.corridors.iter().filter(|c| c.surface.is_some_and(|i| std::ptr::eq(&m.surfaces[i], s))).flat_map(|c| c.lines.iter()).filter(|l| l.pts.len() >= 2).collect();
            if !breaklines.is_empty() {
                x.push_str("      <SourceData><Breaklines>\n");
                for l in breaklines {
                    let pts: Vec<String> = l.pts.iter().map(|p| nez(*p)).collect();
                    x.push_str(&format!("        <Breakline name=\"{}\" brkType=\"standard\"><PntList3D>{}</PntList3D></Breakline>\n", esc(&l.name), pts.join(" ")));
                }
                x.push_str("      </Breaklines></SourceData>\n");
            }
            x.push_str(&format!("      <Definition surfType=\"TIN\" area2DSurf=\"{}\" elevMin=\"{}\" elevMax=\"{}\">\n        <Pnts>\n", n4(s.area()), n4(lo), n4(hi)));
            for (i, p) in s.points.iter().enumerate() {
                x.push_str(&format!("          <P id=\"{}\">{} {} {}</P>\n", i + 1, p[1], p[0], p[2]));
            }
            x.push_str("        </Pnts>\n        <Faces>\n");
            for t in &s.triangles {
                x.push_str(&format!("          <F>{} {} {}</F>\n", t[0] + 1, t[1] + 1, t[2] + 1));
            }
            x.push_str("        </Faces>\n      </Definition>\n");
            x.push_str("      <Feature name=\"OpenInfra\">\n");
            for (k, v) in [("surveyDate", &s.dates.survey), ("deliveryDate", &s.dates.delivered)] {
                x.push_str(&format!("        <Property label=\"{k}\" value=\"{}\"/>\n", esc(v.as_deref().unwrap_or_default())));
            }
            x.push_str("      </Feature>\n");
            x.push_str("    </Surface>\n");
        }
        x.push_str("  </Surfaces>\n");
    }
    if !m.axes.is_empty() {
        x.push_str("  <Alignments name=\"Assen\">\n");
        for a in &m.axes {
            let id = a.id.as_ref().map(|id| format!(" oID=\"{}\"", esc(id))).unwrap_or_default();
            x.push_str(&format!("    <Alignment name=\"{}\" length=\"{}\" staStart=\"{}\"{id}>\n      <CoordGeom>\n", esc(&a.name), n4(a.length()), n4(a.start)));
            x.push_str(&coord_geom(a)?);
            x.push_str("      </CoordGeom>\n");
            for (internal, back, equation) in a.stationing().equations() {
                let way = if equation.down { "decreasing" } else { "increasing" };
                x.push_str(&format!("      <StaEquation staBack=\"{}\" staAhead=\"{}\" staInternal=\"{}\" staIncrement=\"{way}\"/>\n", n4(back), n4(equation.ahead), n4(internal)));
            }
            if a.ground.is_some() || a.design.as_ref().is_some_and(|p| p.len() >= 2) {
                x.push_str(&format!("      <Profile name=\"{}\" staStart=\"{}\">\n", esc(&a.name), n4(a.start)));
                if let Some((name, pts)) = &a.ground {
                    let list: Vec<String> = pts.iter().map(|(s, z)| format!("{} {}", n4(a.start + s), n4(*z))).collect();
                    x.push_str(&format!("        <ProfSurf name=\"{}\" state=\"existing\"><PntList2D>{}</PntList2D></ProfSurf>\n", esc(name), list.join(" ")));
                }
                if let Some(pvis) = a.design.as_ref().filter(|p| p.len() >= 2) {
                    x.push_str(&format!("        <ProfAlign name=\"{} {}\" state=\"proposed\">\n", crate::lang::tr("Ontwerpprofiel", "Design profile"), esc(&a.name)));
                    for (i, p) in pvis.iter().enumerate() {
                        let at = format!("{} {}", n4(a.start + p.s), n4(p.z));
                        if p.l > 0.0 && i > 0 && i + 1 < pvis.len() {
                            x.push_str(&format!("          <ParaCurve length=\"{}\">{at}</ParaCurve>\n", n4(p.l)));
                        } else {
                            x.push_str(&format!("          <PVI>{at}</PVI>\n"));
                        }
                    }
                    x.push_str("        </ProfAlign>\n");
                }
                x.push_str("      </Profile>\n");
            }
            x.push_str("    </Alignment>\n");
        }
        x.push_str("  </Alignments>\n");
    }
    for c in &m.corridors {
        let lines: Vec<&super::uitwisseling::FeatureLine> = c.lines.iter().filter(|l| l.pts.len() >= 2).collect();
        if lines.is_empty() {
            continue;
        }
        x.push_str(&format!(
            "  <PlanFeatures name=\"{}\" desc=\"{}{}\">\n",
            esc(&c.name),
            crate::lang::tr("kantlijnen", "feature lines"),
            if c.template.is_empty() { String::new() } else { format!(", {} {}", crate::lang::tr("sjabloon", "assembly"), esc(&c.template)) }
        ));
        for l in lines {
            x.push_str(&format!("    <PlanFeature name=\"{}\" desc=\"{}\" state=\"proposed\">\n      <CoordGeom>\n", esc(&l.name), l.kind.label()));
            for w in l.pts.windows(2).filter(|w| nez(w[0]) != nez(w[1])) {
                x.push_str(&format!("        <Line><Start>{}</Start><End>{}</End></Line>\n", nez(w[0]), nez(w[1])));
            }
            x.push_str("      </CoordGeom>\n    </PlanFeature>\n");
        }
        x.push_str("  </PlanFeatures>\n");
    }
    x.push_str("</LandXML>\n");
    Ok(x)
}

pub fn export(opt: &super::CivielOptions, path: Option<std::path::PathBuf>, all: bool, moved_into: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::lang::tr;
    let ctx = Ctx::new(opt)?;
    let mut m = super::uitwisseling::gather(&ctx, all, progress)?;
    if m.is_empty() {
        return Err(tr("niets om te exporteren: geen meetpunten, TIN's, assen of corridors (in de selectie)", "nothing to export: no survey points, TINs, alignments or corridors (in the selection)").into());
    }
    let confirmed = moved_into.map(|system| super::herkomst::confirm(system, &m.supplied, ctx.site.as_ref())).transpose()?.flatten();
    if confirmed.is_some() {
        m.crs = ctx.site.as_ref().map(super::uitwisseling::Crs::of_site);
    }
    let command = {
        let file = path.as_ref().map(|path| format!(" BESTAND={}", super::api::quoted(&path.to_string_lossy()))).unwrap_or_default();
        format!("CIV_LANDXML_EXPORT{file} ALLES={}", if all { "ja" } else { "nee" })
    };
    let path = path.unwrap_or_else(|| crate::bridge::beside_drawing("landxml.xml"));
    progress(tr("LandXML schrijven…", "Writing LandXML…").into());
    let text = write(&m, &Stamp::now())?;
    let path = crate::output::write(&path, &text)?;
    use serde_json::json;
    use super::api::note as api;
    api("bestand", path.to_string_lossy().into_owned());
    api("bytes", text.len());
    api("punten", m.points.len());
    api("oppervlakken", m.surfaces.iter().map(|s| json!({"naam": s.name, "status": s.status.to_string(), "punten": s.points.len(), "driehoeken": s.triangles.len()})).collect::<Vec<_>>());
    api(
        "assen",
        m.axes
            .iter()
            .map(|a| json!({"naam": a.name, "lengte_m": a.length(), "beginstation": a.start, "segmenten": a.segs.len(), "maaiveldprofiel": a.ground.as_ref().map(|g| g.1.len()), "pvi": a.design.as_ref().map(|d| d.len())}))
            .collect::<Vec<_>>(),
    );
    api("corridors", m.corridors.iter().map(|c| json!({"naam": c.name, "kantlijnen": c.lines.len()})).collect::<Vec<_>>());
    let reference = m.height_references.common();
    let vertical = reference.as_ref().ok().filter(|r| r.known());
    api("crs", if m.crs.is_some() || vertical.is_some() {
        json!({
            "code": m.crs.as_ref().map(|c| &c.code),
            "verticaal": vertical.map(|r| if r.datum.is_empty() { &r.system } else { &r.datum })
        })
    } else {
        serde_json::Value::Null
    });
    let mut parts = Vec::new();
    if !m.points.is_empty() {
        parts.push(format!("{} {}", m.points.len(), tr("punten", "points")));
    }
    if !m.surfaces.is_empty() {
        parts.push(format!("{} {}", m.surfaces.len(), tr("oppervlak(ken)", "surface(s)")));
    }
    if !m.axes.is_empty() {
        let profiles = m.axes.iter().filter(|a| a.ground.is_some() || a.design.is_some()).count();
        parts.push(format!("{} {}, {profiles} {}", m.axes.len(), tr("as(sen)", "alignment(s)"), tr("met profiel", "with a profile")));
    }
    if !m.corridors.is_empty() {
        parts.push(format!("{} corridor(s), {} {}", m.corridors.len(), m.corridors.iter().map(|c| c.lines.len()).sum::<usize>(), tr("kantlijnen", "feature lines")));
    }
    let mut warnings = Vec::new();
    if m.crs.is_none() {
        api("stelsels", m.supplied.iter().map(|part| json!({"stelsel": part.system, "onderdelen": part.names()})).collect::<Vec<_>>());
        warnings.push(super::herkomst::why_no_system(&m.supplied, ctx.site.as_ref(), &command));
    }
    if let Some(confirmed) = confirmed {
        api("bevestigd", confirmed.clone());
        parts.push(confirmed);
    }
    if let Some(warning) = m.ground_warning {
        warnings.push(warning);
    }
    if let Some(note) = super::levering::left_out_note(&m.left_out) {
        api("weggelaten", m.left_out.clone());
        warnings.push(note);
    }
    if let Err(why) = reference {
        warnings.push(format!("{} ({why})", tr("hoogtereferentie weggelaten", "height reference omitted")));
    }
    if !warnings.is_empty() {
        let warning = warnings.join(". ");
        api("waarschuwing", warning.clone());
        parts.push(warning);
    }
    Ok(format!(
        "LandXML 1.2 ({}): {} — {}.",
        m.crs.as_ref().map(|c| c.code.clone()).unwrap_or_else(|| tr("tekeningcoördinaten", "drawing coordinates").into()),
        parts.join(", "),
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landxml_import_is_one_undo_step_with_its_index_and_layer_group() {
        use crate::bridge::replacement_test_host::Drawing;
        use ocs_plugin_api::host::codec::CadDocument;
        crate::settings::with_test_file(|| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/landxml/site.xml");
            let drawing = std::sync::Arc::new(Drawing::new(CadDocument::new(), false));
            let target = crate::bridge::Target { sender: drawing.clone(), tab_id: 143_303, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let options = super::super::CivielOptions { point_labels: false, ..Default::default() };
            crate::bridge::with_command_context(target, None, None, || import(&path, &options, &super::super::levering::Choice::Default, &[], &|_| {}).unwrap());
            let group = "LandXML B-WE-AM-AS-G B-WE-OG-GRENS-G B-WE-OG-HOOGTEPUNT-S B-WE-OG-TRIANGULATIE-G";
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", "record", "record", &format!("LAYERGROUP ADD {group}"), &format!("LAYERGROUP NEW {group}"), "draw order", "end"]);
        });
    }

    #[test]
    fn a_terrain_of_points_from_another_system_does_not_go_out_in_the_project_system() {
        use crate::bridge::{replacement_test_host::Drawing, with_command_context, with_selection_at_the_start, Target};
        use super::super::{levering::Choice, terrein::{self, TinSource}};
        crate::settings::with_test_file(|| {
            let folder = std::env::temp_dir().join(format!("terrain-of-another-system-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            let (survey, exported) = (folder.join("survey.xml"), folder.join("exported.xml"));
            let points = [(0, 0), (0, 20), (10, 20), (10, 0)].map(|(n, e)| format!("<CgPoint name=\"{n}-{e}\">{} {} 10</CgPoint>", 5_700_050 + n, 420_000 + e)).concat();
            std::fs::write(&survey, format!("<LandXML><Units><Metric linearUnit=\"meter\"/></Units><CoordinateSystem epsgCode=\"25833\"/><CgPoints>{points}</CgPoints></LandXML>")).unwrap();
            let drawing = std::sync::Arc::new(Drawing::new(ocs_plugin_api::host::codec::CadDocument::new(), false));
            let options = super::super::CivielOptions { point_labels: false, max_edge: 0.0, ..Default::default() };
            let run = |site: Option<&Site>, selected: Vec<Handle>, command: &dyn Fn() -> Result<String, String>| {
                let target = Target { sender: drawing.clone(), tab_id: 143_520, unit_factor: 1.0, doc_path: None, writes: Default::default() };
                with_selection_at_the_start(Some(selected), || with_command_context(target, site.cloned(), None, command))
            };
            let mut site = Site { crs: "EPSG:25832".into(), ..Default::default() };
            site.set_origin(420_000.0, 5_700_000.0).unwrap();
            site.absolute = true;
            run(None, Vec::new(), &|| import(&survey, &options, &Choice::Default, &[], &|_| {})).unwrap();
            run(Some(&site), Vec::new(), &|| terrein::create(&options, TinSource::Points, false, &Choice::Default, &|_| {})).unwrap();
            let terrain: Vec<Handle> = drawing.doc.lock().unwrap().model_space_entities().filter(|e| matches!(e, EntityType::Mesh(_))).map(|e| e.common().handle).collect();
            let export_it = |moved_into: Option<&'static str>| run(Some(&site), terrain.clone(), &|| export(&options, Some(exported.clone()), false, moved_into, &|_| {}));
            let states_a_system = || std::fs::read_to_string(&exported).unwrap().contains("<CoordinateSystem");

            assert!(export_it(None).unwrap().contains("EPSG:25833"));
            assert!(!states_a_system());
            assert!(export_it(Some("EPSG:25832")).is_err());

            for e in drawing.doc.lock().unwrap().entities_mut() {
                if let EntityType::Mesh(mesh) = e {
                    mesh.vertices.iter_mut().for_each(|v| v.x += 0.01);
                }
            }
            assert!(export_it(None).unwrap().contains("STELSEL=EPSG:25832"));
            assert!(!states_a_system());
            export_it(Some("EPSG:25832")).unwrap();
            assert!(states_a_system());
            std::fs::remove_dir_all(&folder).unwrap();
        });
    }

    const SITE: &str = include_str!("../../tests/fixtures/landxml/site.xml");

    #[test]
    fn a_landxml_with_nothing_readable_says_why() {
        let text = "<LandXML><CgPoints><CgPoint name=\"bad\">bad</CgPoint></CgPoints></LandXML>";
        assert_eq!(parse(text).unwrap_err(), crate::lang::tr(
            "er is niets ingelezen: punten overgeslagen: bad (ongeldig getal 'bad')",
            "nothing was read: points skipped: bad (invalid number 'bad')",
        ));
    }

    #[test]
    fn sol_start_coordinate_text_overrides_pntref() {
        let text = SITE.replace("<Start>200 100</Start>", "<Start pntRef=\"1\">205 105</Start>");
        assert_ne!(text, SITE);
        let data = parse(&text).unwrap();
        assert_eq!(data.alignments.len(), 1);
        assert_eq!(data.alignments[0].segs[0], Seg::Line { a: [105.0, 205.0], b: [110.0, 200.0] });
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn sol_named_cgpoint_coordinate_text_overrides_pntref() {
        let point = "<CgPoint name=\"2\" pntRef=\"1\">205 105 7</CgPoint>";
        let text = SITE.replace("</CgPoints>", &format!("{point}</CgPoints>"));
        let data = parse(&text).unwrap();
        assert_eq!(data.points.len(), 2);
        let point = &data.points[1];
        assert_eq!(point.name, "2");
        assert_eq!((point.e, point.n, point.z), (105.0, 205.0, Some(7.0)));
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn sol_unnamed_cgpoint_coordinate_text_overrides_pntref() {
        let point = "<CgPoint pntRef=\"1\">205 105 7</CgPoint>";
        let text = SITE.replace("</CgPoints>", &format!("{point}</CgPoints>"));
        let data = parse(&text).unwrap();
        assert_eq!(data.points.len(), 2);
        assert_eq!((data.points[1].e, data.points[1].n, data.points[1].z), (105.0, 205.0, Some(7.0)));
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn sol_negative_infinite_spiral_radius_keeps_zero_start_curvature() {
        let text = SAMPLE.replace("INF", "-INF");
        assert!(text.contains("radiusStart=\"-INF\""));
        let data = parse(&text).unwrap();
        assert_eq!(data.alignments.len(), 1);
        assert_eq!(data.alignments[0].spirals, 1);
        assert_eq!(data.alignments[0].segs, parse(SAMPLE).unwrap().alignments[0].segs);
        assert!(data.warnings.is_empty());
    }

    #[test]
    fn one_bad_landxml_object_keeps_unrelated_points_surfaces_and_axes() {
        for (from, to, expected) in [
            ("<CgPoint name=\"1\">200 100 5</CgPoint>", "<CgPoint name=\"1\">200 bad 5</CgPoint>", (0, 1, 1)),
            ("<P id=\"2\">200 110 6</P>", "<P id=\"2\">200 bad 6</P>", (1, 0, 1)),
            ("<Start>200 100</Start>", "<Start>200 bad</Start>", (1, 1, 0)),
        ] {
            let text = SITE.replace(from, to);
            assert_ne!(text, SITE);
            let data = parse(&text).unwrap();
            assert_eq!((data.points.len(), data.surfaces.len(), data.alignments.len()), expected);
            assert_eq!(data.warnings.len(), 1);
            assert!(data.warnings[0].contains(crate::lang::tr("overgeslagen", "skipped")));
        }
    }

    #[test]
    fn fixture_reads_points_tin_and_axis_in_easting_northing_order() {
        let xml = parse(SITE).unwrap();
        assert_eq!((xml.points.len(), xml.surfaces.len(), xml.alignments.len()), (1, 1, 1));
        assert_eq!((xml.points[0].e, xml.points[0].n, xml.points[0].z), (100.0, 200.0, Some(5.0)));
        assert_eq!(xml.surfaces[0].1[0][2], [110.0, 210.0, 7.0]);
        assert_eq!(xml.alignments[0].start, 10.0);
        let huge = parse(&SITE.replace("200 100 5", "1e100 100 5")).unwrap();
        assert_eq!(huge.points[0].n, 1e100);
    }

    #[test]
    fn rejects_invalid_coordinates_instead_of_shifting_or_skipping_them() {
        for (from, to) in [
            ("200 100 5", "200 broken 100 5"),
            ("200 100 5", "200 NaN 5"),
            ("200 100 5", "200 inf 5"),
            ("200 110 6", "200 broken 110 6"),
            ("200 110 6", "200 110 1e999"),
            ("<Start>200 100</Start>", "<Start>200 broken 100</Start>"),
            ("<Start>200 100</Start>", "<Start>200 NaN</Start>"),
            ("<Start>200 100</Start>", ""),
            ("<CgPoint name=\"1\">200 100 5</CgPoint>", "<CgPoint name=\"1\">200</CgPoint>"),
            ("<P id=\"2\">200 110 6</P>", "<P id=\"2\">200 110</P>"),
        ] {
            let data = parse(&SITE.replace(from, to)).unwrap();
            assert!(!data.warnings.is_empty(), "{from} -> {to}");
        }
    }

    #[test]
    fn rejects_unit_overflow_and_nonfinite_stationing() {
        let overflow = SITE.replace("linearUnit=\"meter\"", "linearUnit=\"kilometer\"").replace("200 100 5", "1e308 100 5");
        assert!(!parse(&overflow).unwrap().warnings.is_empty());
        for value in ["NaN", "inf", "bad", "1e999"] {
            let data = parse(&SITE.replace("staStart=\"10\"", &format!("staStart=\"{value}\""))).unwrap();
            assert!(data.alignments.is_empty() && !data.warnings.is_empty(), "{value}");
        }
    }

    #[test]
    fn rejects_invalid_spiral_numbers_and_nonfinite_arc_radius() {
        for (from, to) in [
            ("length=\"30\"", "length=\"0\""),
            ("length=\"30\"", "length=\"NaN\""),
            ("length=\"30\"", "length=\"bad\""),
            ("radiusEnd=\"200\"", "radiusEnd=\"NaN\""),
            ("radiusEnd=\"200\"", "radiusEnd=\"bad\""),
            ("<Center>50 100</Center>", "<Center>-1.7e308 -1.7e308</Center>"),
        ] {
            assert_ne!(SAMPLE.replace(from, to), SAMPLE, "fixture substitution: {from}");
            let data = parse(&SAMPLE.replace(from, to)).unwrap();
            assert!(data.alignments.is_empty() && !data.warnings.is_empty(), "{from} -> {to}");
        }
    }

    #[test]
    fn rejects_empty_wrong_root_and_truncated_xml() {
        for text in ["", "<Other/>", "<LandXML/>", "<LandXML>", &SITE[..SITE.len() / 2]] {
            assert!(parse(text).is_err());
        }
    }

    #[test]
    fn point_group_reference_preserves_the_existing_point_without_duplicates() {
        for group in [
            "<CgPoints name=\"groep\"><CgPoint pntRef=\"1\"/></CgPoints>",
            "<CgPoints name=\"groep\"><CgPoint pntRef=\" 1 \"/></CgPoints>",
        ] {
            let text = SITE.replace("<CgPoints>", &format!("{group}<CgPoints>"));
            let model = parse(&text).unwrap();
            assert_eq!((model.points.len(), model.surfaces.len(), model.alignments.len()), (1, 1, 1));
            assert_eq!((model.points[0].e, model.points[0].n, model.points[0].z), (100.0, 200.0, Some(5.0)));
        }
    }

    #[test]
    fn mixed_axis_geometry_resolves_point_references_before_unit_conversion() {
        let definitions = "<CgPoint name=\"axis-start\">0 0</CgPoint><CgPoint name=\"axis-center\">50 100</CgPoint><CgPoint name=\"axis-pi\">60 150</CgPoint><CgPoint name=\"axis-end\">79.9 149.2</CgPoint>";
        for unit in ["meter", "millimeter"] {
            let inline = SAMPLE.replace("linearUnit=\"meter\"", &format!("linearUnit=\"{unit}\""));
            let referenced = inline
                .replace("</CgPoints>", &format!("{definitions}</CgPoints>"))
                .replace("<Start>0 0</Start>", "<Start pntRef=\"axis-start\"/>")
                .replace("<Center>50 100</Center>", "<Center pntRef=\"axis-center\"/>")
                .replace("<PI>60 150</PI>", "<PI pntRef=\"axis-pi\"/>")
                .replace("<End>79.9 149.2</End>", "<End pntRef=\"axis-end\"/>");
            let expected = parse(&inline).unwrap();
            let model = parse(&referenced).unwrap();
            assert_eq!(model.alignments[0].segs, expected.alignments[0].segs, "{unit}");
            assert_eq!(model.alignments[0].spirals, 1);
            assert_eq!(model.alignments[0].start, expected.alignments[0].start);
        }
    }

    #[test]
    fn spiral_radius_allows_surrounding_whitespace() {
        let text = SAMPLE.replace("radiusEnd=\"200\"", "radiusEnd=\" 200 \"");
        assert_eq!(parse(&text).unwrap().alignments[0].segs, parse(SAMPLE).unwrap().alignments[0].segs);
    }

    #[test]
    fn missing_and_cyclic_point_references_return_errors() {
        let missing = SITE.replace("<Start>200 100</Start>", "<Start pntRef=\"missing\"/>");
        let data = parse(&missing).unwrap();
        assert!(data.alignments.is_empty() && !data.warnings.is_empty());
        let cycle = SITE.replace("<CgPoint name=\"1\">200 100 5</CgPoint>", "<CgPoint name=\"1\" pntRef=\"2\"/><CgPoint name=\"2\" pntRef=\"1\"/>");
        let data = parse(&cycle).unwrap();
        assert!(data.points.is_empty() && !data.warnings.is_empty());
    }

    const SAMPLE: &str = r#"<?xml version="1.0"?>
<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
  <Units><Metric linearUnit="meter" areaUnit="squareMeter" volumeUnit="cubicMeter"/></Units>
  <CgPoints>
    <CgPoint name="101" code="PUT">425000.0 105000.0 1.25</CgPoint>
    <CgPoint name="102">425010.0 105020.0</CgPoint>
  </CgPoints>
  <Surfaces><Surface name="Maaiveld"><Definition surfType="TIN">
    <Pnts><P id="1">0 0 1</P><P id="2">0 10 2</P><P id="3">10 10 3</P><P id="4">10 0 4</P></Pnts>
    <Faces><F>1 2 3</F><F>1 3 4</F><F i="1">2 3 4</F></Faces>
  </Definition></Surface></Surfaces>
  <Alignments><Alignment name="Hoofdas" staStart="100" length="0">
    <CoordGeom>
      <Line><Start>0 0</Start><End>0 100</End></Line>
      <Curve rot="ccw" radius="50"><Start>0 100</Start><Center>50 100</Center><End>50 150</End></Curve>
      <Spiral length="30" radiusStart="INF" radiusEnd="200" rot="cw"><Start>50 150</Start><PI>60 150</PI><End>79.98313 150.74970</End></Spiral>
    </CoordGeom>
  </Alignment></Alignments>
</LandXML>"#;

    #[test]
    fn reads_points_surfaces_and_alignments() {
        let x = parse(SAMPLE).unwrap();
        assert_eq!(x.points.len(), 2);
        assert_eq!((x.points[0].e, x.points[0].n, x.points[0].z), (105000.0, 425000.0, Some(1.25)));
        assert_eq!(x.points[0].code, "PUT");
        assert_eq!(x.points[1].z, None);
        assert_eq!(x.surfaces[0].1.len(), 2, "the invisible face is left out");
        assert_eq!(x.surfaces[0].1[0][1], [10.0, 0.0, 2.0], "east before north");
        let a = &x.alignments[0];
        assert_eq!((a.name.as_str(), a.start, a.spirals), ("Hoofdas", 100.0, 1));
        assert_eq!(a.segs[0], Seg::Line { a: [0.0, 0.0], b: [100.0, 0.0] });
        match &a.segs[1] {
            Seg::Arc { c, r, sweep, .. } => {
                assert_eq!(*c, [100.0, 50.0]);
                assert!((r - 50.0).abs() < 1e-9 && (sweep - PI / 2.0).abs() < 1e-9);
            }
            s => panic!("{s:?}"),
        }
        match a.segs.last().unwrap() {
            g @ Seg::Spiral { len, k0, k1, .. } => {
                assert!((len - 30.0).abs() < 1e-12 && *k0 == 0.0 && (k1 + 1.0 / 200.0).abs() < 1e-12);
                let (end, dir) = g.at(30.0);
                assert!((end[0] - 150.7497).abs() < 1e-4 && (end[1] - 79.98313).abs() < 1e-4, "{end:?}");
                assert!((dir - (PI / 2.0 - 0.075)).abs() < 1e-12);
            }
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn units_and_errors() {
        assert!((unit_of("USSurveyFoot").unwrap() - 0.3048006).abs() < 1e-6);
        assert!(parse("<Other/>").is_err());
        assert!(parse("<LandXML/>").is_err());
    }

    #[test]
    fn exports_and_reads_back() {
        let m = super::super::uitwisseling::sample_model();
        let text = write(&m, &Stamp { date: "2026-10-29".into(), time: "12:00:00".into() }).unwrap();
        assert!(text.contains("epsgCode=\"28992\"") && text.contains("verticalDatum=\"NAP\""));
        assert!(text.contains("<Project name=\"Dordrecht &amp; co\"/>"));
        assert!(text.contains("<CgPoint name=\"101\" code=\"PUT\">425316.5 104886.25 1.2345</CgPoint>"), "{text}");
        assert!(text.contains("<CgPoint name=\"101-2\">425324 104887</CgPoint>"), "duplicate names get a suffix");
        assert!(text.contains("<ParaCurve length=\"30\">160 2.5</ParaCurve>"));
        assert!(text.contains("<ProfSurf name=\"Terrein 1\" state=\"existing\"><PntList2D>100 0.6 "));
        assert!(text.contains("<PlanFeature name=\"Corridor As 1 Kant verharding links\""));
        let x = parse(&text).unwrap();
        assert_eq!(x.points.len(), 2);
        assert_eq!((x.points[0].e, x.points[0].n, x.points[0].z), (m.points[0].e, m.points[0].n, Some(1.2345)));
        assert_eq!(x.points[0].code, "PUT");
        assert_eq!(x.surfaces.len(), 1);
        assert_eq!(x.surfaces[0].0, "Terrein 1");
        let s = &m.surfaces[0];
        for (i, t) in s.triangles.iter().enumerate() {
            assert_eq!(x.surfaces[0].1[i], t.map(|k| s.points[k]));
        }
        assert_eq!(x.alignments.len(), 1);
        let (a, b) = (&x.alignments[0], &m.axes[0]);
        assert_eq!((a.name.as_str(), a.start, a.segs.len()), ("As 1", 100.0, b.segs.len()));
        assert_eq!(a.equations, b.equations);
        for (p, q) in a.segs.iter().zip(&b.segs) {
            assert!((p.length() - q.length()).abs() < 1e-3, "{p:?} {q:?}");
            for t in [0.0, 0.5, 1.0] {
                let (u, v) = (p.at(p.length() * t), q.at(q.length() * t));
                assert!((u.0[0] - v.0[0]).abs() < 1e-3 && (u.0[1] - v.0[1]).abs() < 1e-3);
                assert!(((u.1 - v.1 + PI).rem_euclid(2.0 * PI) - PI).abs() < 1e-6, "{u:?} {v:?}");
            }
        }
        assert!(matches!(a.segs[1], Seg::Arc { sweep, .. } if sweep > 0.0), "a left turn stays counter-clockwise");
        assert!(super::super::as_profiel::same_design(&a.design.as_ref().unwrap().pvis, b.design.as_ref().unwrap()));
    }
}
