use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{Insert, TextHorizontalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use uuid::Uuid;

use crate::gis::ground_claim::without_caveat;
use crate::identity::{Identities, State as IdState};
use crate::lang::{shown_name, stored_name, tr};

pub const TOLERANCE_M: f64 = 0.001;

const OVERLAY_PREFIXES: [&str; 2] = ["OI-VERGELIJKING", "OI-COMPARE"];

pub fn is_overlay(e: &EntityType) -> bool {
    is_overlay_layer(&e.common().layer)
}

pub fn is_overlay_layer(layer: &str) -> bool {
    let upper = layer.to_ascii_uppercase();
    OVERLAY_PREFIXES.iter().any(|p| upper.starts_with(p))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    Design,
    Derived,
    Plain,
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub entity: String,
    pub layer: String,
    pub style: String,
    pub points: Vec<[f64; 3]>,
    pub texts: Vec<String>,
    pub counts: Vec<usize>,
    pub bends: Vec<i64>,
    pub closed: bool,
    pub view: Vec<i64>,
    pub block: Option<BlockUse>,
    pub length: f64,
    pub area: f64,
    pub outline: Vec<Vec<[f64; 3]>>,
}

#[derive(Clone, Debug)]
pub struct BlockUse {
    pub turned: f64,
    pub scale: [f64; 2],
    pub definition: u64,
}

impl BlockUse {
    fn of(i: &Insert, f: f64) -> BlockUse {
        let half_turn = i.x_scale() < 0.0 && i.y_scale() < 0.0;
        let (turned, sign) = if half_turn { (i.rotation + std::f64::consts::PI, -1.0) } else { (i.rotation, 1.0) };
        BlockUse { turned, scale: [i.x_scale(), i.y_scale()].map(|s| sign * s / f), definition: 0 }
    }

    fn words(&self, before: &BlockUse, same_block: Option<&str>) -> Vec<String> {
        const SAME_ANGLE_DEG: f64 = 0.01;
        const SAME_RATIO: f64 = 1e-4;
        let mut words = Vec::new();
        let turned = (self.turned - before.turned).to_degrees().rem_euclid(360.0);
        let turned = if turned > 180.0 { turned - 360.0 } else { turned };
        if turned.abs() > SAME_ANGLE_DEG {
            words.push(format!("{} {}°", tr("gedraaid", "turned"), num(turned, 2)));
        }
        let [x, y] = [0, 1].map(|c| self.scale[c] / before.scale[c]);
        if x.is_finite() && y.is_finite() {
            let differs = |a: f64, b: f64| (a - b).abs() > SAME_RATIO * b.abs();
            if x * y < 0.0 {
                words.push(tr("gespiegeld", "mirrored").into());
            }
            if differs(x.abs(), y.abs()) {
                words.push(format!("{} {} × {}", tr("schaal in x en y", "scale in x and y"), num(x.abs(), 3), num(y.abs(), 3)));
            } else if differs(x.abs(), 1.0) {
                words.push(format!("{} {}", num(x.abs(), 3), tr("keer zo groot", "times as large")));
            }
        }
        if let Some(name) = same_block.filter(|_| self.definition != before.definition) {
            words.push(format!("{} '{name}' {}", tr("blok", "block"), tr("is anders getekend", "is drawn differently")));
        }
        words
    }
}

struct Definitions<'a> {
    doc: &'a CadDocument,
    known: HashMap<String, u64>,
}

impl<'a> Definitions<'a> {
    fn of(doc: &'a CadDocument) -> Definitions<'a> {
        Definitions { doc, known: HashMap::new() }
    }

    fn print(&mut self, name: &str) -> u64 {
        if let Some(print) = self.known.get(name) {
            return *print;
        }
        self.known.insert(name.to_string(), 0);
        let doc = self.doc;
        let Some(record) = doc.block_records.get(name) else { return 0 };
        let base = match doc.get_entity(record.block_entity_handle) {
            Some(EntityType::Block(b)) => b.base_point,
            _ => record.base_point,
        };
        let parts = record.entity_handles.iter().filter_map(|h| doc.get_entity(*h)).filter(|e| !matches!(e, EntityType::Block(_) | EntityType::BlockEnd(_) | EntityType::AttributeDefinition(_)));
        let print = parts.fold(0u64, |sum, e| {
            let mut h = Fnv::new();
            let mut shape = self.shape(e, 1.0);
            shape.points.iter_mut().for_each(|p| *p = [p[0] - base.x, p[1] - base.y, p[2] - base.z]);
            shape.write(&mut h);
            sum.wrapping_add(h.0)
        });
        self.known.insert(name.to_string(), print);
        print
    }

    fn shape(&mut self, e: &EntityType, f: f64) -> Shape {
        let mut shape = shape_of(e, f);
        if let (EntityType::Insert(i), Some(block)) = (e, &mut shape.block) {
            block.definition = self.print(&i.block_name);
        }
        shape
    }
}

impl Shape {
    fn write(&self, h: &mut Fnv) {
        h.text(&self.entity);
        h.text(&self.layer.to_lowercase());
        h.text(&self.style);
        let millimetres = |v: f64| if v.is_nan() { u64::MAX } else { (v / TOLERANCE_M).round() as i64 as u64 };
        self.points.iter().flatten().for_each(|c| h.u64(millimetres(*c)));
        self.texts.iter().for_each(|t| h.text(t));
        self.counts.iter().for_each(|c| h.u64(*c as u64));
        self.bends.iter().chain(&self.view).for_each(|b| h.u64(*b as u64));
        h.u64(self.closed as u64);
        h.u64(millimetres(self.length));
        h.u64(millimetres(self.area));
        if let Some(block) = &self.block {
            h.u64((block.turned.rem_euclid(std::f64::consts::TAU) * 1e4).round() as u64);
            block.scale.iter().for_each(|s| h.text(&format!("{s:.4e}")));
            h.u64(block.definition);
        }
    }

    fn is_a_run(&self) -> bool {
        matches!(self.entity.as_str(), "Line" | "LwPolyline" | "Polyline2D" | "Polyline3D" | "Polyline")
    }

    fn point_from(&self, way: Way, i: usize) -> [f64; 3] {
        let n = self.points.len();
        let at = (i + way.start) % n;
        self.points[if way.back { n - 1 - at } else { at }]
    }

    fn bend_from(&self, way: Way, i: usize) -> i64 {
        let n = self.bends.len();
        let at = (i + way.start) % n;
        let last = if self.closed { 2 * n - 2 } else { n - 1 };
        if way.back { -self.bends[(last - at) % n] } else { self.bends[at] }
    }

    fn drawn(&self, way: Way) -> Shape {
        Shape {
            points: (0..self.points.len()).map(|i| self.point_from(way, i)).collect(),
            bends: (0..self.bends.len()).map(|i| self.bend_from(way, i)).collect(),
            ..self.clone()
        }
    }

    fn same_form_as(&self, other: &Shape, by: [f64; 2]) -> Option<Way> {
        let n = self.points.len();
        if n == 0 || n != other.points.len() || self.bends.len() != other.bends.len() || (self.closed, &self.counts, &self.texts) != (other.closed, &other.counts, &other.texts) {
            return None;
        }
        let alike = |way: Way, i: usize, at: usize| {
            let (p, q) = (self.point_from(way, i), other.points[at]);
            (0..2).all(|c| (p[c] + by[c] - q[c]).abs() <= TOLERANCE_M)
        };
        let ways = if self.is_a_run() { &[false, true][..] } else { &[false][..] };
        let starts = if self.is_a_run() && self.closed { n } else { 1 };
        ways.iter().find_map(|back| {
            let ways = (0..starts).map(|start| Way { back: *back, start }).filter(|way| alike(*way, 0, 0)).take(STARTS_TRIED);
            ways.filter(|way| (0..n).all(|i| alike(*way, i, i)) && (0..self.bends.len()).all(|i| self.bend_from(*way, i) == other.bends[i])).next()
        })
    }
}

#[derive(Clone, Copy)]
struct Way {
    back: bool,
    start: usize,
}

#[derive(Clone, Debug)]
pub struct State {
    pub id: Uuid,
    pub role: Role,
    pub kind: String,
    pub name: String,
    pub group: String,
    pub fields: BTreeMap<String, String>,
    pub shapes: BTreeMap<u32, Shape>,
    pub handles: Vec<Handle>,
    pub source: Option<String>,
    pub fingerprint: u64,
    pub described: bool,
}

impl State {
    pub fn new(id: Uuid, kind: String, name: String, group: String, fields: BTreeMap<String, String>, shapes: BTreeMap<u32, Shape>) -> State {
        let role = role_of(&kind, shapes.values().next().map(|s| s.layer.as_str()).unwrap_or(""));
        let mut s = State { id, role, kind, name, group, fields, shapes, handles: Vec::new(), source: None, fingerprint: 0, described: false };
        s.fingerprint = s.make_fingerprint();
        s
    }

    pub fn set(&mut self, key: &str, value: String) {
        self.fields.insert(key.to_string(), value);
        self.fingerprint = self.make_fingerprint();
    }

    pub fn reshape(&mut self, mut f: impl FnMut(&mut Shape)) {
        self.shapes.values_mut().for_each(&mut f);
        self.fingerprint = self.make_fingerprint();
    }

    fn make_fingerprint(&self) -> u64 {
        let mut h = Fnv::new();
        h.text(&self.kind);
        for (k, v) in &self.fields {
            if compared_field(k) {
                h.text(k);
                h.text(&v.trim().to_lowercase());
            }
        }
        for (part, s) in &self.shapes {
            h.u64(u64::from(*part));
            s.write(&mut h);
        }
        h.0
    }

    pub fn centre(&self) -> Option<[f64; 2]> {
        let (min, max) = self.extent()?;
        Some([(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0])
    }

    pub fn extent(&self) -> Option<([f64; 2], [f64; 2])> {
        let mut it = self.shapes.values().flat_map(|s| s.points.iter().chain(s.outline.iter().flatten()));
        let first = it.next()?;
        let mut min = [first[0], first[1]];
        let mut max = min;
        for p in it {
            min = [min[0].min(p[0]), min[1].min(p[1])];
            max = [max[0].max(p[0]), max[1].max(p[1])];
        }
        Some((min, max))
    }

    pub fn label(&self) -> String {
        kind_label(&self.kind)
    }
}

pub type Carried = &'static [(&'static str, &'static [&'static str])];

pub struct Side {
    pub name: String,
    pub drawing: Option<Uuid>,
    pub states: Vec<State>,
    pub carries: Option<Carried>,
}

