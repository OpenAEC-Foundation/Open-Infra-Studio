use std::collections::{BTreeMap, HashMap, HashSet};

use roxmltree::{Document, Node};
use serde_json::{json, Map, Value};

use super::crs::XY;
use super::klic_extra::{child_href, child_text, code, curve_with_arcs, id_of, lines, points, polygons, stated_in_rd};
use super::vector::Feature;

const CABLES_AND_PIPES: [&str; 7] = [
    "Elektriciteitskabel", "Telecommunicatiekabel", "OlieGasChemicalienPijpleiding", "ThermischePijpleiding", "Waterleiding", "Rioolleiding", "Overig",
];
const CONTAINERS: [&str; 3] = ["Mantelbuis", "Kabelbed", "Duct"];
const REQUEST_AREAS: [&str; 3] = ["Graafpolygoon", "Orientatiepolygoon", "Informatiepolygoon"];
const MARKED_AREAS: [&str; 2] = ["AanduidingEisVoorzorgsmaatregel", "ExtraDetailinfo"];
const READ_AS_DATA: [&str; 6] = ["Utiliteitsnet", "Beheerder", "Belanghebbende", "GebiedsinformatieLevering", "Bijlage", "EisVoorzorgsmaatregelBijlage"];
const ROUTE: &str = "UtilityLink";
const THEMES: [&str; 15] = [
    "datatransport", "gasLageDruk", "gasHogeDruk", "buisleidingGevaarlijkeInhoud", "petrochemie", "landelijkHoogspanningsnet", "hoogspanning", "middenspanning",
    "laagspanning", "rioolVrijverval", "rioolOnderOverOfOnderdruk", "warmte", "water", "wees", "overig",
];
pub const REQUEST_AREA_THEME: &str = "graafpolygoon";
pub const UNKNOWN_THEME: &str = "onbekend";
pub const ALL_THEMES: &str = "themas";
pub const DEPTHS_OF_ITS_OWN: &str = "dieptes_in_levering";

pub fn is_on_the_network(kind: &str) -> bool {
    CABLES_AND_PIPES.contains(&kind) || is_container(kind) || kind == "Appurtenance"
}

pub fn is_line(kind: &str) -> bool {
    CABLES_AND_PIPES.contains(&kind)
}

pub fn is_container(kind: &str) -> bool {
    CONTAINERS.contains(&kind)
}

pub fn is_depth(kind: &str) -> bool {
    matches!(kind, "DiepteTovMaaiveld" | "DiepteNAP")
}

pub fn is_theme(thema: &str) -> bool {
    THEMES.contains(&thema)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    RouteMissing,
    NoPlace,
    NotInRd,
    KindNotRead,
    RouteWithoutObject,
    Administration,
}

#[derive(Clone, Debug)]
pub struct LeftOut {
    pub kind: String,
    pub id: String,
    pub why: Why,
}

#[derive(Clone, Debug, Default)]
pub struct Contents {
    pub features: Vec<Feature>,
    pub in_file: BTreeMap<String, usize>,
    pub left_out: Vec<LeftOut>,
    pub partly_drawn: Vec<String>,
    pub usual_depths: usize,
    pub pointing_to_a_missing_depth: Vec<String>,
    pub incomplete: bool,
    pub silent_operators: Vec<String>,
}

fn hrefs<'a>(n: Node<'a, 'a>, name: &'static str) -> impl Iterator<Item = &'a str> {
    n.children().filter(move |c| c.tag_name().name() == name).flat_map(|c| c.attributes()).filter(|a| a.name() == "href").map(|a| a.value().trim_start_matches('#'))
}

fn says_no(n: Node, name: &str) -> bool {
    matches!(child_text(n, name), Some("false" | "0"))
}

fn within<'a>(n: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.descendants().find(|d| d.tag_name().name() == name).and_then(|d| d.text()).map(str::trim).filter(|s| !s.is_empty())
}

fn owner_code(id: &str) -> Option<&str> {
    id.split_once('-')?.1.split(|c: char| !c.is_ascii_alphanumeric()).next().filter(|c| !c.is_empty())
}

fn positions<'a>(n: Node<'a, 'a>) -> impl Iterator<Item = Node<'a, 'a>> {
    n.descendants().filter(|d| matches!(d.tag_name().name(), "pos" | "posList" | "coordinates"))
}

fn has_place(n: Node) -> bool {
    positions(n).next().is_some() || hrefs(n, "link").next().is_some()
}

fn why_nowhere(n: Node) -> Why {
    if positions(n).all(stated_in_rd) { Why::NoPlace } else { Why::NotInRd }
}

struct Route {
    lines: Vec<Vec<XY>>,
    whole: bool,
    in_rd: bool,
}

