use std::f64::consts::PI;
use std::collections::HashMap;

use ocs_plugin_api::host::codec::EntityType;

use super::as_profiel::{Alignment, Seg};
use super::landmeten::SurveyPoint;
use super::terrein::{Tin, P3};
use super::uitwisseling::map_segment;
use crate::gis::site::{Metric, Site};
use super::{record, Ctx, Out};
use ocs_plugin_api::host::codec::Handle;
use crate::gis::crs::{self, XY};
use crate::lang::tr;
use crate::nlcs::Element;
use super::puntenwolk::trf;
use crate::nlcs::Status;

mod pipes;

#[derive(Debug, Default)]
pub struct LandXml {
    pub unit: f64,
    pub stated_systems: Vec<String>,
    pub vertical: super::heights::HeightReference,
    pub points: Vec<SurveyPoint>,
    pub surfaces: Vec<(String, Vec<[P3; 3]>)>,
    pub alignments: Vec<XmlAlignment>,
    pub warnings: Vec<String>,
    pub dates: super::levering::Dates,
    pub surface_dates: Vec<super::levering::Dates>,
    pub surface_states: Vec<Option<Stated>>,
    pub features: Vec<XmlFeature>,
    pub networks: Vec<pipes::Network>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stated {
    Existing,
    Proposed,
}

fn state_of(node: roxmltree::Node) -> Option<Stated> {
    let said = node.attribute("state")?;
    [("existing", Stated::Existing), ("proposed", Stated::Proposed)].into_iter().find(|(word, _)| said.eq_ignore_ascii_case(word)).map(|(_, state)| state)
}

#[derive(Debug, Clone)]
pub enum Design {
    AsStated { also: Vec<String> },
    Everything,
}

impl Default for Design {
    fn default() -> Self {
        Design::AsStated { also: Vec::new() }
    }
}

impl Design {
    fn status(&self, stated: Option<Stated>, setting: Status) -> Status {
        if matches!(self, Design::Everything) { Status::N } else { status_for(stated, setting) }
    }