impl Side {
    pub fn read(name: &str, doc: &CadDocument, f: f64, drawing: Option<Uuid>, namespace: Uuid) -> Side {
        let f = if f > 0.0 && f.is_finite() { f } else { 1.0 };
        let ids = Identities::read(doc, namespace);
        let mut objects: Vec<(Uuid, Vec<(u32, &EntityType)>)> = Vec::new();
        let mut at: HashMap<Uuid, usize> = HashMap::new();
        let mut described = HashSet::new();
        let mut states = Vec::new();
        let papers = paper_owners(doc);
        let mut definitions = Definitions::of(doc);
        for e in doc.model_space_entities() {
            if papers.contains(&e.common().owner_handle) || is_overlay(e) || matches!(e, EntityType::Block(_) | EntityType::BlockEnd(_) | EntityType::Seqend(_) | EntityType::Viewport(_)) {
                continue;
            }
            let h = e.common().handle;
            let mut id = ids.get(h);
            if id.state == IdState::Derived {
                let Some(object) = described_id(e, namespace) else {
                    states.push(plain_state(e, definitions.shape(e, f)));
                    continue;
                };
                described.insert(object);
                id.object = object;
            }
            match at.get(&id.object) {
                Some(&i) => objects[i].1.push((id.part, e)),
                None => {
                    at.insert(id.object, objects.len());
                    objects.push((id.object, vec![(id.part, e)]));
                }
            }
        }
        for (id, mut parts) in objects {
            parts.sort_by_key(|(part, e)| (*part, e.common().handle.value()));
            let mut fields = BTreeMap::new();
            for (_, e) in &parts {
                for (k, v) in named_fields(e, shown_name) {
                    fields.entry(k).or_insert(v);
                }
            }
            expand_library(&mut fields);
            crate::civiel::riool::round_as_drawn_now(&mut fields);
            let mut shapes = BTreeMap::new();
            for (part, e) in &parts {
                let mut part = *part;
                while shapes.contains_key(&part) {
                    part += 1 << 20;
                }
                shapes.insert(part, definitions.shape(e, f));
            }
            let first = parts[0].1;
            let (kind, name, group) = describe(&fields, first_field(first).unwrap_or(""), &first.common().layer);
            let mut s = State::new(id, kind, name, group, fields, shapes);
            s.handles = parts.iter().map(|(_, e)| e.common().handle).collect();
            s.source = parts.iter().find_map(|(_, e)| ids.source(e.common().handle).map(str::to_string));
            s.described = described.contains(&id);
            states.push(s);
        }
        states.extend(sheets(doc, f, namespace, &papers));
        let mut seen: HashMap<(String, String), usize> = HashMap::new();
        for st in states.iter().filter(|s| s.role != Role::Plain) {
            *seen.entry((st.kind.clone(), st.name.clone())).or_default() += 1;
        }
        for st in states.iter_mut().filter(|s| s.role != Role::Plain) {
            if seen.get(&(st.kind.clone(), st.name.clone())).is_some_and(|n| *n > 1) {
                if let Some(object) = st.shapes.values().next().and_then(|sh| crate::nlcs::parse_layer(&sh.layer).ok()).map(|l| crate::nlcs::humanize(&l.object)) {
                    st.name = format!("{} ({object})", st.name);
                }
            }
        }
        Side { name: name.to_string(), drawing, states, carries: None }
    }
}

const SHEET: &str = "blad";

fn paper_owners(doc: &CadDocument) -> HashSet<Handle> {
    doc.entities().filter(|e| matches!(e, EntityType::Viewport(_))).map(|e| e.common().owner_handle).collect()
}

