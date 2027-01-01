pub mod commands;
pub mod connect;
pub mod geometry;
pub mod host;
mod words;

pub use words::in_words;

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};

const DRAWN_WITHOUT_A_HEIGHT: [&str; 8] = ["pipe", "line", "bend", "tee", "reducer", "valve", "check", "vent"];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Parameter {
    pub key: String,
    pub label: String,
    pub default: f64,
    pub unit: String,
    pub min: f64,
    pub max: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Source {
    pub document: String,
    pub revision: String,
    pub location: String,
    pub url: String,
    pub license: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MaterialLayer {
    pub material: String,
    pub thickness: f64,
    pub object_id: u32,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: String,
    pub name_nl: String,
    pub name_en: String,
    pub category: String,
    pub object_id: u32,
    pub nlcs_version: String,
    pub element: String,
    pub kind: String,
    pub shape: String,
    pub system: String,
    pub material: String,
    pub revision: u32,
    pub keywords: Vec<String>,
    pub parameters: Vec<Parameter>,
    pub port_count: usize,
    pub sources: Vec<Source>,
    pub value_status: String,
    pub conflicts: Vec<String>,
    pub quantity_unit: String,
    pub layers: Vec<MaterialLayer>,
    pub components: Vec<MaterialLayer>,
}
impl Item {
    pub fn name(&self) -> &str {
        crate::lang::tr(&self.name_nl, &self.name_en)
    }
    pub fn value(&self, p: &Placement, key: &str) -> f64 {
        p.values
            .get(key)
            .copied()
            .or_else(|| {
                self.parameters
                    .iter()
                    .find(|x| x.key == key)
                    .map(|x| x.default)
            })
            .unwrap_or(0.0)
    }
    fn is_ordered_by(&self, p: &Placement, parameter: &Parameter) -> bool {
        match (self.kind.as_str(), parameter.key.as_str()) {
            (_, "slope") | ("area", "length" | "width") | ("line" | "profile", "length") => false,
            (_, "height") => !DRAWN_WITHOUT_A_HEIGHT.contains(&self.shape.as_str()),
            _ => self.changes_the_shape(p, parameter),
        }
    }
    fn changes_the_shape(&self, p: &Placement, parameter: &Parameter) -> bool {
        let farthest = if parameter.default < parameter.max { parameter.max } else { parameter.min };
        let other = if self.is_usual(p, parameter) { farthest } else { parameter.default };
        let mut changed = p.clone();
        changed.values.insert(parameter.key.clone(), other);
        let drawn = |p: &Placement| geometry::build_at(self, p, 1.0).ok().and_then(|built| serde_json::to_string(&(built.parts, built.ports)).ok());
        drawn(p) != drawn(&changed)
    }
    fn is_usual(&self, p: &Placement, parameter: &Parameter) -> bool {
        (self.value(p, &parameter.key) - parameter.default).abs() < 1e-9
    }
    fn needs_no_size(&self, key: &str) -> bool {
        let is_told_by_size = matches!(self.category.as_str(), "verharding" | "banden" | "inrichting") || key == "diameter";
        self.name().contains(|letter: char| letter.is_ascii_digit()) || !matches!(self.kind.as_str(), "area" | "line") || !is_told_by_size
    }
    pub fn as_ordered(&self, p: &Placement) -> String {
        use crate::lang::tr;
        let number = |value: f64| {
            let value = ((value * 1000.0).round() / 1000.0).to_string();
            if tr("nl", "en") == "nl" { value.replace('.', ",") } else { value }
        };
        let mut name = words::Numbered::of(self.name());
        let ordered: Vec<&Parameter> = if self.parameters.iter().all(|parameter| self.is_usual(p, parameter) && self.needs_no_size(&parameter.key)) {
            Vec::new()
        } else {
            self.parameters.iter().filter(|parameter| self.is_ordered_by(p, parameter)).collect()
        };
        let mut told: Vec<&Parameter> = Vec::new();
        for parameter in ordered {
            let value = self.value(p, &parameter.key);
            let sizes = if parameter.unit == "m" { vec![1000.0, 1.0] } else { vec![1.0] };
            let is_in_the_name = sizes.into_iter().any(|k| name.puts_in_place_of(parameter.default * k, &number(value * k)));
            if !is_in_the_name && !(self.is_usual(p, parameter) && self.needs_no_size(&parameter.key)) {
                told.push(parameter);
            }
        }
        let across = |key: &str| self.kind == "line" && matches!(key, "width" | "height");
        let has_both = told.iter().filter(|parameter| across(&parameter.key)).count() == 2;
        let cross_section = has_both.then(|| format!("{}×{} mm", number(self.value(p, "width") * 1000.0), number(self.value(p, "height") * 1000.0)));
        let sizes = told.into_iter().filter(|parameter| !(has_both && across(&parameter.key))).map(|parameter| {
            let value = self.value(p, &parameter.key);
            let (label, sign) = match (self.kind.as_str(), parameter.key.as_str()) {
                ("area", "height") => (tr("dikte", "thickness").to_owned(), ""),
                ("line", "diameter") => (String::new(), "Ø"),
                (_, "diameter") => (tr("aansluiting", "connection").to_owned(), "Ø"),
                _ => (words::in_words(&parameter.label).to_lowercase(), ""),
            };
            let (value, unit) = match parameter.unit.as_str() {
                "m" if value < 1.0 => (value * 1000.0, " mm"),
                "m" => (value, " m"),
                "deg" => (value, "°"),
                _ => (value, " mm"),
            };
            format!("{label} {sign}{}{unit}", number(value)).trim_start().to_owned()
        });
        std::iter::once(name.told()).chain(cross_section).chain(sizes).collect::<Vec<_>>().join(", ")
    }
    pub fn validate(&self, p: &Placement) -> Result<(), String> {
        if !p.instance.is_empty()
            && (p.instance.len() > 128
                || !p
                    .instance
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        {
            return Err(crate::lang::tr("instantie-ID: maximaal 128 letters, cijfers, - of _", "instance ID: at most 128 letters, digits, - or _").into());
        }
        if !p.path.is_empty() && !matches!(self.kind.as_str(), "line" | "area") {
            return Err(crate::lang::tr("PATH is alleen toegestaan voor lijnen en vlakken", "PATH is allowed for lines and areas only").into());
        }
        if !p
            .at
            .iter()
            .chain(p.path.iter().flatten())
            .chain([&p.rotation, &p.scale])
            .all(|v| v.is_finite())
            || p.scale <= 0.0
            || p.scale > 100000.0
        {
            return Err(crate::lang::tr("coördinaten, rotatie en schaal moeten eindig zijn; schaal > 0", "coordinates, rotation and scale must be finite; scale > 0").into());
        }
        for (key, value) in &p.values {
            let spec = self
                .parameters
                .iter()
                .find(|x| &x.key == key)
                .ok_or_else(|| crate::lang::tr_format!("onbekende parameter {key}", "unknown parameter {key}"))?;
            if !value.is_finite() || *value < spec.min || *value > spec.max {
                return Err(crate::lang::tr_format!("{key}: {} t/m {} {}", "{key}: {} to {} {}", spec.min, spec.max, spec.unit));
            }
        }
        if crate::nlcs::Status::from_code(&p.status).is_none() {
            return Err(crate::lang::tr("status: B, N, T of V", "status: B, N, T or V").into());
        }
        if !crate::nlcs::disciplines()
            .iter()
            .any(|(c, _)| *c == p.discipline)
        {
            return Err(crate::lang::tr("onbekende discipline", "unknown discipline").into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub instance: String,
    pub port: String,
    pub own_port: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub elevation_known: bool,
    pub at: [f64; 3],
    pub rotation: f64,
    pub scale: f64,
    pub values: BTreeMap<String, f64>,
    pub path: Vec<[f64; 2]>,
    pub status: String,
    pub discipline: String,
    pub link: Option<Link>,
    pub instance: String,
    pub item: String,
}

pub(crate) fn metres_per_unit() -> f64 {
    crate::bridge::site().map_or(1., |s| s.drawing_metres_per_unit())
}

pub(crate) fn coordinates(metres: [f64; 3]) -> [f64; 3] {
    let unit = metres_per_unit();
    [metres[0] / unit, metres[1] / unit, metres[2]]
}

impl Placement {
    pub(crate) fn local_path(&self, coordinates: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
        let unit = metres_per_unit();
        let (s, c) = self.rotation.sin_cos();
        coordinates
            .into_iter()
            .map(|v| {
                let (x, y) = ((v[0] - self.at[0]) * unit, (v[1] - self.at[1]) * unit);
                [c * x + s * y, -s * x + c * y]
            })
            .collect()
    }
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            elevation_known: false,
            at: [0.; 3],
            rotation: 0.,
            scale: 500.,
            values: BTreeMap::new(),
            path: vec![],
            status: "N".into(),
            discipline: crate::discipline::USUAL.into(),
            link: None,
            instance: String::new(),
            item: String::new(),
        }
    }
}

pub fn catalog() -> Result<&'static [Item], String> {
    static C: OnceLock<Result<Vec<Item>, String>> = OnceLock::new();
    C.get_or_init(|| {
        let items: Vec<Item> =
            serde_json::from_str(include_str!("../../../assets/library/infra.json"))
                .map_err(|e| e.to_string())?;
        let mut ids = HashSet::new();
        for i in &items {
            if !["point", "line", "area", "profile", "annotation"].contains(&i.kind.as_str())
                || ![
                    "box", "surface", "curb", "pipe", "valve", "check", "vent", "bend", "tee",
                    "reducer", "chamber", "hydrant", "lamp", "charger", "tree", "bench", "rack",
                    "sign", "gate", "posts", "log", "fence", "line", "label", "section",
                ]
                .contains(&i.shape.as_str())
                || !["m", "m2", "st"].contains(&i.quantity_unit.as_str())
            {
                return Err(crate::lang::tr_format!("{}: onbekende soort, vorm of meetregel", "{}: unknown kind, shape or measurement rule", i.id));
            }
            if !ids.insert(i.id.clone()) {
                return Err(crate::lang::tr_format!("dubbel ID {}", "duplicate ID {}", i.id));
            }
            let obj = crate::nlcs::object(i.object_id)
                .ok_or_else(|| crate::lang::tr_format!("{}: onbekend NLCS-object", "{}: unknown NLCS object", i.id))?;
            if i.nlcs_version != "5.0.2"
                || !crate::nlcs::element_allowed(obj, &i.element)
                || i.sources.is_empty()
            {
                return Err(crate::lang::tr_format!("{}: ongeldige mapping of bron", "{}: invalid mapping or source", i.id));
            }
            let mut keys = HashSet::new();
            for component in i.components.iter().chain(&i.layers) {
                if crate::nlcs::object(component.object_id).is_none()
                    || !component.thickness.is_finite()
                    || component.thickness <= 0.0
                {
                    return Err(crate::lang::tr_format!("{}: ongeldige materiaalcomponent", "{}: invalid material component", i.id));
                }
            }
            for p in &i.parameters {
                if !keys.insert(&p.key)
                    || ![p.default, p.min, p.max].iter().all(|x| x.is_finite())
                    || p.min > p.default
                    || p.default > p.max
                {
                    return Err(crate::lang::tr_format!("{}: ongeldige parameter {}", "{}: invalid parameter {}", i.id, p.key));
                }
            }
        }
        Ok(items)
    })
    .as_ref()
    .map(Vec::as_slice)
    .map_err(Clone::clone)
}
pub fn find(id: &str) -> Result<&'static Item, String> {
    catalog()?
        .iter()
        .find(|i| i.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| crate::lang::tr_format!("onbekend infra-object {id}", "unknown infra object {id}"))
}
pub fn search(query: &str, category: &str) -> Result<Vec<&'static Item>, String> {
    let q = query.to_lowercase();
    Ok(catalog()?
        .iter()
        .filter(|i| category.is_empty() || i.category == category)
        .filter(|i| {
            let s = format!(
                "{} {} {} {} {} {} {}",
                i.id,
                i.name_nl,
                i.name_en,
                i.material,
                in_words(&i.material),
                in_words(&i.category),
                i.keywords.join(" ")
            )
            .to_lowercase();
            q.split_whitespace().all(|w| s.contains(w))
        })
        .collect())
}
