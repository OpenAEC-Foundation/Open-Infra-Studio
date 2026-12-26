pub mod ifc;
pub mod plan;
pub mod quantity;
pub mod section;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use crate::bridge;
use crate::gis::crs::XY;
use crate::identity::Identities;
use crate::lang::tr;
use crate::localisation::Region;
use crate::nlcs::{self, Element, LayerSpec};
use crate::things::copies;
use crate::things::ground::Ground;
use crate::things::journal::Named;
use crate::things::kinds::{self, Kinds};
use crate::things::place::VIEW_PATH;
use crate::things::record::{self, counting, Lies, Read, Record, Status, Value};
use crate::things::shape::{Geometry, Ring};

const TABLE: &str = include_str!("../../../assets/kinds/layers.tsv");

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crown {
    radius: f64,
    pub half_height: f64,
}

impl Crown {
    fn new(diameter: f64, tree_height: f64) -> Self {
        Self { radius: diameter / 2.0, half_height: diameter.min(0.7 * tree_height) / 2.0 }
    }

    pub fn profile(self) -> Vec<XY> {
        (0..=24).map(|i| {
            let angle = std::f64::consts::PI * i as f64 / 24.0;
            let x = if i == 0 || i == 24 { 0.0 } else { self.radius * angle.sin() };
            [x, -self.half_height * angle.cos()]
        }).collect()
    }

    fn outline(self, centre: XY, scale: f64) -> Vec<XY> {
        let half = self.profile();
        half.iter().copied()
            .chain(half[1..half.len() - 1].iter().rev().map(|&[x, y]| [-x, y]))
            .map(|[x, y]| [centre[0] + scale * x, centre[1] + y])
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Standard {
    Nlcs,
    Neutral,
}

impl Standard {
    pub fn of(region: Region) -> Standard {
        if region == Region::Netherlands { Standard::Nlcs } else { Standard::Neutral }
    }

    fn code(self) -> &'static str {
        match self {
            Standard::Nlcs => "nlcs",
            Standard::Neutral => "neutral",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Shape,
    Label,
    Hatch,
    Section,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Frame,
    Cut,
    Table,
    Ground,
}

impl Sheet {
    fn code(self) -> &'static str {
        match self {
            Sheet::Frame => "frame",
            Sheet::Cut => "cut",
            Sheet::Table => "table",
            Sheet::Ground => "ground",
        }
    }
}

impl View {
    fn code(self) -> &'static str {
        match self {
            View::Shape => "shape",
            View::Label => "label",
            View::Hatch => "hatch",
            View::Section => "section",
        }
    }

    fn element(self) -> Element {
        match self {
            View::Shape | View::Section => Element::G,
            View::Label => Element::T,
            View::Hatch => Element::A,
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            View::Shape | View::Section => "",
            View::Label => "-TEXT",
            View::Hatch => "-HATCH",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub status: Status,
    pub lies: Option<Lies>,
}

impl State {
    pub fn of(r: &Record) -> State {
        State { status: counting(&r.status).unwrap_or(Status::Unknown), lies: counting(&r.lies) }
    }

    pub fn under_the_street(self, kind: &str) -> bool {
        self.lies == Some(Lies::Under) && !buried(kind)
    }
}

pub(crate) fn height_of(r: &Record) -> (Option<Lies>, Option<String>) {
    (State::of(r).lies, r.origin.as_ref().and_then(|o| o.height_order.clone()))
}

pub fn buried(kind: &str) -> bool {
    let name = kind.split('@').next().unwrap_or(kind);
    rows().iter().any(|r| r.view == "buried" && r.kind == name)
}

struct Row {
    standard: String,
    kind: String,
    when: Option<(String, String)>,
    view: String,
    layer: String,
    paper: Option<f64>,
    color: Option<u8>,
    lineweight: Option<f64>,
    linetype: String,
}

fn rows() -> &'static [Row] {
    static ROWS: std::sync::OnceLock<Vec<Row>> = std::sync::OnceLock::new();
    ROWS.get_or_init(|| {
        TABLE
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                let at = |i: usize| c.get(i).map(|s| s.trim()).unwrap_or("");
                Row {
                    standard: at(0).into(),
                    kind: at(1).into(),
                    when: at(2).split_once('=').map(|(p, t)| (p.into(), t.into())).or_else(|| (!at(2).is_empty()).then(|| ("status".into(), at(2).into()))),
                    view: at(3).into(),
                    layer: at(4).into(),
                    paper: at(5).parse().ok(),
                    color: at(6).parse().ok(),
                    lineweight: at(7).parse().ok(),
                    linetype: at(8).into(),
                }
            })
            .collect()
    })
}

#[derive(Clone, Debug)]
pub struct Look {
    pub layer: LayerSpec,
    pub paper: f64,
    pub listed: bool,
    pub linetype: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Looks {
    pub standard: Standard,
    pub scale: f64,
    pub unit_factor: f64,
    pub language: &'static str,
    pub dotted: bool,
}

impl Looks {
    pub fn new(region: Region, scale: f64, unit_factor: f64) -> Looks {
        let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
        Looks { standard: Standard::of(region), scale, unit_factor, language, dotted: super::follow::keeps_the_dotted_layer() }
    }

    pub fn paper(&self, mm: f64) -> f64 {
        mm * self.scale / 1000.0 * self.unit_factor
    }