fn sheets(doc: &CadDocument, f: f64, namespace: Uuid, papers: &HashSet<Handle>) -> Vec<State> {
    use ocs_plugin_api::host::codec::objects::ObjectType;
    let mut by_owner: BTreeMap<u64, Vec<&EntityType>> = BTreeMap::new();
    for e in doc.entities().filter(|e| papers.contains(&e.common().owner_handle) && crate::object_data::value(e, "bladen").is_some()) {
        by_owner.entry(e.common().owner_handle.value()).or_default().push(e);
    }
    let mut out = Vec::new();
    for (owner, parts) in by_owner {
        let Some((set, sheet)) = parts.iter().find_map(|e| Some((crate::object_data::value(e, "bladen")?, crate::object_data::value(e, "blad")?))) else { continue };
        let Some(number) = sheet.split_whitespace().next() else { continue };
        let layout = doc
            .block_records
            .iter()
            .find(|r| r.handle.value() == owner)
            .and_then(|r| match doc.objects.get(&r.layout) {
                Some(ObjectType::Layout(l)) => Some(l.name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| format!("{set} {number}"));
        let mut shapes: Vec<Shape> = parts.iter().map(|e| shape_of(e, f)).collect();
        let at = |sh: &Shape| sh.points.first().map(|p| p.map(|v| (v * 1000.0).round() as i64)).unwrap_or_default();
        shapes.sort_by(|a, b| (&a.layer, &a.entity, at(a), &a.texts).cmp(&(&b.layer, &b.entity, at(b), &b.texts)));
        let fields = BTreeMap::from([("bladen".to_string(), set.to_string()), ("blad".to_string(), sheet.to_string())]);
        let id = crate::identity::derive(namespace, &format!("sheet:{set}|{number}"));
        let mut s = State::new(id, SHEET.into(), layout, set.to_string(), fields, shapes.into_iter().enumerate().map(|(i, sh)| (i as u32, sh)).collect());
        s.handles = parts.iter().map(|e| e.common().handle).collect();
        out.push(s);
    }
    out
}

fn sheet_material(s: &State) -> bool {
    s.fields.contains_key("bladen")
}

fn match_sheet_copies(before: &mut Side, after: &mut Side) {
    let mut sheets: HashMap<Uuid, [Vec<&mut State>; 2]> = HashMap::new();
    for (i, side) in [before, after].into_iter().enumerate() {
        for s in side.states.iter_mut().filter(|s| s.kind == SHEET) {
            sheets.entry(s.id).or_default()[i].push(s);
        }
    }
    for (id, [mut here, mut there]) in sheets {
        if here.len() <= 1 && there.len() <= 1 {
            continue;
        }
        let mut paired = 0;
        let same: [fn(&State, &State) -> bool; 3] = [
            |a, b| a.name == b.name && a.fingerprint == b.fingerprint,
            |a, b| a.name == b.name,
            |a, b| a.fingerprint == b.fingerprint,
        ];
        for matches in same {
            here.retain_mut(|a| {
                let Some(i) = there.iter().position(|b| matches(a, b)) else { return true };
                a.id = crate::identity::derive(id, &paired.to_string());
                there.remove(i).id = a.id;
                paired += 1;
                false
            });
        }
        for side in [here, there] {
            for (i, s) in side.into_iter().enumerate() {
                s.id = crate::identity::derive(id, &(paired + i).to_string());
            }
        }
    }
}

fn first_field(e: &EntityType) -> Option<&str> {
    crate::object_data::fields(e).map(|(k, _)| k).find(|k| compared_field(k))
}

fn named_fields(e: &EntityType, name: for<'a> fn(&str, &str, &'a str) -> Cow<'a, str>) -> impl Iterator<Item = (String, String)> + '_ {
    let object = first_field(e).unwrap_or("");
    crate::object_data::fields(e).map(move |(k, v)| (k.to_string(), name(object, k, v).into_owned()))
}

fn described_id(e: &EntityType, namespace: Uuid) -> Option<Uuid> {
    let fields = named_fields(e, stored_name).collect();
    let (kind, name, group) = describe(&fields, first_field(e)?, &e.common().layer);
    Some(crate::identity::derive(namespace, &format!("described:{kind}|{group}|{name}")))
}

fn plain_state(e: &EntityType, shape: Shape) -> State {
    let layer = e.common().layer.clone();
    let kind = format!("cad/{}", shape.entity);
    let name = shape.texts.first().filter(|_| shape.entity == "Insert").cloned().unwrap_or_default();
    let mut s = State::new(Uuid::nil(), kind, name, layer, BTreeMap::new(), BTreeMap::from([(0, shape)]));
    s.role = Role::Plain;
    s.handles = vec![e.common().handle];
    s
}

fn expand_library(fields: &mut BTreeMap<String, String>) {
    if !fields.contains_key("infra_item") {
        return;
    }
    let json: String = fields.iter().filter(|(k, _)| k.starts_with("infra_p_")).map(|(_, v)| v.as_str()).collect();
    fields.retain(|k, _| !k.starts_with("infra_p_"));
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else { return };
    if let Some(values) = v.get("values").and_then(|v| v.as_object()) {
        for (k, v) in values {
            fields.insert(format!("p.{k}"), v.to_string());
        }
    }
    for key in ["rotation", "scale", "status"] {
        if let Some(v) = v.get(key) {
            fields.insert(format!("p.{key}"), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
        }
    }
}

fn describe(fields: &BTreeMap<String, String>, first: &str, layer: &str) -> (String, String, String) {
    let get = |k: &str| fields.get(k).map(|v| v.trim()).filter(|v| !v.is_empty());
    if let Some(net) = get("riool") {
        let rol = get("rol").unwrap_or("riool");
        let name = get(rol).or_else(|| get("naam")).unwrap_or(rol);
        return (format!("riool/{rol}"), name.to_string(), net.to_string());
    }
    if let (Some(kind), Some(net)) = (get("type").filter(|_| fields.contains_key("stelseltype") || fields.contains_key("stelsel_uri")), get("stelsel")) {
        let kind = kind.rsplit(['/', '#', ':']).next().unwrap_or(kind);
        return (format!("gwsw/{kind}"), get("naam").unwrap_or(kind).to_string(), net.to_string());
    }
    if let Some(item) = get("infra_item") {
        return ("bibliotheek".into(), item.to_string(), tr("bibliotheek", "library").into());
    }
    let value = get(first).unwrap_or("");
    match first {
        "rol" => {
            let name = get("as").or_else(|| get("naam")).unwrap_or(value);
            (format!("rol/{value}"), name.to_string(), get("as").unwrap_or(value).to_string())
        }
        "bron" => {
            let name = get("objecttype").or_else(|| get("naam")).or_else(|| get("lokaal_id")).unwrap_or(value);
            (format!("bron/{value}"), name.to_string(), value.to_string())
        }
        _ => {
            let name = get("naam").or_else(|| get("name")).unwrap_or(if value.is_empty() { first } else { value });
            let name = match get("oppervlak") {
                Some(surface) => format!("{name} ({surface})"),
                None => name.to_string(),
            };
            let group = get("as").or(get("corridor")).map(str::to_string).unwrap_or_else(|| if value.is_empty() { layer_group(layer) } else { value.to_string() });
            (if first.is_empty() { "object".into() } else { first.to_string() }, name, group)
        }
    }
}

fn layer_group(layer: &str) -> String {
    match crate::nlcs::parse_layer(layer) {
        Ok(l) => {
            let name = crate::nlcs::group_name(&l.group);
            if name.is_empty() { l.group } else { name.to_string() }
        }
        Err(_) => layer.to_string(),
    }
}

const DERIVED: [&str; 17] = [
    "riool/label",
    "rol/profiel",
    "rol/kader",
    "lengteprofiel",
    "dwarsprofiel",
    "bladprofiel",
    "rioolprofiel",
    "grondprofiel",
    "verkantingsdiagram",
    "zichtafstand",
    "zichttekort",
    "bladen",
    "blad",
    "label",
    "toets",
    "riooltoets",
    "stroomgebied",
];

fn role_of(kind: &str, layer: &str) -> Role {
    if kind.starts_with("cad/") {
        return Role::Plain;
    }
    if DERIVED.contains(&kind) || kind == "zetting" || layer.to_ascii_uppercase().starts_with("OI-") || crate::nlcs::is_sheet_layer(layer) {
        return Role::Derived;
    }
    Role::Design
}

fn computed(kind: &str, field: &str, fields: &BTreeMap<String, String>) -> bool {
    let yes = |k: &str| fields.get(k).is_some_and(|v| v.trim() == "ja");
    match kind {
        "riool/put" => match field {
            "maaiveld" | "referentie" => !yes("maaiveld_vast"),
            "maaiveld_schatting_m" | "bob_laagst" | "diepte" => true,
            _ => false,
        },
        "riool/leiding" => match field {
            "bob_van" | "bob_naar" | "verhang" => !yes("bestaand"),
            "verhang_min" => fields.get("verhang_auto").is_none_or(|v| v.trim() != "nee"),
            "lengte" | "dekking_van" | "dekking_naar" | "dekking_berekend" | "dekking_gelegd" | "wanddikte" | "binnendiameter" | "type" => true,
            _ => false,
        },
        "as" => field == "lengte_m",
        "corridor" => !matches!(field, "corridor" | "sjabloon" | "as"),
        "terrein" => matches!(field, "punten" | "driehoeken"),
        "bibliotheek" => field == "infra_quantity",
        _ => false,
    }
}

fn shape_follows(kind: &str) -> bool {
    matches!(kind, "riool/leiding" | "corridor")
}

fn compared_field(k: &str) -> bool {
    !(k.contains("handle")
        || matches!(k, "x" | "y" | "x_nul" | "y_basis" | "basis" | "infra_instance" | "infra_part" | "infra_primary" | "infra_version" | "punt_handles")
        || matches!(k, "stelsel_uri" | "bron_naam" | "dataset" | "beginpunt_id" | "eindpunt_id" | crate::riolering::CUT | crate::civiel::GROUND_RECORD | crate::civiel::GROUND_PLACE_RECORD | crate::civiel::riool::GROUND_REPLACED_RECORD | crate::civiel::riool::EXISTING_BY_STATUS_RECORD | crate::civiel::riool::PIPE_NUMBER | crate::civiel::riool::STANDS_FOR | "bob_laagst_geschat")
        || (k.starts_with("oi.") && !k.starts_with("oi.height.v1.datum") && !k.starts_with("oi.height.v1.system")))
}

pub fn shape_of(e: &EntityType, f: f64) -> Shape {
    let c = e.common();
    let m = |v: &ocs_plugin_api::host::codec::Vector3| [v.x / f, v.y / f, v.z / f];
    let mut s = Shape {
        entity: entity_name(e).to_string(),
        layer: c.layer.clone(),
        style: format!("{:?}|{}|{:?}", crate::coloured::own(e), if c.linetype.is_empty() { "bylayer".into() } else { c.linetype.to_ascii_lowercase() }, c.line_weight),
        ..Default::default()
    };
    let ring = |pts: &[[f64; 3]], closed: bool| {
        let mut v = pts.to_vec();
        if closed && v.len() >= 2 {
            v.push(v[0]);
        }
        v
    };
    match e {
        EntityType::Point(p) => {
            s.points = vec![m(&p.location)];
            s.outline = cross(s.points[0], 0.25);
        }
        EntityType::Line(l) => {
            s.points = vec![m(&l.start), m(&l.end)];
            s.outline = vec![s.points.clone()];
        }
        EntityType::LwPolyline(l) => {
            s.points = l.vertices.iter().map(|v| [v.location.x / f, v.location.y / f, l.elevation / f]).collect();
            let bulges: Vec<f64> = l.vertices.iter().map(|v| v.bulge).collect();
            s.closed = l.is_closed;
            s.outline = vec![bulged(&s.points, &bulges, s.closed)];
            s.bends = bends(&bulges, s.closed);
        }
        EntityType::Polyline2D(l) => {
            s.points = l.vertices.iter().map(|v| m(&v.location)).collect();
            let bulges: Vec<f64> = l.vertices.iter().map(|v| v.bulge).collect();
            s.closed = l.flags.is_closed();
            s.outline = vec![bulged(&s.points, &bulges, s.closed)];
            s.bends = bends(&bulges, s.closed);
        }
        EntityType::Polyline3D(l) => {
            s.points = l.vertices.iter().map(|v| m(&v.position)).collect();
            s.closed = l.flags.closed;
            s.outline = vec![ring(&s.points, s.closed)];
        }
        EntityType::Polyline(l) => {
            s.points = l.vertices.iter().map(|v| m(&v.location)).collect();
            s.closed = l.is_closed();
            s.outline = vec![ring(&s.points, s.closed)];
        }
        EntityType::Viewport(v) => {
            let c = m(&v.center);
            let (w, h) = (v.width / f / 2.0, v.height / f / 2.0);
            s.points = vec![c];
            s.outline = vec![vec![[c[0] - w, c[1] - h, c[2]], [c[0] + w, c[1] - h, c[2]], [c[0] + w, c[1] + h, c[2]], [c[0] - w, c[1] + h, c[2]], [c[0] - w, c[1] - h, c[2]]]];
            let mm = |x: f64| (x / f * 1000.0).round() as i64;
            s.view = vec![mm(v.width), mm(v.height), mm(v.view_center.x), mm(v.view_center.y), mm(v.view_target.x), mm(v.view_target.y), mm(v.view_target.z), mm(v.view_height), (v.twist_angle * 1e6).round() as i64];
        }
        EntityType::Circle(ci) => {
            s.points = vec![m(&ci.center)];
            s.counts = vec![(ci.radius / f * 1000.0).round() as usize];
            s.outline = vec![arc(m(&ci.center), ci.radius / f, 0.0, std::f64::consts::TAU)];
        }
        EntityType::Arc(a) => {
            let (r, c0) = (a.radius / f, m(&a.center));
            let at = |t: f64| [c0[0] + r * t.cos(), c0[1] + r * t.sin(), c0[2]];
            let mut sweep = a.end_angle - a.start_angle;
            if sweep <= 0.0 {
                sweep += std::f64::consts::TAU;
            }
            s.points = vec![c0, at(a.start_angle), at(a.end_angle)];
            s.outline = vec![arc(c0, r, a.start_angle, sweep)];
        }
        EntityType::Ellipse(el) => {
            let c0 = m(&el.center);
            let minor = [-el.major_axis.y * el.minor_axis_ratio, el.major_axis.x * el.minor_axis_ratio];
            let at = |t: f64| [c0[0] + (el.major_axis.x * t.cos() + minor[0] * t.sin()) / f, c0[1] + (el.major_axis.y * t.cos() + minor[1] * t.sin()) / f, c0[2]];
            s.points = vec![c0, at(0.0), at(el.start_parameter), at(el.end_parameter)];
            s.counts = vec![(el.minor_axis_ratio * 1e6).round() as usize];
            s.outline = vec![box_of(&e.as_entity().bounding_box(), f)];
        }
        EntityType::Text(t) => {
            let p = m(&crate::emit::text_anchor(t));
            s.points = vec![p, [p[0] + t.rotation.cos() * t.height / f, p[1] + t.rotation.sin() * t.height / f, p[2]]];
            if matches!(t.horizontal_alignment, TextHorizontalAlignment::Aligned | TextHorizontalAlignment::Fit) {
                s.points.extend(t.alignment_point.as_ref().map(m));
            }
            s.texts = vec![t.value.trim().to_string()];
            s.outline = vec![box_of(&e.as_entity().bounding_box(), f)];
        }
        EntityType::MText(t) => {
            let p = m(&t.insertion_point);
            s.points = vec![p, [p[0] + t.rotation.cos() * t.height / f, p[1] + t.rotation.sin() * t.height / f, p[2]]];
            s.texts = vec![t.value.trim().to_string()];
            s.outline = vec![box_of(&e.as_entity().bounding_box(), f)];
        }
        EntityType::Insert(i) => {
            s.points = vec![m(&i.insert_point)];
            s.block = Some(BlockUse::of(i, f));
            s.texts = vec![i.block_name.clone()];
            s.outline = vec![box_of(&e.as_entity().bounding_box(), f)];
        }
        EntityType::Mesh(me) => {
            s.points = me.vertices.iter().map(m).collect();
            s.counts = vec![me.faces.len()];
            s.outline = vec![box_of(&e.as_entity().bounding_box(), f)];
        }
        EntityType::Face3D(fc) => {
            s.points = vec![m(&fc.first_corner), m(&fc.second_corner), m(&fc.third_corner), m(&fc.fourth_corner)];
            s.outline = vec![ring(&s.points, true)];
        }
        EntityType::Solid(so) => {
            s.points = vec![m(&so.first_corner), m(&so.second_corner), m(&so.fourth_corner), m(&so.third_corner)];
            s.outline = vec![ring(&s.points, true)];
        }
        EntityType::Spline(sp) => {
            let pts = if sp.fit_points.len() >= 2 { &sp.fit_points } else { &sp.control_points };
            s.points = pts.iter().map(m).collect();
            s.outline = vec![s.points.clone()];
        }
        _ => {
            let b = e.as_entity().bounding_box();
            s.points = vec![m(&b.min), m(&b.max)];
            s.outline = vec![box_of(&b, f)];
        }
    }
    let (length, area, _) = crate::hoeveelheden::measure(e);
    s.length = length / f;
    s.area = area / f / f;
    s
}

fn entity_name(e: &EntityType) -> &'static str {
    match e {
        EntityType::Point(_) => "Point",
        EntityType::Line(_) => "Line",
        EntityType::Circle(_) => "Circle",
        EntityType::Arc(_) => "Arc",
        EntityType::Ellipse(_) => "Ellipse",
        EntityType::Polyline(_) => "Polyline",
        EntityType::Polyline2D(_) => "Polyline2D",
        EntityType::Polyline3D(_) => "Polyline3D",
        EntityType::LwPolyline(_) => "LwPolyline",
        EntityType::Text(_) => "Text",
        EntityType::MText(_) => "MText",
        EntityType::Spline(_) => "Spline",
        EntityType::Dimension(_) => "Dimension",
        EntityType::Hatch(_) => "Hatch",
        EntityType::Solid(_) => "Solid",
        EntityType::Face3D(_) => "Face3D",
        EntityType::Insert(_) => "Insert",
        EntityType::Leader(_) => "Leader",
        EntityType::MultiLeader(_) => "MultiLeader",
        EntityType::Mesh(_) => "Mesh",
        EntityType::PolyfaceMesh(_) => "PolyfaceMesh",
        EntityType::PolygonMesh(_) => "PolygonMesh",
        EntityType::RasterImage(_) => "RasterImage",
        EntityType::Solid3D(_) => "Solid3D",
        EntityType::Region(_) => "Region",
        EntityType::Body(_) => "Body",
        EntityType::Wipeout(_) => "Wipeout",
        EntityType::Table(_) => "Table",
        _ => "Entity",
    }
}

fn box_of(b: &ocs_plugin_api::host::codec::BoundingBox3D, f: f64) -> Vec<[f64; 3]> {
    let (x0, y0, x1, y1, z) = (b.min.x / f, b.min.y / f, b.max.x / f, b.max.y / f, b.min.z / f);
    vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z], [x0, y0, z]]
}

fn bends(bulges: &[f64], closed: bool) -> Vec<i64> {
    let segments = &bulges[..segment_count(bulges.len(), closed).min(bulges.len())];
    if segments.iter().all(|b| *b == 0.0) {
        return Vec::new();
    }
    segments.iter().map(|b| (b * 1e6).round() as i64).collect()
}

fn segment_count(points: usize, closed: bool) -> usize {
    if closed && points >= 2 { points } else { points.saturating_sub(1) }
}

fn bulged(points: &[[f64; 3]], bulges: &[f64], closed: bool) -> Vec<[f64; 3]> {
    let n = points.len();
    let segments = segment_count(n, closed);
    let mut out = points.first().map(|p| vec![*p]).unwrap_or_default();
    for i in 0..segments {
        let (a, b) = (points[i], points[(i + 1) % n]);
        let bulge = bulges.get(i).copied().unwrap_or(0.0);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let chord = dx.hypot(dy);
        if bulge == 0.0 || !bulge.is_finite() || chord == 0.0 {
            out.push(b);
            continue;
        }
        let sagitta = bulge * chord / 2.0;
        let (nx, ny) = (dy / chord, -dx / chord);
        let r = (chord * chord / 4.0 + sagitta * sagitta) / (2.0 * sagitta.abs());
        let toward = sagitta.signum();
        let mid = [(a[0] + b[0]) / 2.0 + nx * sagitta, (a[1] + b[1]) / 2.0 + ny * sagitta];
        let c = [mid[0] - nx * toward * r, mid[1] - ny * toward * r, a[2]];
        let start = (a[1] - c[1]).atan2(a[0] - c[0]);
        let sweep = 4.0 * bulge.atan();
        out.extend(arc(c, r, start, sweep).into_iter().skip(1));
    }
    out
}

