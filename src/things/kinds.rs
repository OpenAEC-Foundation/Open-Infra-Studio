use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};

use super::record::{Layer, Record, Value};
use super::units::Unit;
use crate::gis::crs::XY;
use crate::lang::tr;

const SHIPPED: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/kinds.rs"));
const SUM_TOLERANCE_M: f64 = 0.01;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Point,
    Line,
    Area,
    Surface,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Quantity {
    Length,
    Elevation,
    Area,
    Angle,
    Volume,
    Flow,
    Number,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    Number,
    Text,
    Term,
    Date,
    Table,
}

static METRE: LazyLock<Unit> = LazyLock::new(|| Unit::of("m"));
static SQUARE_METRE: LazyLock<Unit> = LazyLock::new(|| Unit::of("m2"));
static CUBIC_METRE: LazyLock<Unit> = LazyLock::new(|| Unit::of("m3"));
static RADIAN: LazyLock<Unit> = LazyLock::new(|| Unit::of("rad"));
static CUBIC_METRE_PER_SECOND: LazyLock<Unit> = LazyLock::new(|| Unit::of("m3/s"));
static CUBIC_METRE_PER_HOUR: LazyLock<Unit> = LazyLock::new(|| Unit::of("m3/h"));
static WATT: LazyLock<Unit> = LazyLock::new(|| Unit::of("W"));
static ONE: LazyLock<Unit> = LazyLock::new(|| Unit::of("1"));

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LineEnd {
    Start,
    End,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Property {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Quantity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub value_type: Option<ValueType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terms: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub columns: BTreeMap<String, Property>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sum_of: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub times: Option<(String, f64)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub name: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub against: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<LineEnd>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defined: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plausible: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub possible: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least: Option<AtLeast>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AtLeast {
    pub of: String,
    pub times: f64,
    pub power: f64,
    pub ground: BTreeMap<String, String>,
}

impl AtLeast {
    pub fn least(&self, of: f64) -> f64 {
        self.times * of.powf(self.power)
    }
}

pub fn another_kind(one: &str, other: &str) -> bool {
    without_revision(one) != without_revision(other)
}

pub fn with_unit(number: &str, unit: &str) -> String {
    match unit {
        "" => number.to_owned(),
        "°" => format!("{number}°"),
        _ => format!("{number} {unit}"),
    }
}

impl Property {
    pub fn means_the_same_as(&self, other: &Property) -> bool {
        let same_unit = match (&self.unit, &other.unit) {
            (Some(one), Some(another)) => one.means(another),
            (one, another) => one.is_none() && another.is_none(),
        };
        (self.value_type(), self.quantity) == (other.value_type(), other.quantity) && same_unit
    }

    pub fn own_unit(&self) -> &Unit {
        match self.quantity {
            Some(Quantity::Length | Quantity::Elevation) => &METRE,
            Some(Quantity::Area) => &SQUARE_METRE,
            Some(Quantity::Volume) => &CUBIC_METRE,
            Some(Quantity::Angle) => &RADIAN,
            Some(Quantity::Flow) => &CUBIC_METRE_PER_SECOND,
            Some(Quantity::Number) | None => self.unit.as_ref().unwrap_or(&ONE),
        }
    }

    pub fn reads(&self, unit: &Unit) -> bool {
        unit.converts_to(self.own_unit()) || self.unit.is_some() && unit.means(&ONE)
    }

    pub fn from_unit(&self, unit: &Unit, value: f64) -> f64 {
        if unit.converts_to(self.own_unit()) { unit.turned_into(self.own_unit(), value) } else { value }
    }

    pub fn factor_from(&self, unit: &Unit) -> Option<f64> {
        (unit.is_a_size() && self.own_unit().is_a_size()).then(|| self.from_unit(unit, 1.0))
    }

    pub fn in_unit(&self, unit: &Unit, stored: f64) -> f64 {
        self.own_unit().turned_into(unit, stored)
    }

    pub fn adds_up(&self) -> bool {
        self.own_unit().is_a_size() && [&SQUARE_METRE, &CUBIC_METRE, &WATT].iter().any(|unit| self.own_unit().converts_to(unit))
    }

    pub fn units_it_reads(&self) -> String {
        match (self.quantity, &self.unit) {
            (Some(Quantity::Length | Quantity::Elevation), _) => tr("m, cm, mm, km, in, ft, us-ft of een andere lengte-eenheid", "m, cm, mm, km, in, ft, us-ft or another unit of length").into(),
            (Some(Quantity::Area), _) => tr("m2, ha, km2, ft2, acre of een andere oppervlakte-eenheid", "m2, ha, km2, ft2, acre or another unit of area").into(),
            (Some(Quantity::Volume), _) => tr("m3, l, ft3 of een andere inhoudsmaat", "m3, l, ft3 or another unit of volume").into(),
            (Some(Quantity::Angle), _) => "deg, gon, rad".into(),
            (Some(Quantity::Flow), _) => tr("m3/s, m3/h, l/s of een andere eenheid van debiet", "m3/s, m3/h, l/s or another unit of flow").into(),
            (_, Some(unit)) => format!("{unit}, {}", tr("of een eenheid die daarin is om te rekenen", "or a unit that converts to it")),
            (_, None) => tr("1 of %; een getal met een andere eenheid krijgt die eenheid in de soort: \"unit\": \"km/h\"", "1 or %; a number with another unit gets that unit in the kind: \"unit\": \"km/h\"").into(),
        }
    }

    fn carries_over(&self, before: &Property, value: &Value) -> Option<Value> {
        let measured_alike = |quantity: Option<Quantity>| !matches!(quantity, Some(Quantity::Elevation | Quantity::Angle));
        match value {
            Value::Unknown(_) => Some(value.clone()),
            _ if before.means_the_same_as(self) || before.is_words() && self.is_words() => Some(value.clone()),
            Value::Text(date) if before.is_words() && self.value_type() == ValueType::Date => super::moment::iso(date).map(Value::Text),
            Value::Text(_) if before.value_type() == ValueType::Date && self.is_words() => Some(value.clone()),
            Value::Number(n) if measured_alike(before.quantity) && measured_alike(self.quantity) && before.has_a_unit() && self.has_a_unit() && before.own_unit().converts_to(self.own_unit()) => Some(Value::Number(self.from_unit(before.own_unit(), *n))),
            _ => None,
        }
    }

    fn has_a_unit(&self) -> bool {
        self.unit.is_some() || self.quantity.is_some_and(|quantity| quantity != Quantity::Number)
    }

    fn is_words(&self) -> bool {
        matches!(self.value_type(), ValueType::Text | ValueType::Term)
    }

    pub fn told_as(&self) -> String {
        let what = match (self.value_type(), self.quantity) {
            (ValueType::Text, _) => tr("tekst", "text"),
            (ValueType::Term, _) => tr("een woord uit een lijst", "a word from a list"),
            (ValueType::Table, _) => tr("een tabel", "a table"),
            (_, Some(Quantity::Length)) => tr("een lengte", "a length"),
            (_, Some(Quantity::Elevation)) => tr("een hoogte", "an elevation"),
            (_, Some(Quantity::Area)) => tr("een oppervlakte", "an area"),
            (_, Some(Quantity::Volume)) => tr("een inhoud", "a volume"),
            (_, Some(Quantity::Angle)) => tr("een hoek", "an angle"),
            (_, Some(Quantity::Flow)) => tr("een debiet", "a flow"),
            _ => tr("een getal", "a number"),
        };
        match self.unit_for_people() {
            "" => what.to_owned(),
            unit => format!("{what} ({unit})"),
        }
    }

    pub fn tells_a_date(&self) -> bool {
        self.words.iter().flatten().any(|word| word == "date")
    }

    pub fn unit_for_people(&self) -> &str {
        match (self.quantity, &self.unit) {
            (Some(Quantity::Length | Quantity::Elevation), _) => "m",
            (Some(Quantity::Area), _) => "m²",
            (Some(Quantity::Volume), _) => "m³",
            (Some(Quantity::Angle), _) => "°",
            (Some(Quantity::Flow), _) => "m³/h",
            (_, Some(unit)) if !unit.means(&ONE) => unit.text(),
            (Some(Quantity::Number) | None, _) => "",
        }
    }

    pub fn for_people(&self, stored: f64) -> f64 {
        match self.quantity {
            Some(Quantity::Angle) => stored.to_degrees(),
            Some(Quantity::Flow) => self.in_unit(&CUBIC_METRE_PER_HOUR, stored),
            _ => stored,
        }
    }

    pub fn is_more_than_rounding(&self, shown: f64) -> bool {
        const ROUNDING: f64 = 1e-9;
        shown.abs() >= ROUNDING || shown != 0.0 && matches!(self.quantity, Some(Quantity::Number | Quantity::Flow))
    }

    pub fn from_people(&self, given: f64) -> f64 {
        match self.quantity {
            Some(Quantity::Angle) => given.to_radians().rem_euclid(std::f64::consts::TAU),
            Some(Quantity::Flow) => self.from_unit(&CUBIC_METRE_PER_HOUR, given),
            _ => given,
        }
    }

    pub fn value_type(&self) -> ValueType {
        self.value_type.unwrap_or(ValueType::Number)
    }

    pub fn text_name(&self, text: &str, language: &str) -> String {
        match self.value_type() {
            ValueType::Term => self.term_name(text, language),
            ValueType::Date => super::moment::for_people(text, language),
            _ => text.to_string(),
        }
    }

    pub fn term_name(&self, term: &str, language: &str) -> String {
        let of_the_number = || Layer::told(term, language).filter(|_| self.of.is_some()).map(str::to_owned);
        self.names.get(language).or_else(|| self.names.get("en")).and_then(|n| n.get(term)).cloned().or_else(of_the_number).unwrap_or_else(|| term.replace('_', " "))
    }

    pub fn called(&self, id: &str, language: &str) -> String {
        called(&self.name, id, language)
    }

    pub fn groups(&self, id: &str) -> Vec<Vec<String>> {
        groups(&self.words, id)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Role {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub name: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<LineEnd>,
}

impl Role {
    pub fn called(&self, id: &str, language: &str) -> String {
        called(&self.name, id, language)
    }

    pub fn groups(&self, id: &str) -> Vec<Vec<String>> {
        groups(&self.words, id)
    }
}

fn called(names: &BTreeMap<String, String>, id: &str, language: &str) -> String {
    names.get(language).or_else(|| names.get("en")).cloned().unwrap_or_else(|| {
        let text = id.replace('_', " ");
        let mut chars = text.chars();
        chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
    })
}

fn groups(words: &[Vec<String>], id: &str) -> Vec<Vec<String>> {
    if words.is_empty() {
        id.split('_').filter(|p| !p.is_empty()).map(|p| vec![p.to_owned()]).collect()
    } else {
        words.to_vec()
    }
}

pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut last_lower = false;
    for c in text.chars() {
        let folded: String = match c.to_lowercase().next().unwrap_or(c) {
            'à' | 'á' | 'â' | 'ä' | 'å' | 'ã' => "a".into(),
            'è' | 'é' | 'ê' | 'ë' => "e".into(),
            'ì' | 'í' | 'î' | 'ï' => "i".into(),
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' | 'ø' => "o".into(),
            'ù' | 'ú' | 'û' | 'ü' => "u".into(),
            'ç' => "c".into(),
            'ñ' => "n".into(),
            'ł' => "l".into(),
            'ś' => "s".into(),
            'ß' => "ss".into(),
            'æ' => "ae".into(),
            c => c.to_lowercase().collect(),
        };
        let boundary = !c.is_alphanumeric() || (c.is_uppercase() && last_lower);
        if boundary && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.push_str(&folded);
        }
        last_lower = c.is_lowercase();
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn plain_words(words: &[Vec<String>], against: &[String]) -> bool {
    words.iter().all(|g| !g.is_empty()) && words.iter().flatten().chain(against).all(|w| tokens(w) == [w.clone()])
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BindEntity {
    Circle,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub half_of: String,
    pub placeholder: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bind {
    pub entity: BindEntity,
    pub radius: Binding,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "recipe", rename_all = "snake_case", deny_unknown_fields)]
pub enum Plan {
    Label {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<String>,
    },
    Hatch,
    Outline,
    Body,
    Symbol {
        shape: SymbolShape,
        size_mm: SymbolSize,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SymbolShape {
    Circle,
    Square,
    Diamond,
    Triangle,
    Cross,
}

impl SymbolShape {
    pub fn corners(self, at: XY, half: f64) -> Vec<XY> {
        let by: &[XY] = match self {
            SymbolShape::Circle => &[],
            SymbolShape::Square => &[[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]],
            SymbolShape::Diamond => &[[0.0, -1.0], [1.0, 0.0], [0.0, 1.0], [-1.0, 0.0]],
            SymbolShape::Triangle => &[[-1.0, -2.0 / 3.0], [1.0, -2.0 / 3.0], [0.0, 4.0 / 3.0]],
            SymbolShape::Cross => &[[-1.0, 0.0], [1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [0.0, -1.0]],
        };
        by.iter().map(|[x, y]| [at[0] + x * half, at[1] + y * half]).collect()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum SymbolSize {
    Fixed(f64),
    Steps(SizeSteps),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SizeSteps {
    pub by: String,
    pub from: Vec<[f64; 2]>,
    pub otherwise: f64,
}

impl SizeSteps {
    fn size(&self, value: Option<f64>) -> f64 {
        value.and_then(|value| self.from.iter().rev().find(|[from, _]| value >= *from)).map_or(self.otherwise, |[_, size]| *size)
    }
}

pub const ROUND: &str = "round";
pub const SQUARE: &str = "square";
pub const RECTANGULAR: &str = "rectangular";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Footprint {
    Round { diameter: f64 },
    Rectangle { width: f64, length: f64, along: Option<f64> },
}

impl Footprint {
    pub fn across(&self) -> f64 {
        match self {
            Footprint::Round { diameter } => *diameter,
            Footprint::Rectangle { width, .. } => *width,
        }
    }

    pub fn corners(&self, at: [f64; 2], scale: f64) -> Option<Vec<[f64; 2]>> {
        let Footprint::Rectangle { width, length, along } = *self else { return None };
        let (sin, cos) = along.unwrap_or(std::f64::consts::FRAC_PI_2).sin_cos();
        let (l, w) = (length / 2.0 * scale, width / 2.0 * scale);
        let corner = |a: f64, b: f64| [at[0] + a * l * cos - b * w * sin, at[1] + a * l * sin + b * w * cos];
        Some(vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bore {
    shape: String,
    pub width: f64,
    pub height: f64,
}

impl Bore {
    const SHAPES: [&'static str; 5] = [ROUND, "egg", "box", "arch", "ellipse"];

    pub fn new(shape: &str, width: f64, height: f64) -> Bore {
        Bore { shape: shape.into(), width, height }
    }

    fn round(diameter: f64) -> Bore {
        Bore::new(ROUND, diameter, diameter)
    }

    pub fn is_round(&self) -> bool {
        self.shape == ROUND
    }

    pub fn outline(&self) -> Vec<XY> {
        let arc = |[x, y]: XY, [across, high]: XY, from: f64, to: f64| {
            let steps = ((to - from).abs() / 7.5).ceil() as usize;
            (0..=steps).map(move |i| (from + (to - from) * i as f64 / steps as f64).to_radians()).map(move |a| [x + across * a.cos(), y + high * a.sin()]).collect::<Vec<XY>>()
        };
        let half = self.width / 2.0;
        let mut right: Vec<XY> = match self.shape.as_str() {
            "box" => vec![[half, 0.0], [half, self.height]],
            "arch" => {
                let rise = half.min(self.height);
                let mut wall = vec![[half, 0.0]];
                wall.extend(arc([0.0, self.height - rise], [half, rise], 0.0, 90.0));
                wall
            }
            "egg" => {
                let side = 0.6_f64.asin().to_degrees();
                let standard = [arc([0.0, 0.5], [0.5, 0.5], -90.0, -side), arc([-2.0, 2.0], [3.0, 3.0], -side, 0.0), arc([0.0, 2.0], [1.0, 1.0], 0.0, 90.0)];
                standard.concat().into_iter().map(|[x, y]| [x * half, y * self.height / 3.0]).collect()
            }
            _ => arc([0.0, self.height / 2.0], [half, self.height / 2.0], -90.0, 90.0),
        };
        let left: Vec<XY> = right.iter().rev().map(|[x, y]| [-x, *y]).collect();
        right.extend(left);
        let apart = |p: &XY, q: &XY| (p[0] - q[0]).hypot(p[1] - q[1]) > 1e-9 * self.width;
        right.dedup_by(|p, q| !apart(p, q));
        while right.len() > 1 && !apart(&right[0], &right[right.len() - 1]) {
            right.pop();
        }
        right
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "recipe", rename_all = "snake_case", deny_unknown_fields)]
pub enum Section {
    PointVertical {
        top: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bottom: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crown: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Base>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outline: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        length: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rotation: Option<String>,
    },
    AreaExtrusion {
        bottom: String,
        top: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Base>,
    },
    LineCircle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invert: Option<[String; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cover: Option<String>,
        size: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inside: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opening: Option<Opening>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Base>,
    },
    LineBox {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bottom: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        top: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Base>,
    },
    Mark {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        level: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Base>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Opening {
    pub shape: String,
    pub width: String,
    pub height: String,
}

impl Section {
    pub fn body(&self) -> Body {
        match self {
            Section::PointVertical { .. } => Body::PointVertical,
            Section::AreaExtrusion { .. } => Body::AreaExtrusion,
            Section::LineCircle { .. } => Body::LineCircle,
            Section::LineBox { .. } => Body::LineBox,
            Section::Mark { .. } => Body::Mark,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Base {
    ExistingGround,
    UnderExistingGround,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    PointVertical,
    AreaExtrusion,
    LineCircle,
    LineBox,
    Mark,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    Plan,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "rule", rename_all = "snake_case", deny_unknown_fields)]
pub enum Count {
    Count {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        by: Vec<String>,
    },
    Length {
        measure: Measure,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        by: Vec<String>,
    },
    Area {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        by: Vec<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Ifc {
    pub class: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predefined: Option<String>,
    pub body: Body,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pset: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Kind {
    pub kind: String,
    pub revision: u32,
    pub name: BTreeMap<String, String>,
    pub shape: Shape,
    pub properties: BTreeMap<String, Property>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub relations: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind: Option<Bind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<Section>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub count: Vec<Count>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ifc: Option<Ifc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<crate::sources::form::Subject>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, Role>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub geometry_defined: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut_at_area: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text_only: bool,
}

impl Kind {
    pub fn has_a_body(&self) -> bool {
        self.plan.contains(&Plan::Body)
    }

    pub fn is_a_boundary(&self) -> bool {
        self.shape == Shape::Area && self.subject == Some(crate::sources::form::Subject::Admin)
    }
}

pub fn everyday(kind: &str, language: &str) -> impl Iterator<Item = &'static str> {
    let row = include_str!("../../assets/kinds/words.tsv").lines().skip(1).filter_map(|line| {
        let mut cells = line.split('\t');
        Some((cells.next()?, cells.next()?, cells.next()?))
    }).find(|(of, spoken, _)| *of == kind && *spoken == language);
    row.into_iter().flat_map(|(_, _, words)| words.split(';'))
}

pub fn token(text: &str) -> bool {
    !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        && text.as_bytes()[0].is_ascii_lowercase()
}

pub const DATUM: &str = "datum";

pub fn placeholders(template: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut found = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{', '}']) {
        if rest.as_bytes()[open] == b'}' {
            return Err(format!("{template} · {}", tr("losse }", "stray }")));
        }
        let after = &rest[open + 1..];
        let close = after.find('}').ok_or_else(|| format!("{template} · {}", tr("{ zonder }", "{ without }")))?;
        let inner = &after[..close];
        if inner.contains('{') || inner.trim().is_empty() {
            return Err(format!("{template} · {}", tr("lege of geneste {}", "empty or nested {}")));
        }
        let (name, unit) = match inner.split_once(':') {
            Some((name, unit)) => (name.to_owned(), Some(unit.to_owned())),
            None => (inner.to_owned(), None),
        };
        found.push((name, unit));
        rest = &after[close + 1..];
    }
    Ok(found)
}

fn fail(kind: &str, what: impl std::fmt::Display) -> String {
    format!("{kind} · {what}")
}

impl Kind {
    pub fn parse(json: &str) -> Result<Kind, String> {
        let kind: Kind = serde_json::from_str(json).map_err(|e| {
            let wrong = crate::sources::form_file::wrong_in_a_kind(json).unwrap_or_else(|| e.to_string());
            format!("{wrong}\n{}", tr("GIS_FORM_KINDS KIND=new geeft een ingevuld voorbeeld met uitleg.", "GIS_FORM_KINDS KIND=new gives a filled-in example with every key explained."))
        })?;
        kind.validate()?;
        Ok(kind)
    }

    pub fn id(&self) -> String {
        format!("{}@{}", self.kind, self.revision)
    }

    pub fn digest(&self) -> String {
        let mut said = serde_json::to_value(self).unwrap_or_default();
        for named in ["kind", "revision"] {
            said.as_object_mut().map(|said| said.remove(named));
        }
        crate::sources::form_file::digest_as_written(&said)
    }

    pub fn property(&self, name: &str) -> Option<&Property> {
        self.properties.get(name)
    }

    pub fn property_name(&self, name: &str, language: &str) -> String {
        self.property(name).map_or_else(|| called(&BTreeMap::new(), name, language), |p| p.called(name, language))
    }

    pub fn has_a_symbol(&self) -> bool {
        self.plan.iter().any(|recipe| matches!(recipe, Plan::Symbol { .. }))
    }

    pub fn symbol(&self, value: &dyn Fn(&str) -> Value) -> Option<(SymbolShape, f64)> {
        self.plan.iter().find_map(|recipe| match recipe {
            Plan::Symbol { shape, size_mm: SymbolSize::Fixed(size) } => Some((*shape, *size)),
            Plan::Symbol { shape, size_mm: SymbolSize::Steps(steps) } => {
                let told = match value(&steps.by) {
                    Value::Number(n) => Some(self.property(&steps.by).map_or(n, |p| p.for_people(n))),
                    Value::Elevation(e) => Some(e.metres()),
                    _ => None,
                };
                Some((*shape, steps.size(told)))
            }
            _ => None,
        })
    }

    fn check_symbol(&self, size: &SymbolSize) -> Result<(), String> {
        let on_paper = |size: &f64| (0.1..=100.0).contains(size);
        let once = self.plan.iter().filter(|recipe| matches!(recipe, Plan::Symbol { .. })).count() == 1;
        if self.shape != Shape::Point || self.bind.is_some() || self.text_only || !once {
            return Err(fail(&self.id(), tr("Eén symbool per soort, en alleen voor een punt zonder bind en zonder text_only: die tekenen het punt al anders.", "One symbol per kind, and only for a point without bind and without text_only: those already draw the point another way.")));
        }
        let fits = match size {
            SymbolSize::Fixed(size) => on_paper(size),
            SymbolSize::Steps(steps) => {
                let ascending = steps.from.windows(2).all(|pair| pair[0][0] < pair[1][0]);
                let sizes = steps.from.iter().map(|[_, size]| size).chain([&steps.otherwise]).all(on_paper);
                self.quantity(&steps.by).is_some() && !steps.from.is_empty() && steps.from.iter().all(|[from, _]| from.is_finite()) && ascending && sizes
            }
        };
        if !fits {
            return Err(fail(&self.id(), tr("size_mm van een symbool: een maat op papier van 0.1 tot 100 mm, of {\"by\": \"een getal van deze soort\", \"from\": [[3, 2.5], [5, 5]], \"otherwise\": 1.5}: vanaf 3 is het 2.5 mm, vanaf 5 is het 5 mm, en onbekend of daaronder 1.5 mm.", "size_mm of a symbol: a size on paper from 0.1 to 100 mm, or {\"by\": \"a number of this kind\", \"from\": [[3, 2.5], [5, 5]], \"otherwise\": 1.5}: from 3 on it is 2.5 mm, from 5 on 5 mm, and unknown or below that 1.5 mm.")));
        }
        Ok(())
    }

    pub fn holds(&self, name: &str, value: &Value) -> bool {
        match (self.property(name), value) {
            (_, Value::Unknown(_)) => true,
            (Some(p), Value::Text(term)) if p.value_type() == ValueType::Term => p.terms.contains(term),
            (Some(p), Value::Text(date)) if p.value_type() == ValueType::Date => super::moment::iso(date).is_some(),
            (p, _) => p.is_some(),
        }
    }

    pub fn carried(&self, before: Option<&Kind>, name: &str, value: &Value) -> Option<Value> {
        let now = self.property(name)?;
        let carried = match before.and_then(|kind| kind.property(name)) {
            Some(was) => now.carries_over(was, value)?,
            None => value.clone(),
        };
        self.holds(name, &carried).then_some(carried)
    }

    pub fn told_from(&self, before: Option<&Kind>, name: &str, value: &Value) -> Value {
        self.carried(before, name, value).unwrap_or_else(|| value.clone())
    }

    pub fn counts_like(&self, before: &Kind, name: &str) -> bool {
        let Some((now, was)) = self.property(name).zip(before.property(name)) else { return true };
        [now, was].iter().all(|property| property.value_type() != ValueType::Number) || now.carries_over(was, &Value::Number(1.0)).is_some()
    }

    pub fn describes(&self, record: &Record) -> bool {
        record.properties.iter().all(|(name, values)| values.iter().all(|(_, value)| self.holds(name, value)))
            && record.relations.iter().all(|(role, _)| self.relations.contains_key(role))
    }

    fn quantity(&self, name: &str) -> Option<Quantity> {
        self.property(name).and_then(|p| p.quantity)
    }

    fn need(&self, name: &str, allowed: &[Quantity]) -> Result<(), String> {
        match self.quantity(name) {
            Some(q) if allowed.contains(&q) => Ok(()),
            _ => Err(fail(&self.id(), format!("{name} · {} {allowed:?}", tr("verwacht een eigenschap van soort", "expects a property of quantity")))),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        let id = self.id();
        if !token(&self.kind) || self.revision == 0 {
            return Err(fail(&id, tr("Geef kind als kleine letters en revision vanaf 1.", "Give kind in lowercase and revision from 1.")));
        }
        if !self.name.get("en").is_some_and(|n| !n.trim().is_empty()) {
            return Err(fail(&id, tr("Een Engelse naam is verplicht.", "An English name is required.")));
        }
        if self.properties.is_empty() {
            return Err(fail(&id, tr("Een soort heeft eigenschappen.", "A kind has properties.")));
        }
        for (name, property) in &self.properties {
            if !token(name) || name == "status" {
                return Err(fail(&id, format!("{name} · {}", tr("ongeldige eigenschapsnaam", "invalid property name"))));
            }
            self.check_property(name, property, true)?;
        }
        for (role, target) in &self.relations {
            if !token(role) || !token(target) {
                return Err(fail(&id, format!("{role} → {target} · {}", tr("ongeldige relatie", "invalid relation"))));
            }
        }
        for (role, said) in &self.roles {
            if !self.relations.contains_key(role) || !plain_words(&said.words, &[]) {
                return Err(fail(&id, format!("{role} · {}", tr("roles noemt een relatie uit relations, met words als groepen van losse kleine woorden, zoals [[\"end\"], [\"manhole\", \"node\"]]", "roles names a relation from relations, with words as groups of single lowercase words, such as [[\"end\"], [\"manhole\", \"node\"]]"))));
            }
        }
        let undefined = |d: &BTreeMap<String, String>| !d.is_empty() && !d.get("en").is_some_and(|t| !t.trim().is_empty());
        if undefined(&self.geometry_defined) || self.properties.values().any(|p| undefined(&p.defined)) {
            return Err(fail(&id, tr("Een definitie (defined, geometry_defined) heeft een Engelse tekst.", "A definition (defined, geometry_defined) has an English text.")));
        }
        if self.cut_at_area && (self.shape == Shape::Point || self.has_ends()) {
            return Err(fail(&id, tr("Een punt, of een lijn met een begin en een eind, wordt niet afgesneden (cut_at_area).", "A point, or a line with a start and an end, is not cut (cut_at_area).")));
        }
        if self.text_only && (self.shape != Shape::Point || !self.plan.iter().any(|p| matches!(p, Plan::Label { .. }))) {
            return Err(fail(&id, tr("Alleen een punt met een opschrift is enkel tekst (text_only).", "Only a point with a label is text alone (text_only).")));
        }
        if self.has_ends() && self.shape != Shape::Line {
            return Err(fail(&id, tr("Alleen een lijn heeft een begin en een eind (end).", "Only a line has a start and an end (end).")));
        }
        if let Some(bind) = &self.bind {
            if self.shape != Shape::Point {
                return Err(fail(&id, tr("Alleen een punt bindt een cirkel.", "Only a point binds a circle.")));
            }
            self.need(&bind.radius.half_of, &[Quantity::Length])?;
            if !(bind.radius.placeholder.is_finite() && bind.radius.placeholder > 0.0) {
                return Err(fail(&id, tr("placeholder moet groter dan 0 zijn.", "placeholder must be above 0.")));
            }
        }
        for plan in &self.plan {
            if let Plan::Label { text, rotation } = plan {
                self.check_template(text)?;
                if let Some(rotation) = rotation {
                    self.need(rotation, &[Quantity::Angle])?;
                }
            }
            if matches!(plan, Plan::Outline) && !matches!(&self.section, Some(Section::PointVertical { size, outline, .. }) if size.is_some() || outline.is_some()) {
                return Err(fail(&id, tr("outline tekent een punt op ware grootte en heeft daarvoor een maat nodig: \"section\": {\"recipe\": \"point_vertical\", \"top\": \"<hoogte>\", \"size\": \"<lengte>\"}. Wil je alleen een teken op papier, gebruik dan {\"recipe\": \"symbol\", \"shape\": \"circle\", \"size_mm\": 2}.", "outline draws a point at its true size and needs a size for it: \"section\": {\"recipe\": \"point_vertical\", \"top\": \"<elevation>\", \"size\": \"<length>\"}. For a sign on paper only, use {\"recipe\": \"symbol\", \"shape\": \"circle\", \"size_mm\": 2}.")));
            }
            if let Plan::Symbol { size_mm, .. } = plan {
                self.check_symbol(size_mm)?;
            }
            if matches!(plan, Plan::Body) && self.cut_at_area {
                return Err(fail(&id, tr("Een model in 3D wordt niet afgesneden (cut_at_area).", "A model in 3D is not cut (cut_at_area).")));
            }
            if matches!(plan, Plan::Hatch | Plan::Body) && self.shape != Shape::Area {
                return Err(fail(&id, tr("Alleen een vlak krijgt een arcering of een model in 3D.", "Only an area gets a hatch or a model in 3D.")));
            }
        }
        if let Some(section) = &self.section {
            self.check_section(section)?;
        }
        for count in &self.count {
            let by = match count {
                Count::Count { by } => by,
                Count::Length { by, .. } if self.shape == Shape::Line => by,
                Count::Area { by } if self.shape == Shape::Area => by,
                _ => return Err(fail(&id, tr("Deze telregel past niet bij de vorm.", "This count rule does not fit the shape."))),
            };
            for name in by {
                if name != "status" && !self.property(name).is_some_and(|p| p.value_type() != ValueType::Table) {
                    return Err(fail(&id, format!("{name} · {}", tr("onbekende eigenschap in by", "unknown property in by"))));
                }
            }
        }
        if let Some(ifc) = &self.ifc {
            if !ifc.class.starts_with("Ifc") || !ifc.class.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(fail(&id, format!("{} · {}", ifc.class, tr("geen IFC-klasse", "not an IFC class"))));
            }
            if let Some(pset) = &ifc.pset {
                if pset.is_empty() || pset.len() > 64 || !pset.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || pset.starts_with("Pset_") {
                    return Err(fail(&id, format!("{pset} · {}", tr("geen eigen naam voor een eigenschappenset", "not an own name for a property set"))));
                }
            }
            if self.section.as_ref().map(Section::body) != Some(ifc.body) {
                return Err(fail(&id, tr("Het IFC-lichaam volgt de doorsnede van de soort.", "The IFC body follows the kind's section.")));
            }
        }
        Ok(())
    }

    fn check_property(&self, name: &str, property: &Property, top: bool) -> Result<(), String> {
        let id = self.id();
        let at = |what: &str| fail(&id, format!("{name} · {what}"));
        let value_type = property.value_type();
        if property.plausible.is_some_and(|[lo, hi]| property.quantity != Some(Quantity::Length) || !(lo > 0.0 && lo < hi && hi.is_finite())) {
            return Err(at(tr("plausible geldt voor een lengte: [laagste, hoogste] in meters, boven 0.", "plausible is for a length: [lowest, highest] in metres, above 0.")));
        }
        if property.possible.is_some_and(|[lo, hi]| property.quantity != Some(Quantity::Length) || !(lo > 0.0 && lo < hi && hi.is_finite())) {
            return Err(at(tr("possible geldt voor een lengte: [kleinste, grootste] die een echt object kan hebben, in meters, boven 0, zoals \"possible\": [0.05, 5]. Weet je het niet, laat possible dan weg.", "possible is for a length: [smallest, largest] a real object can have, in metres, above 0, such as \"possible\": [0.05, 5]. If you do not know, leave possible out.")));
        }
        if property.quantity.is_some() != (value_type == ValueType::Number) {
            return Err(at(tr("Een getal heeft een soort (quantity); tekst, term en tabel niet.", "A number has a quantity; text, term and table do not.")));
        }
        if property.unit.is_some() && property.quantity != Some(Quantity::Number) {
            return Err(at(tr("unit hoort alleen bij quantity number; de andere hebben hun eigen eenheid.", "unit goes only with quantity number; the others have their own unit.")));
        }
        if property.unit.as_ref().is_some_and(|unit| unit.text().trim().is_empty()) {
            return Err(at(tr("unit is leeg; schrijf de eenheid, of laat unit weg voor een getal zonder eenheid.", "unit is empty; write the unit, or leave unit out for a number without one.")));
        }
        if (value_type == ValueType::Term) != !property.terms.is_empty() {
            return Err(at(tr("Een term heeft een lijst terms; andere eigenschappen niet.", "A term has a list of terms; other properties do not.")));
        }
        let unique: BTreeSet<&String> = property.terms.iter().collect();
        if unique.len() != property.terms.len() || !property.terms.iter().all(|t| token(t)) {
            return Err(at(tr("terms: unieke kleine woorden.", "terms: unique lowercase words.")));
        }
        if property.names.values().flat_map(|n| n.keys()).any(|t| !unique.contains(t)) {
            return Err(at(tr("names noemt alleen termen uit terms.", "names only names terms from terms.")));
        }
        if !plain_words(&property.words, &property.against) {
            return Err(at(tr("words is een lijst van groepen, zoals \"words\": [[\"mag\", \"magnitude\"]], against een lijst, zoals \"against\": [\"updated\"]; elk woord los, in kleine letters zonder accenten.", "words is a list of groups, such as \"words\": [[\"mag\", \"magnitude\"]], against a list, such as \"against\": [\"updated\"]; each word by itself, in lowercase without accents.")));
        }
        if (value_type == ValueType::Table) != (top && !property.columns.is_empty()) {
            return Err(at(tr("Alleen een tabel heeft kolommen, en een tabel zit niet in een tabel.", "Only a table has columns, and no table is inside a table.")));
        }
        for (column, inner) in &property.columns {
            if !token(column) {
                return Err(at(tr("ongeldige kolomnaam", "invalid column name")));
            }
            self.check_property(&format!("{name}.{column}"), inner, false)?;
        }
        if !property.sum_of.is_empty() {
            let [a, b] = property.sum_of.as_slice() else {
                return Err(at(tr("sum_of telt precies twee eigenschappen op.", "sum_of adds exactly two properties.")));
            };
            let quantities = (property.quantity, self.quantity(a), self.quantity(b));
            use Quantity::{Elevation, Length};
            let fits = matches!(quantities,
                (Some(Elevation), Some(Elevation), Some(Length)) | (Some(Elevation), Some(Length), Some(Elevation))
                | (Some(Length), Some(Length), Some(Length)));
            if a == b || a == name || b == name || !top || !fits {
                return Err(at(tr("sum_of: een hoogte is een hoogte plus een lengte, een lengte twee lengtes.",
                    "sum_of: an elevation is an elevation plus a length, a length two lengths.")));
            }
        }
        if let Some(rule) = &property.at_least {
            let lengths = property.quantity == Some(Quantity::Length) && self.quantity(&rule.of) == Some(Quantity::Length);
            let numbers = [rule.times, rule.power].iter().all(|n| n.is_finite() && *n > 0.0);
            if rule.of == name || !top || !lengths || !numbers || rule.ground.get("en").is_none_or(|g| g.trim().is_empty()) {
                return Err(at(tr("at_least: een lengte is minstens times × (een andere lengte)^power, met de grond ervoor in ground.", "at_least: a length is at least times × (another length)^power, with its ground in ground.")));
            }
        }
        if let Some(of) = &property.of {
            if !top || self.quantity(of).is_none() {
                return Err(at(tr("of: een datum of een status hoort bij een getal van dit objecttype.", "of: a date or a status belongs to a number of this kind.")));
            }
        }
        if let Some((of, by)) = &property.times {
            let lengths = property.quantity == Some(Quantity::Length) && self.quantity(of) == Some(Quantity::Length);
            if of == name || !top || !lengths || !by.is_finite() || *by <= 0.0 {
                return Err(at(tr("times: een lengte is een andere lengte maal een vast getal groter dan 0.", "times: a length is another length times a fixed number above 0.")));
            }
        }
        Ok(())
    }

    fn check_template(&self, text: &str) -> Result<(), String> {
        for (name, unit) in placeholders(text).map_err(|e| fail(&self.id(), e))? {
            let Some(property) = self.property(&name) else {
                if name == "status" && unit.is_none() {
                    continue;
                }
                return Err(fail(&self.id(), format!("{{{name}}} · {}", tr("onbekende eigenschap", "unknown property"))));
            };
            if let Some(unit) = unit {
                let fits = if unit == DATUM {
                    property.quantity == Some(Quantity::Elevation)
                } else {
                    property.quantity.is_some() && property.own_unit().converts_to(&Unit::of(&unit))
                };
                if !fits {
                    return Err(fail(&self.id(), format!("{{{name}:{unit}}} · {}", tr("eenheid past niet", "unit does not fit"))));
                }
            }
        }
        Ok(())
    }

    fn check_section(&self, section: &Section) -> Result<(), String> {
        use Quantity::{Elevation, Length};
        let under = |base: &Option<Base>| *base == Some(Base::UnderExistingGround);
        let shape = match section {
            Section::PointVertical { top, bottom, crown, size, base, outline, width, length, rotation } => {
                self.need(top, &[Length, Elevation])?;
                if let Some(rotation) = rotation {
                    self.need(rotation, &[Quantity::Angle])?;
                }
                if let Some(outline) = outline {
                    let shapes = self.property(outline).filter(|p| p.value_type() == ValueType::Term).map(|p| &p.terms);
                    if !shapes.is_some_and(|t| t.iter().all(|t| [ROUND, SQUARE, RECTANGULAR].contains(&t.as_str()))) || width.is_none() {
                        return Err(fail(&self.id(), tr("outline noemt een eigenschap met \"type\": \"term\" en terms uit round, square, rectangular, en er is een width.", "outline names a property with \"type\": \"term\" and terms from round, square, rectangular, and there is a width.")));
                    }
                }
                for name in [bottom, crown, size, width, length].into_iter().flatten() {
                    self.need(name, if Some(name) == bottom.as_ref() { &[Elevation] } else { &[Length] })?;
                }
                if under(base) {
                    self.rises(bottom.as_deref(), top)?;
                }
                Some(Shape::Point)
            }
            Section::AreaExtrusion { bottom, top, base } => {
                self.need(bottom, &[Elevation])?;
                self.need(top, &[Elevation])?;
                if under(base) {
                    self.rises(Some(bottom), top)?;
                }
                Some(Shape::Area)
            }
            Section::LineCircle { invert, cover, size, inside, opening, base } => {
                match (invert, cover) {
                    (Some(pair), None) => {
                        self.along(pair)?;
                    }
                    (None, Some(cover)) if *base == Some(Base::ExistingGround) => self.need(cover, &[Length])?,
                    _ => return Err(fail(&self.id(), tr("line_circle: invert, of cover met base existing_ground.", "line_circle: invert, or cover with base existing_ground."))),
                }
                for name in std::iter::once(size).chain(inside) {
                    self.need(name, &[Length])?;
                }
                if let Some(Opening { shape, width, height }) = opening {
                    let shapes = self.property(shape).filter(|p| p.value_type() == ValueType::Term).map(|p| &p.terms);
                    if !shapes.is_some_and(|t| t.iter().all(|t| Bore::SHAPES.contains(&t.as_str()))) {
                        return Err(fail(&self.id(), format!("opening · {} {}", tr("shape is een term uit", "shape is a term of"), Bore::SHAPES.join(", "))));
                    }
                    self.need(width, &[Length])?;
                    self.need(height, &[Length])?;
                }
                Some(Shape::Line)
            }
            Section::LineBox { bottom, top, height, width, base } => {
                if bottom.len() > 2 || top.len() > 2 || under(base) || (bottom.is_empty() && top.is_empty() && height.is_none() && width.is_none()) {
                    return Err(fail(&self.id(), tr("line_box: bottom en top noemen één of twee hoogtes (begin, eind); er is iets te tekenen; base alleen existing_ground.", "line_box: bottom and top name one or two elevations (start, end); there is something to draw; base only existing_ground.")));
                }
                for names in [bottom, top] {
                    match names.as_slice() {
                        [one] => self.need(one, &[Elevation])?,
                        pair => self.along(pair)?,
                    }
                }
                for name in [height, width].into_iter().flatten() {
                    self.need(name, &[Length])?;
                }
                Some(Shape::Line)
            }
            Section::Mark { level, base } => {
                if let Some(level) = level {
                    self.need(level, &[Elevation])?;
                }
                if under(base) {
                    return Err(fail(&self.id(), tr("mark: base alleen existing_ground.", "mark: base only existing_ground.")));
                }
                None
            }
        };
        if shape.is_some_and(|s| s != self.shape) {
            return Err(fail(&self.id(), tr("De doorsnede past niet bij de vorm.", "The section does not fit the shape.")));
        }
        Ok(())
    }

    fn along(&self, pair: &[String]) -> Result<(), String> {
        let unmarked = pair.iter().all(|name| self.end_of(name).is_none());
        for (name, end) in pair.iter().zip([LineEnd::Start, LineEnd::End]) {
            self.need(name, &[Quantity::Elevation])?;
            if !unmarked && self.end_of(name) != Some(end) {
                return Err(fail(&self.id(), format!("{name} · {}", tr("een paar hoogtes langs een lijn noemt een eigenschap met end: start en een met end: end", "a pair of levels along a line names a property with end: start and one with end: end"))));
            }
        }
        Ok(())
    }

    pub fn has_ends(&self) -> bool {
        self.properties.values().any(|p| p.end.is_some()) || self.roles.values().any(|r| r.end.is_some())
    }

    pub fn end_of(&self, property: &str) -> Option<LineEnd> {
        self.property(property).and_then(|p| p.end)
    }

    pub fn role_end(&self, role: &str) -> Option<LineEnd> {
        self.roles.get(role).and_then(|r| r.end)
    }

    fn rises(&self, bottom: Option<&str>, top: &str) -> Result<(), String> {
        let summed = bottom.is_some_and(|b| self.sums().any(|(sum, x, y)| sum == top && (x == b || y == b)));
        if summed && self.quantity(top) == Some(Quantity::Elevation) {
            return Ok(());
        }
        Err(fail(&self.id(), tr("under_existing_ground: de bovenkant is de onderkant plus een lengte (sum_of), zodat de onderkant onder het maaiveld te vinden is.", "under_existing_ground: the top is the bottom plus a length (sum_of), so the bottom can be found below the ground.")))
    }

    pub fn sums(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.properties.iter().filter_map(|(name, p)| match p.sum_of.as_slice() {
            [a, b] => Some((name.as_str(), a.as_str(), b.as_str())),
            _ => None,
        })
    }

    pub fn footprint(&self, value: &dyn Fn(&str) -> crate::things::record::Value) -> Option<Footprint> {
        let Some(Section::PointVertical { size, outline, width, length, rotation, .. }) = &self.section else { return None };
        let along = rotation.as_deref().and_then(|r| value(r).number()).map(|(v, _)| v).filter(|v| v.is_finite());
        let metres = |n: &Option<String>| n.as_deref().and_then(|n| value(n).number()).map(|(v, _)| v).filter(|v| v.is_finite() && *v > 0.0);
        let shape = outline.as_deref().and_then(|o| match value(o) {
            crate::things::record::Value::Text(t) => Some(t),
            _ => None,
        });
        match shape.as_deref() {
            Some(ROUND) => metres(size).or(metres(width)).map(|diameter| Footprint::Round { diameter }),
            Some(SQUARE) => metres(width).or(metres(length)).map(|side| Footprint::Rectangle { width: side, length: metres(length).unwrap_or(side), along }),
            Some(RECTANGULAR) => metres(width).zip(metres(length)).map(|(width, length)| Footprint::Rectangle { width, length, along }),
            _ => metres(size).map(|diameter| Footprint::Round { diameter }),
        }
    }

    pub fn sizes_by(&self, name: &str) -> bool {
        matches!(&self.section, Some(Section::LineCircle { size, .. }) if size == name)
    }

    pub fn bore(&self, value: &dyn Fn(&str) -> crate::things::record::Value) -> Result<Bore, String> {
        let Some(Section::LineCircle { size, inside, opening, .. }) = &self.section else { return Err(String::new()) };
        let metres = |n: &String| value(n).number().map(|(v, _)| v).filter(|v| v.is_finite() && *v > 0.0);
        let round = || inside.as_ref().and_then(metres).or_else(|| metres(size)).map(Bore::round);
        let Some(Opening { shape, width, height }) = opening else { return round().ok_or_else(|| size.clone()) };
        let (across, high) = (metres(width), metres(height));
        match value(shape) {
            crate::things::record::Value::Text(t) if t == ROUND => round().or(across.map(Bore::round)).or(high.map(Bore::round)).ok_or_else(|| size.clone()),
            crate::things::record::Value::Text(shape) => Ok(Bore { shape, width: across.ok_or_else(|| width.clone())?, height: high.ok_or_else(|| height.clone())? }),
            _ => match (round(), across.or(high)) {
                (Some(bore), _) => Ok(bore),
                (None, Some(_)) => Err(shape.clone()),
                (None, None) => Err(size.clone()),
            },
        }
    }

    pub fn scaled_together<'a>(&'a self, name: &'a str) -> Vec<&'a str> {
        let mut together = vec![name];
        for (scaled, p) in &self.properties {
            match &p.times {
                Some((of, _)) if of == name => together.push(scaled),
                Some((of, _)) if scaled == name => together.push(of),
                _ => {}
            }
        }
        together
    }

    pub fn consistent(&self, sum: f64, a: f64, b: f64) -> bool {
        (sum - (a + b)).abs() <= SUM_TOLERANCE_M
    }

    pub fn resolve(&self, name: &str, known: &dyn Fn(&str) -> Option<(f64, Option<crate::datum::Datum>)>) -> Option<(f64, Option<crate::datum::Datum>)> {
        if let Some(value) = known(name) {
            return Some(value);
        }
        let elevation = |n: &str| self.quantity(n) == Some(Quantity::Elevation);
        for (scaled, p) in &self.properties {
            let Some((of, by)) = &p.times else { continue };
            let found = if name == scaled {
                known(of).map(|(v, _)| (v * by, None))
            } else if name == of {
                known(scaled).map(|(v, _)| (v / by, None))
            } else {
                None
            };
            if found.is_some() {
                return found;
            }
        }
        for (sum, a, b) in self.sums() {
            let found = if name == sum {
                known(a).zip(known(b)).map(|((va, da), (vb, db))| (va + vb, if elevation(a) { da } else if elevation(b) { db } else { None }))
            } else if name == a || name == b {
                let other = if name == a { b } else { a };
                known(sum).zip(known(other)).and_then(|((vs, ds), (vo, dov))| match (elevation(name), elevation(other)) {
                    (true, false) => Some((vs - vo, ds)),
                    (false, true) => (ds.is_some() && ds == dov).then_some((vs - vo, None)),
                    _ => Some((vs - vo, None)),
                })
            } else {
                None
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Program,
    BesideTheForm,
    Drawing,
}

#[derive(Clone, Debug, PartialEq)]
struct Known {
    kind: Arc<Kind>,
    place: Place,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kinds(Vec<Known>, BTreeSet<String>);

pub fn without_revision(kind: &str) -> &str {
    kind.split('@').next().unwrap_or(kind)
}

fn compiled_in() -> Result<Kinds, String> {
    let mut kinds = Vec::new();
    for (file, json) in SHIPPED {
        let kind = Kind::parse(json).map_err(|e| format!("{file} · {e}"))?;
        if *file != format!("{}.json", kind.id()) {
            return Err(format!("{file} · {} {}.json", tr("heet", "must be named"), kind.id()));
        }
        kinds.push(kind);
    }
    Kinds::default().with(kinds)
}

static OF_THE_PROGRAM: LazyLock<Result<Kinds, String>> = LazyLock::new(compiled_in);

impl Kinds {
    pub fn shipped() -> Result<Kinds, String> {
        OF_THE_PROGRAM.clone()
    }

    pub fn ships(kind: &Kind) -> bool {
        OF_THE_PROGRAM.as_ref().is_ok_and(|shipped| shipped.get(&kind.id()) == Some(kind))
    }

    pub fn with(mut self, more: Vec<Kind>) -> Result<Kinds, String> {
        for kind in more {
            self.add(kind)?;
        }
        Ok(self)
    }

    pub fn add(&mut self, kind: Kind) -> Result<(), String> {
        kind.validate()?;
        if self.another_meaning_of(&kind).is_some() {
            return Err(format!("{} · {}", kind.id(), tr("een revisie verandert nooit; geef een nieuwe revisie", "a revision never changes; give a new revision")));
        }
        if self.get(&kind.id()).is_none() {
            self.0.push(Known { kind: Arc::new(kind), place: Place::Program });
        }
        Ok(())
    }

    pub fn beneath(mut self, first: Kinds) -> Kinds {
        self.0.retain(|known| first.get(&known.kind.id()).is_none() && !first.1.contains(&known.kind.id()));
        self.0.extend(first.0);
        self.1.extend(first.1);
        self
    }

    pub fn with_unreadable(mut self, ids: impl IntoIterator<Item = String>) -> Kinds {
        self.1.extend(ids);
        self
    }

    pub fn cannot_read(&self, id: &str) -> bool {
        self.1.contains(id)
    }

    pub fn unreadable_revisions<'a>(&'a self, name: &'a str) -> impl Iterator<Item = u32> + 'a {
        self.1.iter().filter_map(|id| id.split_once('@')).filter(move |(kind, _)| *kind == name).map(|(_, revision)| revision.parse().unwrap_or_default())
    }

    pub fn newest_telling<'a>(&'a self, kind: &'a Kind, property: &str) -> &'a Kind {
        self.iter().filter(|other| other.kind == kind.kind && other.property(property).is_some()).max_by_key(|other| other.revision).unwrap_or(kind)
    }

    fn at(mut self, place: Place) -> Kinds {
        self.0.iter_mut().for_each(|known| known.place = place);
        self
    }

    pub fn beside_the_form(self) -> Kinds {
        self.at(Place::BesideTheForm)
    }

    pub fn of_the_drawing(self) -> Kinds {
        self.at(Place::Drawing)
    }

    pub fn in_the_drawing(&self) -> impl Iterator<Item = &Kind> {
        self.0.iter().filter(|known| known.place == Place::Drawing).map(|known| known.kind.as_ref())
    }

    pub fn stored_in_the_drawing<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Kind> {
        self.in_the_drawing().filter(move |known| known.kind == kind)
    }

    pub fn only<'a>(&self, references: impl IntoIterator<Item = &'a str>) -> Kinds {
        let mut named = Kinds::default();
        for known in references.into_iter().filter_map(|reference| self.found(reference)) {
            if named.get(&known.kind.id()).is_none() {
                named.0.push(Known { place: Place::Program, ..known.clone() });
            }
        }
        named
    }

    pub fn another_meaning_of(&self, kind: &Kind) -> Option<&Kind> {
        self.get(&kind.id()).filter(|known| *known != kind)
    }

    pub fn ids(&self) -> Vec<String> {
        self.iter().map(|k| k.kind.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
    }

    fn found(&self, reference: &str) -> Option<&Known> {
        match reference.split_once('@') {
            Some((kind, revision)) => self.0.iter().find(|k| k.kind.kind == kind && revision.parse() == Ok(k.kind.revision)),
            None => self.0.iter().filter(|k| k.kind.kind == reference).max_by_key(|k| (k.place == Place::BesideTheForm, k.kind.revision)),
        }
    }

    pub fn get(&self, reference: &str) -> Option<&Kind> {
        self.found(reference).map(|known| known.kind.as_ref())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Kind> {
        self.0.iter().map(|known| known.kind.as_ref())
    }
}
