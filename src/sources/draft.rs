use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::lang::tr;
use crate::sources::fetch::{Area, Offered};
use crate::sources::form::{Delivery, Form, Layer, Meaning};
use crate::sources::meaning;
use crate::things::record::{Reason, Value};
use crate::sources::recognise::Spot;
use crate::things::kinds::{Kind, Property, Quantity, ValueType};

pub const DATUMS: &[(&str, &str)] = &[
    ("EPSG:5703", "NAVD88"),
    ("EPSG:5711", "Australian Height Datum (AHD)"),
    ("EPSG:5709", "NAP"),
    ("EPSG:5720", "NGF-IGN69"),
    ("EPSG:5621", "EVRF2007"),
    ("EPSG:7837", "DHHN2016"),
    ("EPSG:5701", "ODN (Newlyn)"),
    ("EPSG:6647", "CGVD2013"),
    ("EPSG:3855", "EGM2008"),
    ("EPSG:5773", "EGM96"),
    ("EPSG:5714", "Mean sea level"),
];

pub fn language() -> &'static str {
    if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" }
}

pub fn property_name(kind: &Kind, name: &str) -> String {
    kind.property(name).map_or_else(|| name.replace('_', " "), |p| p.called(name, language()))
}

pub fn term_name(property: &Property, term: &str) -> String {
    property.term_name(term, language())
}

pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = match c {
            'à' | 'á' | 'â' | 'ä' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c.to_ascii_lowercase(),
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(60).collect();
    if out.is_empty() { "source".into() } else { out.trim_end_matches('-').to_owned() }
}

pub fn start(spot: &Spot) -> Form {
    Form {
        form: 1,
        id: slug(spot.url.split("://").nth(1).unwrap_or(&spot.url).split('/').next().unwrap_or("source")),
        revision: 1,
        name: BTreeMap::new(),
        provider: None,
        subject: None,
        group: None,
        coverage: None,
        attribution: String::new(),
        updated: None,
        terms: None,
        use_answered_by: None,
        key: None,
        technique: spot.technique.to_owned(),
        url: spot.url.clone(),
        layers: Vec::new(),
        filter: Vec::new(),
        request_crs: None,
        axis_order: Default::default(),
        limits: Default::default(),
        tiles: None,
        encoding: None,
        crs: None,
        cell: None,
        delivery: Delivery::Objects,
        meaning: None,
        filled_by: None,
        questions: Vec::new(),
        check: None,
    }
}

pub fn choose_layer(form: &mut Form, offered: &Offered, here: Option<&Area>) {
    let keep = form.layers.first().filter(|l| l.name == offered.name).cloned();
    form.layers = vec![keep.unwrap_or(Layer { name: offered.name.clone(), ..Layer::default() })];
    if form.name.get("en").is_none_or(|n| n.trim().is_empty()) && !offered.title.is_empty() {
        form.name.insert("en".into(), offered.title.clone());
    }
    if form.technique == "ogcapi_features" {
        form.request_crs = here.map(|h| h.crs.clone()).filter(|c| offered.crs.contains(c));
    }
    if form.coverage.is_none() {
        form.coverage = offered.extent.filter(|[w, s, e, n]| w < e && s < n && *w >= -180.0 && *e <= 180.0 && *s >= -90.0 && *n <= 90.0)
            .map(|bbox| crate::sources::form::Coverage { bbox });
    }
}

pub fn meaning_mut(form: &mut Form) -> &mut Meaning {
    form.meaning.get_or_insert_with(Meaning::default)
}

pub fn shown_properties(kind: &Kind) -> Vec<String> {
    kind.properties.iter().filter(|(_, p)| p.sum_of.is_empty() && p.value_type() != ValueType::Table).map(|(n, _)| n.clone()).collect()
}

pub fn reason(r: &Reason) -> &'static str {
    match r {
        Reason::Absent => tr("leeg", "empty"),
        Reason::Sentinel => tr("teken voor leeg", "marker for empty"),
        Reason::DeclaredEmpty => tr("als leeg opgegeven", "declared empty"),
        Reason::Conflict => tr("tegenstrijdig", "conflicting"),
        Reason::Placeholder => tr("plaatsvervanger", "placeholder"),
        Reason::Unmapped => tr("niet vertaald", "not mapped"),
        Reason::OutOfRange => tr("buiten bereik", "out of range"),
        Reason::Unreadable => tr("onleesbaar", "unreadable"),
        Reason::Unproven => tr("zonder bewijs van de leverancier", "without evidence from the supplier"),
    }
}

pub fn says(value: &Value, property: Option<&Property>) -> String {
    let quantity = property.and_then(|p| p.quantity);
    match value {
        Value::Number(n) if matches!(quantity, Some(Quantity::Length | Quantity::Elevation)) => format!("{} m", number(*n)),
        Value::Number(n) => number(*n),
        Value::Elevation(e) => match e.datum() {
            Some(d) => format!("{} m {}", number(e.in_datum(d).unwrap_or_default()), datum_name(&format!("EPSG:{d}"))),
            None => format!("{} m {}", number(e.without_reference().unwrap_or_default()), tr("zonder peil", "without reference")),
        },
        Value::Text(t) => t.clone(),
        Value::Term(t) => property.map_or_else(|| t.clone(), |p| term_name(p, t)),
        Value::Table(rows) => format!("{} {}", rows.len(), tr("rijen", "rows")),
        Value::Unknown(r) => format!("{} ({})", tr("onbekend", "unknown"), reason(r)),
    }
}

pub fn datum_name(code: &str) -> String {
    DATUMS.iter().find(|(c, _)| *c == code).map_or_else(|| code.to_owned(), |(_, n)| (*n).to_owned())
}

pub fn number(n: f64) -> String {
    let text = format!("{:.3}", n);
    let text = text.trim_end_matches('0').trim_end_matches('.').to_owned();
    let text = if text == "-0" { "0".to_owned() } else { text };
    if language() == "nl" { text.replace('.', ",") } else { text }
}

pub fn counted(sample: &[Json], field: &str, offered: &[String]) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = offered.iter().map(|v| (v.clone(), 0)).collect();
    for feature in sample {
        if let Some(text) = meaning::text(&feature["properties"][field]) {
            match counts.iter_mut().find(|(v, _)| *v == text) {
                Some((_, n)) => *n += 1,
                None => counts.push((text, 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.truncate(40);
    counts
}

pub fn distinct(sample: &[Json], field: &str, offered: &[String]) -> Vec<String> {
    let mut values: Vec<String> = offered.to_vec();
    for feature in sample {
        if let Some(text) = meaning::text(&feature["properties"][field]) {
            if !values.contains(&text) {
                values.push(text);
            }
        }
    }
    values.truncate(40);
    values
}