fn arc(c: [f64; 3], r: f64, start: f64, sweep: f64) -> Vec<[f64; 3]> {
    let n = ((sweep.abs() / std::f64::consts::TAU) * 32.0).ceil().max(4.0) as usize;
    (0..=n).map(|i| {
        let t = start + sweep * i as f64 / n as f64;
        [c[0] + r * t.cos(), c[1] + r * t.sin(), c[2]]
    }).collect()
}

fn cross(p: [f64; 3], r: f64) -> Vec<Vec<[f64; 3]>> {
    vec![vec![[p[0] - r, p[1], p[2]], [p[0] + r, p[1], p[2]]], vec![[p[0], p[1] - r, p[2]], [p[0], p[1] + r, p[2]]]]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Change {
    New,
    Changed,
    Followed,
    Removed,
    Unchanged,
}

impl Change {
    pub const ALL: [Change; 5] = [Change::New, Change::Changed, Change::Followed, Change::Removed, Change::Unchanged];

    pub fn key(self) -> &'static str {
        match self {
            Change::New => "nieuw",
            Change::Changed => "gewijzigd",
            Change::Followed => "gevolgd",
            Change::Removed => "vervallen",
            Change::Unchanged => "ongewijzigd",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Change::New => tr("nieuw", "new"),
            Change::Changed => tr("gewijzigd", "changed"),
            Change::Followed => tr("meegewijzigd", "followed"),
            Change::Removed => tr("vervallen", "removed"),
            Change::Unchanged => tr("ongewijzigd", "unchanged"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub followed: bool,
    pub field: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Move {
    pub dx: f64,
    pub dy: f64,
    pub dz: f64,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub change: Change,
    pub role: Role,
    pub kind: String,
    pub name: String,
    pub group: String,
    pub id: Uuid,
    pub words: Vec<Word>,
    pub moved: Option<Move>,
    pub before: Option<usize>,
    pub after: Option<usize>,
}

impl Row {
    pub fn called(&self) -> String {
        [kind_label(&self.kind).as_str(), &self.name].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
    }

    fn known_id(&self) -> Option<Uuid> {
        Some(self.id).filter(|id| !id.is_nil())
    }
}

pub struct Report {
    pub before: Side,
    pub after: Side,
    pub rows: Vec<Row>,
    pub plain_rule: PlainRule,
    pub outside: usize,
    pub unrelated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlainRule {
    Handle,
    Geometry,
    None,
}

impl Report {
    pub fn count(&self, role: Role, change: Change) -> usize {
        self.rows.iter().filter(|r| r.role == role && r.change == change).count()
    }

    pub fn differing(&self) -> impl Iterator<Item = &Row> {
        let of = |role| self.rows.iter().filter(move |r| !self.unrelated && r.role == role && r.change != Change::Unchanged);
        of(Role::Design).chain(of(Role::Plain))
    }

    pub fn after_state(&self, r: &Row) -> Option<&State> {
        r.after.map(|i| &self.after.states[i])
    }

    pub fn before_state(&self, r: &Row) -> Option<&State> {
        r.before.map(|i| &self.before.states[i])
    }

    pub fn plain_text(&self) -> String {
        match self.plain_rule {
            PlainRule::Handle => tr(
                "Losse CAD-elementen zijn op handle vergeleken: beide zijn dezelfde tekening (dezelfde tekening-ID).",
                "Plain CAD entities were matched by handle: both are the same drawing (the same drawing ID).",
            )
            .into(),
            PlainRule::Geometry => tr(
                "Losse CAD-elementen zijn vergeleken op vorm, laag en plaats: de tekeningen delen geen tekening-ID. Hetzelfde element op dezelfde laag telt tot 25 m verderop als verplaatst, en een ander element op dezelfde plek als gewijzigd. Wat verder weg staat, telt als vervallen en nieuw.",
                "Plain CAD entities were matched by shape, layer and place: the drawings share no drawing ID. The same entity on the same layer counts as moved up to 25 m away, and another entity in the same place as changed. Anything further away counts as removed and new.",
            )
            .into(),
            PlainRule::None => tr("De andere versie heeft geen losse CAD-elementen.", "The other version has no plain CAD entities.").into(),
        }
    }

    pub fn tolerance_text(&self) -> String {
        tr(
            "Toleranties: plaats, hoogte en lengte 1 mm (GWSW schrijft millimeters), diameter op hele millimeters, tekst zonder hoofdletterverschil. Kleinere verschillen zijn afronding van het bestandsformaat, geen wijziging.",
            "Tolerances: position, level and length 1 mm (GWSW writes millimetres), diameter to the whole millimetre, text regardless of case. Smaller differences are rounding by the file format, not changes.",
        )
        .into()
    }

    pub fn summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.unrelated {
            out.push(
                tr(
                    "Deze tekeningen delen geen enkel object: geen object van de ene heeft zijn identiteit in de andere. Het is geen andere versie van dezelfde tekening.",
                    "These drawings share no object: no object of the one has its identity in the other. It is not another version of the same drawing.",
                )
                .into(),
            );
        }
        out.extend([Role::Design, Role::Derived, Role::Plain].into_iter().filter_map(|role| self.count_line(role)));
        out.extend(self.outside_line());
        out
    }

    pub fn count_line(&self, role: Role) -> Option<String> {
        let label = match role {
            Role::Design => tr("Objecten", "Objects"),
            Role::Derived => tr("Afgeleid (labels, profielen, bladen, analyses)", "Derived (labels, profiles, sheets, analyses)"),
            Role::Plain => tr("Losse CAD-elementen", "Plain CAD entities"),
        };
        let parts: Vec<String> = Change::ALL.iter().filter_map(|c| {
            let n = self.count(role, *c);
            (n > 0).then(|| format!("{n} {}", c.label()))
        }).collect();
        (!parts.is_empty()).then(|| format!("{label}: {}", parts.join(", ")))
    }

    pub fn outside_line(&self) -> Option<String> {
        (self.outside > 0).then(|| {
            format!(
                "{}: {}",
                tr("Niet vergeleken (een GWSW-bestand draagt alleen de putten en leidingen van CIV_SEWER-riolen)", "Not compared (a GWSW file carries only the manholes and pipes of CIV_SEWER sewers)"),
                self.outside
            )
        })
    }

    pub fn csv(&self) -> String {
        let mut out = String::new();
        let head = [tr("wijziging", "change"), tr("groep", "group"), tr("soort", "kind"), tr("naam", "name"), tr("wijzigingen", "changes"), tr("meegewijzigd", "followed"), "oi.id", tr("handles hier", "handles here"), tr("handles daar", "handles there")];
        out.push_str(&head.join(";"));
        out.push('\n');
        let cell = |s: &str| {
            if s.contains(';') || s.contains('"') || s.contains('\n') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
        };
        for r in self.differing() {
            let own: Vec<&str> = r.words.iter().filter(|w| !w.followed).map(|w| w.text.as_str()).collect();
            let followed: Vec<&str> = r.words.iter().filter(|w| w.followed).map(|w| w.text.as_str()).collect();
            let row = [
                r.change.label().to_string(),
                r.group.clone(),
                kind_label(&r.kind),
                r.name.clone(),
                own.join(", "),
                followed.join(", "),
                r.known_id().map(|id| id.to_string()).unwrap_or_default(),
                self.before_state(r).map(|s| handles_text(&s.handles)).unwrap_or_default(),
                self.after_state(r).map(|s| s.source.clone().unwrap_or_else(|| handles_text(&s.handles))).unwrap_or_default(),
            ];
            out.push_str(&row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(";"));
            out.push('\n');
        }
        out
    }

    pub fn json(&self) -> serde_json::Value {
        use serde_json::json;
        let mut counts = serde_json::Map::new();
        for (role, key) in [(Role::Design, "objecten"), (Role::Derived, "afgeleid"), (Role::Plain, "los")] {
            let m: serde_json::Map<String, serde_json::Value> = Change::ALL.iter().map(|c| (c.key().to_string(), json!(self.count(role, *c)))).collect();
            counts.insert(key.into(), m.into());
        }
        let loose = || self.differing().filter(|r| r.role == Role::Plain);
        let told = self.differing().filter(|r| r.role != Role::Plain).chain(loose().take(MOST_LOOSE_ROWS_TOLD));
        let rows: Vec<serde_json::Value> = told.map(|r| {
            json!({
                "wijziging": r.change.key(),
                "soort": r.kind,
                "groep": r.group,
                "naam": r.name,
                "id": r.known_id().map(|id| id.to_string()),
                "wijzigingen": r.words.iter().filter(|w| !w.followed).map(|w| w.text.clone()).collect::<Vec<_>>(),
                "gevolgd": r.words.iter().filter(|w| w.followed).map(|w| w.text.clone()).collect::<Vec<_>>(),
                "verplaatst_m": r.moved.map(|m| m.dx.hypot(m.dy)),
                "handles": self.before_state(r).map(|s| s.handles.iter().map(|h| format!("{:X}", h.value())).collect::<Vec<_>>()).unwrap_or_default(),
                "handles_andere": self.after_state(r).map(|s| s.handles.iter().map(|h| format!("{:X}", h.value())).collect::<Vec<_>>()).unwrap_or_default(),
                "bron_andere": self.after_state(r).and_then(|s| s.source.clone()),
            })
        }).collect();
        json!({
            "met": self.after.name,
            "telling": counts,
            "buiten": self.outside,
            "geen_gedeelde_identiteit": self.unrelated,
            "losse_elementen": match self.plain_rule { PlainRule::Handle => "handle", PlainRule::Geometry => "geometrie", PlainRule::None => "geen" },
            "rijen": rows,
            "rijen_niet_genoemd": loose().count().saturating_sub(MOST_LOOSE_ROWS_TOLD),
        })
    }
}

fn handles_text(hs: &[Handle]) -> String {
    hs.iter().map(|h| format!("{:X}", h.value())).collect::<Vec<_>>().join(" ")
}

fn adopt_ids(side: &mut Side, other: &Side) {
    type Key = (String, String, String);
    let key = |s: &State| -> Key { (s.kind.clone(), s.group.clone(), s.name.clone()) };
    let theirs: HashSet<Uuid> = other.states.iter().map(|s| s.id).collect();
    let ours: HashSet<Uuid> = side.states.iter().map(|s| s.id).collect();
    let mut known: HashMap<Key, Vec<Uuid>> = HashMap::new();
    for s in other.states.iter().filter(|s| s.role != Role::Plain && !s.described) {
        known.entry(key(s)).or_default().push(s.id);
    }
    let mut asking: HashMap<Key, usize> = HashMap::new();
    for s in side.states.iter().filter(|s| s.described) {
        *asking.entry(key(s)).or_default() += 1;
    }
    for s in side.states.iter_mut().filter(|s| s.described && !theirs.contains(&s.id)) {
        let k = key(s);
        if let (Some([id]), Some(1)) = (known.get(&k).map(Vec::as_slice), asking.get(&k)) {
            if !ours.contains(id) {
                s.id = *id;
            }
        }
    }
}

pub fn compare(mut before: Side, mut after: Side) -> Report {
    match_sheet_copies(&mut before, &mut after);
    adopt_ids(&mut before, &after);
    adopt_ids(&mut after, &before);
    let mut rows = Vec::new();
    let mut outside = 0;
    let written: Option<HashMap<&str, Vec<&str>>> = before.carries.or(after.carries).map(|kinds| {
        let file: Vec<&State> = [&before, &after].into_iter().filter(|side| side.carries.is_some()).flat_map(|side| &side.states).collect();
        kinds.iter().map(|(kind, list)| (*kind, list.iter().copied().filter(|f| file.iter().any(|s| s.kind == *kind && s.fields.contains_key(*f))).collect())).collect()
    });
    let fields = |kind: &str| match &written {
        None => Fields::All,
        Some(kinds) => Fields::Only(kinds.get(kind).map_or(&[][..], Vec::as_slice)),
    };
    let carries_kind = |kinds: Carried, kind: &str| kinds.iter().any(|(k, _)| *k == kind);
    let by_id = |side: &Side| -> HashMap<Uuid, usize> { side.states.iter().enumerate().filter(|(_, s)| s.role != Role::Plain).map(|(i, s)| (s.id, i)).collect() };
    let (before_by_id, after_by_id) = (by_id(&before), by_id(&after));
    let shared = before.states.iter().filter(|s| s.role != Role::Plain && !sheet_material(s)).any(|s| after_by_id.contains_key(&s.id));
    let same_drawing = before.drawing.is_some() && before.drawing == after.drawing;
    let mut group_of: HashMap<String, String> = HashMap::new();
    for (id, &i) in &before_by_id {
        if let Some(&j) = after_by_id.get(id) {
            group_of.entry(after.states[j].group.clone()).or_insert_with(|| before.states[i].group.clone());
        }
    }
    let groups = |side: &Side| -> HashSet<String> { side.states.iter().map(|t| t.group.clone()).chain(group_of.values().cloned()).collect() };
    let (before_groups, after_groups) = (groups(&before), groups(&after));
    let carries = |side: &Side, side_groups: &HashSet<String>, s: &State, other_group: &str| match side.carries {
        None => true,
        Some(kinds) => carries_kind(kinds, &s.kind) && side_groups.contains(other_group),
    };
    for (i, s) in before.states.iter().enumerate() {
        if s.role == Role::Plain {
            continue;
        }
        if after.carries.is_some_and(|kinds| !carries_kind(kinds, &s.kind)) {
            outside += 1;
            continue;
        }
        match after_by_id.get(&s.id) {
            Some(&j) => {
                let (change, words, moved) = differ(s, &after.states[j], fields(&s.kind));
                rows.push(Row { change, role: s.role, kind: s.kind.clone(), name: s.name.clone(), group: s.group.clone(), id: s.id, words, moved, before: Some(i), after: Some(j) });
            }
            None if !carries(&after, &after_groups, s, &s.group) => outside += 1,
            None => rows.push(Row { change: Change::Removed, role: s.role, kind: s.kind.clone(), name: s.name.clone(), group: s.group.clone(), id: s.id, words: Vec::new(), moved: None, before: Some(i), after: None }),
        }
    }
    for (j, s) in after.states.iter().enumerate() {
        if s.role == Role::Plain || before_by_id.contains_key(&s.id) {
            continue;
        }
        let group = group_of.get(&s.group).cloned().unwrap_or_else(|| s.group.clone());
        if !carries(&before, &before_groups, s, &group) {
            outside += 1;
            continue;
        }
        rows.push(Row { change: Change::New, role: s.role, kind: s.kind.clone(), name: s.name.clone(), group, id: s.id, words: Vec::new(), moved: None, before: None, after: Some(j) });
    }
    let plain_rule = if before.carries.is_some() || after.carries.is_some() {
        outside += before.states.iter().chain(&after.states).filter(|s| s.role == Role::Plain).count();
        PlainRule::None
    } else {
        plain(&before, &after, same_drawing, &mut rows)
    };
    own_levels(&before, &after, &mut rows);
    let matched = shared || rows.iter().any(|r| r.before.is_some_and(|i| !sheet_material(&before.states[i])) && r.after.is_some());
    let unrelated = !matched && !same_drawing && !before.states.is_empty() && !after.states.is_empty();
    rows.sort_by(|a, b| {
        (a.change, a.role, &a.group, kind_order(&a.kind), &a.kind, natural(&a.name)).cmp(&(b.change, b.role, &b.group, kind_order(&b.kind), &b.kind, natural(&b.name)))
    });
    Report { before, after, rows, plain_rule, outside, unrelated }
}

fn plain(before: &Side, after: &Side, same_drawing: bool, rows: &mut Vec<Row>) -> PlainRule {
    let b: Vec<usize> = (0..before.states.len()).filter(|&i| before.states[i].role == Role::Plain).collect();
    let a: Vec<usize> = (0..after.states.len()).filter(|&j| after.states[j].role == Role::Plain).collect();
    let mut left: Vec<usize> = Vec::new();
    let mut taken: HashSet<usize> = HashSet::new();
    let row = |change, s: &State, before: Option<usize>, after: Option<usize>| Row {
        change,
        role: Role::Plain,
        kind: s.kind.clone(),
        name: s.name.clone(),
        group: s.group.clone(),
        id: s.id,
        words: if before.is_none() || after.is_none() { own_words(s) } else { Vec::new() },
        moved: None,
        before,
        after,
    };
    if same_drawing {
        let by_handle: HashMap<u64, usize> = a.iter().map(|&j| (after.states[j].handles[0].value(), j)).collect();
        for &i in &b {
            let s = &before.states[i];
            match by_handle.get(&s.handles[0].value()) {
                Some(&j) if after.states[j].kind == s.kind => {
                    taken.insert(j);
                    let (change, words, moved) = differ(&drawn_as_there(s, &after.states[j]), &after.states[j], Fields::All);
                    let mut r = row(change, s, Some(i), Some(j));
                    r.words = words;
                    r.moved = moved;
                    rows.push(r);
                }
                _ => left.push(i),
            }
        }
    } else {
        left = b.clone();
    }
    let mut by_print: HashMap<u64, Vec<usize>> = HashMap::new();
    for &j in a.iter().rev() {
        if !taken.contains(&j) {
            by_print.entry(after.states[j].fingerprint).or_default().push(j);
        }
    }
    let mut gone: Vec<usize> = Vec::new();
    for i in left {
        let s = &before.states[i];
        match by_print.get_mut(&s.fingerprint).and_then(|v| v.pop()) {
            Some(j) => {
                taken.insert(j);
                rows.push(row(Change::Unchanged, s, Some(i), Some(j)));
            }
            None => gone.push(i),
        }
    }
    let come: Vec<usize> = a.iter().copied().filter(|j| !same_drawing && !taken.contains(j)).collect();
    let again = seen_again(&before.states, &gone, &after.states, &come);
    for i in gone {
        let s = &before.states[i];
        let Some(&j) = again.get(&i) else {
            rows.push(row(Change::Removed, s, Some(i), None));
            continue;
        };
        taken.insert(j);
        let (change, words, moved) = differ(&drawn_as_there(s, &after.states[j]), &after.states[j], Fields::All);
        rows.push(Row { words, moved, ..row(change, s, Some(i), Some(j)) });
    }
    for &j in &a {
        if !taken.contains(&j) {
            rows.push(row(Change::New, &after.states[j], None, Some(j)));
        }
    }
    if a.is_empty() && b.is_empty() {
        PlainRule::None
    } else if same_drawing {
        PlainRule::Handle
    } else {
        PlainRule::Geometry
    }
}

const MOST_LOOSE_ROWS_TOLD: usize = 1000;
const STARTS_TRIED: usize = 8;

const MOVED_AT_MOST_M: f64 = 25.0;
const BESIDE_IT_M: f64 = 1.0;
const CENTRES_OF_NEIGHBOURS: f64 = 0.75;
const NEAREST_LOOKED_AT: usize = 16;
const ROUNDS: usize = 8;
const ASKED_HOW_FAR: usize = 32;
const MOVES_TRIED: usize = 8;
const FEWEST_THAT_MOVE_TOGETHER: usize = 3;
const MUCH_CLOSER: f64 = 0.25;
const FEW_ENOUGH_TO_FINISH: usize = 2000;

struct Candidate<'a> {
    at: usize,
    state: &'a State,
    shape: &'a Shape,
    centre: [f64; 2],
    min: [f64; 2],
    max: [f64; 2],
}

fn farthest_apart<'a>(a: impl Iterator<Item = &'a [f64; 3]>, b: impl Iterator<Item = &'a [f64; 3]>) -> f64 {
    a.zip(b).map(|(p, q)| (p[0] - q[0]).hypot(p[1] - q[1])).fold(0.0, f64::max)
}

fn drawn_as_there<'a>(before: &'a State, after: &State) -> Cow<'a, State> {
    let way = || {
        let (a, b) = (before.shapes.values().next()?, after.shapes.values().next()?);
        let (from, to) = (before.centre()?, after.centre()?);
        let from_the_nearest_end = || {
            let back = a.is_a_run() && !a.closed && farthest_apart(a.points.iter().rev(), b.points.iter()) < farthest_apart(a.points.iter(), b.points.iter());
            Way { back, start: 0 }
        };
        Some(a.same_form_as(b, [to[0] - from[0], to[1] - from[1]]).unwrap_or_else(from_the_nearest_end))
    };
    match way() {
        Some(way) if way.back || way.start > 0 => {
            let mut state = before.clone();
            state.reshape(|shape| *shape = shape.drawn(way));
            Cow::Owned(state)
        }
        _ => Cow::Borrowed(before),
    }
}