    fn status_row(&self, status: Status) -> Option<&'static Row> {
        let word = serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        rows().iter().find(|r| r.standard == self.standard.code() && r.view == "status" && r.when.as_ref().is_some_and(|(_, t)| *t == word))
    }

    fn status(&self, status: Status) -> (String, Option<String>) {
        if self.dotted && self.standard == Standard::Neutral && status == Status::Unknown {
            return (DOTTED.into(), None);
        }
        match self.status_row(status) {
            Some(r) => (r.layer.clone(), Some(r.linetype.clone()).filter(|l| !l.is_empty())),
            None => (serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_uppercase)).unwrap_or_default(), None),
        }
    }

    fn word(&self, kind: &str, property: &str, term: &str) -> Option<&'static str> {
        rows().iter().find(|r| r.standard == self.standard.code() && r.view == "word" && (r.kind == kind || r.kind == "*") && r.when.as_ref().is_some_and(|(p, t)| p == property && t == term)).map(|r| r.layer.as_str())
    }

    fn layer_name(&self, kind: &str, template: &str, said: &dyn Fn(&str) -> Option<Value>) -> Option<String> {
        if !template.contains('{') {
            return Some(template.to_owned());
        }
        let mut name = template.to_owned();
        for (property, unit) in kinds::placeholders(template).ok()? {
            let (mark, text) = match (said(&property)?, unit.as_deref()) {
                (Value::Text(term), None) => (format!("{{{property}}}"), self.word(kind, &property, &term)?.to_owned()),
                (Value::Number(metres), Some("mm")) => (format!("{{{property}:mm}}"), format!("{:.0}", metres * 1000.0)),
                _ => return None,
            };
            name = name.replace(&mark, &text);
        }
        let known = self.standard != Standard::Nlcs || name.split_once('/').is_some_and(|(group, object)| nlcs::object_by_name(group, object).is_some());
        known.then_some(name)
    }

    pub fn look(&self, kind: &str, view: View, state: State, said: &dyn Fn(&str) -> Option<Value>) -> Look {
        let name = kind.split('@').next().unwrap_or(kind);
        let (status, under) = (state.status, state.under_the_street(name));
        let dashed = under && matches!(view, View::Shape | View::Section);
        let find = |v: View| rows().iter()
            .filter(|r| r.standard == self.standard.code() && r.kind == name && r.view == v.code())
            .filter(|r| r.when.as_ref().is_none_or(|(p, t)| matches!(said(p), Some(Value::Text(found)) if found == *t)))
            .find_map(|r| self.layer_name(name, &r.layer, said).map(|layer| (r, layer)));
        let shape = find(View::Shape);
        let own = find(view);
        let layer = own.iter().chain(&shape).map(|(_, layer)| layer.as_str()).find(|layer| !layer.is_empty());
        let row = own.as_ref().or(shape.as_ref()).map(|(r, _)| *r);
        let (code, status_linetype) = self.status(status);
        let paper = row.and_then(|r| r.paper).unwrap_or(if view == View::Hatch { 2.5 } else { 1.8 });
        let nlcs_object = layer.filter(|_| self.standard == Standard::Nlcs).and_then(|l| l.split_once('/')).and_then(|(g, o)| nlcs::object_by_name(g, o));
        if let (Some(object), Some(status)) = (nlcs_object, nlcs::Status::from_code(&code)) {
            let discipline = crate::basisdata::NlcsOptions::default().discipline;
            let mut layer = nlcs::layer(object, status, &discipline, nlcs::element_for(object, view.element()));
            if under {
                layer = nlcs::under_ground(layer);
            }
            return Look { layer, paper, listed: true, linetype: status_linetype };
        }
        let base = layer.filter(|_| self.standard == Standard::Neutral).map_or_else(|| name.to_uppercase(), str::to_owned);
        let readable_on_a_fill = under && view == View::Label;
        let color = row.filter(|_| !readable_on_a_fill).and_then(|r| r.color).unwrap_or(7);
        let drawn = self.status_row(status).filter(|_| matches!(view, View::Shape | View::Section));
        let linetype = dashed.then(|| UNDER_GROUND.to_owned()).or_else(|| drawn.map(|r| r.linetype.clone()).filter(|l| !l.is_empty())).or_else(|| row.map(|r| r.linetype.clone()).filter(|l| !l.is_empty())).unwrap_or_else(|| "CONTINUOUS".into());
        let lineweight = drawn.and_then(|r| r.lineweight).or_else(|| row.and_then(|r| r.lineweight));
        Look {
            layer: LayerSpec {
                name: format!("{base}{}-{code}{}", if under { "-UNDER" } else { "" }, view.suffix()),
                color,
                rgb: nlcs::color_rgb(color),
                true_color: None,
                lineweight: lineweight.map(|mm| (mm * 100.0).round() as i16),
                linetype,
                object_id: 0,
            },
            paper,
            listed: row.is_some() && (self.standard == Standard::Neutral || nlcs_object.is_some()),
            linetype: None,
        }
    }

    pub fn gives(&self, kind: &str, said: &dyn Fn(&str) -> Option<Value>, layer: &str) -> bool {
        on_the_dotted_layer(layer)
            || [Standard::Nlcs, Standard::Neutral].into_iter().any(|standard| {
                let looks = Looks { standard, ..*self };
                Status::ALL.into_iter().any(|status| [None, Some(Lies::Under)].into_iter().any(|lies| looks.look(kind, View::Shape, State { status, lies }, said).layer.name.eq_ignore_ascii_case(layer)))
            })
    }

    pub fn sheet(&self, sheet: Sheet, text: bool) -> Look {
        let row = rows().iter().find(|r| r.standard == self.standard.code() && r.kind == "*" && r.view == sheet.code());
        let paper = row.and_then(|r| r.paper).unwrap_or(2.0);
        let nlcs_object = row.filter(|_| self.standard == Standard::Nlcs).and_then(|r| r.layer.split_once('/')).and_then(|(g, o)| nlcs::object_by_name(g, o));
        if let Some(object) = nlcs_object {
            let discipline = crate::basisdata::NlcsOptions::default().discipline;
            return Look { layer: nlcs::layer(object, nlcs::Status::B, &discipline, if text { Element::T } else { Element::G }), paper, listed: true, linetype: None };
        }
        let color = row.and_then(|r| r.color).unwrap_or(7);
        Look {
            layer: LayerSpec {
                name: row.filter(|_| self.standard == Standard::Neutral).map_or_else(|| sheet.code().to_uppercase(), |r| r.layer.clone()),
                color,
                rgb: nlcs::color_rgb(color),
                true_color: None,
                lineweight: row.and_then(|r| r.lineweight).map(|mm| (mm * 100.0).round() as i16),
                linetype: row.map(|r| r.linetype.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| "CONTINUOUS".into()),
                object_id: 0,
            },
            paper,
            listed: row.is_some(),
            linetype: None,
        }
    }

    pub fn feet(&self) -> bool {
        (self.unit_factor * 0.3048 - 1.0).abs() < 1e-3
    }

    pub fn length_unit(&self) -> &'static str {
        if self.feet() { "ft" } else { "m" }
    }

    pub fn from_metres(&self, metres: f64) -> f64 {
        if self.feet() { metres / 0.3048 } else { metres }
    }

    pub fn status_word(&self, status: Status) -> &'static str {
        status_word(status, self.language)
    }

    pub fn lies_apart(&self, lies: Option<Lies>) -> &'static str {
        match lies {
            None => self.words("ligging niet vermeld", "position not stated"),
            lies => lies_word(lies, self.language),
        }
    }

    pub fn words(&self, nl: &'static str, en: &'static str) -> &'static str {
        if self.language == "nl" { nl } else { en }
    }

    pub fn kind_name(&self, kind: &crate::things::kinds::Kind) -> String {
        kind.name.get(self.language).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone())
    }
}

