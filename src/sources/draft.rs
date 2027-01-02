use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::lang::tr;
use crate::gis::{crs, globe};
use crate::sources::fetch::{self, Area, Offered, Request};
use crate::sources::form::{self, Delivery, Form, Layer, Meaning};
use crate::gis::reach::Nearness;
use crate::sources::reader::ReadFrom;
use crate::sources::{meaning, rounded, techniques};
use crate::things::record::{Reason, Value};
use crate::sources::recognise::Spot;
use crate::things::kinds::{with_unit, Kind, Property, ValueType};
use crate::things::units::{fifteen_digits, significant};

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

pub fn start(spot: &Spot, up_to: Nearness) -> Form {
    let listed = spot.technique == "file" && ["*", form::NEWEST].iter().any(|mark| form::folder_and_file(&spot.url).1.contains(mark));
    let mut find = spot.catalogue.as_ref().map(|catalogue| catalogue.find.clone()).unwrap_or_default();
    for step in find.iter_mut().filter(|step| step.newest.is_some()) {
        step.unclear_in_draft = Some(Default::default());
    }
    Form {
        draft_columns: Default::default(),
        draft_sample: None,
        draft_review: None,
        kind_names: Default::default(),
        kinds: Default::default(),
        reading: 0,
        read_from: spot.own.clone().map_or_else(|| ReadFrom::typed(up_to), ReadFrom::Picked),
        own_file: false,
        personal: false,
        form: 1,
        id: slug(spot.url.split("://").nth(1).unwrap_or(&spot.url).split('/').next().unwrap_or("source")),
        revision: 1,
        name: BTreeMap::new(),
        label: BTreeMap::new(),
        finest: None,
        provider: None,
        subject: None,
        group: None,
        coverage: None,
        countries: Vec::new(),
        attribution: String::new(),
        updated: None,
        terms: None,
        use_answered_by: None,
        key: None,
        technique: spot.technique.to_owned(),
        url: spot.url.clone(),
        follows: Vec::new(),
        layers: Vec::new(),
        alternatives: Vec::new(),
        note: Default::default(),
        filter: Vec::new(),
        request_crs: None,
        axis_order: Default::default(),
        limits: Default::default(),
        tiles: listed.then(|| form::Tiles { index: Some(techniques::folder_of(&spot.url)), ..Default::default() }),
        catalogue: None,
        find,
        answer: None,
        csv_columns: None,
        encoding: None,
        crs: None,
        cell: None,
        delivery: match techniques::find(spot.technique) {
            _ if spot.technique == techniques::POINTS => Delivery::Points,
            Ok(technique) if technique.grids().is_some() => Delivery::Heights,
            Ok(technique) if technique.pictures().is_some() => Delivery::Image,
            _ => Delivery::Objects,
        },
        meaning: None,
        filled_by: None,
        questions: Vec::new(),
        check: None,
    }
}

pub(super) fn finish_search(form: &mut Form) {
    for (n, step) in form.find.iter_mut().enumerate() {
        if step.unclear_in_draft.take().is_some_and(|unclear| unclear.get().is_some()) {
            let field = step.newest.take().unwrap_or_default();
            form.questions.push(super::forms::question(format!("find[{n}].newest"), format!("«{field}» · {}", tr(
                "De datums van overlappende bladen geven geen duidelijke volgorde. Daarom is newest weggelaten. Welk veld geeft aan welk blad het nieuwste is?",
                "The dates on overlapping sheets do not give a clear order, so newest was left out. Which field identifies the newest sheet?"
            )), Vec::new()));
        }
    }
    form.follows = super::near::followed(form);
}