impl Candidate<'_> {
    fn all<'a>(states: &'a [State], which: impl Iterator<Item = usize>, by_name: bool) -> HashMap<(&'a str, &'a str), Vec<Candidate<'a>>> {
        let mut all: HashMap<_, Vec<Candidate>> = HashMap::new();
        for at in which {
            let state = &states[at];
            let (Some(shape), Some(centre), Some((min, max))) = (state.shapes.values().next(), state.centre(), state.extent()) else { continue };
            all.entry((state.kind.as_str(), if by_name { state.name.as_str() } else { "" })).or_default().push(Candidate { at, state, shape, centre, min, max });
        }
        all
    }

    fn same_form(&self, other: &Candidate) -> bool {
        self.shape.same_form_as(other.shape, [0, 1].map(|c| other.centre[c] - self.centre[c])).is_some()
    }

    fn same_layer(&self, other: &Candidate) -> bool {
        self.state.group.eq_ignore_ascii_case(&other.state.group)
    }

    fn stands_where(&self, other: &Candidate, away: f64) -> bool {
        let room = |min: [f64; 2], max: [f64; 2]| (0..2).map(|c| (max[c] - min[c] + BESIDE_IT_M).max(0.0)).product::<f64>();
        let common = room([0, 1].map(|c| self.min[c].max(other.min[c])), [0, 1].map(|c| self.max[c].min(other.max[c])));
        let lies_on_beyond = || away >= CENTRES_OF_NEIGHBOURS * (self.shape.length + other.shape.length) / 2.0;
        let shares_a_point = self.shape.points.iter().any(|p| other.shape.points.iter().any(|q| (p[0] - q[0]).hypot(p[1] - q[1]) <= TOLERANCE_M));
        let overlaps = || 2.0 * common >= room(self.min, self.max).max(room(other.min, other.max));
        let goes_on = || self.shape.is_a_run() && !self.shape.closed && lies_on_beyond();
        common > 0.0 && if shares_a_point { !goes_on() && (overlaps() || !lies_on_beyond()) } else { overlaps() }
    }

    fn becomes(&self, other: &Candidate) -> Option<f64> {
        let away = (self.centre[0] - other.centre[0]).hypot(self.centre[1] - other.centre[1]);
        let same_layer = self.same_layer(other);
        let near = away <= if same_layer { MOVED_AT_MOST_M } else { TOLERANCE_M };
        (near && (self.same_form(other) || same_layer && self.stands_where(other, away))).then_some(away)
    }

    fn nearest(&self, there: &[Candidate], along: usize) -> Vec<(f64, usize)> {
        let (before, after) = there.split_at(there.partition_point(|b| b.centre[along] < self.centre[along]));
        let (mut before, mut after) = (before.iter().rev().peekable(), after.iter().peekable());
        let mut nearest: Vec<(f64, usize)> = Vec::new();
        loop {
            let sideways = |b: Option<&&Candidate>| b.map_or(f64::INFINITY, |b| (b.centre[along] - self.centre[along]).abs());
            let (left, right) = (sideways(before.peek()), sideways(after.peek()));
            let reach = nearest.get(NEAREST_LOOKED_AT - 1).map_or(MOVED_AT_MOST_M, |(away, _)| *away);
            if left.min(right) > reach {
                return nearest;
            }
            let Some(b) = (if left <= right { before.next() } else { after.next() }) else { return nearest };
            if let Some(away) = self.becomes(b).filter(|away| *away <= reach) {
                nearest.insert(nearest.partition_point(|(other, _)| *other <= away), (away, b.at));
                nearest.truncate(NEAREST_LOOKED_AT);
            }
        }
    }
}

