use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::{FRAC_PI_2, PI};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::datum::epsg;
use crate::datum::Datum;
use crate::gis::crs;
use crate::lang::tr;
use crate::sources::reader::ReadFrom;
use crate::sources::{apart, own_file};
use crate::sources::techniques::located::patterned;
use crate::things::moment::{self, DateFrom};
use crate::things::units::fifteen_digits;
use crate::things::record::{Reason, Status};
use crate::things::kinds::{self, Kind, Kinds, Property, Quantity, Shape, ValueType};
use crate::things::units::Unit;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Buildings,
    Parcels,
    Roads,
    Water,
    Rail,
    Utilities,
    Vegetation,
    Height,
    Aerial,
    Basemap,
    Subsurface,
    Survey,
    Zoning,
    Protected,
    Admin,
    Structures,
    Landcover,
}

impl Subject {
    pub fn draws_lines_of_law(self) -> bool {
        matches!(self, Subject::Parcels | Subject::Zoning | Subject::Protected | Subject::Admin)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Allowed {
    Yes,
    No,
    #[default]
    Unclear,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    pub read: Vec<String>,
    pub commercial: Allowed,
    pub automated: Allowed,
    pub copies: Allowed,
    pub public_sample: Allowed,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applies: Vec<Evidence>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub evidence: BTreeMap<String, Evidence>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<Limit>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub name: BTreeMap<String, String>,
    pub evidence: Evidence,
}

impl Limit {
    fn says(&self) -> String {
        let name = tr("nl", "en");
        said_by_owner(self.name.get(name).or_else(|| self.name.get("en")).map_or("", String::as_str), &self.evidence)
    }
}

fn said_by_owner(limit: &str, evidence: &Evidence) -> String {
    let address = if let Some(Place::Page(url)) = evidence.place() { format!(": {url}") } else { String::new() };
    format!("{limit}, {}{address}", tr("zegt de eigenaar", "says the owner"))
}

impl Terms {
    pub const ASKED: [&'static str; 4] = ["commercial", "automated", "copies", "public_sample"];
    pub const APPLIES: &'static str = "applies";

    pub fn answer(&self, asked: &str) -> Allowed {
        match asked {
            "commercial" => self.commercial,
            "automated" => self.automated,
            "copies" => self.copies,
            "public_sample" => self.public_sample,
            _ => Allowed::Unclear,
        }
    }

    pub fn granted_in_general(&self) -> bool {
        self.commercial == Allowed::Yes && self.copies == Allowed::Yes
    }

    pub fn doubted(&self) -> Vec<&'static str> {
        let commercial = (self.commercial == Allowed::Unclear).then_some(tr("betaald gebruik", "paid use"));
        let automated = (self.automated == Allowed::No || (self.automated == Allowed::Unclear && !self.granted_in_general())).then_some(tr("automatisch lezen", "automated reading"));
        commercial.into_iter().chain(automated).collect()
    }

    pub fn limits_said(&self) -> Vec<String> {
        let paid = (self.commercial == Allowed::No).then(|| self.evidence.get("commercial")).flatten()
            .map(|e| said_by_owner(tr("Niet voor commercieel gebruik", "Not for commercial use"), e));
        paid.into_iter().chain(self.limits.iter().map(Limit::says)).collect()
    }

    pub fn said(&self) -> String {
        Self::ASKED.iter().map(|a| format!("{a} {}", serde_json::to_value(self.answer(a)).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default())).collect::<Vec<_>>().join(", ")
    }

    pub fn unclear(&self) -> Vec<&'static str> {
        let unshown = self.applies.is_empty().then_some(Self::APPLIES);
        unshown.into_iter().chain(Self::ASKED.into_iter().filter(|a| self.answer(a) == Allowed::Unclear)).collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeyIn {
    Query,
    Header,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Updated {
    pub at: String,
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub name: String,
    #[serde(rename = "in")]
    pub place: KeyIn,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Coverage {
    #[serde(rename = "box")]
    pub bbox: [f64; 4],
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Op {
    #[serde(rename = "=")]
    Equal,
    #[serde(rename = "!=")]
    NotEqual,
    #[serde(rename = "in")]
    In,
    #[serde(rename = "<")]
    Less,
    #[serde(rename = ">")]
    Greater,
    #[serde(rename = "null")]
    Null,
    #[serde(rename = "notnull")]
    NotNull,
    #[serde(rename = "starts")]
    StartsWith,
    #[serde(rename = "notstarts")]
    NotStartsWith,
    #[serde(rename = "ends")]
    EndsWith,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    pub field: String,
    pub op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

impl Filter {
    pub fn drops_empty(&self) -> bool {
        match self.op {
            Op::Equal | Op::Less | Op::Greater | Op::StartsWith | Op::EndsWith => true,
            Op::In => !self.accepts_null(),
            Op::NotEqual | Op::NotStartsWith | Op::Null | Op::NotNull => false,
        }
    }

    pub fn accepts_null(&self) -> bool {
        self.op == Op::In && self.value.as_ref().and_then(Value::as_array).is_some_and(|list| list.iter().any(Value::is_null))
    }

    pub fn accepted(&self) -> impl Iterator<Item = &Value> {
        self.value.as_ref().and_then(Value::as_array).into_iter().flatten().filter(|v| !v.is_null())
    }

    pub fn says(&self) -> String {
        const NAMED: usize = 8;
        let field = &self.field;
        let named = |values: Vec<String>, sign: &str| {
            let more = if values.len() > NAMED { ", …" } else { "" };
            format!("{field} {sign} {}{more}", values.into_iter().take(NAMED).collect::<Vec<_>>().join(", "))
        };
        let one = || self.value.iter().filter_map(super::meaning::text).collect::<Vec<_>>();
        let starts = || self.beginnings().into_iter().map(|text| format!("{text}…")).collect::<Vec<_>>();
        let empty = tr("leeg", "empty");
        match self.op {
            Op::Equal => named(one(), "="),
            Op::NotEqual => named(one(), "≠"),
            Op::Less => named(one(), "<"),
            Op::Greater => named(one(), ">"),
            Op::StartsWith => named(starts(), "="),
            Op::EndsWith => named(self.beginnings().into_iter().map(|text| format!("…{text}")).collect(), "="),
            Op::NotStartsWith => named(starts(), "≠"),
            Op::In => named(self.accepts_null().then(|| empty.to_owned()).into_iter().chain(self.accepted().filter_map(super::meaning::text)).collect(), "="),
            Op::Null => format!("{field} {empty}"),
            Op::NotNull => format!("{field} {}", tr("gevuld", "filled in")),
        }
    }

    pub fn beginnings(&self) -> Vec<&str> {
        match &self.value {
            Some(Value::Array(texts)) => texts.iter().filter_map(Value::as_str).collect(),
            Some(text) => text.as_str().into_iter().collect(),
            None => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AxisOrder {
    #[default]
    Auto,
    EastNorth,
    NorthEast,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_objects: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pixels: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_area: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_per_minute: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Xyz,
    Tms,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Tiles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matrix_set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_zoom: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_zoom: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<Scheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub areas: BTreeMap<String, [f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub otherwise: Vec<OtherEdition>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OtherEdition {
    pub name: String,
    pub url: String,
}

pub const NEWEST: &str = "{newest}";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    pub shape: Option<super::answers::Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub technique: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<String>,
    #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<Filter>,
    pub link: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_crs: Option<FieldMap<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<String>,
    #[serde(skip)]
    pub unclear_in_draft: Option<std::sync::Arc<std::sync::OnceLock<()>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnswerParts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objects: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_is_capped: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rgb24 {
    pub signed: bool,
    pub scale: f64,
    pub offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodata: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BandEncoding {
    pub index: u32,
    pub scale: f64,
    pub offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodata: Option<Empty>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Empty {
    One(f64),
    Several(Vec<f64>),
}

impl Empty {
    pub fn values(&self) -> &[f64] {
        match self {
            Empty::One(value) => std::slice::from_ref(value),
            Empty::Several(values) => values,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Encoding {
    Rgb24(Rgb24),
    Band(BandEncoding),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Model {
    Ground,
    Surface,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Accuracy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Objects,
    Image,
    Heights,
    Points,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Identity {
    UniqueInDelivery,
    StableAcrossDeliveries,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Complete {
    Yes,
    No,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FieldMap<T> {
    pub field: String,
    pub map: BTreeMap<String, T>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StatusMapping {
    pub field: String,
    pub map: BTreeMap<String, Status>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum StatusSource {
    Field(StatusMapping),
    Priority(Vec<StatusMapping>),
    All { all: Status },
}

impl StatusSource {
    pub fn rules(&self) -> &[StatusMapping] {
        match self {
            Self::Field(one) => std::slice::from_ref(one),
            Self::Priority(rules) => rules,
            Self::All { .. } => &[],
        }
    }

    pub fn claim(&self, rule: &StatusMapping) -> String {
        match self {
            Self::Priority(_) => format!("status.{}", rule.field),
            _ => "status".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StartAt {
    FirstVertex,
    LastVertex,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum LineStart {
    Field(FieldMap<StartAt>),
    All(StartAt),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Z,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sign {
    Same,
    Opposite,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Ccw,
    Cw,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Zero {
    East,
    North,
    West,
    South,
}

impl Zero {
    pub const ALL: [Zero; 4] = [Zero::East, Zero::North, Zero::West, Zero::South];

    pub fn from_east(self) -> f64 {
        match self {
            Zero::East => 0.0,
            Zero::North => FRAC_PI_2,
            Zero::West => PI,
            Zero::South => PI + FRAC_PI_2,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeclaredEmpty {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<Value>>,
}

impl DeclaredEmpty {
    pub fn holds(&self, flag: &Value) -> bool {
        match &self.values {
            Some(values) => values.iter().any(|v| crate::sources::meaning::same_or_both_empty(v, flag)),
            None => !crate::sources::meaning::blank(flag),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Outside {
    pub range: [f64; 2],
    #[serde(rename = "where")]
    pub within: Wheres,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Together {
    pub value: Value,
    #[serde(rename = "where")]
    pub within: Wheres,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Where {
    Between([f64; 2]),
    OneOf(Vec<Option<String>>),
}

pub type Wheres = BTreeMap<String, Where>;

pub fn all_hold(wheres: &Wheres, mut field: impl FnMut(&str) -> Value) -> bool {
    use crate::sources::meaning::{same_or_both_empty, bare_number};
    wheres.iter().all(|(name, holds)| {
        let found = field(name);
        match holds {
            Where::Between([from, to]) => bare_number(&found).is_some_and(|v| (*from..=*to).contains(&v)),
            Where::OneOf(words) => words.iter().any(|w| same_or_both_empty(&Value::from(w.clone()), &found)),
        }
    })
}

impl Outside {
    pub fn removes(&self, value: f64, field: impl FnMut(&str) -> Value) -> bool {
        let [lo, hi] = self.range;
        !(lo..=hi).contains(&value) && all_hold(&self.within, field)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Missing {
    When(DeclaredEmpty),
    Outside(Outside),
    Together(Together),
    Value(Value),
}

impl Missing {
    pub fn marker(&self) -> Option<&Value> {
        match self {
            Missing::Value(value) | Missing::Together(Together { value, .. }) => Some(value),
            Missing::When(_) | Missing::Outside(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PropertySource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Axis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub band: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum_field: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datum_map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Missing>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measured: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<String, Option<f64>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uri_term: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<DateFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_in: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around_1970: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign: Option<Sign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zero: Option<Zero>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Box<PropertySource>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Decimal {
    #[serde(rename = ",")]
    Comma,
    #[serde(rename = ".")]
    Point,
}

impl Decimal {
    pub fn plain(self, text: &str) -> Option<String> {
        let text = text.trim();
        let (point, thousands) = match self {
            Decimal::Comma => (',', '.'),
            Decimal::Point => ('.', ','),
        };
        let end = text.find(|c: char| c.is_alphabetic() || c == '%').unwrap_or(text.len());
        let (written, unit) = text.split_at(end);
        let (sign, size) = written.trim().strip_prefix('-').map_or(("", written.trim()), |rest| ("-", rest));
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let whole_part = |whole: &str| whole.is_empty() || digits(whole);
        let surely_decimal = |(whole, fraction): &(&str, &str)| whole_part(whole) && digits(fraction) && (fraction.len() != 3 || whole.is_empty() || whole.starts_with('0'));
        let (whole, fraction) = match size.split_once(point).or_else(|| size.split_once(thousands).filter(surely_decimal)) {
            Some(("", "")) => return None,
            Some(("", fraction)) => ("0", fraction),
            Some((whole, "")) => (whole, "0"),
            Some(parts) => parts,
            None => (size, "0"),
        };
        let groups: Vec<&str> = whole.split(|c: char| c == thousands || c == '\'' || c == '’' || c.is_whitespace()).collect();
        let grouped = groups.iter().all(|g| digits(g)) && groups.iter().skip(1).all(|g| g.len() == 3) && (groups.len() == 1 || groups[0].len() <= 3 && !groups[0].starts_with('0'));
        (grouped && digits(fraction)).then(|| format!("{sign}{}.{fraction}{}{unit}", groups.concat(), if unit.is_empty() { "" } else { " " }))
    }
}

impl PropertySource {
    pub fn is_packed(&self) -> bool {
        self.scale.is_some() || self.offset.is_some()
    }

    pub fn unpacked(&self, count: f64) -> f64 {
        if self.is_packed() { fifteen_digits(count * self.scale.unwrap_or(1.0) + self.offset.unwrap_or(0.0)) } else { count }
    }

    pub fn fields(&self) -> BTreeSet<String> {
        let mut fields: BTreeSet<String> = self.from.iter().chain(&self.datum_field).cloned().collect();
        if let Some(template) = &self.template {
            fields.extend(kinds::placeholders(template).unwrap_or_default().into_iter().map(|(field, _)| field));
        }
        fields
    }

    fn fields_asked(&self) -> BTreeSet<String> {
        let mut fields = self.fields();
        for missing in &self.missing {
            match missing {
                Missing::When(when) => fields.extend([when.field.clone()]),
                Missing::Outside(Outside { within, .. }) | Missing::Together(Together { within, .. }) => fields.extend(within.keys().cloned()),
                Missing::Value(_) => {}
            }
        }
        fields.extend(self.otherwise.iter().flat_map(|next| next.fields_asked()));
        fields
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RowFormat {
    Csv,
    Json,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rows {
    pub format: RowFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub separator: Option<char>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Measurable {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub below: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub above: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Series {
    pub addresses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub rows: Rows,
    pub time: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimal: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub use_only: Vec<Filter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Measurable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_objects: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub most_megabytes: Option<u64>,
}

pub fn fields_in(address: &str) -> BTreeSet<String> {
    kinds::placeholders(address).unwrap_or_default().into_iter().map(|(field, _)| field).collect()
}

impl Series {
    pub fn fields(&self) -> BTreeSet<String> {
        self.addresses.iter().flat_map(|address| fields_in(address)).collect()
    }

    pub fn columns_read(&self) -> BTreeSet<&String> {
        let limits = self.limits.iter().flat_map(|l| std::iter::once(&l.reason).chain(&l.value));
        [&self.time, &self.value].into_iter().chain(&self.status).chain(self.use_only.iter().map(|f| &f.field)).chain(limits).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part<'m> {
    Identifier,
    Kind,
    Quality,
    Status,
    Start,
    Relation(&'m str),
    Property(&'m str),
    Series(&'m str),
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Meaning {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_from: Option<FieldMap<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub identifier: Vec<String>,
    #[serde(default)]
    pub identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default)]
    pub complete: Complete,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<LineStart>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertySource>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub series: BTreeMap<String, Series>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub relations: BTreeMap<String, Relation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Quality>,
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub evidence: BTreeMap<String, Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Model>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<Accuracy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contradicted: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum Relation {
    Field(String),
    When(RelationWhen),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RelationWhen {
    pub from: String,
    pub when: BTreeMap<String, String>,
}

impl Relation {
    pub fn field(&self) -> &String {
        match self {
            Relation::Field(field) | Relation::When(RelationWhen { from: field, .. }) => field,
        }
    }

    pub fn fields(&self) -> Vec<&String> {
        match self {
            Relation::Field(field) => vec![field],
            Relation::When(w) => std::iter::once(&w.from).chain(w.when.keys()).collect(),
        }
    }

    pub fn when(&self) -> Option<&BTreeMap<String, String>> {
        match self {
            Relation::Field(_) => None,
            Relation::When(w) => Some(&w.when),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Quality {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub says: Vec<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

impl Quality {
    pub fn statements(&self) -> Vec<String> {
        self.says.iter().map(|e| e.says.trim().to_owned()).filter(|s| !s.is_empty()).collect()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub says: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<Box<Measured>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<Box<Measurement>>,
}

pub const OWN_ID: &str = "@id";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub kept_in: String,
    pub published_by: String,
}

impl Position {
    pub fn publishing(&self) -> Result<crs::Publishing, String> {
        crs::Publishing::parse(&self.published_by)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Measured {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<f64>,
    pub first: Measurement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeated: Option<Measurement>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    pub by: String,
    pub on: String,
    pub against: Reference,
    pub sample: Sample,
    pub objects: usize,
    pub result: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Row>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<PointRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<Alternative>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<Evidence>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub id: String,
    pub value: f64,
    pub reference: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PointRow {
    pub id: String,
    pub value: [f64; 2],
    pub reference: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    pub name: String,
    pub offset: f64,
}

impl Measured {
    pub fn rows_apart(&self) -> bool {
        [Some(&self.first), self.repeated.as_ref()].into_iter().flatten().any(|m| m.rows_digest.is_some())
    }

    pub fn complete(&self) -> bool {
        self.repeated.as_ref().is_some_and(|r| !r.by.trim().eq_ignore_ascii_case(self.first.by.trim()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place<'a> {
    Layer,
    Owner,
    Sample,
    Field(&'a str),
    Page(&'a str),
}

pub fn is_about_writing_a_date(claim: &str) -> bool {
    claim.starts_with("properties.") && claim.ends_with(".date")
}

impl Evidence {
    pub fn words(says: impl Into<String>, at: impl Into<String>) -> Evidence {
        Evidence { says: says.into(), at: at.into(), measured: None, except: None }
    }

    pub fn holds(&self) -> bool {
        match &self.measured {
            Some(measured) => measured.complete(),
            None => !self.says.trim().is_empty() && self.place().is_some(),
        }
    }

    pub fn place(&self) -> Option<Place<'_>> {
        let at = self.at.trim();
        match at.split_once(' ').map(|(a, b)| (a, b.trim())) {
            None if at == "layer" => Some(Place::Layer),
            None if at == "owner" => Some(Place::Owner),
            None if at == "sample" => Some(Place::Sample),
            Some(("field", name)) if !name.is_empty() => Some(Place::Field(name)),
            Some(("page", url)) if url.starts_with("https://") || url.starts_with("http://") => Some(Place::Page(url)),
            _ => None,
        }
    }
}

pub fn series_claims(name: &str, series: &Series) -> Vec<String> {
    let mut claims = vec![format!("series.{name}")];
    claims.extend((!series.use_only.is_empty()).then(|| format!("series.{name}.use_only")));
    claims.extend(series.limits.is_some().then(|| format!("series.{name}.limits")));
    claims
}

impl Meaning {
    pub fn kinds_named(&self) -> impl Iterator<Item = &String> {
        self.kind.iter().chain(self.kind_from.iter().flat_map(|from| from.map.values()))
    }

    fn own_datums<'a>(&'a self, claim: &str) -> impl Iterator<Item = Datum> + 'a {
        let source = claim.strip_prefix("properties.").and_then(|rest| rest.strip_suffix(".datum")).and_then(|name| self.properties.get(name));
        source.into_iter().flat_map(|s| s.datum.iter().chain(s.datum_map.values())).filter_map(|d| Datum::written(d)).filter(|d| d.code().is_none())
    }

    pub fn claims(&self) -> Vec<String> {
        let mut claims = Vec::new();
        if self.kind.is_some() || self.kind_from.is_some() {
            claims.push("kind".to_owned());
        }
        if !self.identifier.is_empty() {
            claims.push("identifier".to_owned());
        }
        match &self.status {
            Some(status @ StatusSource::Priority(rules)) => claims.extend(rules.iter().map(|rule| status.claim(rule)).collect::<BTreeSet<_>>()),
            Some(_) => claims.push("status".to_owned()),
            None => {}
        }
        if self.start.is_some() {
            claims.push("start".to_owned());
        }
        if self.identity != Identity::Unknown {
            claims.push("identity".to_owned());
        }
        if self.complete != Complete::Unknown {
            claims.push("complete".to_owned());
        }
        if self.evidence.contains_key("geometry") {
            claims.push("geometry".to_owned());
        }
        for (name, source) in &self.properties {
            claims.push(format!("properties.{name}"));
            if self.evidence.contains_key(&format!("properties.{name}.defined")) {
                claims.push(format!("properties.{name}.defined"));
            }
            if source.unit.is_some() && (source.from.is_some() || source.sign.is_some()) {
                claims.push(format!("properties.{name}.unit"));
            }
            if source.sign.is_some() {
                claims.push(format!("properties.{name}.sign"));
            }
            if source.date.as_ref().is_some_and(|date| *date != DateFrom::Iso) {
                claims.push(format!("properties.{name}.date"));
            }
            if self.evidence.contains_key(&format!("properties.{name}.day_in")) {
                claims.push(format!("properties.{name}.day_in"));
            }
            if source.is_packed() {
                claims.push(format!("properties.{name}.scale"));
            }
            if source.datum.is_some() || source.datum_field.is_some() {
                claims.push(format!("properties.{name}.datum"));
            }
            if source.missing.iter().any(|m| !matches!(m, Missing::When(_))) {
                claims.push(format!("properties.{name}.missing"));
            }
            if source.otherwise.is_some() {
                claims.push(format!("properties.{name}.otherwise"));
            }
        }
        for (name, series) in &self.series {
            claims.extend(series_claims(name, series));
        }
        claims.extend(self.relations.keys().map(|role| format!("relations.{role}")));
        for (name, _) in self.properties.iter().filter(|(_, s)| s.unit.is_some() && s.band.is_some()) {
            claims.push(format!("properties.{name}.unit"));
        }
        if self.model.is_some() {
            claims.push("model".to_owned());
        }
        if self.accuracy.is_some() {
            claims.push("accuracy".to_owned());
        }
        if self.quality.as_ref().is_some_and(|q| q.from.is_some()) {
            claims.push("quality".to_owned());
        }
        if self.position.is_some() {
            claims.push("position".to_owned());
        }
        claims
    }

    pub fn numbered_by_own_id(&self) -> bool {
        self.identifier.iter().any(|field| field == OWN_ID)
    }

    pub fn fields_told(&self) -> BTreeSet<String> {
        self.properties.values().flat_map(PropertySource::fields_asked).collect()
    }

    pub fn mere_numbers(&self) -> BTreeSet<&String> {
        let told = self.fields_told();
        self.identifier.iter().filter(|field| !told.contains(*field)).collect()
    }

    pub fn fields_read(&self) -> BTreeSet<String> {
        let mut fields = self.fields_mapped();
        fields.extend(self.keep.iter().flatten().cloned());
        fields.remove(OWN_ID);
        fields
    }

    pub fn fields_mapped(&self) -> BTreeSet<String> {
        let mut fields: BTreeSet<String> = self.version.iter().cloned().collect();
        fields.extend(self.fields_by_part().into_values().flatten().filter(|field| self.series_behind(field).is_none()));
        fields.remove(OWN_ID);
        fields
    }

    fn fields_by_part(&self) -> BTreeMap<Part<'_>, BTreeSet<String>> {
        let start = self.start.iter().filter_map(|start| if let LineStart::Field(map) = start { Some(map.field.clone()) } else { None });
        let mut parts = BTreeMap::from([
            (Part::Identifier, self.identifier.iter().cloned().collect()),
            (Part::Kind, self.kind_from.iter().map(|k| k.field.clone()).collect()),
            (Part::Quality, self.quality.iter().filter_map(|q| q.from.clone()).collect()),
            (Part::Status, self.status.iter().flat_map(|status| status.rules()).map(|rule| rule.field.clone()).collect()),
            (Part::Start, start.collect()),
        ]);
        parts.extend(self.relations.iter().map(|(role, relation)| (Part::Relation(role), relation.fields().into_iter().cloned().collect())));
        parts.extend(self.properties.iter().map(|(name, source)| (Part::Property(name), self.with_what_its_series_asks(source.fields_asked()))));
        parts.extend(self.series.iter().map(|(name, series)| (Part::Series(name), series.fields())));
        parts
    }

    fn with_what_its_series_asks(&self, mut fields: BTreeSet<String>) -> BTreeSet<String> {
        let asked: BTreeSet<String> = fields.iter().filter_map(|field| self.series.get(self.series_behind(field)?)).flat_map(Series::fields).collect();
        fields.extend(asked);
        fields
    }

    pub fn fields_before(&self, earlier: &Meaning, field: &str) -> Vec<(Option<Part<'_>>, BTreeSet<String>)> {
        let same_field = earlier.fields_read().take(field).map(|field| (None, BTreeSet::from([field])));
        let mut read_earlier = earlier.fields_by_part();
        let other_fields = self.fields_by_part().into_iter().filter(|(_, read)| read.contains(field)).filter_map(|(part, read)| {
            let before = read_earlier.remove(&part)?.into_iter().filter(|earlier| !read.contains(earlier)).collect();
            Some((Some(part), before))
        });
        same_field.into_iter().chain(other_fields).collect()
    }

    pub fn series_behind<'f>(&self, field: &'f str) -> Option<&'f str> {
        let (name, _) = field.strip_prefix('@')?.split_once('.')?;
        self.series.contains_key(name).then_some(name)
    }

    pub fn series_of_property(&self, property: &str) -> Option<&str> {
        self.series_behind(self.properties.get(property)?.from.as_deref()?)
    }

    pub fn withheld(&self, form: &Form) -> BTreeSet<String> {
        if form.personal { self.contradicted.keys().cloned().collect() } else { self.unproven() }
    }

    pub fn unproven(&self) -> BTreeSet<String> {
        self.claims().into_iter().filter(|c| !self.evidence.get(c).is_some_and(Evidence::holds) || self.contradicted.contains_key(c)).collect()
    }

    pub fn measured(&self, kind: &Kind, property: &str) -> Option<Option<f64>> {
        let mut claims: Vec<String> = ["", ".unit", ".datum"].iter().map(|part| format!("properties.{property}{part}")).collect();
        if kind.end_of(property).is_some() {
            claims.push("start".into());
        }
        let found: Vec<(&String, &Measured)> = claims.iter().filter_map(|c| Some((c, self.evidence.get(c)?.measured.as_deref()?))).collect();
        if found.is_empty() {
            return None;
        }
        Some(found.iter().filter(|(c, _)| !c.ends_with(".unit")).filter_map(|(_, m)| m.accuracy).reduce(f64::max))
    }

    pub fn definition_unproven(&self, kind: &Kind, unproven: &BTreeSet<String>, name: &str) -> bool {
        let claim = format!("properties.{name}.defined");
        let is_measured_here = self.properties.get(name).and_then(|source| source.from.as_deref()).is_some_and(|from| crate::sources::city::MEASURED.contains(&from));
        !is_measured_here && kind.property(name).is_some_and(|p| !p.defined.is_empty()) && (!self.evidence.contains_key(&claim) || unproven.contains(&claim))
    }

    pub fn proven_stable(&self) -> bool {
        self.identity == Identity::StableAcrossDeliveries && !self.unproven().contains("identity")
    }

    pub fn proven_complete(&self) -> bool {
        self.complete == Complete::Yes && !self.unproven().contains("complete")
    }

    pub fn property_unproven(&self, unproven: &BTreeSet<String>, name: &str) -> bool {
        let behind = self.series_of_property(name).and_then(|name| Some(series_claims(name, self.series.get(name)?)));
        ["", ".unit", ".datum", ".sign", ".date", ".day_in", ".scale"].iter().any(|part| unproven.contains(&format!("properties.{name}{part}"))) || behind.into_iter().flatten().any(|claim| unproven.contains(&claim))
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filter: Vec<Filter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_per_place: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<Meaning>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Edition {
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiles: Option<Tiles>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finest: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub area: [f64; 4],
    pub crs: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged, try_from = "serde_json::Value")]
pub enum Expectation {
    Number(f64),
    Text(String),
    Unknown { unknown: Reason },
}

impl TryFrom<serde_json::Value> for Expectation {
    type Error = String;

    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        let unknown = value.as_object().filter(|o| o.len() == 1).and_then(|o| o.get("unknown")).cloned();
        match (&value, unknown) {
            (serde_json::Value::Number(n), _) => n.as_f64().map(Expectation::Number).ok_or_else(|| value.to_string()),
            (serde_json::Value::String(s), _) => Ok(Expectation::Text(s.clone())),
            (_, Some(reason)) => serde_json::from_value(reason.clone()).map(|unknown| Expectation::Unknown { unknown }).map_err(|_| {
                format!("{reason} {}", tr("is geen reden; kies uit absent, sentinel, declared-empty, conflict, placeholder, unmapped, out-of-range, unreadable, unproven", "is no reason; choose from absent, sentinel, declared-empty, conflict, placeholder, unmapped, out-of-range, unreadable, unproven"))
            }),
            _ => Err(format!("{value} · {}", tr("een verwachte waarde is een getal in de eenheid van de soort (12.5), een tekst zoals de soort die noemt (\"cast_iron\"), of {\"unknown\": \"absent\"} als de leverancier niets geeft", "an expected value is a number in the kind's unit (12.5), a text as the kind names it (\"cast_iron\"), or {\"unknown\": \"absent\"} when the supplier gives nothing"))),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    pub id: String,
    pub property: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Expectation>,
    #[serde(default)]
    pub tolerance: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum: Option<String>,
}

impl Expected {
    pub fn position(&self) -> Option<[f64; 2]> {
        let Some(Expectation::Text(said)) = &self.equals else { return None };
        let numbers: Vec<f64> = said.split([' ', ',']).filter(|s| !s.is_empty()).map(|s| s.parse().ok()).collect::<Option<_>>()?;
        numbers.try_into().ok()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<[usize; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Expected>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

impl Expect {
    pub fn last_day(&self) -> Option<chrono::NaiveDate> {
        self.until.as_deref()?.parse().ok()
    }

    pub fn values_apart(&self) -> bool {
        self.values.iter().any(|v| v.equals.is_none())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Check {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Sample>,
    #[serde(default)]
    pub expect: Expect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AnswerChoice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source: Option<Box<PropertySource>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) status: Option<StatusMapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) exclude: Option<Filter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) then: Vec<Question>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Question {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codes: Vec<(String, usize)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<AnswerChoice>,
    pub claim: String,
    pub ask: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<Evidence>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct DraftColumn {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multiple: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[serde(alias = "choose_separately")]
    pub sensitive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text_only: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub may_name_people: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codes: Vec<(Value, usize)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<(f32, usize)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated: Option<(f32, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Form {
    pub form: u32,
    pub id: String,
    pub revision: u32,
    #[serde(default)]
    pub name: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub label: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub note: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finest: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<Subject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    #[serde(default)]
    pub attribution: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<Updated>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<Terms>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_answered_by: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_file: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub personal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<Key>,
    pub technique: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<String>,
    #[serde(default)]
    pub layers: Vec<Layer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<Edition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filter: Vec<Filter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_crs: Option<String>,
    #[serde(default)]
    pub axis_order: AxisOrder,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiles: Option<Tiles>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalogue: Option<Catalogue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub find: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnswerParts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv_columns: Option<[String; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<Encoding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<f64>,
    pub delivery: Delivery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meaning: Option<Meaning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filled_by: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub draft_columns: BTreeMap<String, DraftColumn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_sample: Option<Sample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_review: Option<Box<super::window::Review>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub kind_names: BTreeMap<String, String>,
    #[serde(skip)]
    pub kinds: Kinds,
    #[serde(skip)]
    pub reading: u32,
    #[serde(skip)]
    pub read_from: ReadFrom,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub at: String,
    pub wrong: String,
    pub right: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} · {} · {}", self.at, self.wrong, self.right)
    }
}

#[derive(Default)]
pub struct Problems(Vec<Problem>);

impl Problems {
    pub fn add(&mut self, at: impl Into<String>, wrong: impl Into<String>, right: impl Into<String>) {
        let problem = Problem { at: at.into(), wrong: wrong.into(), right: right.into() };
        if !self.0.contains(&problem) {
            self.0.push(problem);
        }
    }

    pub fn list(self) -> Vec<Problem> {
        self.0
    }
}

pub fn said(problems: &[Problem]) -> String {
    problems.iter().map(Problem::to_string).collect::<Vec<_>>().join("\n")
}

fn host(url: &str) -> Option<String> {
    let rest = url.trim().split_once("://")?.1;
    let host = rest.split(['/', '?', '#', ':']).next()?.to_ascii_lowercase();
    host.contains('.').then_some(host)
}

fn written_datum() -> &'static str {
    tr(
        "EPSG:nnnn, of voor een eigen peil van de leverancier de naam met van wie: Cero Wharton (Montevideo); een peil met een EPSG-code als EPSG:nnnn, en bij een hoogtemodel altijd",
        "EPSG:nnnn, or for a supplier's own datum its name and whose it is: Cero Wharton (Montevideo); a datum that has an EPSG code as EPSG:nnnn, and for a height model always",
    )
}

pub(super) fn horizontal(code: &str) -> bool {
    code == "CRS:84" || epsg(code).is_some()
}

pub(super) fn scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Null | Value::Bool(_))
}

fn named(field: &str) -> bool {
    !field.trim().is_empty() && field.trim() == field
}

fn words<T: Serialize>(all: &[T]) -> String {
    all.iter().filter_map(|v| serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_owned))).collect::<Vec<_>>().join(", ")
}

const SUBJECTS: [Subject; 17] = [Subject::Buildings, Subject::Parcels, Subject::Roads, Subject::Water, Subject::Rail, Subject::Utilities, Subject::Vegetation, Subject::Height,
    Subject::Aerial, Subject::Basemap, Subject::Subsurface, Subject::Survey, Subject::Zoning, Subject::Protected, Subject::Admin, Subject::Structures, Subject::Landcover];

pub fn subjects() -> Vec<Subject> {
    SUBJECTS.to_vec()
}

pub const WORLD: &str = "world";

const REVISIONS_BEFORE_CHECKS_NAMED_THEM: [(&str, u32); 16] = [("boundary", 3), ("building", 2), ("culvert", 3), ("fence", 3), ("footway", 2), ("groundwater_tube", 2), ("gully", 2), ("kerb", 2), ("manhole", 5), ("rail_track", 2), ("road_surface", 2),
    ("sewer_pipe", 3), ("street_light", 2), ("survey_mark", 2), ("tree", 7), ("wall", 2)];

#[derive(Clone, Copy, PartialEq)]
pub enum Revisions {
    Checked,
    Drawn,
    Newest,
}

pub fn folder_and_file(url: &str) -> (&str, &str) {
    let path = &url[..url.find(['?', '#']).unwrap_or(url.len())];
    path.rsplit_once('/').unwrap_or(("", path))
}

impl Form {
    pub fn is_a_grid_of_files(&self) -> bool {
        self.find.is_empty() && ["cog", "file", "points"].contains(&self.technique.as_str()) && patterned(&self.url)
    }

    pub fn names_come_from_a_list(&self) -> bool {
        self.technique == "file" && ["*", NEWEST].iter().any(|mark| folder_and_file(&self.url).1.contains(mark))
    }

    pub fn named_origins(&self) -> Vec<String> {
        std::iter::once(&self.url).chain(self.key.iter().flat_map(|k| &k.origins)).filter_map(|address| crate::gis::http::origin(address)).collect()
    }

    pub fn named_addresses(&self) -> Vec<String> {
        let layers = self.layers.iter().filter_map(|layer| layer.meaning.as_ref()).chain(&self.meaning);
        let series = layers.flat_map(|meaning| meaning.series.values()).flat_map(|series| series.addresses.iter().chain(&series.origin));
        let editions = self.alternatives.iter().flat_map(|edition| edition.url.iter().chain(edition.tiles.iter().filter_map(|tiles| tiles.index.as_ref())));
        let index = self.tiles.iter().filter_map(|tiles| tiles.index.as_ref());
        let key = self.key.iter().flat_map(|key| &key.origins);
        let asked = self.find.iter().filter_map(|step| step.ask.as_ref());
        let updated = self.updated.iter().map(|updated| &updated.at);
        let otherwise = self.tiles.iter().flat_map(|tiles| &tiles.otherwise).map(|other| &other.url);
        std::iter::once(&self.url).chain(asked).chain(editions).chain(index).chain(series).chain(key).chain(updated).chain(otherwise).cloned().collect()
    }

    fn may_follow(&self, start: &str) -> bool {
        crate::gis::routes::is_a_start(start) && (start.starts_with("https://") || self.url.starts_with("http://"))
    }

    fn kinds_named(&self) -> impl Iterator<Item = &String> {
        self.meaning.iter().chain(self.layers.iter().filter_map(|l| l.meaning.as_ref())).flat_map(Meaning::kinds_named)
    }

    fn kinds_named_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.meaning.iter_mut().chain(self.layers.iter_mut().filter_map(|l| l.meaning.as_mut())).flat_map(|m| m.kind.iter_mut().chain(m.kind_from.iter_mut().flat_map(|f| f.map.values_mut())))
    }

    fn checked_with(&self, kind: &str) -> Option<String> {
        let check = self.check.as_ref().filter(|check| check.digest.is_some() && !kind.contains('@'))?;
        let revision = if check.kinds.is_empty() {
            Some(REVISIONS_BEFORE_CHECKS_NAMED_THEM.iter().find(|(named, _)| *named == kind).map_or(1, |(_, revision)| *revision))
        } else {
            check.kinds.keys().filter_map(|id| id.split_once('@')).filter(|(named, _)| *named == kind).filter_map(|(_, revision)| revision.parse().ok()).max()
        };
        revision.map(|revision| format!("{kind}@{revision}"))
    }

    fn drawn_with(&self, kind: &str, known: &Kinds) -> Option<String> {
        let meanings = || self.meaning.iter().chain(self.layers.iter().filter_map(|layer| layer.meaning.as_ref()));
        let holds_what_is_read = |stored: &&Kind| meanings().filter(|meaning| meaning.kinds_named().any(|named| named == kind)).flat_map(|meaning| meaning.properties.keys()).all(|name| stored.property(name).is_some());
        known.stored_in_the_drawing(kind).filter(holds_what_is_read).max_by_key(|stored| stored.revision).map(Kind::id)
    }

    pub(super) fn with_its_kinds(mut self, known: &Kinds, revisions: Revisions) -> Form {
        let named: Vec<String> = self.kinds_named().map(|kind| {
            let drawn = if revisions == Revisions::Drawn { self.drawn_with(kind, known) } else { None };
            drawn.or_else(|| self.checked_with(kind)).filter(|id| revisions != Revisions::Newest && known.get(id).is_some()).unwrap_or_else(|| kind.clone())
        }).collect();
        self.kinds = known.only(named.iter().map(String::as_str));
        self.subject = self.subject_of_its_kinds().or(self.subject);
        self
    }

    pub fn has_the_kinds_of_its_check(&self) -> bool {
        let stamped = self.check.as_ref().map(|check| &check.kinds).filter(|kinds| !kinds.is_empty());
        self.missing_kind().is_none() && match stamped {
            Some(stamped) => *stamped == self.digests_of_its_kinds(),
            None => self.kinds.iter().all(Kinds::ships),
        }
    }

    pub fn missing_kind(&self) -> Option<&String> {
        self.kinds_named().find(|kind| self.kinds.get(kind).is_none())
    }

    pub fn kinds_unlike_its_check(&self) -> Option<(String, String)> {
        let then = self.check.as_ref().map(|check| &check.kinds).filter(|kinds| !kinds.is_empty())?;
        let now = self.digests_of_its_kinds();
        let called = |(id, digest): (&String, &String)| if then.get(id).is_some_and(|before| before != digest) { format!("{id} ({})", tr("sindsdien veranderd", "changed since")) } else { id.clone() };
        (*then != now).then(|| (then.keys().cloned().collect::<Vec<_>>().join(", "), now.iter().map(called).collect::<Vec<_>>().join(", ")))
    }

    pub fn digests_of_its_kinds(&self) -> BTreeMap<String, String> {
        self.kinds.iter().map(|kind| (kind.id(), kind.digest())).collect()
    }

    pub fn naming_exact_kinds(&self) -> Form {
        let mut form = self.clone();
        for kind in form.kinds_named_mut() {
            if let Some(known) = self.kinds.get(kind) {
                *kind = known.id();
            }
        }
        form
    }

    pub fn with_kinds(&self, kinds: Kinds, ids: &BTreeMap<String, String>, names: BTreeMap<String, String>) -> Form {
        let mut form = self.naming_exact_kinds();
        for kind in form.kinds_named_mut() {
            if let Some(id) = ids.get(kind) {
                kind.clone_from(id);
            }
        }
        Form { kinds, kind_names: names, ..form }
    }

    pub fn name_of_the_author<'a>(&'a self, kind: &'a str) -> &'a str {
        self.kind_names.iter().find(|(_, here)| *here == kind).map_or(kind, |(author, _)| author)
    }

    pub fn key(&self) -> String {
        match self.reading {
            0 => format!("{}@{}", self.id, self.revision),
            again => format!("{}@{}.{}", self.id, self.revision, again + 1),
        }
    }

    pub fn reads_as(&self) -> String {
        let bare = Form { revision: 0, check: None, filled_by: None, questions: Vec::new(), draft_columns: BTreeMap::new(), draft_sample: None, draft_review: None, ..self.naming_exact_kinds() };
        super::form_file::digest_of(&serde_json::to_value(&bare).unwrap_or_default())
    }

    pub fn own_kinds_over_the_program(&self) -> Vec<String> {
        let shipped = Kinds::shipped().unwrap_or_default();
        self.kinds.iter().filter(|kind| shipped.another_meaning_of(kind).is_some()).map(|kind| {
            format!("{} · {}", kind.id(), tr("het programma heeft onder deze naam een andere beschrijving; gebruikt is die van jou, niet die van het programma.", "the program has another description under this name; yours was used, not the program's."))
        }).collect()
    }

    pub fn about(&self) -> Option<Subject> {
        if self.delivery != Delivery::Objects {
            return self.subject;
        }
        let mut subjects = self.kinds_named().filter_map(|kind| self.kinds.get(kind)?.subject);
        let first = subjects.next();
        if subjects.all(|s| Some(s) == first) { first.or(self.subject) } else { self.subject.or(first) }
    }

    pub fn called(&self, language: &str) -> &str {
        [&self.label, &self.name].into_iter().find_map(|names| names.get(language))
            .or_else(|| [&self.label, &self.name].into_iter().find_map(|names| names.get("en")))
            .map_or(self.id.as_str(), String::as_str)
    }

    pub fn lasting_name(&self) -> &str {
        self.name.get("en").map_or(self.id.as_str(), String::as_str)
    }

    pub fn reading_note(&self) -> Option<&str> {
        self.note.get(crate::sources::draft::language()).or_else(|| self.note.get("en")).map(String::as_str)
    }

    pub fn alternative(&self, name: &str) -> Result<Form, String> {
        let chosen = self.alternatives.iter().find(|a| a.name.eq_ignore_ascii_case(name)).ok_or_else(|| {
            let known: Vec<&str> = self.alternatives.iter().map(|a| a.name.as_str()).collect();
            format!("ALTERNATIVE={name} · {} {}", tr("onbekend bij deze bron; bekend zijn", "unknown for this source; known are"), if known.is_empty() { tr("geen", "none").to_owned() } else { known.join(", ") })
        })?;
        let mut form = self.clone();
        form.alternatives.clear();
        form.finest = chosen.finest.or(form.finest);
        for (language, text) in form.name.iter_mut().chain(&mut form.label) {
            *text = format!("{text} · {}", chosen.label.get(language).unwrap_or(&chosen.name));
        }
        if let (Some(name), Some(layer)) = (&chosen.layer, form.layers.first_mut()) {
            layer.name = name.clone();
        }
        form.url = chosen.url.clone().unwrap_or(form.url);
        form.tiles = chosen.tiles.clone().or(form.tiles);
        Ok(form)
    }

    fn check_alternatives(&self, p: &mut Problems) {
        if !self.alternatives.is_empty() && self.delivery != Delivery::Image {
            p.add("alternatives", format!("{:?}", self.delivery), tr("alleen bij een bron van beelden", "only for a source of images"));
        }
        let mut seen = BTreeSet::new();
        for (i, a) in self.alternatives.iter().enumerate() {
            let at = format!("alternatives[{i}]");
            if a.name.is_empty() || a.name.contains(char::is_whitespace) || !seen.insert(a.name.to_lowercase()) {
                p.add(format!("{at}.name"), format!("«{}»", a.name), tr("een eigen naam zonder spaties, zoals 2016", "a name of its own without spaces, such as 2016"));
            }
            if a.layer.is_none() && a.url.is_none() && a.tiles.is_none() {
                p.add(&at, tr("vraagt hetzelfde als het formulier zelf", "asks the same as the form itself"), "layer, url, tiles");
            }
            if a.url.as_ref().is_some_and(|u| !u.starts_with("https://") && !u.starts_with("http://")) {
                p.add(format!("{at}.url"), format!("{:?}", a.url), tr("het adres van de dienst, met https://", "the service's address, with https://"));
            }
            if a.finest.is_some_and(|f| !(f.is_finite() && f > 0.0)) {
                p.add(format!("{at}.finest"), format!("{:?}", a.finest), tr("meter per pixel, boven 0", "metres per pixel, above 0"));
            }
        }
    }

    pub fn answered_for(&self) -> Option<String> {
        let person = self.use_answered_by.as_deref().map(str::trim).filter(|p| !p.is_empty())?;
        Some(format!("{} {person} {}", tr("Gebruik niet vastgesteld uit de voorwaarden van de leverancier;", "Use not established from the supplier's terms;"), tr("staat ervoor in.", "answers for it.")))
    }

    pub fn personal_mark() -> &'static str {
        tr("door jou aangewezen, niet nagekeken", "pointed at by you, not checked")
    }

    fn marked(&self, credit: String) -> String {
        if !self.personal {
            return credit;
        }
        let name = if credit.trim().is_empty() { &self.id } else { &credit };
        format!("{name} · {}", Self::personal_mark())
    }

    pub fn credit(&self) -> String {
        self.credit_at(&chrono::Utc::now().to_rfc3339())
    }

    pub fn credit_at(&self, fetched: &str) -> String {
        self.marked(self.attribution.replace("{year}", fetched.get(..4).unwrap_or_default()))
    }

    pub fn credit_of_any_year(&self) -> String {
        if !self.attribution.contains("{year}") {
            return self.marked(self.attribution.clone());
        }
        let words = self.attribution.replace("{year}", " ").split_whitespace().collect::<Vec<_>>().join(" ");
        self.marked(words.replace(" ,", ",").trim_matches([' ', ',', '-', '·']).to_owned())
    }

    pub fn licence_said(&self) -> String {
        let mut said: Vec<String> = Vec::new();
        for words in self.terms.iter().flat_map(|t| &t.applies).map(|step| step.says.trim().to_owned()).chain(self.answered_for()) {
            if !words.is_empty() && !said.contains(&words) {
                said.push(words);
            }
        }
        if self.personal && said.is_empty() {
            return tr("licentie onbekend", "licence unknown").into();
        }
        said.join(" · ")
    }

    pub fn may_hand_on(&self) -> bool {
        self.terms.as_ref().is_some_and(|t| t.copies == Allowed::Yes)
    }

    pub fn read_at(self, path: &std::path::Path) -> Form {
        Form { read_from: ReadFrom::FormFile(path.to_owned()), ..self }
    }

    pub fn terms_note(&self) -> Option<String> {
        if self.personal {
            return Some(format!("{} · {}", self.credit(), self.licence_said()));
        }
        if self.own_file || self.answered_for().is_some() {
            return None;
        }
        let judge = tr("of je hem mag gebruiken, beoordeel je zelf", "whether you may use it is yours to judge");
        let Some(terms) = &self.terms else {
            return Some(format!("{} · {}; {judge}", self.id, tr("niemand las de voorwaarden van de eigenaar", "nobody read the owner's terms")));
        };
        let doubted = terms.doubted();
        let doubt = (!doubted.is_empty()).then(|| format!("{} · {} {}; {judge}", self.id, tr("de voorwaarden van de eigenaar staan niet duidelijk toe:", "the owner's terms do not clearly allow"), doubted.join(tr(" en ", " and "))));
        let told: Vec<String> = terms.limits_said().into_iter().chain(doubt).collect();
        (!told.is_empty()).then(|| told.join(" · "))
    }

    pub fn parse(json: &str, kinds: &Kinds) -> Result<Form, String> {
        super::form_file::read(json, kinds).map_err(|problems| said(&problems))
    }

    pub fn layer(&self, name: &str) -> Option<&Layer> {
        self.layers.iter().find(|l| l.name == name)
    }

    pub fn same_dataset(&self, other: &Form) -> bool {
        let address = |form: &Form| {
            let url = form.url.trim();
            let bare = url.split_once("://").map_or(url, |(_, rest)| rest).trim_end_matches('/');
            let (host, path) = bare.split_at(bare.find('/').unwrap_or(bare.len()));
            format!("{}{path}", host.to_lowercase())
        };
        let asks_for = |wanted: &Layer| self.layer(&wanted.name).is_some_and(|own| own.asset == wanted.asset);
        self.technique == other.technique && address(self) == address(other) && other.layers.iter().all(asks_for)
    }

    pub fn same_owner(&self, page: &str) -> bool {
        let domain = |url: &str| host(url).and_then(|h| psl::domain_str(&h).map(str::to_owned));
        domain(page).is_some_and(|d| Some(d) == domain(&self.url))
    }

    pub fn meaning(&self, layer: &str) -> Option<&Meaning> {
        self.layer(layer)?.meaning.as_ref().or(self.meaning.as_ref())
    }

    fn subject_of_its_kinds(&self) -> Option<Subject> {
        let meanings = self.layers.iter().filter_map(|layer| layer.meaning.as_ref().or(self.meaning.as_ref()));
        let mut subjects = meanings.filter_map(|meaning| possible_kinds(meaning, &self.kinds).ok()).flatten().map(|kind| kind.subject);
        let first = subjects.next()??;
        subjects.all(|subject| subject == Some(first)).then_some(first)
    }

    pub fn placing(&self, layer: &str, placement: &crs::Placement, served: crs::Served, to: &str) -> Result<crs::Transformer, String> {
        match self.meaning(layer).and_then(|m| m.position.as_ref()) {
            Some(position) => placement.published(served, &position.kept_in, &position.publishing()?, to),
            None => placement.unexplained(served, to),
        }
    }

    fn position_measured_within(&self, layer: &str) -> Option<f64> {
        let meaning = self.meaning(layer).filter(|m| m.position.is_some())?;
        meaning.evidence.get("position")?.measured.as_ref()?.accuracy
    }

    pub fn position_doubt(&self, layer: &str) -> Option<String> {
        self.position_measured_within(layer).map(|metres| {
            let system = tr("het coördinatenstelsel van de bron is nagemeten en klopt tot op", "the coordinate system of the source was measured and holds to within");
            let survey = tr("hoe precies de leverancier de objecten zelf heeft ingemeten staat daar los van", "how precisely the supplier surveyed the objects themselves is another matter");
            format!("{system} {metres} m, {}; {survey}", tr("bovenop de omzetting", "on top of the conversion"))
        })
    }

    pub fn with_position_doubt(&self, layer: &str, converted: String) -> String {
        match self.position_doubt(layer) {
            Some(doubt) => format!("{}; {doubt}.", converted.trim_end_matches('.')),
            None => converted,
        }
    }

    pub fn accuracy(&self, layer: &str, converted: crs::Accuracy) -> crs::Accuracy {
        match (self.position_measured_within(layer), converted) {
            (None, _) | (_, crs::Accuracy::Unknown) => converted,
            (Some(within), _) => crs::Accuracy::Within(converted.metres() + within),
        }
    }

    pub fn images_placed(&self, placement: &crs::Placement, site_crs: &str) -> Result<crs::Placement, String> {
        let positions: Vec<&Position> = self.layers.iter().filter_map(|l| self.meaning(&l.name)?.position.as_ref()).collect();
        match positions.split_first() {
            None => Ok(placement.clone()),
            Some((first, rest)) if rest.iter().all(|p| p == first) => Ok(placement.with_positions_kept_in(site_crs, &first.kept_in, first.publishing()?)),
            Some(_) => Err(tr("De lagen van dit formulier geven elk een andere positie; een beeld kan maar op één manier liggen.", "The layers of this form each give a different position; an image can lie only one way.").to_owned()),
        }
    }

    fn meaning_at(&self, index: usize) -> String {
        if self.layers[index].meaning.is_some() { format!("layers[{index}].meaning") } else { "meaning".into() }
    }

    pub fn only_what_is_read(&self, layer: &str, mut feature: Value) -> Value {
        let Some(meaning) = self.meaning(layer) else { return feature };
        let mut read = meaning.fields_read();
        read.insert(OWN_ID.into());
        if let Some(parts) = feature.as_object_mut() {
            let with_body = read.iter().any(|field| field.starts_with(crate::sources::city::OF_THE_BODY));
            parts.retain(|part, _| ["type", "id", "geometry", "properties"].contains(&part.as_str()) || with_body && part == crate::sources::city::BODY);
        }
        if let Some(properties) = feature["properties"].as_object_mut() {
            properties.retain(|field, _| read.contains(field) || meaning.series_behind(field).is_some_and(|name| crate::sources::series::is_result(&field[name.len() + 2..])));
        }
        feature
    }

    pub fn has_passing_ids(&self, layer: &str) -> bool {
        self.meaning(layer).is_some_and(Meaning::numbered_by_own_id) && crate::sources::techniques::find(&self.technique).is_ok_and(|t| !t.own_ids_last())
    }

    pub fn validate(&self) -> Result<(), String> {
        let problems = self.problems(&self.kinds);
        if problems.is_empty() { Ok(()) } else { Err(said(&problems)) }
    }

    pub fn problems(&self, known: &Kinds) -> Vec<Problem> {
        let mut p = Problems::default();
        if self.form != 1 {
            p.add("form", self.form.to_string(), "1");
        }
        let id_ok = !self.id.is_empty() && self.id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')) && !self.id.starts_with('.');
        if !id_ok {
            p.add("id", format!("«{}»", self.id), tr("kleine letters, cijfers en - _ . (niet vooraan)", "lowercase letters, digits and - _ . (not first)"));
        }
        if self.revision == 0 {
            p.add("revision", "0", tr("1 of hoger", "1 or more"));
        }
        if !self.name.get("en").is_some_and(|n| !n.trim().is_empty()) {
            p.add("name.en", tr("ontbreekt", "missing"), tr("een Engelse naam", "an English name"));
        }
        if self.delivery != Delivery::Objects && self.subject.is_none() {
            p.add("subject", tr("ontbreekt", "missing"), format!("{} {}", tr("één van", "one of"), words(&SUBJECTS)));
        }
        if let Some(terms) = &self.terms {
            if terms.read.is_empty() || terms.read.iter().any(|r| !(r.starts_with("https://") || r.starts_with("http://"))) {
                p.add("terms.read", tr("leeg of geen adres", "empty or no address"), tr("de adressen van de voorwaarden die je las, met https://", "the addresses of the terms you read, with https://"));
            }
            for (key, evidence) in &terms.evidence {
                if !Terms::ASKED.contains(&key.as_str()) {
                    p.add(format!("terms.evidence.{key}"), tr("onbekend", "unknown"), if key == Terms::APPLIES { tr("terms.applies: een lijst stappen", "terms.applies: a list of steps").to_owned() } else { Terms::ASKED.join(", ") });
                }
                if evidence.measured.is_some() || evidence.says.trim().is_empty() || evidence.place().is_none() {
                    p.add(format!("terms.evidence.{key}"), tr("geen woorden", "no words"), tr("de letterlijke woorden van de eigenaar, met at: page <https://…> of layer", "the owner's literal words, with at: page <https://…> or layer"));
                }
            }
            for (step, evidence) in terms.applies.iter().enumerate() {
                let placed = match evidence.place() {
                    Some(Place::Page(_)) => true,
                    Some(Place::Layer) => step == 0,
                    _ => false,
                };
                if evidence.measured.is_some() || evidence.says.trim().is_empty() || !placed {
                    p.add(format!("terms.applies[{step}]"), tr("geen woorden of geen plaats", "no words or no place"), tr("de letterlijke woorden van de eigenaar, met at: page <https://…>, of layer bij de eerste stap", "the owner's literal words, with at: page <https://…>, or layer for the first step"));
                }
            }
            for (at, limit) in terms.limits.iter().enumerate() {
                let worded = limit.evidence.measured.is_none() && !limit.evidence.says.trim().is_empty() && matches!(limit.evidence.place(), Some(Place::Page(_) | Place::Layer));
                if !limit.name.get("en").is_some_and(|n| !n.trim().is_empty()) || !worded {
                    p.add(format!("terms.limits[{at}]"), tr("geen Engelse naam, of niet de woorden van de eigenaar", "no English name, or not the owner's words"), "{\"name\": {\"en\": \"Only for own use\", \"nl\": \"Alleen voor eigen gebruik\"}, \"evidence\": {\"says\": …, \"at\": \"page https://…\"}}");
                }
            }
            for asked in Terms::ASKED {
                if terms.answer(asked) != Allowed::Unclear && !terms.evidence.contains_key(asked) {
                    p.add(format!("terms.evidence.{asked}"), tr("ontbreekt", "missing"), tr("yes of no alleen met de woorden van de eigenaar; anders unclear", "yes or no only with the owner's words; otherwise unclear"));
                }
            }
        }
        if self.personal && self.check.is_some() {
            p.add("check", Self::personal_mark(), tr("laat check weg bij een persoonlijk formulier", "leave out check on a personal form"));
        }
        if self.attribution.trim().is_empty() && !self.own_file && !self.personal {
            p.add("attribution", tr("leeg", "empty"), tr("de bronvermelding zoals de leverancier die vraagt", "the credit line the supplier asks for"));
        }
        if self.credit().contains(['{', '}']) {
            p.add("attribution", format!("«{}»", self.attribution), tr("{year} voor het jaar waarin de gegevens zijn opgehaald; verder geen accolades", "{year} for the year the data was fetched; no other braces"));
        }
        if let Some(u) = &self.updated {
            if !u.at.starts_with("https://") || u.path.trim().is_empty() {
                p.add("updated", format!("«{}» «{}»", u.at, u.path), tr("at: de https-pagina met JSON waarin de leverancier de datum van de laatste bijwerking geeft; path: de weg ernaartoe, met punten", "at: the https page of JSON where the supplier gives the date of the last update; path: the way to it, with dots"));
            }
        }
        if crate::sources::techniques::find(&self.technique).is_err() {
            p.add("technique", format!("«{}»", self.technique), format!("{} {}", tr("één van", "one of"), crate::sources::techniques::names().join(", ")));
        }
        let is_a_file_here = own_file::is_name(&self.url) && own_file::TECHNIQUES.contains(&self.technique.as_str());
        if !(self.url.starts_with("https://") || self.url.starts_with("http://") || is_a_file_here) {
            p.add("url", format!("«{}»", self.url), format!("{} ({}): {}", tr("het adres van de dienst, met https://, of voor een eigen bestand", "the service's address, with https://, or for a file of your own"), own_file::TECHNIQUES.join(", "),
                tr("alleen zijn naam, zoals bomen.geojson; het ligt naast het formulier of je wijst het aan met GIS_FORM_FILE", "its name only, such as trees.geojson; it lies beside the form or you point at it with GIS_FORM_FILE")));
        }
        if self.own_file && !is_a_file_here {
            p.add("own_file", "true", tr("alleen als url de naam van een eigen bestand is; van een dienst lees je de voorwaarden (terms)", "only when url is the name of a file of your own; of a service you read the terms"));
        }
        if let Some(Coverage { bbox: [w, s, e, n] }) = &self.coverage {
            if !(-180.0..=180.0).contains(w) || !(-180.0..=180.0).contains(e) || !(-90.0..=90.0).contains(s) || !(-90.0..=90.0).contains(n) || s >= n || w > e && w - e < 180.0 {
                p.add("coverage.box", format!("[{w}, {s}, {e}, {n}]"), tr("[west, zuid, oost, noord] in graden WGS 84; west is alleen groter dan oost als het vak over de 180°-lijn loopt, zoals [177, -40, -177, -29]", "[west, south, east, north] in degrees WGS 84; west is larger than east only when the box runs over the 180° line, such as [177, -40, -177, -29]"));
            }
        }
        let country = |c: &String| c == WORLD || (c.len() == 2 && c.bytes().all(|b| b.is_ascii_uppercase()));
        if let Some(wrong) = self.countries.iter().find(|c| !country(c)) {
            p.add("countries", format!("«{wrong}»"), tr("landcodes van twee hoofdletters (ISO 3166-1), of world", "two-letter country codes in capitals (ISO 3166-1), or world"));
        }
        self.check_alternatives(&mut p);
        let of_the_layers = self.layers.iter().enumerate().filter_map(|(at, layer)| Some((format!("layers[{at}].meaning"), layer.meaning.as_ref()?)));
        for (at, meaning) in self.meaning.iter().map(|meaning| ("meaning".to_owned(), meaning)).chain(of_the_layers) {
            if self.personal && (meaning.identity == Identity::StableAcrossDeliveries || meaning.complete == Complete::Yes) {
                p.add(at.clone(), Self::personal_mark(), tr("laat identity en complete op unknown", "leave identity and complete at unknown"));
            }
            for (claim, _) in meaning.evidence.iter().filter(|(claim, evidence)| evidence.place() == Some(Place::Sample) && !is_about_writing_a_date(claim)) {
                p.add(format!("{at}.evidence.{claim}.at"), "sample", tr("alleen voor properties.<naam>.date: hoe een datum geschreven is, kan het voorbeeld zelf laten zien; voor de rest de woorden van de leverancier: layer, field <naam> of page <https://…>", "only for properties.<name>.date: the sample itself can show how a date is written; for the rest the supplier's words: layer, field <name> or page <https://…>"));
            }
            if !self.own_file {
                for (claim, _) in meaning.evidence.iter().filter(|(_, evidence)| evidence.place() == Some(Place::Owner)) {
                    p.add(format!("{at}.evidence.{claim}.at"), "owner", tr("alleen bij een eigen bestand (own_file: true); anders de woorden van de leverancier: layer, field <naam> of page <https://…>", "only with a file of your own (own_file: true); otherwise the supplier's words: layer, field <name> or page <https://…>"));
                }
            }
        }
        if self.key.as_ref().is_some_and(|k| !named(&k.name)) {
            p.add("key.name", tr("leeg", "empty"), tr("de naam van de parameter of header die de sleutel draagt", "the name of the parameter or header that carries the key"));
        }
        for origin in self.key.iter().flat_map(|k| &k.origins).filter(|o| crate::gis::http::origin(o).is_none()) {
            p.add("key.origins", format!("«{origin}»"), tr("een adres met https://, waarvan de host ook de sleutel krijgt", "an address with https://, whose host also receives the key"));
        }
        for start in self.follows.iter().filter(|start| !self.may_follow(start)) {
            p.add("follows", format!("«{start}»"), tr("het begin van een adres met https:// waar de bron zelf naar doorstuurt, zoals https://opslag.voorbeeld/gegevens/; van een host die velen delen ook de eerste map", "the start of an address with https:// that the source itself leads on to, such as https://storage.example/data/; at a host that many share, its first folder too"));
        }
        for (at, code) in [("crs", &self.crs), ("request_crs", &self.request_crs)] {
            if let Some(code) = code.as_ref().filter(|c| !horizontal(c)) {
                p.add(at, format!("«{code}»"), "EPSG:nnnn");
            }
        }
        if self.finest.is_some_and(|f| !(f.is_finite() && f > 0.0)) {
            p.add("finest", format!("{:?}", self.finest), tr("meter per pixel, boven 0", "metres per pixel, above 0"));
        }
        if self.limits.max_area.is_some_and(|a| !(a.is_finite() && a > 0.0)) {
            p.add("limits.max_area", format!("{:?}", self.limits.max_area), tr("de grootste oppervlakte in m² waarvoor de dienst antwoordt, boven 0", "the largest area in m² the service answers for, above 0"));
        }
        if self.cell.is_some_and(|c| !(c.is_finite() && c > 0.0)) {
            p.add("cell", format!("{:?}", self.cell), tr("meters per cel, boven 0", "metres per cell, above 0"));
        }
        if self.technique == crate::sources::techniques::AREA_IN_ADDRESS {
            p.0.extend(crate::sources::techniques::area_in_address::faults(self));
        } else if self.answer.is_some() {
            p.add("answer", format!("{} «{}»", tr("bij techniek", "with technique"), self.technique), format!("{} {}", tr("alleen bij techniek", "only with technique"), crate::sources::techniques::AREA_IN_ADDRESS));
        }
        if (self.delivery == Delivery::Points) != (self.technique == crate::sources::techniques::POINTS) {
            p.add("delivery", format!("«{}» {} «{}»", words(&[self.delivery]), tr("bij techniek", "with technique"), self.technique), tr("delivery points hoort bij techniek points, en andersom", "delivery points belongs with technique points, and the other way round"));
        }
        if !self.find.is_empty() {
            p.0.extend(crate::sources::find::faults(self));
        }
        let (folder, file) = folder_and_file(&self.url);
        if self.url.contains(NEWEST) && (self.technique != "file" || !file.contains(NEWEST) || folder.contains(NEWEST)) || self.technique == "file" && folder.contains('*') {
            p.add("url", format!("«{}»", self.url), tr("{newest} alleen bij techniek file; {newest} en * staan in de bestandsnaam, achter de laatste /", "{newest} only with technique file; {newest} and * stand in the file name, after the last /"));
        }
        if self.names_come_from_a_list() && self.tiles.is_none() {
            p.add("tiles.index", tr("leeg", "empty"), tr("het adres van de lijst waarin de bestandsnamen staan, zoals de map zelf", "the address of the list that names the files, such as the folder itself"));
        }
        if let Some(tiles) = &self.tiles {
            let is_listed = self.url.contains('*') || self.url.contains(NEWEST);
            if tiles.index.is_none() && is_listed || tiles.index.is_some() && !is_listed && !self.is_a_grid_of_files() || tiles.index.as_ref().is_some_and(|i| !i.starts_with("https://") && !i.starts_with("http://")) {
                p.add("tiles.index", format!("{:?}", tiles.index), tr("het adres van een lijst met bestandsnamen, en in url een * op de plek die alleen de lijst kent, of {west} en {south}", "the address of a list of file names, and in url a * at the place only the list knows, or {west} and {south}"));
            }
            let boxes = |b: &[f64; 4]| (-180.0..=180.0).contains(&b[0]) && (-180.0..=180.0).contains(&b[2]) && (-90.0..=90.0).contains(&b[1]) && (-90.0..=90.0).contains(&b[3]) && b[0] < b[2] && b[1] < b[3];
            if !tiles.areas.is_empty() && (self.technique != "file" || !self.url.contains('*') || !tiles.areas.values().all(boxes)) {
                p.add("tiles.areas", format!("{:?}", tiles.areas), tr("bij techniek file: per tekst die op de plek van * in url staat, het gebied van dat bestand als [west, zuid, oost, noord] in graden", "with technique file: for each text that stands at the * in url, the area of that file as [west, south, east, north] in degrees"));
            }
            let is_one_of_many = patterned;
            if !tiles.otherwise.is_empty() && (self.technique != "points" || !is_one_of_many(&self.url) || tiles.otherwise.iter().any(|other| !named(&other.name) || !is_one_of_many(&other.url))) {
                p.add("tiles.otherwise", format!("{:?}", tiles.otherwise), tr("bij techniek points met {west} en {south} in url: [{\"name\": <de naam van een oudere uitgave>, \"url\": <haar adres, met dezelfde {west} en {south}>}], voor een plek waar url geen bestand heeft", "with technique points and {west} and {south} in url: [{\"name\": <the name of an older edition>, \"url\": <its address, with the same {west} and {south}>}], for a place where url has no file"));
            }
            if tiles.edition.as_ref().is_some_and(|edition| self.technique != "points" || !named(edition)) {
                p.add("tiles.edition", format!("{:?}", tiles.edition), tr("bij techniek points: de naam van de uitgave die url geeft", "with technique points: the name of the edition url gives"));
            }
            if tiles.origin.is_some_and(|o| !self.is_a_grid_of_files() || !o.iter().all(|v| v.is_finite())) {
                p.add("tiles.origin", format!("{:?}", tiles.origin), tr("[x, y] van een hoek van één van de bestanden, bij techniek cog, file of points met {west} en {south} in url", "[x, y] of a corner of one of the files, with technique cog, file or points and {west} and {south} in url"));
            }
            if tiles.min_zoom.zip(tiles.max_zoom).is_some_and(|(lo, hi)| lo > hi) || tiles.size == Some(0) {
                p.add("tiles", tr("min_zoom boven max_zoom of tegelgrootte 0", "min_zoom above max_zoom or tile size 0"), tr("min_zoom tot max_zoom en een tegelgrootte boven 0", "min_zoom up to max_zoom and a tile size above 0"));
            }
        }
        match &self.encoding {
            Some(_) if !matches!(self.delivery, Delivery::Image | Delivery::Heights) => {
                p.add("encoding", tr("bij objecten of punten", "with objects or points"), tr("alleen bij delivery image of heights", "only with delivery image or heights"));
            }
            Some(Encoding::Rgb24(e)) if e.scale == 0.0 || !e.scale.is_finite() || !e.offset.is_finite() || e.nodata.is_some_and(|n| n >= 1 << 24) => {
                p.add("encoding.rgb24", tr("scale 0 of nodata te groot", "scale 0 or nodata too large"), tr("scale niet 0, nodata onder 2^24", "scale not 0, nodata below 2^24"));
            }
            Some(Encoding::Band(e)) if e.scale == 0.0 || !e.scale.is_finite() || !e.offset.is_finite() || e.index == 0 => {
                p.add("encoding.band", tr("index 0 of scale 0", "index 0 or scale 0"), tr("index vanaf 1, scale niet 0", "index from 1, scale not 0"));
            }
            _ => {}
        }
        if self.layers.is_empty() {
            p.add("layers", tr("leeg", "empty"), tr("minstens één laag, zoals GIS_FORM_FIND ze noemt", "at least one layer, as GIS_FORM_FIND names them"));
        }
        for (at, filter) in self.filter.iter().enumerate() {
            check_filter(&format!("filter[{at}]"), filter, &mut p);
        }
        let mut names = BTreeSet::new();
        for (index, layer) in self.layers.iter().enumerate() {
            let here = format!("layers[{index}]");
            if !named(&layer.name) {
                p.add(format!("{here}.name"), format!("«{}»", layer.name), tr("de naam van de laag bij de leverancier", "the layer's name at the supplier"));
            } else if !names.insert(&layer.name) {
                p.add(format!("{here}.name"), format!("«{}» {}", layer.name, tr("staat er twee keer", "is there twice")), tr("elke laag één keer", "each layer once"));
            }
            for (at, filter) in layer.filter.iter().enumerate() {
                check_filter(&format!("{here}.filter[{at}]"), filter, &mut p);
            }
            let at = self.meaning_at(index);
            if self.has_passing_ids(&layer.name) && self.meaning(&layer.name).is_some_and(|m| m.identity == Identity::StableAcrossDeliveries) {
                p.add(format!("{at}.identity"), format!("stable_across_deliveries {} \"{OWN_ID}\"", tr("bij", "with")), tr("unique_in_delivery: deze dienst geeft elke rij een nieuw nummer zodra de leverancier de dataset vervangt", "unique_in_delivery: this service gives every row a new number once the supplier replaces the dataset"));
            }
            if self.personal && matches!(self.delivery, Delivery::Heights | Delivery::Points) {
                if let Some(meaning) = self.meaning(&layer.name) {
                    if let Some(height) = meaning.properties.get("height") {
                        if height.unit.is_none() {
                            p.add(format!("{at}.properties.height.unit"), tr("ontbreekt", "missing"), tr("de eenheid van de hoogte", "the unit of the heights"));
                        }
                        if !height.datum.as_deref().is_some_and(crate::gis::crs::is_vertical) {
                            p.add(format!("{at}.properties.height.datum"), height.datum.as_deref().unwrap_or(tr("ontbreekt", "missing")), tr("de EPSG-code van het verticale stelsel", "the EPSG code of the vertical coordinate system"));
                        }
                    }
                    if self.delivery == Delivery::Heights && meaning.model.is_none() {
                        p.add(format!("{at}.model"), tr("ontbreekt", "missing"), tr("ground voor de grond of surface voor de bovenkant", "ground for bare ground or surface for the top"));
                    }
                }
            }
            match (self.delivery, self.meaning(&layer.name)) {
                (Delivery::Objects, Some(meaning)) => check_objects(&at, meaning, &self.kinds, known, &mut p),
                (Delivery::Heights, Some(meaning)) => check_heights(&at, meaning, &mut p),
                (Delivery::Points, Some(meaning)) => check_points(&at, meaning, &mut p),
                (Delivery::Image, None) => {}
                (Delivery::Image, Some(meaning)) if meaning.position.is_some() && *meaning == (Meaning { position: meaning.position.clone(), evidence: meaning.evidence.clone(), ..Meaning::default() }) => check_claims(&at, meaning, &mut p),
                (Delivery::Image, Some(_)) => p.add(at, tr("een betekenis bij een beeld", "a meaning with an image"), tr("alleen meaning.position met zijn bewijs: een beeld heeft geen velden", "only meaning.position with its evidence: an image has no fields")),
                (_, None) => p.add(at, tr("ontbreekt", "missing"), tr("de betekenis: kind, identifier, status en properties", "the meaning: kind, identifier, status and properties")),
            }
        }
        if self.filled_by.as_ref().is_some_and(|b| b.trim().is_empty()) {
            p.add("filled_by", tr("leeg", "empty"), tr("wie het invulde, of weglaten", "who filled it in, or leave it out"));
        }
        for (at, question) in self.questions.iter().enumerate() {
            if question.ask.trim().is_empty() || question.claim.trim().is_empty() {
                p.add(format!("questions[{at}]"), tr("lege vraag", "empty question"), tr("claim en ask, of de vraag weghalen als ze beantwoord is", "claim and ask, or remove the question once it is answered"));
            }
        }
        if let Some(check) = &self.check {
            self.check_check(check, &mut p);
        }
        p.list()
    }

    fn check_check(&self, check: &Check, p: &mut Problems) {
        if check.by.as_ref().is_some_and(|b| b.trim().is_empty()) {
            p.add("check.by", tr("leeg", "empty"), tr("wie controleerde, of weglaten", "who checked, or leave it out"));
        }
        if let Some(sample) = &check.sample {
            let [w, s, e, n] = sample.area;
            if !horizontal(&sample.crs) || w >= e || s >= n {
                p.add("check.sample", format!("{:?} {}", sample.area, sample.crs), tr("area [minx, miny, maxx, maxy] met min onder max, crs EPSG:nnnn", "area [minx, miny, maxx, maxy] with min below max, crs EPSG:nnnn"));
            }
        }
        if check.expect.until.is_some() && check.expect.last_day().is_none() {
            p.add("check.expect.until", format!("«{}»", check.expect.until.as_deref().unwrap_or_default()), tr("de laatste dag van een reeks die in deze controle meetelt, als jjjj-mm-dd", "the last day of a series that counts in this check, as yyyy-mm-dd"));
        }
        if check.expect.count.is_some_and(|[lo, hi]| lo > hi) {
            p.add("check.expect.count", format!("{:?}", check.expect.count), "[min, max]");
        }
        let apart = check.expect.values_apart();
        if apart && check.expect.values.iter().any(|v| v.equals.is_some()) || !apart && check.expect.digest.is_some() {
            p.add("check.expect", tr("waarden met en zonder equals, of equals naast digest", "values with and without equals, or equals beside digest"), tr("equals bij elke waarde, of bij geen enkele en dan één digest, die GIS_FORM_CHECK zelf schrijft", "equals with every value, or with none and then one digest, which GIS_FORM_CHECK writes itself"));
        }
        if check.expect.digest.as_deref().is_some_and(|d| !apart::is_digest(d)) || apart && check.digest.is_some() && check.expect.digest.is_none() {
            p.add("check.expect.digest", check.expect.digest.clone().unwrap_or_else(|| tr("ontbreekt", "missing").into()), tr("laat weg; GIS_FORM_CHECK schrijft hem met VALUES=<bestand met de waarden>", "leave it out; GIS_FORM_CHECK writes it with VALUES=<file of the values>"));
        }
        for (at, expected) in check.expect.values.iter().enumerate() {
            let here = format!("check.expect.values[{at}]");
            if self.delivery == Delivery::Image {
                if expected.property != "image" || !matches!(expected.equals, Some(Expectation::Text(_))) {
                    p.add(here, format!("«{}»", expected.property), tr("{\"id\": \"west zuid oost noord\", \"property\": \"image\", \"equals\": <adres waarop de leverancier dit vak als beeld geeft>, \"tolerance\": <gemiddeld kleurverschil 0-255>}", "{\"id\": \"west south east north\", \"property\": \"image\", \"equals\": <address at which the supplier gives this box as an image>, \"tolerance\": <mean colour difference 0-255>}"));
                }
                continue;
            }
            let layer = match &expected.layer {
                Some(layer) => layer.as_str(),
                None if self.layers.len() == 1 => self.layers[0].name.as_str(),
                None => {
                    p.add(format!("{here}.layer"), tr("ontbreekt", "missing"), tr("de laag, want het formulier heeft er meer", "the layer, because the form has several"));
                    continue;
                }
            };
            let Some(meaning) = self.meaning(layer) else {
                p.add(format!("{here}.layer"), format!("«{layer}»"), tr("een laag van dit formulier met een betekenis", "a layer of this form with a meaning"));
                continue;
            };
            let possible = possible_kinds(meaning, &self.kinds).unwrap_or_default();
            if !possible.is_empty() && !["status", "position"].contains(&expected.property.as_str()) && !possible.iter().any(|k| k.property(&expected.property).is_some()) {
                let known: BTreeSet<&String> = possible.iter().flat_map(|k| k.properties.keys()).collect();
                p.add(format!("{here}.property"), format!("«{}»", expected.property), format!("{} {}", tr("één van", "one of"), known.into_iter().cloned().collect::<Vec<_>>().join(", ")));
            }
            if expected.property == "position" && (expected.equals.is_some() && expected.position().is_none() || check.sample.is_none()) {
                p.add(here.clone(), format!("{:?}", expected.equals), tr("{\"id\": …, \"property\": \"position\", \"equals\": \"x y\" in het stelsel van check.sample, \"tolerance\": <meter>}", "{\"id\": …, \"property\": \"position\", \"equals\": \"x y\" in the CRS of check.sample, \"tolerance\": <metres>}"));
            }
            if expected.tolerance.is_nan() || expected.tolerance < 0.0 {
                p.add(format!("{here}.tolerance"), expected.tolerance.to_string(), tr("0 of meer", "0 or more"));
            }
            if let Some(d) = expected.datum.as_deref().filter(|d| Datum::written(d).is_none()) {
                p.add(format!("{here}.datum"), format!("«{d}»"), written_datum());
            }
        }
    }
}

fn check_filter(at: &str, filter: &Filter, p: &mut Problems) {
    if !named(&filter.field) {
        p.add(format!("{at}.field"), format!("«{}»", filter.field), tr("een veldnaam van de laag", "a field name of the layer"));
    }
    let ok = match (filter.op, &filter.value) {
        (Op::Null | Op::NotNull, None) => true,
        (Op::In, Some(Value::Array(_))) => filter.accepted().next().is_some() && filter.accepted().all(scalar),
        (Op::Equal | Op::NotEqual | Op::Less | Op::Greater, Some(value)) => scalar(value),
        (Op::StartsWith | Op::NotStartsWith | Op::EndsWith, Some(value)) => {
            let texts = filter.beginnings();
            texts.len() == value.as_array().map_or(1, Vec::len) && !texts.is_empty() && texts.iter().all(|t| !t.trim().is_empty())
        }
        _ => false,
    };
    if !ok {
        let right = match filter.op {
            Op::Null | Op::NotNull => tr("geen value bij null en notnull", "no value with null and notnull"),
            Op::In => tr("value: een lijst van waarden; null erbij houdt ook rijen waar het veld leeg is", "value: a list of values; null among them keeps rows where the field is empty too"),
            Op::EndsWith => tr("value: het einde van de tekst, of een lijst daarvan", "value: the end of the text, or a list of them"),
            Op::StartsWith | Op::NotStartsWith => tr("value: het begin van de tekst, of een lijst daarvan", "value: the beginning of the text, or a list of them"),
            _ => tr("value: één tekst of getal", "value: one text or number"),
        };
        p.add(format!("{at}.value"), format!("{:?}", filter.value), right);
    }
}

pub fn possible_kinds<'a>(meaning: &Meaning, kinds: &'a Kinds) -> Result<Vec<&'a Kind>, String> {
    let references: Vec<&String> = match (&meaning.kind, &meaning.kind_from) {
        (Some(kind), None) => vec![kind],
        (None, Some(from)) if named(&from.field) && !from.map.is_empty() => from.map.values().collect(),
        _ => return Err(tr("Geef kind, of kind_from met een veld en een tabel.", "Give kind, or kind_from with a field and a map.").into()),
    };
    references.into_iter().map(|r| kinds.get(r).ok_or_else(|| format!("{r} · {}", tr("onbekende soort", "unknown kind")))).collect()
}

const GONE: [&str; 30] = ["enlevé", "abattu", "disparu", "détruit", "détruite", "cancelado", "cancelada", "eliminado", "eliminada", "suprimido", "felled", "gekapt", "gerooid", "gefällt", "abgebrochen", "removed", "demolished", "demolition", "verwijderd", "gesloopt", "démoli", "démolie", "supprimé", "abgerissen", "entfernt", "rückgebaut", "retirado", "demolido", "rimosso", "demolito"];

const YES: [&str; 11] = ["true", "1", "yes", "y", "t", "oui", "vrai", "ja", "si", "sí", "sim"];

pub(crate) fn gone_words() -> impl Iterator<Item = &'static str> {
    GONE.into_iter()
}

pub(super) fn tells_gone(field: &str, term: &str) -> bool {
    let [field, term] = [field, term].map(|word| word.trim().to_lowercase());
    let gone = |word: &String| GONE.contains(&word.as_str());
    gone(&term) || gone(&field) && YES.contains(&term.as_str())
}

fn check_objects(at: &str, meaning: &Meaning, kinds: &Kinds, known: &Kinds, p: &mut Problems) {
    if let Some(status) = &meaning.status {
        let priority = matches!(status, StatusSource::Priority(_));
        if priority && status.rules().is_empty() {
            p.add(format!("{at}.status"), tr("lege lijst", "empty list"), tr("minstens één veld met een statustabel", "at least one field with a status map"));
        }
        for (i, rule) in status.rules().iter().enumerate() {
            let path = if priority { format!("{at}.status[{i}]") } else { format!("{at}.status") };
            if !named(&rule.field) {
                p.add(format!("{path}.field"), tr("lege veldnaam", "empty field name"), tr("de veldnaam zoals de leverancier hem schrijft", "the field name as the supplier writes it"));
            }
            if priority && rule.map.is_empty() {
                p.add(format!("{path}.map"), tr("lege tabel", "empty map"), tr("minstens één veldwaarde met een status", "at least one field value with a status"));
            }
            for (term, _) in rule.map.iter().filter(|(term, status)| **status == Status::Removed && tells_gone(&rule.field, term)) {
                p.add(
                    format!("{path}.map.{term}"),
                    format!("«{term}» → removed"),
                    tr("removed betekent: staat er nog, het ontwerp of de leverancier haalt het weg. Wat de leverancier al weg noemt, is geen ding meer: laat het weg met een filter op de laag", "removed means: still there, the design or the supplier takes it away. What the supplier calls gone is no thing any more: leave it out with a filter on the layer"),
                );
            }
        }
    }
    let known_kinds = || format!("{} {}. {}", tr("één van", "one of"), known.ids().join(", "), tr("Een eigen soort leg je naast het formulier, als kinds/<soort>@1.json; neem die map mee als je het formulier kopieert", "Put a kind of your own beside the form, as kinds/<kind>@1.json; take that folder along when you copy the form"));
    let possible: Vec<&Kind> = match (&meaning.kind, &meaning.kind_from) {
        (Some(_), Some(_)) => {
            p.add(format!("{at}.kind_from"), tr("naast kind", "beside kind"), tr("kind of kind_from, niet allebei", "kind or kind_from, not both"));
            Vec::new()
        }
        (None, None) => {
            p.add(format!("{at}.kind"), tr("ontbreekt", "missing"), known_kinds());
            Vec::new()
        }
        (Some(kind), None) => match kinds.get(kind) {
            Some(k) => vec![k],
            None => {
                p.add(format!("{at}.kind"), format!("«{kind}»"), known_kinds());
                Vec::new()
            }
        },
        (None, Some(from)) => {
            if !named(&from.field) || from.map.is_empty() {
                p.add(format!("{at}.kind_from"), tr("zonder veld of tabel", "without field or map"), tr("field en map: waarde → soort", "field and map: value → kind"));
            }
            from.map.iter().filter_map(|(value, kind)| {
                let found = kinds.get(kind);
                if found.is_none() {
                    p.add(format!("{at}.kind_from.map.{value}"), format!("«{kind}»"), known_kinds());
                }
                found
            }).collect()
        }
    };
    for (n, statement) in meaning.quality.iter().flat_map(|q| q.says.iter()).enumerate() {
        if statement.measured.is_some() || statement.says.trim().is_empty() || !matches!(statement.place(), Some(Place::Page(_) | Place::Layer)) {
            p.add(format!("{at}.quality.says[{n}]"), tr("geen woorden of geen plaats", "no words or no place"), tr("wat de leverancier letterlijk over de kwaliteit van de hele laag zegt, met at: page <https://…> of layer", "what the supplier literally says about the quality of the whole layer, with at: page <https://…> or layer"));
        }
    }
    let fields = [("identifier", meaning.identifier.iter().collect::<Vec<_>>()), ("version", meaning.version.iter().collect()), ("quality.from", meaning.quality.iter().filter_map(|q| q.from.as_ref()).collect()), ("keep", meaning.keep.iter().flatten().collect())];
    for (key, names) in fields {
        if names.iter().any(|f| !named(f)) {
            p.add(format!("{at}.{key}"), tr("lege veldnaam", "empty field name"), tr("veldnamen zoals de leverancier ze schrijft", "field names as the supplier writes them"));
        }
    }
    for (role, relation) in &meaning.relations {
        if relation.fields().iter().any(|f| !named(f)) || relation.when().is_some_and(BTreeMap::is_empty) {
            p.add(format!("{at}.relations.{role}"), tr("lege veldnaam", "empty field name"), tr("het veld met het nummer van het andere object", "the field holding the other object's number"));
        }
    }
    if meaning.identity != Identity::Unknown && meaning.identifier.is_empty() {
        p.add(format!("{at}.identity"), tr("zonder identifier", "without identifier"), tr("een identifier, of identity weglaten", "an identifier, or leave identity out"));
    }
    check_claims(at, meaning, p);
    for (name, series) in &meaning.series {
        check_series(&format!("{at}.series.{name}"), name, series, p);
        if !meaning.properties.keys().any(|property| meaning.series_of_property(property) == Some(name.as_str())) {
            p.add(format!("{at}.series.{name}"), tr("geen eigenschap leest deze reeks", "no property reads this series"), format!("properties.<…>: {{\"from\": \"@{name}.last\"}}"));
        }
    }
    for (property, source) in &meaning.properties {
        let unknown = |field: &&String| meaning.series_behind(field).is_some_and(|name| !crate::sources::series::RESULTS.contains(&&field[name.len() + 2..]));
        for field in source.fields().iter().filter(unknown) {
            p.add(format!("{at}.properties.{property}.from"), format!("«{field}»"), format!("{} {}", tr("na de naam van de reeks één van", "after the name of the series one of"), crate::sources::series::RESULTS.join(", ")));
        }
    }
    if let Some(LineStart::Field(map)) = &meaning.start {
        if !named(&map.field) || map.map.is_empty() {
            p.add(format!("{at}.start"), tr("zonder veld of tabel", "without field or map"), tr("field en map: waarde → first_vertex of last_vertex", "field and map: value → first_vertex or last_vertex"));
        }
    }
    if meaning.start.is_some() && !possible.iter().any(|k| k.has_ends()) {
        p.add(format!("{at}.start"), tr("bij een soort zonder begin en eind", "with a kind without a start and an end"), tr("weglaten", "leave it out"));
    }
    for kind in &possible {
        for role in meaning.relations.keys().filter(|r| !kind.relations.contains_key(*r)) {
            p.add(format!("{at}.relations.{role}"), format!("{} {}", kind.id(), tr("kent deze relatie niet", "has no such relation")), format!("{} {}", tr("één van", "one of"), kind.relations.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        for (name, source) in &meaning.properties {
            let here = format!("{at}.properties.{name}");
            match kind.property(name) {
                Some(property) => check_source(&here, property, source, Some(kind.shape), p),
                None => p.add(here, format!("{} {}", kind.id(), tr("kent deze eigenschap niet", "has no such property")), format!("{} {}", tr("één van", "one of"), kind.properties.keys().cloned().collect::<Vec<_>>().join(", "))),
            }
        }
    }
}

fn check_series(at: &str, name: &str, series: &Series, p: &mut Problems) {
    if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') || name.is_empty() {
        p.add(at, format!("«{name}»"), tr("een naam van kleine letters, cijfers en _", "a name of lowercase letters, digits and _"));
    }
    if series.addresses.is_empty() {
        p.add(format!("{at}.addresses"), tr("leeg", "empty"), tr("minstens één adres, de beste reeks eerst", "at least one address, the best series first"));
    }
    if series.origin.as_deref().is_some_and(|origin| crate::gis::http::origin(origin).is_none()) {
        p.add(format!("{at}.origin"), format!("«{}»", series.origin.as_deref().unwrap_or_default()), tr("de server van de reeksen, zoals https://dienst.voorbeeld", "the server of the series, such as https://service.example"));
    }
    for address in &series.addresses {
        let fields = kinds::placeholders(address);
        let written = fields.as_ref().is_ok_and(|f| !f.is_empty() && f.iter().all(|(field, unit)| named(field) && unit.is_none()));
        let before = address.split('{').next().unwrap_or_default();
        let placed = if before.is_empty() { series.origin.is_some() } else { before.split_once("://").is_some_and(|(_, rest)| rest.contains('/')) && crate::gis::http::origin(before).is_some() };
        if !written || !placed {
            p.add(format!("{at}.addresses"), format!("«{address}»"), tr("\"{veld}\" voor een veld met het hele adres, met origin erbij: de server waar die adressen heen mogen; of een adres met velden erin, zoals https://dienst.voorbeeld/{nummer}/metingen", "\"{field}\" for a field that holds the whole address, with origin beside it: the server those addresses may lead to; or an address with fields in it, such as https://service.example/{number}/readings"));
        }
    }
    if series.rows.format == RowFormat::Csv && series.rows.path.is_some() || series.rows.format == RowFormat::Json && series.rows.separator.is_some() {
        p.add(format!("{at}.rows"), tr("path bij csv, of separator bij json", "path with csv, or separator with json"), tr("path is de weg naar de rijen in JSON, separator het teken tussen kolommen in CSV", "path is the way to the rows in JSON, separator the character between columns in CSV"));
    }
    let columns: BTreeSet<&String> = series.rows.columns.iter().collect();
    if columns.len() != series.rows.columns.len() {
        p.add(format!("{at}.rows.columns"), series.rows.columns.join(", "), tr("elke naam één keer", "each name once"));
    }
    for column in series.columns_read() {
        if !named(column) || !columns.is_empty() && !columns.contains(column) {
            p.add(at, format!("«{column}»"), if columns.is_empty() { tr("een kolom uit de kop van de CSV of een veld van een rij", "a column from the CSV header or a field of a row").to_owned() } else { format!("{} {}", tr("één van rows.columns:", "one of rows.columns:"), series.rows.columns.join(", ")) });
        }
    }
    for (index, filter) in series.use_only.iter().enumerate() {
        check_filter(&format!("{at}.use_only[{index}]"), filter, p);
    }
    if series.limits.as_ref().is_some_and(|l| l.below.is_empty() && l.above.is_empty()) {
        p.add(format!("{at}.limits"), tr("zonder below en above", "without below and above"), tr("de woorden in reason die zeggen dat de waarde onder of boven het meetbereik lag", "the words in reason that say the value lay below or above the measuring range"));
    }
    if series.most_objects == Some(0) || series.most_megabytes == Some(0) {
        p.add(at, "0", tr("most_objects en most_megabytes boven 0", "most_objects and most_megabytes above 0"));
    }
}

fn check_claims(at: &str, meaning: &Meaning, p: &mut Problems) {
    if let Some(position) = &meaning.position {
        if crs::known(&position.kept_in).is_none() {
            p.add(format!("{at}.position.kept_in"), format!("«{}»", position.kept_in), tr("het stelsel waarin de leverancier de gegevens bijhoudt, als EPSG-code", "the system the supplier keeps the data in, as an EPSG code"));
        }
        if let Err(e) = position.publishing() {
            p.add(format!("{at}.position.published_by"), format!("«{}»", position.published_by), e);
        }
    }
    let claims = meaning.claims();
    let disputable: Vec<String> = claims.iter().cloned().chain(["geometry", "identity", "complete"].map(String::from)).collect();
    for (key, measured) in &meaning.contradicted {
        if !disputable.contains(key) || measured.trim().is_empty() {
            p.add(format!("{at}.contradicted.{key}"), tr("geen bewering, of zonder wat er gemeten is", "no claim, or without what was measured"), format!("{} {}", tr("één van", "one of"), disputable.join(", ")));
        }
    }
    for (key, evidence) in &meaning.evidence {
        let here = format!("{at}.evidence.{key}");
        if !claims.contains(key) {
            p.add(&here, tr("niets in de betekenis beweert dit", "nothing in the meaning claims this"), format!("{} {}", tr("één van", "one of"), claims.join(", ")));
        }
        for own in meaning.own_datums(key).filter(|own| evidence.measured.is_none() && !own.said_in(&evidence.says)) {
            p.add(format!("{here}.says"), format!("«{}»", evidence.says), format!("{} {own}", tr("de woorden waarin de leverancier dit peil bij naam noemt:", "the words in which the supplier names this datum:")));
        }
        match &evidence.measured {
            Some(measured) => {
                if !evidence.says.is_empty() || !evidence.at.is_empty() {
                    p.add(&here, tr("woorden én meting", "words and a measurement"), tr("één bewijs per bewering: de woorden van de leverancier, of een meting", "one piece of evidence per claim: the supplier's words, or a measurement"));
                }
                check_measured(&here, measured, p);
            }
            None if evidence.except.is_some() && evidence.says.trim().is_empty() => {
                p.add(format!("{here}.except"), tr("zonder de woorden van de leverancier", "without the supplier's words"), tr("except hoort bij woorden: wat ze zeggen, en waar een meting liet zien dat ze niet kloppen", "except goes with words: what they say, and where a measurement showed they do not hold"));
            }
            None => {
                if evidence.says.trim().is_empty() {
                    p.add(format!("{here}.says"), tr("leeg", "empty"), tr("de woorden van de leverancier zelf, letterlijk, of measured", "the supplier's own words, verbatim, or measured"));
                }
                if evidence.place().is_none() {
                    p.add(format!("{here}.at"), format!("«{}»", evidence.at), tr("layer, field <veldnaam> of page <https://…>", "layer, field <field name> or page <https://…>"));
                }
                if let Some(except) = &evidence.except {
                    check_measurement(&format!("{here}.except"), except, p);
                }
            }
        }
    }
}

fn check_heights(at: &str, meaning: &Meaning, p: &mut Problems) {
    let only_height = meaning.properties.keys().eq(["height"].iter().copied());
    if meaning.kind.is_some() || meaning.kind_from.is_some() || !only_height || meaning.properties["height"].band.is_none() {
        p.add(at, tr("meer dan een hoogte", "more than a height"), tr("alleen properties.height, uit een band", "only properties.height, from a band"));
        return;
    }
    if meaning.accuracy.as_ref().is_some_and(|a| [a.vertical, a.horizontal].iter().flatten().any(|v| !(v.is_finite() && *v >= 0.0)) || a.vertical.is_none() && a.horizontal.is_none()) {
        p.add(format!("{at}.accuracy"), format!("{:?}", meaning.accuracy), tr("vertical en/of horizontal in meters, 0 of meer", "vertical and/or horizontal in metres, 0 or more"));
    }
    let height = Property { quantity: Some(Quantity::Elevation), ..Property::default() };
    check_source(&format!("{at}.properties.height"), &height, &meaning.properties["height"], None, p);
}

fn check_points(at: &str, meaning: &Meaning, p: &mut Problems) {
    let asked = tr("properties.height {\"geometry\": \"z\", \"unit\": …, \"datum\": …}, en als de leverancier zijn punten indeelt properties.class {\"from\": \"classification\", \"map\": {\"2\": \"ground\", …}}; niets anders", "properties.height {\"geometry\": \"z\", \"unit\": …, \"datum\": …}, and where the supplier sorts its points properties.class {\"from\": \"classification\", \"map\": {\"2\": \"ground\", …}}; nothing else");
    let class = meaning.properties.get("class");
    let height = meaning.properties.get("height").filter(|height| height.geometry.is_some());
    let numbers = |class: &PropertySource| class.map.keys().all(|number| number.parse::<u8>().is_ok()) && !class.map.is_empty();
    let is_more = meaning.properties.keys().any(|name| !["height", "class"].contains(&name.as_str())) || class.is_some_and(|class| class.from.as_deref() != Some("classification") || !numbers(class));
    let Some(height) = height.filter(|_| !is_more && meaning.kind.is_none() && meaning.kind_from.is_none()) else {
        return p.add(at, tr("geen betekenis van een puntenwolk", "not the meaning of a point cloud"), asked);
    };
    let elevation = Property { quantity: Some(Quantity::Elevation), ..Property::default() };
    check_source(&format!("{at}.properties.height"), &elevation, height, Some(Shape::Point), p);
    if let Some(class) = class {
        let terms = crate::sources::points::CLASSES.iter().map(|class| class.term.to_owned()).collect();
        check_source(&format!("{at}.properties.class"), &Property { value_type: Some(ValueType::Term), terms, ..Property::default() }, class, Some(Shape::Point), p);
    }
    check_claims(at, meaning, p);
}

fn check_measured(at: &str, measured: &Measured, p: &mut Problems) {
    if measured.accuracy.is_some_and(|a| !(a.is_finite() && a > 0.0)) {
        p.add(format!("{at}.measured.accuracy"), tr("geen getal boven 0", "no number above 0"), tr("in meters: binnen hoeveel de bewering klopt", "in metres: within how much the claim holds"));
    }
    for (part, m) in [("first", Some(&measured.first)), ("repeated", measured.repeated.as_ref())] {
        let Some(m) = m else { continue };
        check_measurement(&format!("{at}.measured.{part}"), m, p);
    }
    if let Some(repeated) = &measured.repeated {
        if repeated.by.trim().eq_ignore_ascii_case(measured.first.by.trim()) {
            p.add(format!("{at}.measured.repeated.by"), repeated.by.clone(), tr("een ander dan wie de eerste meting deed", "somebody other than who did the first measurement"));
        }
    }
}

fn check_measurement(here: &str, m: &Measurement, p: &mut Problems) {
    if m.by.trim().is_empty() || m.result.trim().is_empty() || m.objects == 0 {
        p.add(here, tr("onvolledig", "incomplete"), tr("by, result en objects (hoeveel objecten vergeleken)", "by, result and objects (how many objects were compared)"));
    }
    if chrono::NaiveDate::parse_from_str(m.on.trim(), "%Y-%m-%d").is_err() {
        p.add(format!("{here}.on"), format!("«{}»", m.on), tr("de datum van de meting, JJJJ-MM-DD", "the date of the measurement, YYYY-MM-DD"));
    }
    if !(m.against.address.starts_with("https://") || m.against.address.starts_with("http://")) {
        p.add(format!("{here}.against.address"), format!("«{}»", m.against.address), tr("het adres van de bron waarmee vergeleken is", "the address of the source compared with"));
    }
    if m.against.datum.as_deref().is_some_and(|d| Datum::written(d).is_none()) {
        p.add(format!("{here}.against.datum"), format!("«{}»", m.against.datum.clone().unwrap_or_default()), written_datum());
    }
    if m.against.said.as_ref().is_some_and(|e| e.measured.is_some() || e.place().is_none() || e.says.trim().is_empty()) {
        p.add(format!("{here}.against.said"), tr("geen woorden", "no words"), tr("de woorden van de eigenaar van die bron over zijn eenheid en peil, met at", "the words of that source's owner about its unit and datum, with at"));
    }
    if m.rows_digest.as_deref().is_some_and(|d| !apart::is_digest(d) || !(m.rows.is_empty() && m.points.is_empty())) {
        p.add(format!("{here}.rows_digest"), tr("geen digest, of naast rows", "no digest, or beside rows"), tr("laat weg; GIS_FORM_CHECK schrijft hem met VALUES=<bestand>", "leave it out; GIS_FORM_CHECK writes it with VALUES=<file>"));
    }
    if !(m.rows.is_empty() && m.points.is_empty()) && m.expect.is_none_or(|[lo, hi]| !(lo.is_finite() && hi.is_finite() && lo <= hi)) {
        p.add(format!("{here}.expect"), tr("ontbreekt bij rows", "missing with rows"), tr("[laag, hoog]: verwijzing min waarde, in meters, bij een hoek in graden", "[low, high]: reference minus value, in metres, for an angle in degrees"));
    }
}

pub fn filled_to(width: &str) -> Option<usize> {
    width.strip_prefix('0').filter(|digits| digits.len() == 1).and_then(|digits| digits.parse().ok()).filter(|width| *width > 0)
}

pub fn pieces(template: &str) -> Option<Vec<(&str, bool)>> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('[') {
        let (optional, after) = after.split_once(']')?;
        if before.contains(']') || optional.contains('[') || !optional.contains('{') {
            return None;
        }
        out.extend([(before, false), (optional, true)]);
        rest = after;
    }
    (!rest.contains(']')).then(|| out.push((rest, false)))?;
    out.retain(|(piece, _)| !piece.is_empty());
    Some(out)
}

fn check_source(at: &str, property: &Property, source: &PropertySource, shape: Option<Shape>, p: &mut Problems) {
    let (quantity, value_type, terms) = (property.quantity, property.value_type(), &property.terms);
    let origins = [source.from.is_some(), source.geometry.is_some(), source.band.is_some(), source.template.is_some(), source.value.is_some()];
    if origins.iter().filter(|o| **o).count() != 1 {
        p.add(at, format!("{} {}", origins.iter().filter(|o| **o).count(), tr("bronnen", "origins")), tr("precies één van from, geometry, band, template of value", "exactly one of from, geometry, band, template or value"));
    }
    let number = value_type == ValueType::Number;
    if source.from.as_deref().is_some_and(|f| !named(f)) {
        p.add(format!("{at}.from"), tr("lege veldnaam", "empty field name"), tr("de veldnaam zoals de leverancier hem schrijft", "the field name as the supplier writes it"));
    }
    if source.band == Some(0) || source.band.is_some() != shape.is_none() {
        p.add(format!("{at}.band"), format!("{:?}", source.band), tr("band vanaf 1, alleen bij hoogtes", "band from 1, only with heights"));
    }
    if source.geometry.is_some() && (!matches!(shape, Some(Shape::Point | Shape::Line)) || !number) {
        p.add(format!("{at}.geometry"), "z", tr("geometry z geeft alleen een getal van een punt of een lijn: aan een eind van de lijn, of van een lijn waarvan alle punten hetzelfde getal hebben", "geometry z gives only a number of a point or a line: at an end of the line, or of a line whose points all have the same number"));
    }
    if source.geometry.is_some() && number && quantity != Some(Quantity::Elevation) && source.sign.is_none() {
        p.add(format!("{at}.sign"), tr("ontbreekt", "missing"), tr("same als een positieve derde coördinaat een positieve waarde van deze eigenschap is, zoals een diepte die naar beneden telt; opposite als hij andersom telt. De leverancier moet het zeggen: een derde coördinaat heet in GeoJSON een hoogte", "same when a positive third coordinate is a positive value of this property, such as a depth that counts downwards; opposite when it counts the other way. The supplier must say so: GeoJSON calls a third coordinate a height"));
    }
    if source.sign.is_some() && (!number || quantity == Some(Quantity::Angle) || source.from.is_none() && source.geometry.is_none()) {
        p.add(format!("{at}.sign"), tr("bij iets anders dan een getal van de leverancier", "with something else than a number of the supplier"), tr("weglaten: alleen voor een getal uit from of geometry, en niet voor een hoek", "leave it out: only for a number from from or geometry, and not for an angle"));
    }
    let text_date = value_type == ValueType::Text && source.from.is_some() && match source.date {
        Some(DateFrom::EpochS | DateFrom::EpochMs) => property.tells_a_date(),
        Some(DateFrom::Iso) => property.words.iter().flatten().any(|w| w == "year"),
        _ => false,
    };
    if !text_date && (value_type == ValueType::Date && (source.from.is_some() || source.template.is_some())) != source.date.is_some() {
        let right = if source.date.is_some() { tr("weglaten: alleen voor een datum uit een of meer velden", "leave it out: only for a date from one or more fields") } else { tr("hoe de leverancier de datum schrijft: iso (2026-12-28T13:33:26Z, 2026-12-28), epoch_s of epoch_ms (seconden of milliseconden sinds 1970), of een patroon zoals %d/%m/%Y %H:%M", "how the supplier writes the date: iso (2026-12-28T13:33:26Z, 2026-12-28), epoch_s or epoch_ms (seconds or milliseconds since 1970), or a pattern such as %d/%m/%Y %H:%M") };
        p.add(format!("{at}.date"), source.date.as_ref().map_or_else(|| tr("ontbreekt", "missing").to_owned(), |date| words(&[date])), right);
    }
    if let Some(DateFrom::Pattern(pattern)) = source.date.as_ref().filter(|date| !date.can_be_read()) {
        p.add(format!("{at}.date"), format!("«{pattern}»"), tr("iso, epoch_s, epoch_ms, of een patroon dat alles bewaart wat er staat, zoals %d/%m/%Y %H:%M: minstens het jaar, een uur met zijn minuten, %I met %p, en een tijdzone als %z of als %Z (UTC, GMT, Z), niet als losse letters", "iso, epoch_s, epoch_ms, or a pattern that keeps all that is written, such as %d/%m/%Y %H:%M: at least the year, an hour with its minutes, %I with %p, and a time zone as %z or as %Z (UTC, GMT, Z), not as plain letters"));
    }
    let counted = matches!(source.date, Some(DateFrom::EpochS | DateFrom::EpochMs));
    if counted && source.template.is_some() || source.around_1970.is_some() && !counted {
        p.add(format!("{at}.date"), source.date.as_ref().map_or_else(|| tr("ontbreekt", "missing").to_owned(), |date| words(&[date])), tr("epoch_s en epoch_ms horen bij één veld (from); around_1970 hoort alleen bij epoch_s of epoch_ms", "epoch_s and epoch_ms belong with one field (from); around_1970 belongs only with epoch_s or epoch_ms"));
    }
    if let Some(zone) = source.day_in.as_deref().filter(|zone| source.date.is_none() || moment::zone(zone).is_none()) {
        p.add(format!("{at}.day_in"), format!("«{zone}»"), tr("alleen naast date: de tijdzone waarin elke waarde het begin van een dag is, zoals Europe/Oslo, America/New_York of UTC", "only beside date: the time zone in which every value is the start of a day, such as Europe/Oslo, America/New_York or UTC"));
    }
    let sound = |factor: Option<f64>, may_be_zero: bool| factor.is_none_or(|n| n.is_finite() && (may_be_zero || n != 0.0));
    if source.is_packed() && !(number && (source.from.is_some() || source.geometry.is_some()) && source.classes.is_empty() && sound(source.scale, false) && sound(source.offset, true)) {
        p.add(format!("{at}.scale"), format!("{:?} {:?}", source.scale, source.offset), tr("alleen voor een getal uit een veld: scale is waarmee je het geleverde getal vermenigvuldigt (0.1 voor tienden) en offset wat je daarna optelt; samen geven ze het getal in unit", "only for a number from a field: scale is what the number delivered is multiplied by (0.1 for tenths) and offset what is added after that; together they give the number in unit"));
    }
    if let Some(template) = &source.template {
        let fields = kinds::placeholders(template);
        let filled = |width: &Option<String>| width.as_deref().is_none_or(|width| filled_to(width).is_some());
        if !matches!(value_type, ValueType::Text | ValueType::Date) || pieces(template).is_none_or(|p| p.iter().all(|(_, optional)| *optional)) || fields.as_ref().map_or(true, |f| f.iter().any(|(f, width)| !named(f) || !filled(width))) {
            p.add(format!("{at}.template"), format!("«{template}»"), tr("tekst met {veld} erin, voor een tekst of een datum; {veld:04} vult een geheel getal aan met nullen tot vier cijfers, en een stuk tussen [ ] valt weg als zijn veld leeg is", "text with {field} in it, for a text or a date; {field:04} fills a whole number with zeros up to four digits, and a part between [ ] is left out where its field is empty"));
        }
    }
    if let Some(value) = &source.value {
        let fits = match value_type {
            ValueType::Term => value.as_str().is_some_and(|v| terms.iter().any(|t| t == v)),
            ValueType::Text => value.is_string(),
            ValueType::Date => value.as_str().is_some_and(|date| crate::things::moment::iso(date).is_some()),
            _ => false,
        };
        if !fits {
            let right = if value_type == ValueType::Term { format!("{} {}", tr("één van", "one of"), terms.join(", ")) } else { tr("één vaste tekst, alleen bij tekst of een term", "one fixed text, only for text or a term").to_owned() };
            p.add(format!("{at}.value"), value.to_string(), right);
        }
    }
    if let Some(next) = &source.otherwise {
        let at = format!("{at}.otherwise");
        if !matches!(value_type, ValueType::Text | ValueType::Term | ValueType::Date) {
            p.add(&at, tr("bij een getal", "with a number"), tr("alleen bij tekst of een term", "only for text or a term"));
        }
        if next.otherwise.is_some() {
            p.add(format!("{at}.otherwise"), tr("nog een", "another one"), tr("één tweede bron", "one second origin"));
        }
        check_source(&at, property, next, shape, p);
    }
    if value_type == ValueType::Table {
        p.add(at, tr("een tabel", "a table"), tr("een tabel komt nog uit geen enkel veld; laat hem weg", "a table comes from no field yet; leave it out"));
    }
    match (quantity, &source.unit) {
        (Some(_), Some(unit)) if property.reads(unit) => {}
        (Some(_), Some(unit)) => p.add(format!("{at}.unit"), format!("«{unit}»"), property.units_it_reads()),
        (Some(_), None) if source.value.is_none() && source.band.is_none() => p.add(format!("{at}.unit"), tr("ontbreekt", "missing"), format!("{} {}", tr("de eenheid van de leverancier:", "the supplier's unit:"), property.units_it_reads())),
        (None, Some(unit)) => p.add(format!("{at}.unit"), format!("«{unit}»"), tr("geen eenheid: dit is geen getal", "no unit: this is not a number")),
        _ => {}
    }
    if source.decimal.is_some() && !(number && source.from.is_some()) {
        p.add(format!("{at}.decimal"), tr("bij iets anders dan een getal uit een veld", "with something else than a number from a field"), tr("weglaten: alleen voor een getal dat als tekst geschreven staat", "leave it out: only for a number written as text"));
    }
    let elevation = quantity == Some(Quantity::Elevation);
    if !elevation && (source.datum.is_some() || source.datum_field.is_some() || !source.datum_map.is_empty()) {
        p.add(format!("{at}.datum"), tr("bij een eigenschap die geen hoogte is", "with a property that is not an elevation"), tr("weglaten: alleen een hoogte heeft een peil", "leave it out: only an elevation has a datum"));
    }
    if source.datum.is_some() && source.datum_field.is_some() || source.datum_field.is_some() == source.datum_map.is_empty() {
        p.add(format!("{at}.datum_field"), tr("datum en datum_field door elkaar", "datum and datum_field mixed"), tr("datum, of datum_field met datum_map", "datum, or datum_field with datum_map"));
    }
    for d in source.datum.iter().chain(source.datum_map.values()).filter(|d| Datum::written(d).is_none() || shape.is_none() && epsg(d).is_none()) {
        p.add(format!("{at}.datum"), format!("«{d}»"), written_datum());
    }
    let interval = |[lo, hi]: [f64; 2]| lo.is_finite() && hi.is_finite() && lo <= hi;
    let fields_hold = |wheres: &Wheres| !wheres.is_empty() && wheres.iter().all(|(field, holds)| named(field) && match holds {
        Where::Between(between) => interval(*between),
        Where::OneOf(words) => !words.is_empty() && words.iter().flatten().all(|w| named(w)),
    });
    for (index, missing) in source.missing.iter().enumerate() {
        let ok = match missing {
            Missing::When(when) => named(&when.field) && when.values.as_ref().is_none_or(|values| !values.is_empty() && values.iter().all(scalar)),
            Missing::Outside(rule) => number && interval(rule.range) && fields_hold(&rule.within),
            Missing::Together(rule) => source.from.is_some() && scalar(&rule.value) && fields_hold(&rule.within),
            Missing::Value(value) => scalar(value),
        };
        if !ok {
            p.add(format!("{at}.missing[{index}]"), format!("{missing:?}"), tr("een waarde die leeg betekent, {field, values}, {field} voor onbekend zodra dat veld iets bevat, of {range: [min, max] in SI, where: {veld: [van, tot]}} voor een getal dat buiten range onbekend is waar elk veld tussen van en tot ligt, of {value, where} voor een waarde die alleen daar leeg betekent; where mag ook een lijst teksten zijn: {veld: [\"tekst\", null]}, met null voor leeg", "a value that means empty, {field, values}, {field} for unknown as soon as that field holds anything, or {range: [min, max] in SI, where: {field: [from, to]}} for a number that is unknown outside range where every field lies between from and to, or {value, where} for a value that means empty only there; where may also be a list of texts: {field: [\"text\", null]}, with null for empty"));
        }
    }
    if !source.measured.is_empty() && !(number && source.measured.iter().all(|v| v.is_finite())) {
        p.add(format!("{at}.measured"), format!("{:?}", source.measured), tr("getallen die op een markering lijken maar echt gemeten zijn, alleen voor getallen", "numbers that look like a marker but were really measured, only for numbers"));
    }
    if source.range.is_some_and(|[lo, hi]| !number || !(lo.is_finite() && hi.is_finite() && lo <= hi)) {
        p.add(format!("{at}.range"), format!("{:?}", source.range), tr("[min, max] in SI, alleen voor getallen", "[min, max] in SI, only for numbers"));
    }
    if (!source.map.is_empty() || source.uri_term) && value_type != ValueType::Term {
        p.add(format!("{at}.map"), tr("bij een eigenschap die geen term is", "with a property that is not a term"), tr("weglaten", "leave it out"));
    }
    if !source.classes.is_empty() && !(number && source.from.is_some() && source.decimal.is_none() && source.classes.values().flatten().all(|v| v.is_finite()) && source.classes.values().any(Option::is_some)) {
        p.add(format!("{at}.classes"), format!("{:?}", source.classes), tr("per woord van de leverancier een getal in unit, of null waar de klasse aan die kant open is; alleen voor een getal uit een veld, zonder decimal", "for each word of the supplier a number in unit, or null where the class is open on that side; only for a number from a field, without decimal"));
    }
    for (raw, term) in source.map.iter().filter(|(_, t)| !terms.contains(t)) {
        p.add(format!("{at}.map.{raw}"), format!("«{term}»"), format!("{} {}", tr("één van", "one of"), terms.join(", ")));
    }
    let angle = quantity == Some(Quantity::Angle);
    if angle != (source.direction.is_some() && source.zero.is_some()) || (!angle && (source.direction.is_some() || source.zero.is_some())) {
        let right = if angle { tr("direction (ccw of cw) en zero (north, east, south of west)", "direction (ccw or cw) and zero (north, east, south or west)") } else { tr("weglaten: alleen een hoek heeft ze", "leave them out: only an angle has them") };
        p.add(format!("{at}.direction"), format!("{:?} {:?}", source.direction, source.zero), right);
    }
}