fn route(n: Node) -> Route {
    let in_rd = positions(n).all(stated_in_rd);
    let straight = |curve: Node| curve.descendants().filter(|d| d.tag_name().name() == "segments").flat_map(|s| s.children()).filter(Node::is_element).all(|s| s.tag_name().name() == "LineStringSegment");
    let readable = n.descendants().filter(|d| d.tag_name().name() == "Curve").all(|curve| straight(curve) || curve_with_arcs(curve).is_some());
    let all = lines(n);
    let written = n.descendants().filter(|d| matches!(d.tag_name().name(), "LineString" | "Curve")).count();
    let lines: Vec<Vec<XY>> = all.into_iter().filter(|line| line.iter().any(|p| *p != line[0])).collect();
    Route { whole: readable && lines.len() >= written && !lines.is_empty(), lines, in_rd }
}

struct Lookup<'a> {
    routes: HashMap<String, Route>,
    themes: HashMap<String, String>,
    operators: HashMap<String, String>,
    depths: HashSet<String>,
    used: HashSet<&'a str>,
}

impl<'a> Lookup<'a> {
    fn of(members: &[Node<'a, 'a>]) -> Self {
        let named = |kind: &'static str| members.iter().copied().filter(move |n| n.tag_name().name() == kind);
        let operator = |n: Node<'a, 'a>| {
            let code = child_text(n, "bronhoudercode").map(str::to_string).or_else(|| owner_code(&id_of(n)).map(str::to_string))?;
            let name = within(n, "naam").unwrap_or(&code).to_string();
            Some((code, name))
        };
        Lookup {
            routes: named(ROUTE).map(|n| (id_of(n), route(n))).collect(),
            themes: named("Utiliteitsnet").filter_map(|n| Some((id_of(n), child_href(n, "thema").map(code)?))).collect(),
            operators: named("Beheerder").filter_map(operator).collect(),
            depths: members.iter().filter(|n| is_depth(n.tag_name().name())).map(|n| id_of(*n)).collect(),
            used: HashSet::new(),
        }
    }

    fn themes(&self, n: Node) -> Vec<&str> {
        let mut stated: Vec<&str> = Vec::new();
        for theme in hrefs(n, "inNetwork").filter_map(|id| self.themes.get(id)) {
            if !stated.contains(&theme.as_str()) {
                stated.push(theme);
            }
        }
        stated
    }

    fn describe(&self, n: Node, meldnummer: &str) -> Map<String, Value> {
        let id = id_of(n);
        let mut props = Map::new();
        let mut source = Map::new();
        let put = |into: &mut Map<String, Value>, key: &str, value: Option<String>| {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                into.insert(key.into(), value.into());
            }
        };
        let owner = owner_code(&id);
        let known = owner.and_then(|code| self.operators.get(code)).cloned();
        let looks_official = |c: &&str| c.len() == 6 && c[..2].bytes().all(|b| b.is_ascii_uppercase()) && c[2..].bytes().all(|b| b.is_ascii_digit());
        let themes = self.themes(n);
        put(&mut props, "thema", Some(themes.first().copied().unwrap_or(UNKNOWN_THEME).into()));
        put(&mut props, ALL_THEMES, (themes.len() > 1).then(|| themes.join(", ")));
        put(&mut props, "type", Some(n.tag_name().name().into()));
        put(&mut props, "netbeheerder", known.clone().or_else(|| owner.filter(looks_official).map(str::to_string)));
        put(&mut props, "diameter", n.children().find(|c| c.tag_name().name() == "pipeDiameter").and_then(|d| {
            let unit = d.attribute("uom").and_then(|u| u.rsplit([':', '/', '#']).next()).unwrap_or("");
            Some(format!("{} {unit}", d.text()?.trim()).trim().to_string())
        }));
        put(&mut props, "materiaal", ["buismateriaalType", "pipeMaterialType"].into_iter().find_map(|name| child_href(n, name)).map(code));
        put(&mut props, "melding", Some(meldnummer.into()));
        put(&mut source, "gmlId", Some(id.clone()));
        put(&mut source, "bronhoudercode", owner.filter(|c| known.is_some() || looks_official(c)).map(str::to_string));
        put(&mut source, "verticalPosition", child_text(n, "verticalPosition").map(str::to_string));
        put(&mut source, "appurtenanceType", child_href(n, "appurtenanceType").map(code));
        put(&mut source, "currentStatus", child_href(n, "currentStatus").map(code));
        props.insert("bron".into(), Value::Object(source));
        props.insert(DEPTHS_OF_ITS_OWN.into(), json!(hrefs(n, "dieptelegging").filter(|id| self.depths.contains(*id)).count()));
        props
    }
}