const DOTTED: &str = "UNKN";

pub fn view_on_the_dotted_layer(layer: &str) -> Option<View> {
    let name = layer.to_ascii_uppercase();
    let (subject, view) = [View::Label, View::Hatch].into_iter().find_map(|view| Some((name.strip_suffix(view.suffix())?, view))).unwrap_or((&name, View::Shape));
    subject.strip_suffix(DOTTED)?.ends_with('-').then_some(view)
}

pub fn on_the_dotted_layer(layer: &str) -> bool {
    view_on_the_dotted_layer(layer).is_some()
}

pub fn status_word(status: Status, language: &str) -> &'static str {
    let (nl, en) = match status {
        Status::Existing => ("bestaand", "existing"),
        Status::Planned => ("nieuw", "planned"),
        Status::UnderConstruction => ("in aanbouw", "under construction"),
        Status::Removed => ("te verwijderen", "to be removed"),
        Status::Disused => ("buiten gebruik", "out of use"),
        Status::Temporary => ("tijdelijk", "temporary"),
        Status::Unknown => ("niet vermeld", "not stated"),
    };
    if language == "nl" { nl } else { en }
}

pub fn lies_word(lies: Option<Lies>, language: &str) -> &'static str {
    let (nl, en) = match lies {
        Some(Lies::OnGround) => ("op maaiveld", "on the ground"),
        Some(Lies::Under) => ("onder maaiveld", "under ground"),
        Some(Lies::Above) => ("boven maaiveld", "above ground"),
        None => ("niet vermeld", "not stated"),
    };
    if language == "nl" { nl } else { en }
}

pub fn silent_about_ground(kind: &str, r: &Record) -> bool {
    r.lies.is_empty() && !buried(kind)
}

pub fn without_level(lies: Lies, language: &str) -> String {
    let (nl, en) = match lies {
        Lies::OnGround => ("op maaiveld", "on the ground"),
        Lies::Under => ("ligt onder maaiveld, hoe diep is onbekend", "lies under ground, how deep is unknown"),
        Lies::Above => ("ligt boven maaiveld, hoe hoog is onbekend", "lies above ground, how high is unknown"),
    };
    if language == "nl" { nl } else { en }.to_owned()
}

pub fn off_the_ground_left_out(n: usize, language: &str) -> String {
    match (language, n) {
        ("nl", 1) => "1 object ligt niet op maaiveld en heeft geen bekende hoogte; het is niet getekend".into(),
        ("nl", n) => format!("{n} objecten liggen niet op maaiveld en hebben geen bekende hoogte; ze zijn niet getekend"),
        (_, 1) => "1 object is not on the ground and has no known level; it is not drawn".into(),
        (_, n) => format!("{n} objects are not on the ground and have no known level; they are not drawn"),
    }
}

