use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::Mesh;
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use crate::bridge;
use crate::building_data::{self, BUILDING_APP};
use crate::civiel::api::{self, Args};
use crate::coloured;
use crate::hoeveelheden::{drawn_table, Column, Line, ROW_MM};
use crate::identity::{self, Identities};
use crate::lang::{tr, tr_format};
use crate::things::kinds::{with_unit, Kinds, PlainUnit, Quantity};
use crate::things::record::{self, Read};
use crate::things::views;

const CLASSES: usize = 6;
const UNKNOWN: (u8, u8, u8) = (150, 150, 150);
const LOW_TO_HIGH: [(u8, u8, u8); CLASSES] = [(68, 1, 84), (65, 68, 135), (42, 120, 142), (34, 168, 132), (122, 209, 81), (253, 231, 37)];
const APART: [(u8, u8, u8); 8] = [(31, 119, 180), (255, 127, 14), (44, 160, 44), (214, 39, 40), (148, 103, 189), (140, 86, 75), (227, 119, 194), (23, 190, 207)];

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Number(f64),
    Text(String),
}

impl Value {
    fn read(told: &str) -> Option<Value> {
        let told = told.trim();
        let is_a_code = told.len() > 15 || told.len() > 1 && told.starts_with('0') && !told.starts_with("0.") || told.starts_with('+');
        let number = told.parse::<f64>().ok().filter(|n| n.is_finite() && !is_a_code);
        (!told.is_empty()).then(|| number.map_or_else(|| Value::Text(told.to_owned()), Value::Number))
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Property {
    name: String,
    unit: String,
    adds_up: bool,
}

impl Property {
    fn of_a_record(key: &str) -> Property {
        Property { name: key.replace('_', " "), unit: String::new(), adds_up: key.starts_with("aantal_") }
    }

    fn told(&self, n: f64) -> String {
        let year = self.unit.is_empty() && n.fract() == 0.0;
        with_unit(&if year { format!("{n:.0}") } else { views::number(n, crate::lang::code()) }, &self.unit)
    }
}

#[derive(Debug)]
struct Object {
    id: Uuid,
    group: String,
    parts: Vec<Handle>,
    values: BTreeMap<String, Value>,
}

#[derive(Debug, Default)]
struct Objects {
    all: Vec<Object>,
    properties: BTreeMap<String, BTreeMap<String, Property>>,
}

fn is_text(e: &EntityType) -> bool {
    matches!(e, EntityType::Text(_) | EntityType::MText(_))
}

fn group_of(e: &EntityType) -> String {
    ["objecttype", "imro_type", "thema"].iter().find_map(|key| crate::object_data::value(e, key)).unwrap_or(&e.common().layer).to_owned()
}

impl Objects {
    fn of(doc: &CadDocument, kinds: &Kinds, only: Option<&HashSet<Handle>>) -> Objects {
        let ids = Identities::read(doc, Uuid::nil());
        let mut together: BTreeMap<Uuid, Vec<&EntityType>> = BTreeMap::new();
        for e in doc.model_space_entities().filter(|e| identity::view_of(e).is_none() && !crate::compare::is_overlay(e)) {
            together.entry(ids.get(e.common().handle).object).or_default().push(e);
        }
        let mut found = Objects::default();
        for (id, parts) in together.iter().filter(|(_, parts)| only.is_none_or(|only| parts.iter().any(|e| only.contains(&e.common().handle)))) {
            found.add(*id, parts, kinds);
        }
        found
    }

    fn add(&mut self, id: Uuid, parts: &[&EntityType], kinds: &Kinds) {
        let handles = |parts: &[&EntityType]| parts.iter().map(|e| e.common().handle).collect::<Vec<_>>();
        let thing = parts.iter().find_map(|e| match record::of(e) {
            Some(Read::Thing(r)) => Some(r),
            _ => None,
        });
        if let Some((kind, r)) = thing.and_then(|r| Some((kinds.get(&r.kind)?, r))) {
            let language = crate::lang::code();
            let group = kind.name.get(language).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone());
            let values = kind.properties.iter().filter_map(|(key, property)| {
                let value = r.value(kind, key);
                let told = match &value {
                    record::Value::Text(text) => Value::Text(property.text_name(text, language)),
                    record::Value::Table(_) | record::Value::Unknown(_) => return None,
                    number => Value::Number(property.for_people(number.number()?.0)),
                };
                Some((key.clone(), told))
            }).collect();
            self.properties.entry(group.clone()).or_insert_with(|| kind.properties.iter().map(|(key, property)| (key.clone(), Property {
                name: property.called(key, language),
                unit: property.unit_for_people().to_owned(),
                adds_up: property.quantity == Some(Quantity::Area) || property.unit == Some(PlainUnit::Watt),
            })).collect());
            return self.all.push(Object { id, group, parts: handles(parts), values });
        }
        let parts: Vec<&EntityType> = parts.iter().copied().filter(|e| !is_text(e)).collect();
        let is_building = parts.iter().any(|e| e.common().extended_data.get_record(BUILDING_APP).is_some());
        let mut values = BTreeMap::new();
        for (key, told) in parts.iter().flat_map(|e| crate::object_data::fields(e)) {
            if let Some(value) = Value::read(told).filter(|_| !building_data::is_of_an_underpass(key)) {
                values.entry(key.to_owned()).or_insert(value);
            }
        }
        if values.is_empty() {
            return;
        }
        let group = if is_building { tr("Gebouwen", "Buildings").to_owned() } else { group_of(parts[0]) };
        let known = self.properties.entry(group.clone()).or_default();
        if is_building && known.is_empty() {
            known.extend(building_data::properties(false).map(|(key, name, unit, adds_up)| (key.to_owned(), Property { name, unit, adds_up })));
        }
        for key in values.keys().filter(|key| !known.contains_key(*key)).cloned().collect::<Vec<_>>() {
            let property = Property::of_a_record(&key);
            known.insert(key, property);
        }
        self.all.push(Object { id, group, parts: handles(&parts), values });
        for ceiling in parts.iter().filter(|_| is_building).filter(|e| crate::object_data::fields(e).any(|(key, _)| building_data::is_of_an_underpass(key))) {
            let group = tr("Onderdoorgangen", "Underpasses").to_owned();
            self.properties.entry(group.clone()).or_insert_with(|| building_data::properties(true).map(|(key, name, unit, adds_up)| (key.to_owned(), Property { name, unit, adds_up })).collect());
            let values = crate::object_data::fields(ceiling).filter(|(key, _)| building_data::is_of_an_underpass(key)).filter_map(|(key, told)| Some((key.to_owned(), Value::read(told)?))).collect();
            self.all.push(Object { id: crate::identity::from_source(&format!("{id}/{:X}", ceiling.common().handle.value())), group, parts: vec![ceiling.common().handle], values });
        }
    }

    fn key_of(&self, asked: &str) -> Result<String, String> {
        let plain = |text: &str| text.split('(').next().unwrap_or_default().replace('_', " ").trim().to_lowercase();
        let wanted = asked.trim().to_lowercase();
        let all = || self.properties.values().flatten();
        let mut found: BTreeSet<&String> = all().filter(|(key, _)| key.to_lowercase() == wanted).map(|(key, _)| key).collect();
        if found.is_empty() {
            found = all().filter(|(_, property)| property.name.to_lowercase() == wanted).map(|(key, _)| key).collect();
        }
        if found.is_empty() {
            found = all().filter(|(_, property)| plain(&property.name) == plain(asked)).map(|(key, _)| key).collect();
        }
        match found.iter().collect::<Vec<_>>().as_slice() {
            [key] => Ok((**key).clone()),
            [] => Err(tr_format!("geen object heeft de eigenschap '{asked}'. Wel: {}", "no object has the property '{asked}'. There is: {}", self.names())),
            several => Err(tr_format!("'{asked}' kan meer dan één eigenschap zijn: {}", "'{asked}' can be more than one property: {}", several.iter().map(|key| key.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    fn names(&self) -> String {
        if self.properties.is_empty() {
            return tr("niets; haal eerst gegevens op", "nothing; get data first").into();
        }
        self.properties.iter().map(|(group, properties)| format!("{group}: {}", properties.values().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join("; ")
    }
}

struct Asked {
    least: Option<f64>,
    most: Option<f64>,
    is: Vec<String>,
}

impl Asked {
    fn of(a: &Args) -> Result<Asked, String> {
        let is = a.str("IS").map(|told| told.split(';').map(|one| one.trim().to_lowercase()).filter(|one| !one.is_empty()).collect()).unwrap_or_default();
        Ok(Asked { least: a.f64("MIN")?, most: a.f64("MAX")?, is })
    }

    fn everything(&self) -> bool {
        self.least.is_none() && self.most.is_none() && self.is.is_empty()
    }

    fn holds(&self, value: &Value) -> bool {
        let within = match value {
            Value::Number(n) => self.least.is_none_or(|least| *n >= least) && self.most.is_none_or(|most| *n <= most),
            Value::Text(_) => self.least.is_none() && self.most.is_none(),
        };
        let named = self.is.is_empty() || self.is.iter().any(|is| match value {
            Value::Number(n) => is.replace(',', ".").parse() == Ok(*n),
            Value::Text(text) => text.to_lowercase().split([',', ';']).next().is_some_and(|first| first.trim() == is) || text.to_lowercase() == *is,
        });
        within && named
    }

    fn told(&self, property: &Property) -> String {
        let bounds = match (self.least, self.most) {
            (Some(least), Some(most)) => tr_format!("van {} tot en met {}", "from {} up to {}", property.told(least), property.told(most)),
            (Some(least), None) => tr_format!("{} of meer", "{} or more", property.told(least)),
            (None, Some(most)) => tr_format!("{} of minder", "{} or less", property.told(most)),
            (None, None) => String::new(),
        };
        [bounds, self.is.join(tr(" of ", " or "))].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
    }
}

struct Matched<'a> {
    group: &'a str,
    property: &'a Property,
    hits: Vec<(&'a Object, &'a Value)>,
    others: usize,
    unknown: Vec<&'a Object>,
}

fn matched<'a>(objects: &'a Objects, key: &str, asked: &Asked) -> Vec<Matched<'a>> {
    let mut groups: BTreeMap<&str, Matched> = objects.properties.iter()
        .filter_map(|(group, properties)| Some((group.as_str(), Matched { group, property: properties.get(key)?, hits: Vec::new(), others: 0, unknown: Vec::new() })))
        .collect();
    for object in &objects.all {
        let Some(group) = groups.get_mut(object.group.as_str()) else { continue };
        match object.values.get(key) {
            Some(value) if asked.holds(value) => group.hits.push((object, value)),
            Some(_) => group.others += 1,
            None => group.unknown.push(object),
        }
    }
    groups.into_values().collect()
}

impl Matched<'_> {
    fn numbers(&self) -> Vec<f64> {
        let mut numbers: Vec<f64> = self.hits.iter().filter_map(|(_, value)| if let Value::Number(n) = value { Some(*n) } else { None }).collect();
        numbers.sort_by(f64::total_cmp);
        numbers
    }

    fn told(&self, asked: &Asked) -> String {
        let (all, hits) = (self.hits.len() + self.others + self.unknown.len(), self.hits.len());
        let mut told = match asked.everything() {
            true => tr_format!("{}, {}: bekend van {hits} van de {all}", "{}, {}: known for {hits} of {all}", self.group, self.property.name),
            false => tr_format!("{}, {} {}: {hits} van de {all}", "{}, {} {}: {hits} of {all}", self.group, self.property.name, asked.told(self.property)),
        };
        let numbers = self.numbers();
        if let (true, [lowest, .., highest] | [lowest @ highest]) = (numbers.len() == hits && hits > 0, numbers.as_slice()) {
            told.push_str(&match self.property.adds_up {
                true => tr_format!(", samen {}", ", {} in total", self.property.told(numbers.iter().sum())),
                false => tr_format!(", van {} tot {}, het midden is {}", ", from {} to {}, the middle one is {}", self.property.told(*lowest), self.property.told(*highest), self.property.told(numbers[hits / 2])),
            });
        }
        match self.unknown.len() {
            0 => {}
            n => told.push_str(&tr_format!("; van {n} niet bekend en niet meegeteld", "; not known for {n}, those are not counted")),
        }
        told + "."
    }

    fn data(&self) -> Json {
        let numbers = self.numbers();
        json!({
            "group": self.group,
            "property": self.property.name,
            "unit": self.property.unit,
            "matching": self.hits.len(),
            "not_matching": self.others,
            "unknown": self.unknown.len(),
            "total": (self.property.adds_up && !numbers.is_empty()).then(|| numbers.iter().sum::<f64>()),
            "lowest": numbers.first(),
            "highest": numbers.last(),
        })
    }
}

#[derive(Debug, PartialEq)]
struct Class {
    name: String,
    colour: (u8, u8, u8),
    upto: Option<f64>,
    text: Option<String>,
}

fn round_step(spread: f64) -> f64 {
    let size = 10f64.powf((spread.max(1e-6) / 20.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|times| times * size).find(|step| *step >= spread / 20.0).unwrap_or(size)
}

fn classes(values: &[&Value], property: &Property) -> Vec<Class> {
    let mut numbers: Vec<f64> = values.iter().filter_map(|value| if let Value::Number(n) = value { Some(*n) } else { None }).collect();
    numbers.sort_by(f64::total_cmp);
    if numbers.len() == values.len() && !numbers.is_empty() {
        let at = |share: f64| numbers[((numbers.len() - 1) as f64 * share).round() as usize];
        let step = round_step(at(0.95) - at(0.05));
        let mut edges: Vec<f64> = (1..CLASSES).map(|i| (at(i as f64 / CLASSES as f64) / step).round() * step).collect();
        edges.dedup();
        edges.retain(|edge| *edge > numbers[0] && *edge <= numbers[numbers.len() - 1]);
        let last = edges.len();
        return (0..=last).map(|i| Class {
            name: match (i.checked_sub(1).map(|below| property.told(edges[below])), edges.get(i).map(|edge| property.told(*edge))) {
                (None, Some(to)) => tr_format!("minder dan {to}", "less than {to}"),
                (Some(from), Some(to)) => tr_format!("{from} tot {to}", "{from} to {to}"),
                (Some(from), None) => tr_format!("{from} of meer", "{from} or more"),
                (None, None) => property.told(numbers[0]),
            },
            colour: LOW_TO_HIGH[if last == 0 { 0 } else { i * (CLASSES - 1) / last }],
            upto: edges.get(i).copied(),
            text: None,
        }).collect();
    }
    let mut counted: HashMap<String, usize> = HashMap::new();
    for value in values {
        *counted.entry(worded(value, property)).or_default() += 1;
    }
    let mut counted: Vec<(String, usize)> = counted.into_iter().collect();
    counted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let shown = if counted.len() > APART.len() { APART.len() - 1 } else { counted.len() };
    let mut found: Vec<Class> = counted.iter().take(shown).zip(APART).map(|((text, _), colour)| Class { name: text.clone(), colour, upto: None, text: Some(text.clone()) }).collect();
    if counted.len() > shown {
        found.push(Class { name: tr_format!("{} andere waarden", "{} other values", counted.len() - shown), colour: APART[shown], upto: None, text: None });
    }
    found
}

fn worded(value: &Value, property: &Property) -> String {
    match value {
        Value::Number(n) => property.told(*n),
        Value::Text(text) => text.clone(),
    }
}

fn class_of(classes: &[Class], value: &Value, property: &Property) -> usize {
    let by_text = classes.iter().any(|class| class.text.is_some());
    classes.iter().position(|class| match (value, by_text) {
        (Value::Number(n), false) => class.upto.is_none_or(|upto| *n < upto),
        _ => class.text.as_ref().is_none_or(|text| *text == worded(value, property)),
    }).unwrap_or(classes.len().saturating_sub(1))
}

fn paint(paints: &HashMap<Handle, (u8, u8, u8)>, doc: &CadDocument) -> Result<(), String> {
    let painted = doc.model_space_entities().filter_map(|e| {
        let colour = *paints.get(&e.common().handle)?;
        let mut e = e.clone();
        coloured::cover(&mut e, rgb(colour));
        Some(e)
    }).collect();
    write(tr("Kleur per eigenschap", "Colour by property"), painted)
}

fn write(label: &str, entities: Vec<EntityType>) -> Result<(), String> {
    bridge::update_on_imported_layers(label, entities)
}

fn uncoloured(doc: &CadDocument) -> Result<String, String> {
    let back: Vec<EntityType> = doc.model_space_entities().cloned().filter_map(|mut e| coloured::uncover(&mut e).then_some(e)).collect();
    let n = back.len();
    write(tr("Eigen kleuren terug", "Own colours back"), back)?;
    Ok(tr_format!("{n} elementen hebben hun eigen kleur terug.", "{n} entities have their own colour back."))
}

fn colour(doc: &CadDocument, groups: &[Matched]) -> Result<String, String> {
    let values: Vec<&Value> = groups.iter().flat_map(|group| group.hits.iter().map(|(_, value)| *value)).collect();
    let Some(property) = groups.first().map(|group| group.property) else { return Ok(String::new()) };
    let classes = classes(&values, property);
    let mut counted = vec![0; classes.len()];
    let mut paints = HashMap::new();
    for (object, value) in groups.iter().flat_map(|group| &group.hits) {
        let class = class_of(&classes, value, property);
        counted[class] += 1;
        paints.extend(object.parts.iter().map(|part| (*part, classes[class].colour)));
    }
    let unknown: Vec<&&Object> = groups.iter().flat_map(|group| &group.unknown).collect();
    paints.extend(unknown.iter().flat_map(|object| &object.parts).map(|part| (*part, UNKNOWN)));
    paint(&paints, doc)?;
    let mut legend: Vec<(String, usize, (u8, u8, u8))> = classes.into_iter().zip(counted).map(|(class, n)| (class.name, n, class.colour)).collect();
    if !unknown.is_empty() {
        legend.push((tr("niet bekend", "not known").into(), unknown.len(), UNKNOWN));
    }
    api::note("legend", legend.iter().map(|(name, n, (r, g, b))| json!({"class": name, "objects": n, "colour": format!("#{r:02x}{g:02x}{b:02x}")})).collect::<Vec<_>>());
    Ok(tr_format!(" Gekleurd: {}. DO=uncolour geeft de eigen kleuren terug.", " Coloured: {}. DO=uncolour gives the own colours back.", legend.iter().map(|(name, n, _)| format!("{name}: {n}")).collect::<Vec<_>>().join("; ")))
}

fn spot(object: &Object, drawn: &HashMap<Handle, &EntityType>) -> Option<([f64; 2], f64)> {
    let parts: Vec<&EntityType> = object.parts.iter().filter_map(|part| drawn.get(part).copied()).collect();
    let corners = |mesh: &Mesh| mesh.faces.iter().map(|face| face.vertices.iter().filter_map(|&at| mesh.vertices.get(at)).map(|p| [p.x, p.y]).collect::<Vec<_>>()).collect::<Vec<_>>();
    let rings = parts.iter().flat_map(|part| match part {
        EntityType::Mesh(mesh) => corners(mesh),
        part => bridge::outline(part).into_iter().collect(),
    });
    let wide = |ring: &Vec<[f64; 2]>| if ring.len() > 2 { crate::gis::vector::signed_area(ring).abs() } else { 0.0 };
    let widest = rings.max_by(|a, b| wide(a).total_cmp(&wide(b)))?;
    let at = crate::gis::vector::label_point(&widest).or_else(|| crate::emit::label_spot(&widest).map(|(at, _)| at)).or_else(|| widest.first().copied())?;
    let top = parts.iter().map(|part| part.as_entity().bounding_box().max.z).fold(f64::MIN, f64::max);
    Some((at, if top.is_finite() { top } else { 0.0 }))
}

fn label(doc: &CadDocument, groups: &[Matched]) -> Result<String, String> {
    const TEXT_MM: f64 = 1.8;
    let Some(property) = groups.first().map(|group| group.property) else { return Ok(String::new()) };
    let height = TEXT_MM * crate::basisdata::NlcsOptions::default().scale / 1000.0 * bridge::target().map_or(1.0, |t| t.unit_factor);
    let drawn: HashMap<Handle, &EntityType> = doc.model_space_entities().map(|e| (e.common().handle, e)).collect();
    let layer = bridge::gis_layer("GIS", &format!("LABEL {}", property.name));
    let known = groups.iter().flat_map(|group| &group.hits).map(|(object, value)| (*object, worded(value, property)));
    let unknown = groups.iter().flat_map(|group| &group.unknown).map(|object| (*object, tr("niet bekend", "not known").to_owned()));
    let labels: Vec<EntityType> = known.chain(unknown).filter_map(|(object, told)| {
        let (at, top) = spot(object, &drawn)?;
        let data = bridge::object_data([("bron", "Open Infra".to_owned()), ("label", property.name.clone()), ("lokaal_id", object.id.to_string())]);
        let mut text = crate::emit::text(at, &told, height, 0.0, &layer, Some(&data));
        if let EntityType::Text(text) = &mut text {
            text.insertion_point.z = top;
            text.alignment_point.iter_mut().for_each(|at| at.z = top);
        }
        Some(text)
    }).collect();
    let n = labels.len();
    bridge::ensure_layer(&layer, Color::Index(7));
    let group = format!("Label {}", property.name);
    let delivery = bridge::Delivery { asked: vec![bridge::EVERYTHING.into()], ..bridge::Delivery::placed(crate::gis::crs::Position::made_in_the_drawing()) };
    let written = bridge::refresh_own(&group, &group, labels, &delivery)?;
    Ok(written.tell(tr_format!(" {n} labels op laag {layer}.", " {n} labels on layer {layer}.")))
}

fn table(groups: &[Matched], asked: &Asked, at: [f64; 2]) -> Result<String, String> {
    let scale = crate::basisdata::NlcsOptions::default().scale / 1000.0 * bridge::target().map_or(1.0, |t| t.unit_factor);
    let mut written = 0;
    let mut below = at[1];
    for group in groups {
        let classes = classes(&group.hits.iter().map(|(_, value)| *value).collect::<Vec<_>>(), group.property);
        let mut rows: Vec<(String, usize, f64, Option<Color>)> = classes.iter().map(|class| (class.name.clone(), 0, 0.0, Some(rgb(class.colour)))).collect();
        for (_, value) in &group.hits {
            let row = &mut rows[class_of(&classes, value, group.property)];
            row.1 += 1;
            row.2 += if let Value::Number(n) = value { *n } else { 0.0 };
        }
        let adds_up = group.property.adds_up;
        let sum: f64 = rows.iter().map(|row| row.2).sum();
        let mut lines: Vec<Line> = rows.into_iter().map(|(name, n, sum, colour)| Line { cells: vec![name, n.to_string(), if adds_up { group.property.told(sum) } else { String::new() }], colour }).collect();
        if !group.unknown.is_empty() {
            lines.push(Line { cells: vec![tr("niet bekend", "not known").into(), group.unknown.len().to_string(), if adds_up { "?".into() } else { String::new() }], colour: Some(rgb(UNKNOWN)) });
        }
        lines.push(Line { cells: vec![tr("samen", "total").into(), (group.hits.len() + group.unknown.len()).to_string(), if adds_up { group.property.told(sum) } else { String::new() }], colour: None });
        let columns = [
            Column { width: 70.0, name: group.property.name.clone(), right: false },
            Column { width: 24.0, name: tr("aantal", "count").into(), right: true },
            Column { width: 36.0, name: if adds_up { tr("samen", "total").into() } else { String::new() }, right: true },
        ];
        let title = [group.group.to_uppercase(), group.property.name.to_uppercase(), asked.told(group.property)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
        let height = (lines.len() as f64 + 4.0) * ROW_MM * scale;
        for (spec, entities) in drawn_table(&title, &columns, &lines, [at[0], below], scale, "XX") {
            bridge::ensure_nlcs_layer(&spec);
            written += bridge::add_entities_handles(tr("Tabel per eigenschap", "Table by property"), entities)?.len();
        }
        below -= height;
    }
    Ok(tr_format!(" Tabel getekend ({written} elementen); hij telt niet vanzelf opnieuw.", " Table drawn ({written} entities); it is not counted again by itself."))
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::Rgb { r, g, b }
}

fn beside_the_area() -> Result<[f64; 2], String> {
    const CLEAR_MM: f64 = 15.0;
    let f = bridge::target().map_or(1.0, |t| t.unit_factor);
    let area = bridge::site().map(|site| site.drawing_rect(f)).ok_or(tr("geef AT=x,y: er is geen projectgebied", "give AT=x,y: there is no project area"))?;
    Ok([area[2] + CLEAR_MM * crate::basisdata::NlcsOptions::default().scale / 1000.0 * f, area[3]])
}

fn select(groups: &[Matched]) -> Result<String, String> {
    let handles: Vec<Handle> = groups.iter().flat_map(|group| &group.hits).flat_map(|(object, _)| object.parts.iter().copied()).collect();
    bridge::select(&handles)?;
    Ok(tr_format!(" {} elementen geselecteerd.", " {} entities selected.", handles.len()))
}

fn listed(objects: &Objects) -> String {
    let groups: Vec<Json> = objects.properties.iter().map(|(group, properties)| {
        let of_group: Vec<&Object> = objects.all.iter().filter(|object| object.group == *group).collect();
        json!({"group": group, "objects": of_group.len(), "properties": properties.iter().map(|(key, property)| json!({
            "property": key, "name": property.name, "unit": property.unit,
            "known": of_group.iter().filter(|object| object.values.contains_key(key)).count(),
        })).collect::<Vec<_>>()})
    }).collect();
    api::note("groups", groups);
    tr_format!("Eigenschappen in de tekening: {}.", "Properties in the drawing: {}.", objects.names())
}

pub(crate) fn command(a: &Args) -> Result<String, String> {
    let doc = bridge::snapshot()?;
    let doing = a.str("DO").unwrap_or("tell").to_lowercase();
    if doing == "uncolour" {
        return uncoloured(&doc);
    }
    let within = a.words.iter().any(|w| ["SELECTIE", "SELECTION"].iter().any(|flag| w.eq_ignore_ascii_case(flag)));
    let selected: Option<HashSet<Handle>> = within.then(bridge::selection).transpose()?.map(|handles| handles.into_iter().collect());
    let objects = Objects::of(&doc, &crate::things::copies::kinds_or_shipped(), selected.as_ref());
    let Some(property) = a.str("PROPERTY") else { return Ok(listed(&objects)) };
    let key = objects.key_of(property)?;
    let asked = Asked::of(a)?;
    let groups = matched(&objects, &key, &asked);
    api::note("answer", groups.iter().map(Matched::data).collect::<Vec<_>>());
    let told = groups.iter().map(|group| group.told(&asked)).collect::<Vec<_>>().join(" ");
    let done = match doing.as_str() {
        "tell" => String::new(),
        "select" => select(&groups)?,
        "colour" => colour(&doc, &groups)?,
        "label" => label(&doc, &groups)?,
        "table" => {
            let given = a.points("AT")?.and_then(|points| points.first().copied()).map(bridge::to_drawing);
            table(&groups, &asked, given.map_or_else(beside_the_area, Ok)?)?
        }
        other => return Err(tr_format!("DO={other} bestaat niet; kies tell, select, colour, uncolour, label of table", "DO={other} does not exist; choose tell, select, colour, uncolour, label or table")),
    };
    Ok(told + &done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawing() -> CadDocument {
        let mut doc = CadDocument::new();
        let mut draw = |id: &str, x: f64, told: &[(&'static str, &str)]| {
            let source = bridge::object_data([("bron", "3D BAG LoD 2.2".to_owned()), ("identificatie", id.to_owned())]);
            let mut part = crate::emit::polyline(&[[x, 0.0], [x + 5.0, 0.0], [x + 5.0, 5.0]], true, false, "B-XX-OG-BEBOUWING-G", 1.0, Some(&source));
            part.common_mut().extended_data.add_record(building_data::record(told.iter().map(|(key, told)| (*key, (*told).to_owned()))));
            doc.add_entity(part).unwrap()
        };
        let homes = [("woningen", "12"), ("gebouwhoogte_m", "15.20"), ("bouwjaar", "1932")];
        draw("a", 0.0, &homes);
        draw("a", 0.0, &homes);
        draw("a", 0.0, &[homes[0], homes[1], homes[2], ("vrije_hoogte_m", "2.60"), ("vrije_hoogte_uit", "aangenomen, niet gemeten")]);
        draw("b", 10.0, &[("woningen", "0"), ("gebouwhoogte_m", "4.10"), ("bouwjaar", "2004")]);
        draw("c", 20.0, &[("bouwjaar", "1990")]);
        doc
    }

    fn asked(least: Option<f64>, is: &[&str]) -> Asked {
        Asked { least, most: None, is: is.iter().map(|one| (*one).to_owned()).collect() }
    }

    #[test]
    fn a_building_in_parts_counts_once_and_what_is_not_known_is_no_zero() {
        let doc = drawing();
        let objects = Objects::of(&doc, &Kinds::default(), None);
        let ask = |key: &str, asked: &Asked| matched(&objects, key, asked).iter().map(|m| (m.hits.len(), m.others, m.unknown.len(), m.numbers().iter().sum::<f64>(), m.hits.iter().map(|(object, _)| object.parts.len()).sum::<usize>())).collect::<Vec<_>>();
        assert_eq!(ask("woningen", &asked(None, &[])), [(2, 0, 1, 12.0, 4)]);
        assert_eq!(ask("gebouwhoogte_m", &asked(Some(15.0), &[])), [(1, 1, 1, 15.2, 3)]);
        assert_eq!(ask("vrije_hoogte_uit", &asked(None, &["aangenomen"])), [(1, 0, 0, 0.0, 1)]);
        assert_eq!(objects.key_of(tr("woningen", "homes")).as_deref(), Ok("woningen"));
        assert_eq!(objects.key_of(tr("Hoogte", "Height")).as_deref(), Ok("gebouwhoogte_m"));
    }

    #[test]
    fn a_colour_by_property_gives_the_own_colour_back() {
        let doc = drawing();
        let own = doc.model_space_entities().next().unwrap().clone();
        let mut shown = own.clone();
        coloured::cover(&mut shown, rgb(APART[0]));
        coloured::cover(&mut shown, rgb(APART[1]));
        assert_eq!((shown.common().color, coloured::own(&shown)), (rgb(APART[1]), own.common().color));
        assert!(bridge::same_pen(&shown, &own));
        assert!(coloured::uncover(&mut shown));
        assert_eq!(shown.common().color, own.common().color);
    }
}