pub fn read(doc: &Document, meldnummer: &str) -> Contents {
    let members: Vec<Node> = doc.root_element().children().filter(|m| matches!(m.tag_name().name(), "featureMember" | "featureMembers" | "member")).flat_map(|m| m.children()).filter(Node::is_element).collect();
    let mut lookup = Lookup::of(&members);
    let mut found = Contents::default();
    for &n in &members {
        let kind = n.tag_name().name();
        *found.in_file.entry(kind.to_string()).or_default() += 1;
        if is_on_the_network(kind) && hrefs(n, "dieptelegging").any(|id| !lookup.depths.contains(id)) {
            found.pointing_to_a_missing_depth.push(id_of(n));
        }
        let mut leave_out = |why| found.left_out.push(LeftOut { kind: kind.to_string(), id: id_of(n), why });
        if CABLES_AND_PIPES.contains(&kind) || CONTAINERS.contains(&kind) {
            let own = route(n);
            let mut whole = own.lines.is_empty() || own.whole;
            let mut in_rd = own.in_rd;
            let mut lines = own.lines;
            let mut missing = lines.is_empty();
            for id in hrefs(n, "link") {
                lookup.used.insert(id);
                let Some(part) = lookup.routes.get(id) else {
                    whole = false;
                    continue;
                };
                missing = false;
                in_rd &= part.in_rd;
                whole &= part.whole;
                lines.extend(part.lines.iter().cloned());
            }
            if lines.is_empty() {
                leave_out(if !in_rd { Why::NotInRd } else if missing { Why::RouteMissing } else { Why::NoPlace });
                continue;
            }
            if !whole {
                found.partly_drawn.push(id_of(n));
            }
            found.features.push(Feature { lines: lines.into_iter().map(|line| (line, false)).collect(), props: lookup.describe(n, meldnummer), ..Default::default() });
        } else if kind == "Appurtenance" {
            let points = points(n);
            if points.is_empty() {
                leave_out(why_nowhere(n));
                continue;
            }
            found.features.push(Feature { point_geometry: true, points, props: lookup.describe(n, meldnummer), ..Default::default() });
        } else if REQUEST_AREAS.contains(&kind) {
            let rings: Vec<(Vec<XY>, bool)> = polygons(n).into_iter().flatten().map(|ring| (ring, true)).collect();
            if rings.is_empty() {
                leave_out(why_nowhere(n));
                continue;
            }
            let mut props = lookup.describe(n, meldnummer);
            props.insert("thema".into(), REQUEST_AREA_THEME.into());
            props.remove("netbeheerder");
            props.remove(DEPTHS_OF_ITS_OWN);
            found.features.push(Feature { lines: rings, props, ..Default::default() });
        } else if MARKED_AREAS.contains(&kind) {
            if polygons(n).is_empty() && points(n).is_empty() && lines(n).is_empty() {
                leave_out(why_nowhere(n));
            }
        } else if READ_AS_DATA.contains(&kind) {
            found.usual_depths += n.children().any(|c| c.tag_name().name() == "standaardDieptelegging") as usize;
            found.incomplete |= says_no(n, "indicatieLeveringCompleet");
            if says_no(n, "beheerdersinformatieGeleverd") {
                let owner = hrefs(n, "netbeheerder").next().and_then(owner_code).unwrap_or(UNKNOWN_THEME);
                found.silent_operators.push(lookup.operators.get(owner).map_or(owner, String::as_str).to_string());
            }
        } else if kind != ROUTE {
            leave_out(if is_depth(kind) || has_place(n) { Why::KindNotRead } else { Why::Administration });
        }
    }
    for &n in members.iter().filter(|n| n.tag_name().name() == ROUTE) {
        let id = id_of(n);
        if !lookup.used.contains(id.as_str()) {
            found.left_out.push(LeftOut { kind: ROUTE.into(), id, why: Why::RouteWithoutObject });
        }
    }
    found.silent_operators.sort();
    found.left_out.sort_by_key(|left| left.why);
    found
}

impl Contents {
    pub fn is_data(kind: &str) -> bool {
        READ_AS_DATA.contains(&kind) || kind == ROUTE
    }

    pub fn depths(&self) -> usize {
        self.in_file.iter().filter(|(kind, _)| is_depth(kind)).map(|(_, n)| n).sum()
    }

    pub fn supplier_gave_everything(&self) -> bool {
        !self.incomplete && self.silent_operators.is_empty()
    }

    pub fn is_complete(&self) -> bool {
        self.supplier_gave_everything() && self.partly_drawn.is_empty() && !self.left_out.iter().any(|left| matches!(left.why, Why::RouteMissing | Why::NoPlace | Why::NotInRd))
    }
}