pub fn at_ground_unstated(n: usize, language: &str) -> String {
    match (language, n) {
        ("nl", 1) => "Van 1 object is niet vermeld of het op maaiveld ligt; het staat op maaiveldhoogte".into(),
        ("nl", n) => format!("Van {n} objecten is niet vermeld of ze op maaiveld liggen; ze staan op maaiveldhoogte"),
        (_, 1) => "1 object does not say whether it lies on the ground; it is shown at ground height".into(),
        (_, n) => format!("{n} objects do not say whether they lie on the ground; they are shown at ground height"),
    }
}

pub fn fixed(value: f64, decimals: usize, language: &str) -> String {
    let text = format!("{:.decimals$}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let (group, point) = if language == "en" { (',', '.') } else { ('.', ',') };
    let digits: Vec<char> = whole.chars().collect();
    let mut out = String::new();
    for (i, c) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(group);
        }
        out.push(*c);
    }
    if !fraction.is_empty() {
        out.push(point);
        out.push_str(fraction);
    }
    let zero = value.abs() < 0.5 * 10f64.powi(-(decimals as i32));
    if value < 0.0 && !zero { format!("-{out}") } else { out }
}

pub fn level(value: f64, language: &str) -> String {
    let text = fixed(value, 2, language);
    if text.starts_with('-') { text } else { format!("+{text}") }
}

pub const DISUSED: &str = "DISUSED";
const UNDER_GROUND: &str = "OI-UNDER";

pub fn linetype_pattern(name: &str) -> Option<Vec<f64>> {
    name.eq_ignore_ascii_case(DISUSED).then(|| vec![2.0, -1.5])
}

pub fn number(value: f64, language: &str) -> String {
    let decimals = match value.abs() {
        a if a >= 100.0 => 0,
        a if a >= 10.0 => 1,
        _ => 2,
    };
    let mut text = format!("{value:.decimals$}");
    if text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if text == "-0" {
        text = "0".into();
    }
    if language == "en" { text } else { text.replace('.', ",") }
}

#[derive(Clone)]
pub struct Shown {
    pub id: Uuid,
    pub stored: Uuid,
    pub record: Record,
    pub geometry: Geometry,
    pub length: f64,
    pub area: f64,
}

impl Shown {
    pub fn point(&self) -> XY {
        let first = match &self.geometry {
            Geometry::Point(p) => Some([p[0], p[1]]),
            Geometry::Lines(lines) => lines.iter().flatten().next().map(|p| [p[0], p[1]]),
            Geometry::Areas(polygons) => polygons.iter().flatten().flatten().next().copied(),
        };
        first.unwrap_or_default()
    }
}

pub fn things(doc: &CadDocument) -> Vec<Shown> {
    counted(doc).into_iter().map(|(_, s)| s).collect()
}

pub fn counted(doc: &CadDocument) -> Vec<(Uuid, Shown)> {
    let ids = Identities::read(doc, Uuid::nil());
    let mut groups: BTreeMap<Uuid, (Uuid, Vec<(u32, Option<Ring>, &EntityType)>)> = BTreeMap::new();
    for e in doc.entities() {
        if crate::identity::view_of(e).is_some() || !record::carried_by(e) {
            continue;
        }
        let id = ids.get(e.common().handle);
        let group = groups.entry(id.object).or_insert_with(|| (crate::identity::stored_id(e).unwrap_or(id.object), Vec::new()));
        group.1.push((id.part, crate::identity::ring_of(e), e));
    }
    groups.into_iter().filter_map(|(id, (base, mut parts))| Some((base, shown(id, &mut parts)?))).collect()
}

pub(super) fn fractions(parts: &[Vec<XY>]) -> Vec<Vec<f64>> {
    let length = |a: &XY, b: &XY| (b[0] - a[0]).hypot(b[1] - a[1]);
    let total: f64 = parts.iter().flat_map(|part| part.windows(2)).map(|w| length(&w[0], &w[1])).sum();
    let mut run = 0.0;
    parts.iter().map(|part| {
        part.iter().enumerate().map(|(i, p)| {
            if i > 0 {
                run += length(&part[i - 1], p);
            }
            if total > 0.0 { run / total } else { 0.0 }
        }).collect()
    }).collect()
}

pub(super) fn shown(id: Uuid, parts: &mut [(u32, Option<Ring>, &EntityType)]) -> Option<Shown> {
    let record = parts.iter().find_map(|(_, _, e)| match record::of(e)? {
        Read::Thing(r) => Some(r),
        _ => None,
    })?;
    parts.sort_by_key(|(part, ..)| *part);
    let (length, area) = amounts(parts);
    let stored = parts.first().and_then(|(.., e)| crate::identity::stored_id(e)).unwrap_or(id);
    Some(Shown { id, stored, record, geometry: geometry(parts)?, length, area })
}

pub(super) fn amounts(parts: &[(u32, Option<Ring>, &EntityType)]) -> (f64, f64) {
    let outers: Vec<u32> = parts.iter().filter(|(_, ring, _)| *ring == Some(Ring::Outer)).map(|(part, ..)| *part).collect();
    let (mut length, mut area) = (0.0, 0.0);
    for (_, ring, e) in parts.iter() {
        let (l, a, _) = crate::hoeveelheden::measure(e);
        match ring {
            Some(Ring::Outer) => area += a,
            Some(Ring::Hole(of)) if outers.contains(of) => area -= a,
            None if matches!(e, EntityType::Line(_) | EntityType::LwPolyline(_)) => length += l,
            _ => {}
        }
    }
    (length, area)
}