pub fn choose_layer(form: &mut Form, offered: &Offered, here: Option<&Area>) {
    let keep = form.layers.first().filter(|l| l.name == offered.name).cloned();
    form.layers = vec![keep.unwrap_or(Layer { name: offered.name.clone(), ..Layer::default() })];
    if form.name.get("en").is_none_or(|n| n.trim().is_empty()) && !offered.title.is_empty() {
        form.name.insert("en".into(), offered.title.clone());
    }
    if let Some(area) = here {
        form.request_crs = techniques::find(&form.technique).ok().and_then(|technique| technique.request_crs(offered, area));
    }
    if form.coverage.is_none() {
        form.coverage = offered.extent.map(globe::rolled).filter(|[w, s, e, n]| w != e && s < n && [w, e].iter().all(|x| (-180.0..=180.0).contains(*x)) && *s >= -90.0 && *n <= 90.0)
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
    match value {
        Value::Number(n) => property.map_or_else(|| number(*n), |p| with_unit(&number_of(p, *n), p.unit_for_people())),
        Value::Elevation(e) => match e.datum() {
            Some(d) => format!("{} m {}", number(e.metres()), d.name()),
            None => format!("{} m {}", number(e.without_reference().unwrap_or_default()), tr("zonder peil", "without reference")),
        },
        Value::Text(t) => property.map_or_else(|| t.clone(), |p| p.text_name(t, language())),
        Value::Table(rows) => format!("{} {}", rows.len(), tr("rijen", "rows")),
        Value::Unknown(r) => format!("{} ({})", tr("onbekend", "unknown"), reason(r)),
    }
}

pub fn says_exactly(value: &Value, property: Option<&Property>) -> String {
    match value {
        Value::Number(n) => with_unit(&exact(property.map_or(*n, |p| p.for_people(*n))), property.map_or("", Property::unit_for_people)),
        Value::Elevation(e) => format!("{} m {}", exact(e.metres()), e.datum().map_or_else(|| tr("zonder peil", "without reference").to_owned(), |d| d.name())),
        _ => says(value, property),
    }
}

fn in_the_language(number: String) -> String {
    if language() == "nl" { number.replace('.', ",") } else { number }
}

fn number_of(property: &Property, stored: f64) -> String {
    let n = property.for_people(stored);
    if n.abs() < 0.01 && property.is_more_than_rounding(n) { in_the_language(significant(n, 3)) } else { number(n) }
}

pub fn exact(n: f64) -> String {
    in_the_language((fifteen_digits(n) + 0.0).to_string())
}

pub fn number(n: f64) -> String {
    let text = format!("{:.3}", n);
    let text = text.trim_end_matches('0').trim_end_matches('.').to_owned();
    let text = if text == "-0" { "0".to_owned() } else { text };
    in_the_language(text)
}

pub fn counted(sample: &[Json], field: &str, offered: &[String]) -> Vec<(String, usize)> {
    let mut counts = by_frequency(sample, field, offered);
    counts.truncate(40);
    counts
}

pub(super) fn by_frequency(sample: &[Json], field: &str, offered: &[String]) -> Vec<(String, usize)> {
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

const ROUNDED: f64 = 0.05;

pub fn written_sharper(request: Request, delivery: &fetch::Delivery) -> Option<(String, fetch::Delivery)> {
    let blur = rounded::metres(&delivery.features, &delivery.crs);
    if blur <= ROUNDED || request.form.request_crs.as_ref().is_some_and(|c| *c == delivery.crs) {
        return None;
    }
    let [w, s, e, n] = request.area.lonlat()?;
    let [middle, ..] = globe::rolled([(w + e) / 2.0, s, (w + e) / 2.0, n]);
    let mut grids = vec![crs::normalize(&request.area.crs), crs::suggest(middle, (s + n) / 2.0)];
    grids.dedup();
    grids.retain(|code| !crs::is_geographic(code) && *code != crs::normalize(&delivery.crs));
    grids.into_iter().find_map(|grid| {
        let asked = Form { request_crs: Some(grid.clone()), ..request.form.clone() };
        let found = fetch::fetch_with_people(Request { form: &asked, layer: request.layer, together: request.together, area: request.area.clone(), key: request.key, most: request.most, large: true, cancelled: request.cancelled, progress: request.progress }).ok()?;
        (found.features.len() == delivery.features.len() && rounded::metres(&found.features, &found.crs) < blur / 10.0).then_some((grid, found))
    })
}