fn sorted_along_the_widest<'a>(here: &mut [Candidate<'a>], there: &mut [Candidate<'a>]) -> usize {
    let wide = |c: usize| {
        let (least, most) = there.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(least, most), b| (least.min(b.centre[c]), most.max(b.centre[c])));
        most - least
    };
    let along = usize::from(wide(1) > wide(0));
    for side in [here, there] {
        side.sort_by(|a, b| a.centre[along].total_cmp(&b.centre[along]).then(a.at.cmp(&b.at)));
    }
    along
}

fn moved_together(here: &[Candidate], there: &[Candidate], along: usize) -> Vec<(usize, usize)> {
    const BESIDE_WHOLE_MILLIMETRES: f64 = 0.25;
    let cell = |[x, y]: [f64; 2]| [x, y].map(|c| (c / (2.0 * TOLERANCE_M) + BESIDE_WHOLE_MILLIMETRES).round() as i64);
    let mut by_place: HashMap<[i64; 2], Vec<&Candidate>> = HashMap::new();
    there.iter().for_each(|b| by_place.entry(cell(b.centre)).or_default().push(b));
    let after_moving = |a: &Candidate, by: [f64; 2]| {
        let to = [a.centre[0] + by[0], a.centre[1] + by[1]];
        let [x, y] = cell(to);
        let around = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| [x + dx, y + dy]));
        let found = around.filter_map(|cell| by_place.get(&cell)).flatten().find(|b| (0..2).all(|c| (b.centre[c] - to[c]).abs() <= TOLERANCE_M) && a.same_layer(b) && a.same_form(b));
        found.map(|b| (a.at, b.at))
    };
    let mut votes: HashMap<[i64; 2], (usize, [f64; 2])> = HashMap::new();
    for a in here.iter().step_by(here.len().div_ceil(ASKED_HOW_FAR)) {
        for b in there {
            let by = [b.centre[0] - a.centre[0], b.centre[1] - a.centre[1]];
            if by[0].hypot(by[1]) <= MOVED_AT_MOST_M && a.same_layer(b) && a.same_form(b) {
                votes.entry(cell(by)).or_insert((0, by)).0 += 1;
            }
        }
    }
    let mut votes: Vec<(usize, [f64; 2])> = votes.into_values().collect();
    let shortest_first = |a: &[f64; 2], b: &[f64; 2]| a[0].hypot(a[1]).total_cmp(&b[0].hypot(b[1])).then(a[0].total_cmp(&b[0]));
    votes.sort_by(|a, b| b.0.cmp(&a.0).then(shortest_first(&a.1, &b.1)));
    let moves = votes.into_iter().take(MOVES_TRIED).map(|(_, by)| (here.iter().filter_map(|a| after_moving(a, by)).collect::<Vec<_>>(), by[0].hypot(by[1])));
    let (most, moved) = moves.reduce(|best, next| if next.0.len() > best.0.len() { next } else { best }).unwrap_or_default();
    let the_nearest = |a: &Candidate, among: &[Candidate]| a.nearest(among, along).first().filter(|(away, _)| *away < MUCH_CLOSER * moved).map(|(_, at)| *at);
    let has_one_much_closer = |(a, _): &(usize, usize)| {
        let a = here.iter().find(|c| c.at == *a)?;
        let b = the_nearest(a, there)?;
        let b = there.iter().find(|c| c.at == b)?;
        the_nearest(b, here).filter(|back| *back == a.at)
    };
    let explains_all = most.len() == there.len();
    let enough = most.len() >= FEWEST_THAT_MOVE_TOGETHER && 2 * most.len() >= here.len().min(there.len()) && (explains_all || !most.iter().all(|pair| has_one_much_closer(pair).is_some()));
    let mut taken = HashSet::new();
    if enough { most.into_iter().filter(|(_, b)| taken.insert(*b)).collect() } else { Vec::new() }
}

fn seen_again(before: &[State], gone: &[usize], after: &[State], come: &[usize]) -> HashMap<usize, usize> {
    let (mut again, mut used) = (HashMap::new(), HashSet::new());
    for by_name in [true, false] {
        let mut there = Candidate::all(after, come.iter().copied().filter(|j| !used.contains(j)), by_name);
        let here = Candidate::all(before, gone.iter().copied().filter(|i| !again.contains_key(i)), by_name);
        for (kind, mut here) in here {
            let Some(there) = there.get_mut(&kind) else { continue };
            let along = sorted_along_the_widest(&mut here, there);
            for round in 0.. {
                let mut pairs: Vec<(f64, usize, usize)> = match round {
                    0 => moved_together(&here, there, along).into_iter().map(|(i, j)| (0.0, i, j)).collect(),
                    _ => here.iter().flat_map(|a| a.nearest(there, along).into_iter().map(|(away, j)| (away, a.at, j))).collect(),
                };
                if round > 0 && (pairs.is_empty() || round >= ROUNDS && here.len() > FEW_ENOUGH_TO_FINISH) {
                    break;
                }
                pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
                for (_, i, j) in pairs {
                    if !again.contains_key(&i) && used.insert(j) {
                        again.insert(i, j);
                    }
                }
                here.retain(|a| !again.contains_key(&a.at));
                there.retain(|b| !used.contains(&b.at));
            }
        }
    }
    again
}

fn own_words(s: &State) -> Vec<Word> {
    let texts = s.shapes.values().filter(|shape| shape.entity != "Insert").flat_map(|shape| &shape.texts).filter(|text| !text.is_empty()).map(|text| format!("'{text}'"));
    let total = |f: fn(&Shape) -> f64| s.shapes.values().map(f).sum::<f64>();
    let size = match (total(|shape| shape.area), total(|shape| shape.length)) {
        (area, _) if area > 0.0 => Some(format!("{} {} m²", tr("oppervlak", "area"), num(area, 1))),
        (_, length) if length > 0.0 => Some(format!("{} {} m", tr("lengte", "length"), num(length, 2))),
        _ => None,
    };
    let place = s.centre().map(|[x, y]| format!("{} {} {}", tr("bij", "at"), num(x, 1), num(y, 1)));
    texts.chain(size).chain(place).map(|text| Word { text, followed: false, field: String::new() }).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fields<'a> {
    All,
    Only(&'a [&'a str]),
}

const LEVELS: [&str; 3] = ["bob_van", "bob_naar", "verhang"];

const MANHOLE_LEVEL_INPUTS: [&str; 5] = ["maaiveld", "maaiveld_vast", "bob_vast", "bestaand", "referentie"];
const PIPE_LEVEL_INPUTS: [&str; 10] = ["van", "naar", "diameter", "vorm", "hoogte_leiding", "materiaal", "dekking_min", "verhang_min", "verhang_auto", "bestaand"];
const INCOMING_LEVEL_INPUTS: [&str; 5] = ["naar", "diameter", "hoogte_leiding", "materiaal", "bob_naar"];

fn own_levels(before: &Side, after: &Side, rows: &mut [Row]) {
    if rows.iter().any(|r| r.kind == "terrein" && r.change != Change::Unchanged) {
        return;
    }
    let states = |r: &Row| [r.before.map(|i| &before.states[i]), r.after.map(|j| &after.states[j])].into_iter().flatten();
    let changes = |r: &Row, inputs: &[&str]| matches!(r.change, Change::New | Change::Removed) || r.words.iter().any(|w| inputs.contains(&w.field.as_str()));
    let follows = |r: &Row| r.words.iter().any(|w| w.followed && LEVELS.contains(&w.field.as_str()));
    let manholes: HashSet<(String, String)> = rows
        .iter()
        .filter(|r| r.kind == "riool/put" && (r.moved.is_some() || changes(r, &MANHOLE_LEVEL_INPUTS)))
        .flat_map(|r| states(r).map(move |s| (r.group.clone(), s.fields.get("put").unwrap_or(&r.name).clone())))
        .collect();
    let incoming: HashSet<(String, String)> = rows
        .iter()
        .filter(|r| r.kind == "riool/leiding" && changes(r, &INCOMING_LEVEL_INPUTS))
        .flat_map(|r| states(r).filter_map(move |s| s.fields.get("naar").map(|n| (r.group.clone(), n.clone()))))
        .collect();
    for r in rows.iter_mut().filter(|r| r.kind == "riool/leiding" && follows(r) && !changes(r, &PIPE_LEVEL_INPUTS)) {
        let changed_input = |s: &State| {
            let end = |key: &str| s.fields.get(key).map(|n| (r.group.clone(), n.clone()));
            end("van").is_some_and(|p| manholes.contains(&p) || incoming.contains(&p)) || end("naar").is_some_and(|p| manholes.contains(&p))
        };
        if states(r).any(changed_input) {
            continue;
        }
        for w in r.words.iter_mut().filter(|w| LEVELS.contains(&w.field.as_str())) {
            w.followed = false;
        }
        r.words.sort_by_key(|w| w.followed);
        r.change = Change::Changed;
    }
}