fn geometry(parts: &[(u32, Option<Ring>, &EntityType)]) -> Option<Geometry> {
    let mut lines = Vec::new();
    let mut outers: BTreeMap<u32, Vec<Vec<XY>>> = BTreeMap::new();
    let mut holes = Vec::new();
    for (part, ring, e) in parts {
        match (e, ring) {
            (EntityType::Circle(c), _) => return Some(Geometry::Point([c.center.x, c.center.y, c.center.z])),
            (EntityType::Point(p), _) => return Some(Geometry::Point([p.location.x, p.location.y, p.location.z])),
            (EntityType::Line(l), None) => lines.push(vec![[l.start.x, l.start.y, l.start.z], [l.end.x, l.end.y, l.end.z]]),
            (EntityType::LwPolyline(p), None) => lines.push(p.vertices.iter().map(|v| [v.location.x, v.location.y, p.elevation]).collect()),
            (EntityType::LwPolyline(p), Some(Ring::Outer)) => {
                outers.insert(*part, vec![p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect()]);
            }
            (EntityType::LwPolyline(p), Some(Ring::Hole(of))) => holes.push((*of, p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect())),
            _ => {}
        }
    }
    for (of, ring) in holes {
        if let Some(rings) = outers.get_mut(&of) {
            rings.push(ring);
        }
    }
    if !outers.is_empty() {
        return Some(Geometry::Areas(outers.into_values().collect()));
    }
    (!lines.is_empty()).then_some(Geometry::Lines(lines))
}