    fn also(&self) -> &[String] {
        match self {
            Design::AsStated { also } => also,
            Design::Everything => &[],
        }
    }
}

fn status_for(stated: Option<Stated>, setting: Status) -> Status {
    match (stated, setting) {
        (Some(Stated::Proposed), _) => Status::N,
        (Some(Stated::Existing), Status::N) => Status::B,
        _ => setting,
    }
}

#[derive(Debug, Clone)]
pub struct XmlFeature {
    pub name: String,
    pub state: Option<Stated>,
    pub points: Vec<P3>,
}

struct FeaturePoint {
    at: XY,
    height: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct XmlAlignment {
    pub name: String,
    pub start: f64,
    pub segs: Vec<Seg>,
    pub spirals: usize,
    pub state: Option<Stated>,
    pub design: Vec<(f64, f64, f64)>,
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

fn numbers(s: &str, unit: f64) -> Result<Vec<f64>, String> {
    s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).map(|t| {
        let value = t.parse::<f64>().map_err(|_| crate::lang::tr_format!("LandXML: ongeldig getal '{t}'", "LandXML: invalid number '{t}'"))? * unit;
        if !value.is_finite() { return Err(crate::lang::tr_format!("LandXML: niet-eindig getal '{t}' na eenhedenconversie", "LandXML: number '{t}' is not finite after unit conversion")); }
        Ok(value)
    }).collect()
}

fn point_values<'a, 'i>(n: roxmltree::Node<'a, 'i>, unit: f64, points: &HashMap<String, roxmltree::Node<'a, 'i>>, depth: usize) -> Result<Vec<f64>, String> {
    let text = n.text().unwrap_or("");
    if !text.trim().is_empty() { return numbers(text, unit); }
    if depth > 64 { return Err(crate::lang::tr("LandXML: puntverwijzing te diep of cyclisch", "LandXML: point reference too deep or cyclic").into()); }
    if let Some(reference) = n.attribute("pntRef") {
        let reference = reference.trim();
        let target = points.get(reference).ok_or_else(|| crate::lang::tr_format!("LandXML: onbekende puntverwijzing '{reference}'", "LandXML: unknown point reference '{reference}'"))?;
        return point_values(*target, unit, points, depth + 1);
    }
    numbers(text, unit)
}

fn en<'a, 'i>(n: Option<roxmltree::Node<'a, 'i>>, unit: f64, points: &HashMap<String, roxmltree::Node<'a, 'i>>) -> Result<Option<XY>, String> {
    let Some(n) = n else { return Ok(None) };
    let v = point_values(n, unit, points, 0)?;
    if !(2..=3).contains(&v.len()) { return Err(crate::lang::tr_format!("LandXML: {} verwacht twee of drie coördinaten", "LandXML: {} needs two or three coordinates", local(&n))); }
    Ok(Some([v[1], v[0]]))
}

fn number_attr(n: roxmltree::Node, name: &str, unit: f64) -> Result<Option<f64>, String> {
    n.attribute(name).map(|text| {
        let value = text.trim().parse::<f64>().map_err(|_| crate::lang::tr_format!("LandXML: ongeldig {name}: '{text}'", "LandXML: invalid {name}: '{text}'"))? * unit;
        if !value.is_finite() { return Err(crate::lang::tr_format!("LandXML: niet-eindig {name}", "LandXML: {name} is not finite")); }
        Ok(value)
    }).transpose()
}

fn arc_between(a: XY, b: XY, c: XY, ccw: bool) -> Result<Seg, String> {
    let r = (a[0] - c[0]).hypot(a[1] - c[1]);
    if !r.is_finite() || r <= 0.0 { return Err(crate::lang::tr("LandXML: ongeldige boogstraal", "LandXML: invalid curve radius").into()); }
    let a0 = (a[1] - c[1]).atan2(a[0] - c[0]);
    let a1 = (b[1] - c[1]).atan2(b[0] - c[0]);
    let mut sweep = a1 - a0;
    if ccw && sweep <= 0.0 {
        sweep += 2.0 * PI;
    } else if !ccw && sweep >= 0.0 {
        sweep -= 2.0 * PI;
    }
    Ok(Seg::Arc { c, r, a0, sweep })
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
    ["epsgCode", "ogcWktCode", "horizontalCoordinateSystemName", "projectedCoordinateSystemName", "name", "desc", "horizontalDatum"]
        .into_iter()
        .filter_map(|key| Some((key, system.attribute(key)?.trim())))
        .filter(|(_, said)| !said.is_empty())
        .map(|(key, said)| if key == "epsgCode" && said.bytes().all(|b| b.is_ascii_digit()) { format!("EPSG:{said}") } else { said.to_owned() })
        .collect()
}

fn plane_code(code: &str) -> Option<String> {
    (crs::supported(code) && !crs::is_geographic(code)).then(|| crs::without_height(code))
}

fn plane_system(said: &str, site: &Site) -> Option<String> {
    if [&site.crs, &site.crs_name].iter().any(|own| said.eq_ignore_ascii_case(own)) {
        return Some(crs::without_height(&site.crs));
    }
    let code = if said.contains('[') { crate::gis::files::crs_from_wkt(said) } else { crate::gis::files::epsg_from_name(said).or_else(|| crs::code_for_name(said)) }?;
    plane_code(&code)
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

const COMMAND: &str = "CIV_LANDXML ";

fn convert_to(site: &Site, given: Option<&str>, x: &mut LandXml) -> Result<Option<String>, String> {
    let given = given.map(|code| plane_code(code).or_else(|| plane_system(code, site)).ok_or_else(|| trf!("{} is geen bekend vlak coördinatenstelsel", "{} is not a known plane coordinate system", code))).transpose()?;
    let Some(system) = given.clone().or_else(|| x.stated_systems.iter().find_map(|said| plane_system(said, site))) else {
        let said = match x.stated_systems.first() {
            Some(said) => trf!(
                "Het bestand noemt '{}' en dat is geen bekend vlak coördinatenstelsel; gelezen als het projectstelsel {}.",
                "The file names '{}', which is not a known plane coordinate system; read as the project's own, {}.",
                said.chars().take(80).collect::<String>(), site.crs
            ),
            None => trf!(
                "Het bestand noemt geen coördinatenstelsel; gelezen als het projectstelsel {}.",
                "The file states no coordinate system; read as the project's own, {}.",
                site.crs
            ),
        };
        return Ok(Some(format!("{said} {}", trf!("Is het een ander stelsel, geef het dan mee: {} EPSG:code.", "If it is another system, give it: {} EPSG:code.", crate::import::with_file(COMMAND)))));
    };
    if system == crs::without_height(&site.crs) {
        return Ok(given.map(|given| trf!("Gelezen als {}, zoals opgegeven.", "Read as {}, as given.", given)));
    }
    let way_out = if given.is_some() { String::new() } else { crate::import::way_out(COMMAND, &system, site) };
    converted(site, &system, x).map(|said| Some(crate::import::followed_by(said, &way_out))).map_err(|e| crate::import::followed_by(e, &way_out))
}

fn converted(site: &Site, system: &str, x: &mut LandXml) -> Result<String, String> {
    let placement = crs::Placement::start();
    let to_site = placement.transformer(system, &site.crs)?;
    let unit = crs::plane_unit_in_metres(system);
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
        alignment.segs = alignment.segs.iter().map(|seg| carried(seg, &place)).collect::<Result<_, _>>()?;
        placement.end_object(true);
    }
    for feature in &mut x.features {
        for p in &mut feature.points {
            [p[0], p[1]] = place([p[0], p[1]])?;
        }
        placement.end_object(true);
    }
    for put in x.networks.iter_mut().flat_map(|n| &mut n.net.putten) {
        put.xy = Metric::from_metres(place(put.xy.metres())?);
        placement.end_object(true);
    }
    Ok(placement.note(&site.crs).unwrap_or_else(|| format!("{} {system} → {}: {}.", tr("Omgerekend", "Converted"), site.crs, crs::Accuracy::Exact.describe())))
}

pub fn parse(text: &str) -> Result<LandXml, String> {
    let doc = crate::xmldoc::parse(text, false).map_err(|e| crate::lang::tr_format!("geen geldige XML: {e}", "not valid XML: {e}"))?;
    let root = doc.root_element();
    if local(&root) != "LandXML" {
        return Err(crate::lang::tr("geen LandXML-bestand", "not a LandXML file").into());
    }
    let mut out = LandXml { unit: 1.0, dates: file_dates(root), ..Default::default() };
    if let Some(units) = child(root, "Units") {
        if let Some(u) = units.children().find(|c| c.is_element()) {
            out.unit = unit_of(u.attribute("linearUnit").unwrap_or("meter"))?;
        }
    }
    let unit = out.unit;
    let survey_points: Vec<_> = children(root, "CgPoints").flat_map(|set| set.descendants().filter(|n| n.is_element() && local(n) == "CgPoint")).collect();
    let mut points = HashMap::new();
    for p in &survey_points {
        if let Some(name) = p.attribute("name").or(p.attribute("oID")) {
            points.entry(name.trim().to_string()).or_insert(*p);
        }
    }
    for p in survey_points {
        let parsed = (|| -> Result<(), String> {
        let v = point_values(p, unit, &points, 0)?;
        if !(2..=3).contains(&v.len()) {
            return Err(crate::lang::tr("LandXML: CgPoint verwacht twee of drie coördinaten", "LandXML: CgPoint needs two or three coordinates").into());
        }
        let name = p.attribute("name").or(p.attribute("oID")).unwrap_or("").to_string();
        if p.attribute("pntRef").is_some() && name.is_empty() && p.text().is_none_or(|text| text.trim().is_empty()) { return Ok(()); }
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
        if let Err(error) = parsed { out.warnings.push(crate::lang::tr_format!("LandXML: CgPoint {} overgeslagen: {error}", "LandXML: CgPoint {} skipped: {error}", p.attribute("name").or(p.attribute("pntRef")).unwrap_or(crate::lang::tr("zonder naam", "without a name")))); }
    }
    for surf in root.descendants().filter(|n| n.is_element() && local(n) == "Surface") {
        let Some(def) = child(surf, "Definition") else { continue };
        let parsed = (|| -> Result<(), String> {
        let mut ids = std::collections::HashMap::new();
        if let Some(pnts) = child(def, "Pnts") {
            for p in children(pnts, "P") {
                let v = point_values(p, unit, &points, 0)?;
                if v.len() != 3 { return Err(crate::lang::tr("LandXML: TIN-punt verwacht drie coördinaten", "LandXML: a TIN point needs three coordinates").into()); }
                if let Some(id) = p.attribute("id") {
                    ids.insert(id.to_string(), [v[1], v[0], v[2]]);
                }
            }
        }
        let mut faces = Vec::new();
        if let Some(fs) = child(def, "Faces") {
            for f in children(fs, "F") {
                if f.attribute("i") == Some("1") {
                    continue;
                }
                let t: Vec<&str> = f.text().unwrap_or("").split_whitespace().collect();
                if t.len() >= 3 {
                    if let (Some(a), Some(b), Some(c)) = (ids.get(t[0]), ids.get(t[1]), ids.get(t[2])) {
                        faces.push([*a, *b, *c]);
                    }
                }
            }
        }
        if !faces.is_empty() {
            let name = surf.attribute("name").unwrap_or("Oppervlak").to_string();
            out.surface_states.push(state_of(surf));
            out.surface_dates.push(surface_dates(surf, &out.dates));
            out.surfaces.push((name, faces));
        }
        Ok(())
        })();
        if let Err(error) = parsed { out.warnings.push(crate::lang::tr_format!("LandXML: Surface {} overgeslagen: {error}", "LandXML: Surface {} skipped: {error}", surf.attribute("name").unwrap_or(crate::lang::tr("zonder naam", "without a name")))); }
    }
    for al in root.descendants().filter(|n| n.is_element() && local(n) == "Alignment") {
        let Some(geom) = child(al, "CoordGeom") else { continue };
        let parsed = (|| -> Result<(), String> {
        let mut segs = Vec::new();
        let mut spirals = 0;
        for g in geom.children().filter(|c| c.is_element()) {
            if !matches!(local(&g), "Line" | "Curve" | "Spiral") { continue; }
            let start = en(child(g, "Start"), unit, &points)?;
            let end = en(child(g, "End"), unit, &points)?;
            if start.is_none() || end.is_none() { return Err(crate::lang::tr_format!("LandXML: {} zonder Start of End", "LandXML: {} without Start or End", local(&g))); }
            match (local(&g), start, end) {
                ("Line", Some(a), Some(b)) => segs.push(Seg::Line { a, b }),
                ("Curve", Some(a), Some(b)) => {
                    let c = en(child(g, "Center"), unit, &points)?.ok_or(crate::lang::tr("LandXML: Curve zonder Center", "LandXML: Curve without Center"))?;
                    segs.push(arc_between(a, b, c, g.attribute("rot") != Some("cw"))?);
                }
                ("Spiral", Some(a), Some(b)) => {
                    let len = number_attr(g, "length", unit)?.unwrap_or_else(|| (b[0] - a[0]).hypot(b[1] - a[1]));
                    if !len.is_finite() || len <= 0.0 { return Err(crate::lang::tr("LandXML: ongeldige spiraallengte", "LandXML: invalid spiral length").into()); }
                    let left = if g.attribute("rot") == Some("cw") { -1.0 } else { 1.0 };
                    let k = |attr: &str| -> Result<f64, String> {
                        match g.attribute(attr).map(str::trim) {
                            None => Ok(0.0),
                            Some(v) if v.eq_ignore_ascii_case("INF") || v.eq_ignore_ascii_case("-INF") || v.eq_ignore_ascii_case("+INF") => Ok(0.0),
                            Some(_) => Ok(number_attr(g, attr, unit)?.filter(|r| r.abs() > 1e-9).map(|r| left / r).unwrap_or(0.0)),
                        }
                    };
                    let (k0, k1) = (k("radiusStart")?, k("radiusEnd")?);
                    let turn = if k0 * k1 >= 0.0 { (k0 + k1).abs() / 2.0 * len } else { (k0 * k0 + k1 * k1) / (2.0 * (k0.abs() + k1.abs())) * len };
                    if turn > 2.0 * PI { return Err(crate::lang::tr("LandXML: overgangsboog draait meer dan een volle slag", "LandXML: spiral turns more than a full circle").into()); }
                    let dir = match en(child(g, "PI"), unit, &points)? {
                        Some(pi) if (pi[0] - a[0]).hypot(pi[1] - a[1]) > 1e-9 => (pi[1] - a[1]).atan2(pi[0] - a[0]),
                        _ => {
                            let l = super::as_profiel::clothoid_local(k0, (k1 - k0) / len, len);
                            (b[1] - a[1]).atan2(b[0] - a[0]) - l[1].atan2(l[0])
                        }
                    };
                    if !dir.is_finite() || !k0.is_finite() || !k1.is_finite() { return Err(crate::lang::tr("LandXML: niet-eindige spiraalgegevens", "LandXML: spiral data is not finite").into()); }
                    segs.push(Seg::Spiral { a, dir, len, k0, k1 });
                    spirals += 1;
                }
                _ => {}
            }
        }
        if !segs.is_empty() {
            out.alignments.push(XmlAlignment {
                name: al.attribute("name").unwrap_or("As").to_string(),
                start: number_attr(al, "staStart", unit)?.unwrap_or(0.0),
                segs,
                spirals,
                state: state_of(al),
                design: design_line(al, unit)?,
            });
        }
        Ok(())
        })();
        if let Err(error) = parsed { out.warnings.push(crate::lang::tr_format!("LandXML: Alignment {} overgeslagen: {error}", "LandXML: Alignment {} skipped: {error}", al.attribute("name").unwrap_or(crate::lang::tr("zonder naam", "without a name")))); }
    }
    for node in root.descendants().filter(|n| n.is_element() && local(n) == "PlanFeature") {
        let name = node.attribute("name").unwrap_or(tr("Kantlijn", "Feature line")).to_string();
        match feature_points(node, unit, &points) {
            Ok(points) => out.features.push(XmlFeature { name, state: state_of(node), points }),
            Err(why) => out.warnings.push(crate::lang::tr_format!("LandXML: PlanFeature {name} overgeslagen: {why}", "LandXML: PlanFeature {name} skipped: {why}")),
        }
    }
    let (networks, said) = pipes::read(root, unit, &points)?;
    out.networks = networks;
    out.warnings.extend(said);
    if out.points.is_empty() && out.surfaces.is_empty() && out.alignments.is_empty() && out.features.is_empty() && out.networks.is_empty() {
        return Err(crate::lang::tr("geen punten, oppervlakken, assen, kantlijnen of riolen in dit LandXML-bestand", "no points, surfaces, alignments, feature lines or pipe networks in this LandXML file").into());
    }
    if let Some(crs) = child(root, "CoordinateSystem") {
        out.stated_systems = stated_systems(crs);
        if !out.points.is_empty() || !out.surfaces.is_empty() || !out.features.is_empty() || !out.networks.is_empty() {
            out.vertical = super::heights::HeightReference::new(
                crs.attribute("verticalDatum").unwrap_or_default(),
                crs.attribute("verticalCoordinateSystemName").unwrap_or_default(),
            )?;
        }
    }
    Ok(out)
}

fn design_line(alignment: roxmltree::Node, unit: f64) -> Result<Vec<(f64, f64, f64)>, String> {
    let profiles: Vec<_> = children(alignment, "Profile").flat_map(|p| children(p, "ProfAlign")).filter(|p| state_of(*p) != Some(Stated::Existing)).collect();
    let Some(profile) = profiles.last() else { return Ok(Vec::new()) };
    let mut line = Vec::new();
    for node in profile.children().filter(|c| c.is_element() && matches!(local(c), "PVI" | "ParaCurve" | "UnsymParaCurve" | "CircCurve")) {
        let v = numbers(node.text().unwrap_or(""), unit)?;
        let [station, height] = v[..] else { return Err(tr("LandXML: een PVI verwacht station en hoogte", "LandXML: a PVI needs a station and a height").into()) };
        let mut length = 0.0;
        for part in ["length", "lengthIn", "lengthOut"] {
            length += number_attr(node, part, unit)?.unwrap_or(0.0);
        }
        line.push((station, height, length));
    }
    Ok(line)
}

fn feature_points<'a, 'i>(feature: roxmltree::Node<'a, 'i>, unit: f64, points: &HashMap<String, roxmltree::Node<'a, 'i>>) -> Result<Vec<P3>, String> {
    let geometry = child(feature, "CoordGeom").ok_or_else(|| tr("geen lijn (CoordGeom)", "no line (CoordGeom)").to_owned())?;
    let at = |node: Option<roxmltree::Node<'a, 'i>>| -> Result<FeaturePoint, String> {
        let node = node.ok_or_else(|| tr("begin- of eindpunt ontbreekt", "its start or end is missing").to_owned())?;
        match point_values(node, unit, points, 0)?[..] {
            [n, e] => Ok(FeaturePoint { at: [e, n], height: None }),
            [n, e, z] => Ok(FeaturePoint { at: [e, n], height: Some(z) }),
            _ => Err(tr("een punt verwacht twee of drie coördinaten", "a point needs two or three coordinates").into()),
        }
    };
    let mut line: Vec<FeaturePoint> = Vec::new();
    for part in geometry.children().filter(|c| c.is_element()) {
        match local(&part) {
            "Line" => line.extend([at(child(part, "Start"))?, at(child(part, "End"))?]),
            "Curve" => {
                let (start, end) = (at(child(part, "Start"))?, at(child(part, "End"))?);
                let centre = at(child(part, "Center"))?.at;
                let arc = arc_between(start.at, end.at, centre, part.attribute("rot") != Some("cw"))?;
                let pieces = (arc.length() / CHORD_M).ceil().clamp(1.0, 200.0) as usize;
                let between = |i: usize| i as f64 / pieces as f64;
                line.extend((0..=pieces).map(|i| FeaturePoint {
                    at: arc.at(arc.length() * between(i)).0,
                    height: start.height.zip(end.height).map(|(a, b)| a + (b - a) * between(i)),
                }));
            }
            "IrregularLine" => {
                let list = child(part, "PntList3D").or_else(|| child(part, "PntList2D")).ok_or_else(|| tr("geen punten", "no points").to_owned())?;
                let size = if local(&list) == "PntList3D" { 3 } else { 2 };
                let values = numbers(list.text().unwrap_or(""), unit)?;
                line.extend(values.chunks_exact(size).map(|v| FeaturePoint { at: [v[1], v[0]], height: v.get(2).copied() }));
            }
            other => return Err(crate::lang::tr_format!("{other} in een lijn wordt niet gelezen", "{other} in a line is not read")),
        }
    }
    let mut line: Vec<P3> = line.into_iter().map(|p| p.height.map(|z| [p.at[0], p.at[1], z])).collect::<Option<_>>().ok_or_else(|| tr("de lijn heeft geen hoogtes", "the line has no heights").to_owned())?;
    line.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-6 && (a[2] - b[2]).abs() < 1e-6);
    if line.len() < 2 { Err(tr("minder dan twee punten", "fewer than two points").into()) } else { Ok(line) }
}

const CHORD_M: f64 = 1.0;

struct NewSurface {
    name: String,
    tin: Tin,
    status: Status,
    dates: super::levering::Dates,
}

fn surfaces_of(ctx: &Ctx, x: &LandXml, design: &Design) -> Vec<NewSurface> {
    let f = ctx.f;
    x.surfaces
        .iter()
        .enumerate()
        .filter_map(|(i, (name, faces))| {
            let d: Vec<[P3; 3]> = faces.iter().map(|t| t.map(|p| {
                let q = ctx.drawn_at(Metric::from_metres([p[0], p[1]]));
                [q[0], q[1], p[2] * f]
            })).collect();
            let status = if design.also().iter().any(|n| n.eq_ignore_ascii_case(name)) { Status::N } else { design.status(x.surface_states.get(i).copied().flatten(), ctx.opt.nlcs.status) };
            let dates = x.surface_dates.get(i).cloned().unwrap_or_else(|| x.dates.clone());
            Tin::from_faces(&d).map(|tin| NewSurface { name: name.clone(), tin, status, dates })
        })
        .collect()
}

pub fn import(path: &std::path::Path, opt: &super::CivielOptions, choice: &super::levering::Choice, design: &Design, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    progress(crate::lang::tr("LandXML lezen…", "Reading LandXML…").into());
    let mut x = parse(&text)?;
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(n) = design.also().iter().find(|n| !x.surfaces.iter().any(|(s, _)| s.eq_ignore_ascii_case(n))) {
        return Err(trf!(
            "ONTWERP: geen oppervlak '{}' in dit bestand (wel: {})",
            "ONTWERP: no surface '{}' in this file (there are: {})",
            n,
            x.surfaces.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    let given = ctx.given_system()?;
    let system = ctx.site.as_ref().map(|site| convert_to(site, given, &mut x)).transpose()?.flatten();
    let setting = ctx.opt.nlcs.status;
    let with_status = |status: Status| {
        let mut o = opt.clone();
        o.nlcs.status = status;
        Ctx::new(&o)
    };
    let (design_ctx, existing_ctx) = (with_status(Status::N)?, with_status(status_for(Some(Stated::Existing), setting))?);
    let drawn_as = |status: Status| if status == Status::N { &design_ctx } else { &existing_ctx };
    let mut surfaces_new = surfaces_of(&ctx, &x, design);
    let has_ground = surfaces_new.iter().any(|s| s.status == Status::B);
    let ground_status = if has_ground { Status::B } else { setting };
    let mut parts = Vec::new();
    if *choice == super::levering::Choice::Default && !surfaces_new.is_empty() {
        let doc = super::document(&["tin"], &[])?;
        let there = super::levering::Deliveries::read(&doc)?;
        surfaces_new.retain(|NewSurface { name, tin, status, .. }| {
            let found = there.holds(*status, None, Some(name), tin);
            if found {
                parts.push(crate::lang::tr_format!("oppervlak {name} (staat er al, ongewijzigd)", "surface {name} (already here, unchanged)"));
            }
            !found
        });
    }
    let ground: Vec<(&Tin, super::levering::Dates)> = surfaces_new.iter().filter(|s| s.status == ground_status).map(|s| (&s.tin, s.dates.clone())).collect();
    let placement = super::levering::Placement::plan(choice, ground_status, super::levering::Origin::Survey, &ground)?;
    let own: Vec<(&str, &str, &str)> = {
        let b: Vec<_> = surfaces_new.iter().filter(|s| s.status == ground_status).collect();
        let mut pairs = Vec::new();
        for (i, a) in b.iter().enumerate() {
            for (j, c) in b.iter().enumerate().skip(i + 1) {
                if super::terrein::surfaces_overlap(&a.tin, &c.tin) {
                    let top = if placement.above(i, j) { a } else { c };
                    pairs.push((a.name.as_str(), c.name.as_str(), top.name.as_str()));
                }
            }
        }
        if ground_status == Status::B { pairs } else { Vec::new() }
    };
    let mut out = Out::default();
    let mut n_points = 0;
    if !x.points.is_empty() {
        for p in &mut x.points {
            [p.e, p.n] = ctx.coordinates(Metric::from_metres([p.e, p.n]));
        }
        n_points = super::landmeten::draw_referenced(&ctx, &x.points, &file, &x.vertical, &mut out)?;
        parts.push(crate::lang::tr_format!("{} punten", "{} points", x.points.len()));
    }
    let mut surfaces: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    for NewSurface { name, tin, status, .. } in &surfaces_new {
        let place = if *status == ground_status {
            i += 1;
            placement.stamp(i - 1)
        } else {
            Vec::new()
        };
        let (spec, _, id) = super::terrein::draw_referenced(drawn_as(*status), tin, name, &file, 0.0, &x.vertical, &place, &mut out)?;
        surfaces.push((spec.name.chars().next().unwrap_or('B').to_string(), id));
        let what = if *status == Status::N && ground_status != Status::N { trf!("ontwerp", "design") } else { String::new() };
        parts.push(crate::lang::tr_format!("oppervlak {name}{} ({} driehoeken)", "surface {name}{} ({} triangles)", if what.is_empty() { String::new() } else { format!(" ({what})") }, tin.triangles.len()));
    }
    let own_lines = if x.features.is_empty() { Vec::new() } else { super::grading::lines_not_imported("LandXML")? };
    let (features, there) = draw_features(&x, &|state| design.status(state, setting), &drawn_as, &file, &own_lines, &mut out)?;
    if features > 0 {
        parts.push(crate::lang::tr_format!("{features} kantlijnen", "{features} feature lines"));
    }
    if there > 0 {
        parts.push(crate::lang::tr_format!("{there} kantlijnen van uzelf (staan er al, ongewijzigd)", "{there} feature lines of your own (already here, unchanged)"));
    }
    let axes_doc = if x.alignments.is_empty() { None } else { Some(super::document(&["as"], &[])?) };
    let mut revised: Vec<((Handle, Alignment), EntityType, EntityType, String, Out, Status)> = Vec::new();
    let mut axis_handles: Vec<Option<Handle>> = Vec::new();
    let mut axis_layers: Vec<String> = Vec::new();
    let mut axis_lengths: Vec<f64> = Vec::new();
    for a in &x.alignments {
        let status = design.status(a.state, setting);
        let ctx = drawn_as(status);
        let axis = ctx.layer("AM", "AS", Element::G)?;
        let al = Alignment { name: a.name.clone(), start: a.start, segs: a.segs.iter().map(|s| map_segment(s, |p| ctx.drawn_at(Metric::from_metres(p)), ctx.f)).collect() };
        axis_lengths.push(al.length() / ctx.f);
        let (poly, spiral_data) = al.to_polyline_data(0.001 * ctx.f);
        let mut pairs = vec![("as", a.name.clone()), ("beginstation", format!("{:.3}", a.start)), ("lengte_m", format!("{:.3}", al.length() / ctx.f)), ("bron", file.clone())];
        pairs.extend(spiral_data.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let d = record(&pairs);
        let mut e = EntityType::LwPolyline(poly);
        let c = e.common_mut();
        c.layer = axis.name.clone();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        c.linetype_scale = ctx.k;
        c.extended_data.add_record(d);
        let found = match &axes_doc {
            Some(doc) => super::as_profiel::axis_to_revise(doc, &a.name, Some(status))?.0,
            None => None,
        };
        let old = match &found {
            Some((h, _)) => crate::bridge::entities(&[*h])?.into_iter().flatten().next(),
            None => None,
        };
        let unchanged = matches!((&old, &found), (Some(old), Some((_, was))) if (was.start - a.start).abs() <= SAME_POINT_M && same_course(old, &e, SAME_POINT_M * ctx.f));
        match (old, found) {
            (Some(_), Some((h, _))) if unchanged => axis_handles.push(Some(h)),
            (Some(old), Some(found)) => {
                let h = found.0;
                let marks = super::as_profiel::axis_marks(ctx, &al)?;
                revised.push((found, super::as_profiel::revise_axis(&old, e), old, a.name.clone(), marks, status));
                axis_handles.push(Some(h));
            }
            _ => {
                out.put(&axis, [e]);
                axis_handles.push(None);
                axis_layers.push(axis.name.clone());
            }
        }
        parts.push(crate::lang::tr_format!(
            "as {} ({:.0} m{}{})", "alignment {} ({:.0} m{}{})",
            a.name,
            al.length() / ctx.f,
            if a.spirals > 0 { crate::lang::tr_format!(", {} overgangsbogen", ", {} transition curves", a.spirals) } else { String::new() },
            match axis_handles.last() {
                _ if unchanged => tr(", staat er al, ongewijzigd", ", already here, unchanged").to_string(),
                Some(Some(h)) => trf!(", herzien: {}", ", revised: {}", super::api::handle_text(*h)),
                _ => String::new(),
            }
        ));
    }
    let label = format!("LandXML {file}");
    let mut replaced = None;
    let mut new_ground = Vec::new();
    let mut writes: Vec<String> = Vec::new();
    for (_, new, old, _, marks, _) in &revised {
        writes.push(old.common().layer.clone());
        writes.push(new.common().layer.clone());
        writes.extend(marks.layers.iter().map(|(spec, _)| spec.name.clone()));
    }
    let networks: Vec<super::riool::Net> = std::mem::take(&mut x.networks).into_iter().map(|n| n.settled(&|state| design.status(state, setting), &x.vertical)).collect();
    let sewers = super::riool::FromFilePlan::of(opt, &file, networks)?;
    writes.extend(sewers.replaces());
    let mut sewers = Some(sewers);
    let (mut profiles, mut not_given) = (Vec::new(), Vec::new());
    let refreshed = crate::bridge::with_import_undo(&label, || {
        if !writes.is_empty() {
            crate::bridge::refuse_locked(&label, &writes)?;
        }
        let mut revised_so_far: Vec<EntityType> = Vec::new();
        let (written, drawn) = crate::bridge::collect_drawn(|| -> Result<crate::bridge::Refreshed, String> {
            for (axis, new, old, name, marks, status) in revised.iter_mut() {
                let ctx = drawn_as(*status);
                let layers = (ctx.layer("AM", "AS", Element::G)?, ctx.layer("AM", "AS", Element::T)?);
                super::as_profiel::revise_in_place(ctx, name, (&layers.0, &layers.1), axis, Some(old), Some(new.clone()), std::mem::take(marks), true)?;
                revised_so_far.push(old.clone());
            }
            let mesh_places: Vec<(usize, String)> = out.entities().enumerate()
                .filter(|(_, e)| matches!(e, EntityType::Mesh(_)))
                .filter_map(|(at, e)| Some((at, crate::object_data::value(e, super::terrein::TERRAIN_ID)?.to_string())))
                .collect();
            let axis_places = places_of(&out, &axis_layers, |e| matches!(e, EntityType::LwPolyline(_)) && crate::object_data::value(e, "as").is_some());
            let feature_places: Vec<(usize, String)> = out.entities().enumerate().filter_map(|(at, e)| Some((at, crate::object_data::value(e, "kantlijn")?.to_owned()))).collect();
            let delivery = crate::bridge::Delivery {
                apart: |e| [super::terrein::TERRAIN_ID, "as"].iter().any(|key| crate::object_data::value(e, key).is_some()),
                ..super::landmeten::from_a_file(&file, true, ctx.opt.point_labels)
            };
            let refreshed = out.refresh(&label, "LandXML", &delivery)?;
            let handles = &refreshed.placed;
            for (at, name) in &feature_places {
                if let Some(h) = handles.get(*at) {
                    crate::bridge::index_add("kantlijn", name, &[*h], false);
                }
            }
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
            let mut new_axes = axis_places.iter().map(|at| handles.get(*at).copied());
            for (a, h) in x.alignments.iter().zip(axis_handles.iter_mut()) {
                if h.is_none() {
                    *h = new_axes.next().flatten();
                    if let Some(h) = h {
                        crate::bridge::index_add("as", &a.name, &[*h], false);
                    }
                }
            }
            if let Some(sewers) = sewers.take() {
                let (laid, left_open) = sewers.draw(&new_ground)?;
                parts.extend(laid);
                not_given = left_open;
            }
            profiles = draw_profiles(opt, &file, &x.alignments, &axis_handles, &axis_lengths, has_ground, progress)?;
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
    let n = refreshed.in_drawing() + revised.len();
    super::api::note("punten", x.points.len());
    super::api::note("oppervlakken", x.surfaces.iter().map(|(n, f)| serde_json::json!({"naam": n, "driehoeken": f.len()})).collect::<Vec<_>>());
    super::api::note("assen", x.alignments.iter().zip(&axis_handles).map(|(a, h)| serde_json::json!({"naam": a.name, "handle": h.map(super::api::handle_text).unwrap_or_default(), "beginstation": a.start})).collect::<Vec<_>>());
    let mut stale = Vec::new();
    for ((h, _), new, old, name, _, _) in &revised {
        if super::labels::entity_fingerprint(new) != super::labels::entity_fingerprint(old) {
            stale.extend(super::as_profiel::drawn_on(*h, &super::api::handle_text(*h), name));
        }
    }
    super::api::note("herzien", revised.iter().map(|((h, _), ..)| super::api::handle_text(*h)).collect::<Vec<_>>());
    super::api::note("verouderd", stale.clone());
    let hint = if x.alignments.is_empty() { "" } else { crate::lang::tr(" Selecteer een as en klik op As voor de stationering.", " Select an axis and click Axis for the stationing.") };
    let hint = if stale.is_empty() { hint.to_string() } else { format!("{hint} {} {}.", trf!("Op de herziene as getekend, nu verouderd:", "Drawn on the revised alignment, now out of date:"), stale.join(", ")) };
    let mut after = placement.report(replaced, &new_ground);
    if !own.is_empty() {
        super::api::note("eigen_overlap", own.iter().map(|(a, b, _)| vec![a.to_string(), b.to_string()]).collect::<Vec<_>>());
        after.push_str(&trf!(
            " In dit bestand overlappen {}. Is een ervan het ontwerp, lees het dan in met ONTWERP=<naam>.",
            " In this file {} overlap. Is one of them the design, read it with ONTWERP=<name>.",
            own.iter().map(|(a, b, top)| trf!("{} en {} ({} ligt boven)", "{} and {} ({} lies on top)", a, b, top)).collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(system) = system {
        after.push_str(&format!(" {system}"));
    }
    x.warnings.splice(0..0, not_given);
    for said in profiles.iter().chain(x.warnings.iter().take(SAID_AT_MOST)) {
        after.push_str(&format!(" {}.", said.trim_end_matches('.')));
    }
    if x.warnings.len() > SAID_AT_MOST {
        after.push_str(&trf!(" En nog {} meldingen over dit bestand.", " And {} more notices on this file.", x.warnings.len() - SAID_AT_MOST));
    }
    super::api::note("meldingen", x.warnings.clone());
    Ok(refreshed.tell(crate::lang::tr_format!("{file}: {} — {n} elementen.{hint}{after}", "{file}: {} — {n} entities.{hint}{after}", parts.join(", "))))
}

const SAID_AT_MOST: usize = 5;

fn places_of(out: &Out, layers: &[String], wanted: impl Fn(&EntityType) -> bool) -> Vec<usize> {
    let mut by_layer: HashMap<&str, std::collections::VecDeque<usize>> = HashMap::new();
    for (at, e) in out.entities().enumerate().filter(|(_, e)| wanted(e)) {
        by_layer.entry(e.common().layer.as_str()).or_default().push_back(at);
    }
    layers.iter().filter_map(|layer| by_layer.get_mut(layer.as_str())?.pop_front()).collect()
}

fn draw_features<'c>(x: &LandXml, status: &dyn Fn(Option<Stated>) -> Status, drawn_as: &dyn Fn(Status) -> &'c Ctx, file: &str, own: &[(Vec<P3>, bool)], out: &mut Out) -> Result<(usize, usize), String> {
    let (mut drawn, mut there) = (0, 0);
    for feature in &x.features {
        let ctx = drawn_as(status(feature.state));
        let mut pts: Vec<P3> = feature.points.iter().map(|p| {
            let q = ctx.drawn_at(Metric::from_metres([p[0], p[1]]));
            [q[0], q[1], p[2] * ctx.f]
        }).collect();
        let closed = pts.len() > 3 && pts.first() == pts.last();
        if closed {
            pts.pop();
        }
        if own.iter().any(|(line, is_closed)| *is_closed == closed && same_points(line, &pts, SAME_POINT_M * ctx.f)) {
            there += 1;
            continue;
        }
        drawn += 1;
        let spec = ctx.layer("OG", "BREUKLIJN", Element::G)?;
        out.put(&spec, [super::grading::feature_from_file(ctx, &spec, &feature.name, file, &pts, closed, &x.vertical)]);
    }
    Ok((drawn, there))
}

const SAME_POINT_M: f64 = 0.002;

fn same_course(a: &EntityType, b: &EntityType, within: f64) -> bool {
    const SAME_BULGE: f64 = 1e-5;
    let (EntityType::LwPolyline(a), EntityType::LwPolyline(b)) = (a, b) else { return false };
    a.vertices.len() == b.vertices.len() && a.vertices.iter().zip(&b.vertices).all(|(a, b)| {
        (a.location.x - b.location.x).hypot(a.location.y - b.location.y) <= within && (a.bulge - b.bulge).abs() <= SAME_BULGE
    })
}

fn same_points(a: &[P3], b: &[P3], within: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= within))
}

fn draw_profiles(opt: &super::CivielOptions, file: &str, alignments: &[XmlAlignment], axes: &[Option<Handle>], lengths: &[f64], has_ground: bool, progress: &dyn Fn(String)) -> Result<Vec<String>, String> {
    let mut design = opt.clone();
    design.nlcs.status = Status::N;
    let mut said = Vec::new();
    for ((a, h), length) in alignments.iter().zip(axes).zip(lengths).filter(|((a, _), _)| a.design.len() >= 2) {
        let Some(h) = *h else { continue };
        let line: Vec<(f64, f64)> = a.design.iter().map(|p| (p.0, p.1)).collect();
        design.vertical_curve = a.design.iter().map(|p| p.2).fold(0.0, f64::max);
        let axis = super::api::handle_text(h);
        let by_hand = || line.iter().map(|(s, z)| format!("{}:{}", n4(*s), n4(*z))).collect::<Vec<_>>().join(";");
        let doc = super::document(&["lengteprofiel", "ontwerpprofiel"], &[h])?;
        if let Some(there) = super::as_profiel::DesignOnAxis::read(&doc, h, &a.name) {
            if there.follows(&super::as_profiel::fit_curves(&super::as_profiel::along(&line, a.start, *length), design.vertical_curve)) {
                said.push(trf!("Ontwerpprofiel {} staat er al, ongewijzigd", "Design profile {} is already here, unchanged", a.name));
                continue;
            }
            if there.file_as_read.as_deref() != Some(file) {
                said.push(trf!(
                    "Het ontwerpprofiel van {} in de tekening komt niet uit dit bestand, wijkt ervan af en is niet gewijzigd. Dat van het bestand tekent u met CIV_DESIGN_PROFILE AS={} PVI={}",
                    "The design profile of {} in the drawing is not from this file, differs from it and is not changed. Draw the one of the file with CIV_DESIGN_PROFILE AS={} PVI={}",
                    a.name, axis, by_hand()
                ));
                continue;
            }
        }
        let framed = if super::as_profiel::has_length_profile(&doc, h, &a.name) {
            Ok(())
        } else if has_ground {
            super::as_profiel::length_profile(&design, Some(h), None, progress).map(|_| ())
        } else {
            Err(tr("er is geen bestaand maaiveld in het bestand om het lengteprofiel op te maken", "the file has no existing ground to make the long section on").into())
        };
        match framed.and_then(|_| super::as_profiel::design_profile_from(&design, None, Some(h), Some(line.clone()), Some(file))) {
            Ok(told) => {
                said.push(told);
                let kept = super::as_profiel::fit_curves(&line, design.vertical_curve);
                let other = kept.iter().zip(&a.design).filter(|(is, was)| (is.l - was.2).abs() > 0.01).count();
                if other > 0 {
                    said.push(trf!("Ontwerpprofiel {}: {} verticale bogen hebben in het bestand een andere lengte dan getekend", "Design profile {}: {} vertical curves have another length in the file than drawn", a.name, other));
                }
            }
            Err(why) => {
                said.push(trf!(
                    "Het ontwerpprofiel van {} is niet getekend ({}). Teken het met CIV_LONG_PROFILE AS={} en dan CIV_DESIGN_PROFILE AS={} PVI={}",
                    "The design profile of {} is not drawn ({}). Draw it with CIV_LONG_PROFILE AS={} and then CIV_DESIGN_PROFILE AS={} PVI={}",
                    a.name, why.trim_end_matches('.'), axis, axis, by_hand()
                ));
            }
        }
    }
    Ok(said)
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
    let Some(mut x) = std::fs::read_to_string(path).ok().and_then(|t| parse(&t).ok()) else { return Vec::new() };
    let Ok(given) = ctx.given_system() else { return Vec::new() };
    if ctx.site.as_ref().is_some_and(|site| crs::Placement::for_interactive_step(|| convert_to(site, given, &mut x)).is_err()) {
        return Vec::new();
    }
    let new: Vec<(String, Tin, super::levering::Dates)> = surfaces_of(&ctx, &x, &Design::default()).into_iter().filter(|s| s.status == Status::B).map(|s| (s.name, s.tin, s.dates)).collect();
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
            let radius = |k: f64| if k.abs() < 1e-12 { "INF".to_string() } else { n4(1.0 / k.abs()) };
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
                n4(*len),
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

fn state_word(status: char) -> &'static str {
    if status == 'N' { "proposed" } else { "existing" }
}

fn plan_feature(x: &mut String, l: &super::uitwisseling::FeatureLine, status: char) {
    x.push_str(&format!("    <PlanFeature name=\"{}\" desc=\"{}\" state=\"{}\">\n      <CoordGeom>\n", esc(&l.name), l.kind.label(), state_word(status)));
    for w in l.pts.windows(2) {
        x.push_str(&format!("        <Line><Start>{}</Start><End>{}</End></Line>\n", nez(w[0]), nez(w[1])));
    }
    x.push_str("      </CoordGeom>\n    </PlanFeature>\n");
}

pub fn write(m: &super::uitwisseling::Model, stamp: &Stamp) -> String {
    let mut x = String::new();
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x.push_str(&format!(
        "<LandXML xmlns=\"http://www.landxml.org/schema/LandXML-1.2\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
         xsi:schemaLocation=\"http://www.landxml.org/schema/LandXML-1.2 http://www.landxml.org/schema/LandXML-1.2/LandXML-1.2.xsd\" \
         date=\"{}\" time=\"{}\" version=\"1.2\" readOnly=\"false\">\n",
        stamp.date, stamp.time
    ));
    x.push_str("  <Units><Metric areaUnit=\"squareMeter\" linearUnit=\"meter\" diameterUnit=\"meter\" widthUnit=\"meter\" heightUnit=\"meter\" volumeUnit=\"cubicMeter\" temperatureUnit=\"celsius\" pressureUnit=\"milliBars\" angularUnit=\"decimal degrees\" directionUnit=\"decimal degrees\"/></Units>\n");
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
            let state = state_word(s.status);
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
                x.push_str(&format!("          <P id=\"{}\">{}</P>\n", i + 1, nez(*p)));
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
            x.push_str(&format!("    <Alignment name=\"{}\" length=\"{}\" staStart=\"{}\" state=\"{}\">\n      <CoordGeom>\n", esc(&a.name), n4(a.length()), n4(a.start), state_word(a.status)));
            let mut station = a.start;
            for seg in &a.segs {
                coord_geom_segment(&mut x, seg, station);
                station += seg.length();
            }
            x.push_str("      </CoordGeom>\n");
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
    pipes::write(&mut x, &m.sewers);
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
            plan_feature(&mut x, l, 'N');
        }
        x.push_str("  </PlanFeatures>\n");
    }
    if !m.features.is_empty() {
        x.push_str(&format!("  <PlanFeatures name=\"{}\">\n", crate::lang::tr("Kantlijnen", "Feature lines")));
        for (line, status) in &m.features {
            plan_feature(&mut x, line, *status);
        }
        x.push_str("  </PlanFeatures>\n");
    }
    x.push_str("</LandXML>\n");
    x
}

pub fn export(opt: &super::CivielOptions, path: Option<std::path::PathBuf>, all: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    use crate::lang::tr;
    let ctx = Ctx::new(opt)?;
    let m = super::uitwisseling::gather(&ctx, all, progress)?;
    if m.is_empty() {
        return Err(tr("niets om te exporteren: geen meetpunten, TIN's, assen, corridors, kantlijnen of riolen met BOB (in de selectie)", "nothing to export: no survey points, TINs, alignments, corridors, feature lines or sewers with inverts (in the selection)").into());
    }
    let path = path.unwrap_or_else(|| crate::bridge::beside_drawing("landxml.xml"));
    progress(tr("LandXML schrijven…", "Writing LandXML…").into());
    let text = write(&m, &Stamp::now());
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
    if !m.features.is_empty() {
        parts.push(format!("{} {}", m.features.len(), tr("eigen kantlijnen", "feature lines of your own")));
    }
    let laid: Vec<pipes::Laid> = m.sewers.iter().map(pipes::Laid::of).collect();
    let (manholes, pipes) = laid.iter().map(pipes::Laid::counts).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    api("riolen", laid.iter().zip(&m.sewers).map(|(laid, net)| json!({"naam": net.naam, "putten": laid.counts().0, "leidingen": laid.counts().1})).collect::<Vec<_>>());
    if pipes > 0 {
        parts.push(crate::lang::tr_format!("{} riolen ({manholes} putten, {pipes} leidingen)", "{} sewers ({manholes} manholes, {pipes} pipes)", laid.iter().filter(|laid| laid.counts().1 > 0).count()));
    }
    let mut warnings = Vec::new();
    let without_invert: usize = laid.iter().map(pipes::Laid::without_invert).sum();
    if without_invert > 0 {
        warnings.push(crate::lang::tr_format!("{without_invert} leidingen weggelaten: hun BOB is niet aan beide kanten bekend", "{without_invert} pipes left out: their invert is not known at both ends"));
    }
    if m.sewer_objects_apart > 0 {
        warnings.push(crate::lang::tr_format!("{} opgehaalde GWSW-leidingen weggelaten: neem ze eerst over als riool (CIV_SEWER_GWSW)", "{} fetched GWSW pipes left out: take them over as a sewer first (CIV_SEWER_GWSW)", m.sewer_objects_apart));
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
            crate::bridge::with_command_context(target, None, None, || import(&path, &options, &super::super::levering::Choice::Default, &Design::default(), &|_| {}).unwrap());
            let group = "LandXML B-XX-AM-AS-G B-XX-OG-GRENS-G B-XX-OG-HOOGTEPUNT-S B-XX-OG-TRIANGULATIE-G";
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "record", "record", "record", &format!("LAYERGROUP ADD {group}"), &format!("LAYERGROUP NEW {group}"), "end"]);
        });
    }

    const SITE: &str = include_str!("../../tests/fixtures/landxml/site.xml");

    #[test]
    fn sol_unreadable_landxml_returns_the_complete_original_error() {
        let text = "<LandXML><CgPoints><CgPoint name=\"bad\">bad</CgPoint></CgPoints></LandXML>";
        assert_eq!(parse(text).unwrap_err(), crate::lang::tr("geen punten, oppervlakken, assen, kantlijnen of riolen in dit LandXML-bestand", "no points, surfaces, alignments, feature lines or pipe networks in this LandXML file"));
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
        let text = write(&m, &Stamp { date: "2026-10-29".into(), time: "12:00:00".into() });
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
        for (p, q) in a.segs.iter().zip(&b.segs) {
            assert!((p.length() - q.length()).abs() < 1e-3, "{p:?} {q:?}");
            for t in [0.0, 0.5, 1.0] {
                let (u, v) = (p.at(p.length() * t), q.at(q.length() * t));
                assert!((u.0[0] - v.0[0]).abs() < 1e-3 && (u.0[1] - v.0[1]).abs() < 1e-3);
                assert!(((u.1 - v.1 + PI).rem_euclid(2.0 * PI) - PI).abs() < 1e-6, "{u:?} {v:?}");
            }
        }
        assert!(matches!(a.segs[1], Seg::Arc { sweep, .. } if sweep > 0.0), "a left turn stays counter-clockwise");
        assert_eq!((x.surface_states[0], a.state), (Some(Stated::Existing), Some(Stated::Proposed)));
        assert_eq!(a.design.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>()[..2], [(100.0, 1.5), (160.0, 2.5)]);
        assert_eq!(x.features.iter().map(|f| (f.name.as_str(), f.state, f.points.len())).collect::<Vec<_>>(), [("Corridor As 1 Kant verharding links", Some(Stated::Proposed), 2), ("Oever", Some(Stated::Existing), 3)]);
        assert_eq!(x.features[1].points, m.features[0].0.pts);
        let (read, drawn) = (&x.networks[0], &m.sewers[0]);
        assert_eq!(read.net.naam, "Riool & 1");
        assert_eq!(read.manhole_states, [Some(Stated::Proposed), Some(Stated::Proposed), Some(Stated::Existing)]);
        for (p, q) in read.net.putten.iter().zip(&drawn.putten) {
            assert!(p.xy.distance(q.xy) < 1e-6);
            assert_eq!((&p.naam, p.maaiveld, p.maat, p.stelsel), (&q.naam, q.maaiveld, q.maat, q.stelsel));
        }
        for (l, k) in read.net.leidingen.iter().zip(&drawn.leidingen) {
            assert_eq!((l.van, l.naar, l.dn, l.materiaal, l.bobs(), l.stelsel, &l.soort), (k.van, k.naar, k.dn, k.materiaal, k.bobs(), k.stelsel, &k.soort));
        }
    }
}