fn differ(before: &State, after: &State, fields: Fields<'_>) -> (Change, Vec<Word>, Option<Move>) {
    if after.fingerprint == before.fingerprint {
        return (Change::Unchanged, Vec::new(), None);
    }
    if before.described != after.described {
        return differ(&in_drawing_order(before), &in_drawing_order(after), fields);
    }
    let mut words = Vec::new();
    let kind = after.kind.as_str();
    let carried = |k: &str| match fields {
        Fields::All => true,
        Fields::Only(list) => list.contains(&k),
    };
    let mut keys: Vec<&String> = after.fields.keys().chain(before.fields.keys().filter(|k| !after.fields.contains_key(*k))).filter(|k| compared_field(k) && carried(k)).collect();
    keys.sort_by_key(|k| (FIELD_ORDER.iter().position(|f| f == k).unwrap_or(FIELD_ORDER.len()), k.as_str()));
    for k in keys {
        let (old, new) = (before.fields.get(k), after.fields.get(k));
        let info = field_info(k);
        let absent = if fields == Fields::All && info.unit == Unit::YesNo { "nee" } else { "" };
        let (o, n) = (old.map_or(absent, String::as_str), new.map_or(absent, String::as_str));
        let same = match k.as_str() {
            "verhang" => same_slope(o, n, after.fields.get("lengte")),
            "bron" => same_value(info.unit, without_caveat(o), without_caveat(n)),
            key if crate::building_data::once_left_out_a_no(key) && o.is_empty() && crate::building_data::is_a_no(n) => true,
            _ => same_value(info.unit, o, n),
        };
        if same {
            continue;
        }
        let followed = match fields {
            Fields::All => computed(kind, k, &after.fields),
            Fields::Only(_) => LEVELS.contains(&k.as_str()) && computed(kind, k, &before.fields),
        };
        if fields == Fields::All && (old.is_none() || new.is_none()) && (followed || computed(kind, k, &before.fields)) {
            continue;
        }
        words.push(Word { text: format!("{} {} → {}", info.label(k), show(info.unit, o), show_unit(info.unit, n)), followed, field: k.to_string() });
    }
    let status = |s: &State| s.shapes.values().next().and_then(|sh| crate::nlcs::parse_layer(&sh.layer).ok()).map(|l| l.status);
    let (so, st) = (status(after), status(before));
    if let (Some(a), Some(b)) = (so, st) {
        if a != b {
            words.push(Word { text: format!("status {} → {}", status_label(b), status_label(a)), followed: false, field: String::new() });
        }
    }
    let follows = shape_follows(kind) || after.role == Role::Derived;
    let (shape_words, moved) = shape_words(after, before);
    let has_length_field = [before, after].iter().any(|s| s.fields.contains_key("lengte") || s.fields.contains_key("lengte_m"));
    for w in shape_words {
        if has_length_field && w.1 {
            continue;
        }
        words.push(Word { text: w.0, followed: follows, field: String::new() });
    }
    for text in block_words(after, before) {
        words.push(Word { text, followed: after.role != Role::Plain, field: String::new() });
    }
    let layers = |s: &State| s.shapes.values().map(|sh| sh.layer.to_ascii_uppercase()).filter(|l| !l.is_empty()).collect::<std::collections::BTreeSet<_>>();
    let (lo, lt) = (layers(after), layers(before));
    if words.is_empty() && !lo.is_empty() && !lt.is_empty() && lo != lt {
        let only = |a: &std::collections::BTreeSet<String>, b: &std::collections::BTreeSet<String>| a.difference(b).cloned().collect::<Vec<_>>().join(", ");
        words.push(Word { text: format!("{} {} → {}", tr("laag", "layer"), only(&lt, &lo), only(&lo, &lt)), followed: after.role == Role::Derived, field: String::new() });
    }
    if words.is_empty() {
        let style = |s: &State| s.shapes.values().map(|sh| sh.style.clone()).collect::<Vec<_>>();
        if style(after) != style(before) && ![before, after].iter().any(|s| style(s).iter().all(String::is_empty)) {
            words.push(Word { text: tr("kleur, lijntype of lijndikte gewijzigd", "colour, linetype or lineweight changed").into(), followed: false, field: String::new() });
        } else {
            return (Change::Unchanged, Vec::new(), None);
        }
    }
    words.sort_by_key(|w| w.followed);
    let change = if after.role == Role::Derived || words.iter().all(|w| w.followed) { Change::Followed } else { Change::Changed };
    (change, words, moved)
}

fn in_drawing_order(s: &State) -> State {
    let at = |sh: &Shape| sh.points.first().map(|p| p.map(|v| (v * 1000.0).round() as i64)).unwrap_or_default();
    let mut shapes: Vec<Shape> = s.shapes.values().cloned().collect();
    shapes.sort_by(|a, b| (&a.layer, &a.entity, at(a), &a.texts).cmp(&(&b.layer, &b.entity, at(b), &b.texts)));
    let mut out = s.clone();
    out.described = false;
    out.shapes = shapes.into_iter().enumerate().map(|(i, sh)| (i as u32, sh)).collect();
    out
}

fn block_words(after: &State, before: &State) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for (a, b) in after.shapes.values().zip(before.shapes.values()) {
        let (Some(now), Some(was)) = (&a.block, &b.block) else { continue };
        let same_block = a.texts.first().filter(|name| b.texts.first().is_some_and(|other| other.eq_ignore_ascii_case(name)));
        let new = now.words(was, same_block.map(String::as_str)).into_iter().filter(|word| !words.contains(word)).collect::<Vec<_>>();
        words.extend(new);
    }
    words
}

fn moved_sideways(after: &Shape, before: &Shape) -> Option<Move> {
    let ([a, b], [p, q]) = (after.points.as_slice(), before.points.as_slice()) else { return None };
    let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
    let length = dx.hypot(dy);
    let from_the_old_line = |point: &[f64; 3]| (dx * (point[1] - p[1]) - dy * (point[0] - p[0])) / length;
    let (at_one_end, at_the_other) = (from_the_old_line(a), from_the_old_line(b));
    let level = (a[2] - p[2]).abs().max((b[2] - q[2]).abs()) <= TOLERANCE_M;
    let sideways = after.entity == "Line" && level && (at_one_end - at_the_other).abs() <= TOLERANCE_M && at_one_end.abs() > TOLERANCE_M;
    sideways.then(|| Move { dx: -dy / length * at_one_end, dy: dx / length * at_one_end, dz: 0.0 })
}

fn shape_words(after: &State, before: &State) -> (Vec<(String, bool)>, Option<Move>) {
    let mut out = Vec::new();
    let o: Vec<&Shape> = after.shapes.values().collect();
    let t: Vec<&Shape> = before.shapes.values().collect();
    let texts = |v: &[&Shape]| v.iter().flat_map(|s| s.texts.iter().cloned()).collect::<Vec<_>>();
    let (to, tt) = (texts(&o), texts(&t));
    let same_text = |a: &String, b: &String| a.to_lowercase() == b.to_lowercase();
    let texts_differ = !to.is_empty() && !tt.is_empty() && !(to.len() == tt.len() && to.iter().zip(&tt).all(|(a, b)| same_text(a, b)));
    let same_layout = o.len() == t.len() && o.iter().zip(&t).all(|(a, b)| a.points.len() == b.points.len());
    let mut moved = None;
    if same_layout {
        let pairs: Vec<([f64; 3], [f64; 3])> = o.iter().zip(&t).flat_map(|(a, b)| a.points.iter().copied().zip(b.points.iter().copied())).collect();
        if !pairs.is_empty() {
            let mean = |c: usize| {
                let known: Vec<f64> = pairs.iter().map(|(a, b)| a[c] - b[c]).filter(|d| d.is_finite()).collect();
                if known.is_empty() { 0.0 } else { known.iter().sum::<f64>() / known.len() as f64 }
            };
            let d = [mean(0), mean(1), mean(2)];
            let far = |a: f64, b: f64| a.is_finite() && b.is_finite() && (a - b).abs() > TOLERANCE_M;
            let uniform = pairs.iter().all(|(a, b)| (0..3).all(|c| !far(a[c] - b[c], d[c])));
            let biggest = pairs.iter().map(|(a, b)| {
                let dz = if (a[2] - b[2]).is_finite() { a[2] - b[2] } else { 0.0 };
                (a[0] - b[0]).hypot(a[1] - b[1]).hypot(dz)
            }).fold(0.0, f64::max);
            if biggest > TOLERANCE_M {
                let as_one = uniform.then_some(Move { dx: d[0], dy: d[1], dz: d[2] });
                let sideways = || match (o.as_slice(), t.as_slice()) {
                    ([a], [b]) => moved_sideways(a, b),
                    _ => None,
                };
                if let Some(m) = as_one.or_else(sideways) {
                    out.push((move_words(&m), false));
                    moved = Some(m);
                } else {
                    out.push((format!("{} {} m {})", tr("vorm gewijzigd (punten tot", "shape changed (points up to"), num(biggest, 2), tr("verplaatst", "moved")), false));
                }
            }
            let counts_differ = o.iter().zip(&t).any(|(a, b)| (!a.counts.is_empty() && !b.counts.is_empty() && a.counts != b.counts) || a.bends != b.bends || a.closed != b.closed);
            if (biggest <= TOLERANCE_M || uniform) && counts_differ {
                out.push((tr("vorm gewijzigd", "shape changed").into(), false));
            }
        }
    } else if !t.is_empty() && !o.is_empty() {
        let n = |v: &[&Shape]| v.iter().map(|s| s.points.len()).sum::<usize>();
        if o.len() != t.len() {
            out.push((format!("{} {} → {}", tr("onderdelen", "parts"), t.len(), o.len()), false));
        } else {
            out.push((format!("{} ({} → {} {})", tr("vorm gewijzigd", "shape changed"), n(&t), n(&o), tr("punten", "points")), false));
        }
    }
    let total = |v: &[&Shape], f: fn(&Shape) -> f64| v.iter().map(|s| f(s)).sum::<f64>();
    let (lo, lt) = (total(&o, |s| s.length), total(&t, |s| s.length));
    if lo > 0.0 && lt > 0.0 && (lo - lt).abs() > TOLERANCE_M {
        let along = if total(&o, |s| s.area) > 0.0 { tr("omtrek", "perimeter") } else { tr("lengte", "length") };
        out.push((format!("{along} {} → {} m", num(lt, 2), num(lo, 2)), true));
    }
    let (ao, at) = (total(&o, |s| s.area), total(&t, |s| s.area));
    if ao > 0.0 && at > 0.0 && (ao - at).abs() > 0.01 {
        out.push((format!("{} {} → {} m²", tr("oppervlak", "area"), num(at, 1), num(ao, 1)), false));
    }
    if o.len() == t.len() && o.iter().zip(&t).any(|(a, b)| a.view != b.view) {
        out.push((tr("venster of het beeld erin gewijzigd", "viewport or its view changed").into(), false));
    }
    if texts_differ {
        let other_block = o.iter().all(|s| s.entity == "Insert");
        let changed: Vec<String> = tt.iter().zip(&to).filter(|(a, b)| !same_text(a, b)).take(3).map(|(a, b)| format!("'{a}' → '{b}'")).collect();
        let text = if to.len() == tt.len() && !changed.is_empty() { format!("{} {}", if other_block { tr("blok", "block") } else { tr("tekst", "text") }, changed.join(", ")) } else { tr("tekst gewijzigd", "text changed").into() };
        out.push((text, false));
    }
    (out, moved)
}

fn move_words(m: &Move) -> String {
    let flat = m.dx.hypot(m.dy);
    let mut s = String::new();
    if flat > TOLERANCE_M {
        s = format!("{} {} m ({})", tr("verplaatst", "moved"), num(flat, 2), compass(m.dx, m.dy));
    }
    if m.dz.is_finite() && m.dz.abs() > TOLERANCE_M {
        let up = if m.dz > 0.0 { tr("omhoog", "up") } else { tr("omlaag", "down") };
        if s.is_empty() {
            s = format!("{} {} m {up}", tr("verplaatst", "moved"), num(m.dz.abs(), 2));
        } else {
            s = format!("{s} {} {} m {up}", tr("en", "and"), num(m.dz.abs(), 2));
        }
    }
    s
}