pub fn drawing(fresh: Vec<EntityType>) -> Result<CadDocument, String> {
    let mut doc = bridge::view().ok_or_else(|| tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared view of the drawing is unavailable").to_string())?;
    for e in fresh {
        match doc.get_entity_mut(e.common().handle) {
            Some(old) => *old = e,
            None => bridge::adopt(&mut doc, e),
        }
    }
    Ok(doc)
}

#[derive(Clone, Debug)]
pub struct Stored {
    pub id: Uuid,
    pub what: String,
    pub frozen: bool,
    pub spec: Json,
}

impl Stored {
    pub fn name(&self) -> String {
        self.id.simple().to_string().to_uppercase()
    }

    fn entries(&self) -> Vec<XRecordEntry> {
        let text = self.spec.to_string();
        let chars: Vec<char> = text.chars().collect();
        let mut entries = vec![XRecordEntry::string(1, self.what.clone()), XRecordEntry::new(290, XRecordValue::Bool(self.frozen))];
        entries.extend(chars.chunks(250).map(|c| XRecordEntry::string(1, c.iter().collect::<String>())));
        entries
    }

    fn read(name: &str, entries: &[XRecordEntry]) -> Option<Stored> {
        let what = entries.first()?.value.as_string()?.to_string();
        let frozen = entries.get(1).and_then(|e| e.value.as_bool()).unwrap_or(false);
        let text: String = entries.iter().skip(2).filter_map(|e| e.value.as_string()).collect();
        Some(Stored { id: Uuid::parse_str(name).ok()?, what, frozen, spec: serde_json::from_str(&text).ok()? })
    }

    pub fn store(&self) -> Result<(), String> {
        bridge::xrecords_write(&VIEW_PATH.iter().map(|s| s.to_string()).collect::<Vec<_>>(), vec![(self.name(), self.entries())])
    }

    pub fn shows(&self, kind: &str) -> bool {
        let name = kind.split('@').next().unwrap_or(kind);
        self.spec["kinds"].as_array().is_none_or(|k| k.is_empty() || k.iter().any(|k| k.as_str().is_some_and(|k| k.split('@').next() == Some(name))))
    }
}

pub fn stored() -> Result<Vec<Stored>, String> {
    Ok(listed(&bridge::xrecords_list(&VIEW_PATH.iter().map(|s| s.to_string()).collect::<Vec<_>>())?))
}

pub fn listed(records: &[(String, Vec<XRecordEntry>)]) -> Vec<Stored> {
    records.iter().filter_map(|(name, e)| Stored::read(name, e)).filter(|s| s.what == section::WHAT || s.what == quantity::WHAT).collect()
}

pub fn find(id: &str) -> Result<Stored, String> {
    let all = stored()?;
    let wanted = id.trim().to_ascii_lowercase();
    all.into_iter()
        .find(|s| s.id.simple().to_string() == wanted.replace('-', "") || s.spec["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&wanted)))
        .ok_or_else(|| format!("{id} · {}", tr("geen doorsnede of hoeveelhedenstaat met deze naam", "no section or quantity table by this name")))
}

pub fn drawn_by(doc: &CadDocument, view: Uuid) -> Vec<Handle> {
    doc.entities().filter(|e| crate::identity::view_record_of(e) == Some(view)).map(|e| e.common().handle).collect()
}

pub struct Drawn {
    pub entities: Vec<(LayerSpec, EntityType)>,
    pub report: Json,
    pub things: Vec<Uuid>,
}

#[derive(Default)]
pub struct Levels {
    pub marked: HashSet<Uuid>,
    pub ground: u64,
}

pub fn tag(mut e: EntityType, thing: Uuid, what: &str, view: Uuid) -> EntityType {
    e.common_mut().extended_data.add_record(crate::identity::thing_view(thing, what, view));
    e
}

fn facts(told: impl IntoIterator<Item = String>) -> u64 {
    told.into_iter().fold(0, |all, one| all.wrapping_add(crate::identity::hash(&one)))
}

pub(super) type ViewPrint = (u64, u64, String);

pub(super) fn view_print(e: &EntityType) -> ViewPrint {
    (bridge::geometry_print(e), crate::identity::print(e), e.common().layer.to_ascii_uppercase())
}

fn unchanged<'a>(before: impl IntoIterator<Item = &'a EntityType>, drawn: &Drawn) -> bool {
    let mut before: Vec<_> = before.into_iter().map(view_print).collect();
    let mut after: Vec<_> = drawn.entities.iter().map(|(_, e)| view_print(e)).collect();
    before.sort();
    after.sort();
    !before.is_empty() && before == after
}

fn put(view: Uuid, doc: &CadDocument, drawn: Drawn, label: &str) -> Result<Json, String> {
    let old = drawn_by(doc, view);
    super::follow::met_here(view, &drawn.things);
    if unchanged(old.iter().filter_map(|h| doc.get_entity(*h)), &drawn) {
        let mut report = drawn.report;
        report["view"] = json!(view.simple().to_string().to_uppercase());
        report["entities"] = json!(old.iter().map(|h| crate::things::reconcile::handle_text(*h)).collect::<Vec<_>>());
        report["removed"] = json!(0);
        report["unchanged"] = json!(true);
        return Ok(report);
    }
    bridge::remove_views(label, &old)?;
    let mut layers: BTreeMap<String, LayerSpec> = BTreeMap::new();
    let mut entities = Vec::with_capacity(drawn.entities.len());
    for (layer, e) in drawn.entities {
        layers.entry(layer.name.clone()).or_insert(layer);
        entities.push(e);
    }
    for spec in layers.values() {
        if spec.object_id != 0 {
            bridge::ensure_nlcs_layer(spec);
        } else {
            bridge::ensure_styled_layer(spec);
        }
    }
    let handles = bridge::add_entities_handles(label, entities.clone())?;
    super::follow::views_written(&old, &mut entities, &handles);
    let mut report = drawn.report;
    report["view"] = json!(view.simple().to_string().to_uppercase());
    report["entities"] = json!(handles.iter().map(|h| crate::things::reconcile::handle_text(*h)).collect::<Vec<_>>());
    report["removed"] = json!(old.len());
    Ok(report)
}

pub fn looks(scale: f64) -> Result<Looks, String> {
    let target = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let region = bridge::site().map_or(crate::localisation::Region::International, |s| s.region);
    Ok(Looks::new(region, scale, target.unit_factor))
}

pub fn ground(doc: &CadDocument) -> Result<Option<Ground>, String> {
    Ground::read(doc, bridge::target().map_or(1.0, |t| t.unit_factor))
}

pub fn draw(view: &Stored, doc: &CadDocument, kinds: &Kinds) -> Result<Drawn, String> {
    let shown = things(doc);
    match view.what.as_str() {
        section::WHAT => section::draw(view, &shown, kinds, ground(doc)?.as_ref()),
        _ => quantity::draw(view, &shown, kinds, &marked(view, doc, &shown, kinds)),
    }
}

fn marked(view: &Stored, doc: &CadDocument, shown: &[Shown], kinds: &Kinds) -> Levels {
    if !quantity::needs_levels(view, kinds) {
        return Levels::default();
    }
    let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
    Levels { marked: crate::things::levels::conflicts(doc, shown, kinds, unit_factor).into_keys().collect(), ground: crate::things::ground::print(doc.entities()) }
}

pub fn show(view: &Stored, fresh: Vec<EntityType>) -> Result<Json, String> {
    let doc = drawing(fresh)?;
    let kinds = copies::kinds()?;
    let drawn = draw(view, &doc, &kinds)?;
    view.store()?;
    put(view.id, &doc, drawn, tr("Open Infra: weergave", "Open Infra: view"))
}

#[derive(Default)]
pub struct Redraw {
    pub views: usize,
    pub reports: Vec<Json>,
    pub update: Vec<EntityType>,
    pub remove: Vec<Handle>,
    pub add: Vec<EntityType>,
    pub layers: Vec<LayerSpec>,
}

pub fn replace<'a>(view: &Stored, before: impl IntoIterator<Item = &'a EntityType>, drawn: Drawn, out: &mut Redraw) {
    let mut existing = HashMap::new();
    for e in before {
        existing.entry(view_print(e)).or_insert_with(VecDeque::new).push_back(e);
    }
    let changed: Vec<_> = drawn.entities.into_iter().filter(|(_, e)| existing.get_mut(&view_print(e)).and_then(VecDeque::pop_front).is_none()).collect();
    let mut left: Vec<_> = existing.into_values().flatten().collect();
    if changed.is_empty() && left.is_empty() {
        return;
    }
    let slot = |e: &EntityType| (crate::identity::view_of(e), std::mem::discriminant(e), plan::spot(e).map(|p| p.map(f64::to_bits)));
    let mut reusable = HashMap::new();
    left.sort_by_key(|e| std::cmp::Reverse(e.common().handle));
    for e in left {
        reusable.entry(slot(e)).or_insert_with(Vec::new).push(e);
    }
    let mut unplaced = Vec::new();
    for (layer, made) in changed {
        match reusable.get_mut(&slot(&made)).and_then(Vec::pop) {
            Some(old) => reuse(layer, made, old, out),
            None => unplaced.push((layer, made)),
        }
    }
    let role = |e: &EntityType| (crate::identity::view_of(e), std::mem::discriminant(e));
    let mut moved: HashMap<_, Vec<&EntityType>> = HashMap::new();
    let mut rest: Vec<&EntityType> = reusable.into_values().flatten().collect();
    rest.sort_by_key(|e| std::cmp::Reverse(e.common().handle));
    for e in rest {
        moved.entry(role(e)).or_default().push(e);
    }
    for (layer, made) in unplaced {
        match moved.get_mut(&role(&made)).and_then(Vec::pop) {
            Some(old) => reuse(layer, made, old, out),
            None => {
                out.layers.push(layer);
                out.add.push(made);
            }
        }
    }
    let removed = out.remove.len();
    out.remove.extend(moved.into_values().flatten().map(|e| e.common().handle));
    out.views += 1;
    let mut report = drawn.report;
    report["view"] = json!(view.name());
    report["removed"] = json!(out.remove.len() - removed);
    out.reports.push(report);
}

fn reuse(layer: LayerSpec, made: EntityType, old: &EntityType, out: &mut Redraw) {
    if !old.common().layer.eq_ignore_ascii_case(&made.common().layer) {
        out.layers.push(layer);
    }
    out.update.push(plan::dressed(&made, old));
}

fn extent(shown: &[Shown]) -> Option<[f64; 4]> {
    let mut e = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut grow = |x: f64, y: f64| e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
    for s in shown {
        match &s.geometry {
            Geometry::Point(p) => grow(p[0], p[1]),
            Geometry::Lines(lines) => lines.iter().flatten().for_each(|p| grow(p[0], p[1])),
            Geometry::Areas(polygons) => polygons.iter().flatten().flatten().for_each(|p| grow(p[0], p[1])),
        }
    }
    e[0].is_finite().then_some(e)
}

fn clear_area(shown: &[Shown], also: &[XY]) -> [f64; 4] {
    let mut area = extent(shown).unwrap_or([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY]);
    let map = bridge::site().zip(bridge::target()).map(|(s, t)| s.drawing_rect(t.unit_factor));
    for p in also.iter().copied().chain(map.into_iter().flat_map(|r| [[r[0], r[1]], [r[2], r[3]]])) {
        area = [area[0].min(p[0]), area[1].min(p[1]), area[2].max(p[0]), area[3].max(p[1])];
    }
    if area[0].is_finite() { area } else { [0.0; 4] }
}

fn crosses_nothing(shown: &[Shown], ground: Option<&Ground>) -> String {
    let nothing = if ground.is_some_and(|g| g.datum.is_none()) {
        tr("De snijlijn raakt geen object, en het maaiveld in de tekening noemt geen peil.", "The cut line crosses no thing, and the ground in the drawing names no height datum.")
    } else {
        tr("De snijlijn raakt geen object en geen maaiveld.", "The cut line crosses no thing and no ground.")
    };
    let Some([x0, y0, x1, y1]) = extent(shown) else { return nothing.into() };
    let ([x0, y0], [x1, y1]) = (bridge::from_drawing([x0, y0]), bridge::from_drawing([x1, y1]));
    let there = crate::lang::tr_format!(
        "De objecten liggen in {} tussen X {:.1} en {:.1} en tussen Y {:.1} en {:.1}.",
        "The things lie in {} between X {:.1} and {:.1} and between Y {:.1} and {:.1}.",
        bridge::site().map_or_else(|| tr("de tekening", "the drawing").into(), |s| s.crs), x0, x1, y0, y1
    );
    format!("{nothing} {there}")
}

pub fn create_section(mut spec: section::Spec, fit: bool) -> Result<Json, String> {
    let existing = stored()?;
    if spec.name.is_empty() {
        let taken: Vec<String> = existing.iter().filter(|v| v.what == section::WHAT).filter_map(|v| v.spec["name"].as_str().map(str::to_string)).collect();
        spec.name = ('A'..='Z').map(String::from).find(|n| !taken.contains(n)).unwrap_or_else(|| format!("S{}", taken.len() + 1));
    }
    let doc = drawing(Vec::new())?;
    let kinds = copies::kinds()?;
    let shown = things(&doc);
    let ground = ground(&doc)?;
    let ground = ground.as_ref();
    let id = Uuid::new_v4();
    if fit {
        let view = Stored { id, what: section::WHAT.into(), frozen: false, spec: spec.json() };
        let r = section::draw(&view, &shown, &kinds, ground)?.report;
        let unit = r["unit_factor"].as_f64().unwrap_or(1.0);
        let (length, height) = (r["length"].as_f64().unwrap_or(0.0) / unit, r["ztop"].as_f64().unwrap_or(0.0) - r["zref"].as_f64().unwrap_or(0.0));
        spec.scale = section::fitting_scale(length, height);
    }
    if spec.at.is_none() {
        let mut view = Stored { id, what: section::WHAT.into(), frozen: false, spec: spec.json() };
        let first = section::draw(&view, &shown, &kinds, ground)?;
        let r = &first.report;
        let (left, bottom, top) = (r["left"].as_f64().unwrap_or(0.0), r["bottom"].as_f64().unwrap_or(0.0), r["top"].as_f64().unwrap_or(0.0));
        let size = [r["size"][0].as_f64().unwrap_or(1.0), top - bottom];
        let area = clear_area(&shown, &spec.line);
        let gap = looks(spec.scale)?.paper(15.0);
        let spot = bridge::layout_spot("onder", size, area, gap);
        spec.at = Some([spot[0] - left, spot[1] - bottom]);
        view.spec = spec.json();
    }
    let view = Stored { id, what: section::WHAT.into(), frozen: false, spec: spec.json() };
    let drawn = section::draw(&view, &shown, &kinds, ground)?;
    if ["/drawn", "/listed", "/ground/runs"].iter().all(|part| drawn.report.pointer(part).and_then(Json::as_array).is_none_or(Vec::is_empty)) {
        return Err(crosses_nothing(&shown, ground));
    }
    view.store()?;
    let mut report = put(id, &doc, drawn, tr("Open Infra: doorsnede", "Open Infra: section"))?;
    report["name"] = view.spec["name"].clone();
    Ok(report)
}

pub fn create_quantities(kinds_wanted: Vec<String>, at: Option<XY>, scale: f64, csv: Option<std::path::PathBuf>) -> Result<Json, String> {
    let doc = drawing(Vec::new())?;
    let kinds = copies::kinds()?;
    let (bases, shown): (Vec<_>, Vec<_>) = counted(&doc).into_iter().unzip();
    let id = Uuid::new_v4();
    let taken = stored()?.iter().filter(|v| v.what == quantity::WHAT).count();
    let spec = json!({"name": format!("Q{}", taken + 1), "kinds": kinds_wanted, "scale": scale});
    let mut view = Stored { id, what: quantity::WHAT.into(), frozen: false, spec };
    let marked = marked(&view, &doc, &shown, &kinds);
    let (rows, style) = quantity::prepare(&view, &shown, &kinds, &marked, &crate::things::place::placed_in(), true)?;
    let at = match at {
        Some(at) => at,
        None => {
            let looks = looks(scale)?;
            let first = quantity::layout(&view, &rows, &looks, &[]);
            let size = [first.report["size"][0].as_f64().unwrap_or(1.0), first.report["size"][1].as_f64().unwrap_or(1.0)];
            let area = clear_area(&shown, &[]);
            let spot = bridge::layout_spot("rechts", size, area, looks.paper(15.0));
            [spot[0], spot[1] + size[1] - looks.paper(8.0)]
        }
    };
    view.spec["at"] = json!(at);
    let drawn = quantity::complete(&view, &rows, &style);
    view.store()?;
    crate::things::follow::recounted(bases.into_iter().zip(shown).collect());
    let mut report = put(id, &doc, drawn, tr("Open Infra: hoeveelheden", "Open Infra: quantities"))?;
    let path = csv.unwrap_or_else(|| bridge::beside_drawing(tr("hoeveelhedenstaat.csv", "quantity-table.csv")));
    let written = crate::output::write(&path, quantity::csv(&rows.entries, &style))?;
    report["csv"] = json!(written.display().to_string());
    report["name"] = view.spec["name"].clone();
    Ok(report)
}

pub fn redraw(which: Option<&str>) -> Result<Vec<Json>, String> {
    let views = match which {
        Some(id) => vec![find(id)?],
        None => stored()?.into_iter().filter(|v| !v.frozen).collect(),
    };
    let doc = drawing(Vec::new())?;
    let known = copies::kinds()?;
    let mut out = Vec::new();
    for view in views {
        if view.frozen {
            return Err(format!("{} · {}", view.spec["name"].as_str().unwrap_or(""), tr("is bevroren; ontdooi de weergave eerst", "is frozen; unfreeze the view first")));
        }
        let drawn = draw(&view, &doc, &known)?;
        out.push(put(view.id, &doc, drawn, tr("Open Infra: weergave bijwerken", "Open Infra: update view"))?);
        if view.what == quantity::WHAT {
            crate::things::follow::recounted(counted(&doc));
        }
    }
    Ok(out)
}

pub fn with_frozen((name, mut entries): Named, frozen: bool) -> Named {
    if let Some(e) = entries.get_mut(1) {
        e.value = XRecordValue::Bool(frozen);
    }
    (name, entries)
}

pub fn set_frozen(views: Vec<Named>, frozen: bool) -> Result<(), String> {
    let path: Vec<String> = VIEW_PATH.iter().map(|s| s.to_string()).collect();
    bridge::xrecords_write(&path, views.into_iter().map(|v| with_frozen(v, frozen)).collect())?;
    if frozen {
        crate::things::follow::forget_here();
    } else {
        crate::things::follow::thaw();
    }
    Ok(())
}

fn freeze_plan(frozen: bool) -> Result<Json, String> {
    let path: Vec<String> = VIEW_PATH.iter().map(|s| s.to_string()).collect();
    for (name, entries) in bridge::xrecords_list(&path)? {
        if entries.first().and_then(|e| e.value.as_string()) != Some("plan") {
            continue;
        }
        set_frozen(vec![(name.clone(), entries)], frozen)?;
        return Ok(json!({"view": name, "name": "plan", "frozen": frozen}));
    }
    Err(tr("deze tekening heeft nog geen plattegrond van objecten", "this drawing has no plan of things yet").into())
}

pub fn is_plan(id: &str) -> bool {
    id.eq_ignore_ascii_case("plan") || id.eq_ignore_ascii_case("plattegrond")
}

pub fn freeze(id: &str, frozen: bool) -> Result<Json, String> {
    if is_plan(id) {
        return freeze_plan(frozen);
    }
    let view = find(id)?;
    set_frozen(vec![(view.name(), view.entries())], frozen)?;
    Ok(json!({"view": view.name(), "name": view.spec["name"], "frozen": frozen}))
}