fn compass(dx: f64, dy: f64) -> &'static str {
    let a = dy.atan2(dx).to_degrees();
    let sector = (((90.0 - a).rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
    const NL: [&str; 8] = ["noord", "noordoost", "oost", "zuidoost", "zuid", "zuidwest", "west", "noordwest"];
    const EN: [&str; 8] = ["north", "northeast", "east", "southeast", "south", "southwest", "west", "northwest"];
    tr(NL[sector], EN[sector])
}

fn status_label(s: crate::nlcs::Status) -> &'static str {
    use crate::nlcs::Status;
    match s {
        Status::B => tr("bestaand", "existing"),
        Status::N => tr("nieuw", "new"),
        Status::T => tr("tijdelijk", "temporary"),
        Status::V => tr("te verwijderen", "to be removed"),
    }
}

pub fn num(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if crate::lang::current() == crate::lang::Lang::Nl { s.replace('.', ",") } else { s }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Unit {
    Text,
    Metre,
    Level,
    Mm,
    Mm1,
    Slope,
    Material,
    System,
    YesNo,
    Number,
}

struct FieldInfo {
    nl: &'static str,
    en: &'static str,
    unit: Unit,
}

impl FieldInfo {
    fn label(&self, key: &str) -> String {
        if self.nl.is_empty() {
            return key.strip_prefix("p.").unwrap_or(key).replace('_', " ");
        }
        tr(self.nl, self.en).to_string()
    }
}

const FIELD_ORDER: [&str; 33] = [
    "riool", "put", "leiding", "as", "van", "naar", "stelsel", "diameter", "materiaal", "afmeting", "breedte_put", "lengte_put", "vorm", "hoogte_leiding", "bestaand", "bob_vast", "maaiveld_vast", "maaiveld", "dekking_min",
    "verhang_min", "verhang_auto", "bob_van", "bob_naar", "verhang", "bob_laagst", "diepte", "lengte", "lengte_m", "dekking_van", "dekking_naar", "dekking_berekend", "binnendiameter", "wanddikte",
];

fn field_info(key: &str) -> FieldInfo {
    let i = |nl, en, unit| FieldInfo { nl, en, unit };
    match key {
        "diameter" => i("diameter", "diameter", Unit::Mm),
        "binnendiameter" => i("binnendiameter", "inner diameter", Unit::Mm1),
        "wanddikte" => i("wanddikte", "wall thickness", Unit::Mm1),
        "materiaal" => i("materiaal", "material", Unit::Material),
        "stelsel" => i("stelsel", "system", Unit::System),
        "type" => i("type", "type", Unit::Text),
        "riool" => i("riool", "sewer", Unit::Text),
        "put" => i("putnummer", "manhole number", Unit::Text),
        "leiding" => i("leidingnaam", "pipe name", Unit::Text),
        "as" => i("as", "alignment", Unit::Text),
        "bob_van" => i("BOB begin", "invert start", Unit::Level),
        "bob_naar" => i("BOB eind", "invert end", Unit::Level),
        "bob_vast" => i("vaste BOB", "fixed invert", Unit::Level),
        "bob_laagst" => i("laagste BOB", "lowest invert", Unit::Level),
        "maaiveld" => i("maaiveld", "ground level", Unit::Level),
        "maaiveld_schatting_m" => i("onzekerheid maaiveld", "ground level uncertainty", Unit::Metre),
        "maaiveld_vast" => i("maaiveld vast", "ground level fixed", Unit::YesNo),
        "diepte" => i("diepte", "depth", Unit::Metre),
        "afmeting" => i("afmeting", "size", Unit::Text),
        "breedte_put" => i("breedte", "width", Unit::Mm),
        "lengte_put" => i("lengte", "length", Unit::Mm),
        "hoogte_leiding" => i("hoogte", "height", Unit::Mm),
        "vorm" => i("vorm", "shape", Unit::Text),
        "lengte" | "lengte_m" => i("lengte", "length", Unit::Metre),
        "beginstation" => i("beginstation", "start station", Unit::Metre),
        "verhang" => i("verhang", "slope", Unit::Slope),
        "verhang_min" => i("minimaal verhang", "minimum slope", Unit::Slope),
        "verhang_auto" => i("verhang automatisch", "automatic slope", Unit::YesNo),
        "dekking_van" => i("dekking begin", "cover start", Unit::Metre),
        "dekking_naar" => i("dekking eind", "cover end", Unit::Metre),
        "dekking_berekend" => i("kleinste dekking", "least cover", Unit::Metre),
        "dekking_gelegd" => i("dekking bij het leggen", "cover when laid", Unit::Text),
        "dekking_min" => i("minimale dekking", "minimum cover", Unit::Metre),
        "van" => i("van put", "from manhole", Unit::Text),
        "naar" => i("naar put", "to manhole", Unit::Text),
        "bestaand" => i("bestaand", "existing", Unit::YesNo),
        "referentie" => i("maaiveldbron", "ground level source", Unit::Text),
        "sjabloon" => i("dwarsprofiel", "cross-section template", Unit::Text),
        "oi.height.v1.datum" => i("hoogtereferentie", "height datum", Unit::Text),
        "oi.height.v1.system" => i("hoogtesysteem", "height system", Unit::Text),
        "p.rotation" => i("draaiing", "rotation", Unit::Number),
        "p.scale" => i("schaal", "scale", Unit::Number),
        "p.status" => i("status", "status", Unit::Text),
        _ => i("", "", Unit::Number),
    }
}

fn same_slope(a: &str, b: &str, length: Option<&String>) -> bool {
    let number = |s: &str| s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
    match (number(a), number(b), length.and_then(|l| number(l))) {
        (Some(x), Some(y), Some(length)) => (x - y).abs() * length <= TOLERANCE_M,
        _ => same_value(Unit::Slope, a, b),
    }
}

fn same_value(unit: Unit, a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    let n = |s: &str| s.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
    match unit {
        Unit::Metre | Unit::Level => match (n(a), n(b)) {
            (Some(x), Some(y)) => (x - y).abs() <= TOLERANCE_M + 1e-9,
            _ => a.eq_ignore_ascii_case(b),
        },
        Unit::Mm => match (n(a), n(b)) {
            (Some(x), Some(y)) => x.round() == y.round(),
            _ => a.eq_ignore_ascii_case(b),
        },
        Unit::Mm1 => match (n(a), n(b)) {
            (Some(x), Some(y)) => (x - y).abs() <= 0.05 + 1e-9,
            _ => a.eq_ignore_ascii_case(b),
        },
        Unit::Slope => match (n(a), n(b)) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-6,
            _ => a.eq_ignore_ascii_case(b),
        },
        Unit::Material => {
            let m = |s: &str| crate::civiel::riool::Materiaal::parse(s).map(|m| m.code().to_string()).unwrap_or_else(|| s.to_ascii_uppercase());
            m(a) == m(b)
        }
        Unit::System => {
            let m = |s: &str| crate::civiel::riool::Stelsel::parse(s).map(|m| m.code().to_string()).unwrap_or_else(|| s.to_ascii_uppercase());
            m(a) == m(b)
        }
        Unit::YesNo => a.is_empty() == b.is_empty() && yes(a) == yes(b),
        Unit::Number => match (n(a), n(b)) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
            _ => a.to_lowercase() == b.to_lowercase(),
        },
        Unit::Text => a.to_lowercase() == b.to_lowercase(),
    }
}

fn yes(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "ja" | "yes" | "true" | "1")
}

fn show(unit: Unit, v: &str) -> String {
    let v = v.trim();
    let n = v.replace(',', ".").parse::<f64>().ok().filter(|x| x.is_finite());
    let empty = || tr("leeg", "empty").to_string();
    match (unit, n) {
        (_, _) if v.is_empty() => empty(),
        (Unit::Level, Some(x)) => match crate::lang::current() {
            crate::lang::Lang::Nl => crate::hoogte::nap(x, 2),
            crate::lang::Lang::En => format!("{x:+.2}"),
        },
        (Unit::Metre, Some(x)) => num(x, 2),
        (Unit::Mm, Some(x)) => format!("{x:.0}"),
        (Unit::Mm1, Some(x)) => num(x, 1),
        (Unit::Slope, Some(x)) => num(x * 1000.0, 1),
        (Unit::Material, _) => crate::civiel::riool::Materiaal::parse(v).map(|m| m.label().to_string()).unwrap_or_else(|| v.to_string()),
        (Unit::System, _) => crate::civiel::riool::Stelsel::parse(v).map(|m| m.label().to_string()).unwrap_or_else(|| v.to_string()),
        (Unit::YesNo, _) => if yes(v) { tr("ja", "yes") } else { tr("nee", "no") }.to_string(),
        _ => v.to_string(),
    }
}

fn show_unit(unit: Unit, v: &str) -> String {
    let s = show(unit, v);
    if v.trim().is_empty() {
        return s;
    }
    match unit {
        Unit::Level | Unit::Metre => format!("{s} m"),
        Unit::Mm | Unit::Mm1 => format!("{s} mm"),
        Unit::Slope => format!("{s} ‰"),
        _ => s,
    }
}

pub fn kind_label(kind: &str) -> String {
    let fixed = match kind {
        "riool/put" => Some(tr("put", "manhole")),
        "riool/leiding" => Some(tr("leiding", "pipe")),
        "riool/label" => Some(tr("rioollabels", "sewer labels")),
        "as" => Some(tr("as", "alignment")),
        "ontwerpprofiel" => Some(tr("ontwerpprofiel", "design profile")),
        "lengteprofiel" => Some(tr("lengteprofiel", "long profile")),
        "corridor" => Some("corridor"),
        "terrein" => Some(tr("terrein", "terrain")),
        "bibliotheek" => Some(tr("bibliotheekobject", "library object")),
        "rol/profiel" => Some(tr("profieltekening", "profile drawing")),
        "blad" => Some(tr("blad", "sheet")),
        _ => None,
    };
    if let Some(f) = fixed {
        return f.to_string();
    }
    if let Some(e) = kind.strip_prefix("cad/") {
        return drawn_as(e).to_string();
    }
    kind.rsplit('/').next().unwrap_or(kind).replace('_', " ")
}

fn drawn_as(entity: &str) -> &str {
    match entity {
        "Line" => tr("lijn", "line"),
        "LwPolyline" | "Polyline" | "Polyline2D" | "Polyline3D" => tr("polylijn", "polyline"),
        "Circle" => tr("cirkel", "circle"),
        "Arc" => tr("boog", "arc"),
        "Ellipse" => tr("ellips", "ellipse"),
        "Spline" => "spline",
        "Point" => tr("punt", "point"),
        "Text" | "MText" => tr("tekst", "text"),
        "Insert" => tr("blok", "block"),
        "Hatch" | "Solid" => tr("arcering", "hatch"),
        "Dimension" => tr("maatlijn", "dimension"),
        "Leader" | "MultiLeader" => tr("verwijslijn", "leader"),
        "RasterImage" => tr("beeld", "picture"),
        "Table" => tr("tabel", "table"),
        "Entity" => tr("element", "entity"),
        other => other,
    }
}

fn kind_order(kind: &str) -> u8 {
    match kind {
        "riool/put" => 0,
        "riool/leiding" => 1,
        "as" => 2,
        "ontwerpprofiel" => 3,
        "corridor" => 4,
        "terrein" => 5,
        "bibliotheek" => 6,
        _ => 9,
    }
}

fn natural(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push((std::mem::take(&mut text), digits.parse().unwrap_or(u64::MAX)));
                digits.clear();
            }
            text.push(c.to_ascii_lowercase());
        }
    }
    out.push((text, digits.parse().unwrap_or(0)));
    out
}

struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, b: &[u8]) {
        for x in b {
            self.0 ^= u64::from(*x);
            self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn text(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }
}
