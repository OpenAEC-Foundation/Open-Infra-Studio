mod shown;
pub(crate) use shown::{follow, labels_of_yours, Told};

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::types::Vector3;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use crate::bridge;
use crate::building_data::{self, BUILDING_APP};
use crate::civiel::api::{self, Args};
use crate::civiel::landmeten::is_cross;
use crate::identity::{self, Identities};
use crate::lang::{tr, tr_format, DecimalMark};
use crate::things::kinds::{with_unit, Kinds};
use crate::things::record::{self, Read};

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Number(f64),
    Text(String),
}

impl Value {
    fn number(&self) -> Option<f64> {
        if let Value::Number(n) = self { Some(*n) } else { None }
    }

    fn worded(&self, property: &Property) -> String {
        match self {
            Value::Number(n) => property.told(*n),
            Value::Text(text) => text.clone(),
        }
    }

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
    meaning: String,
}

impl Property {
    fn of_a_building((key, name, unit, adds_up): (&str, String, String, bool)) -> (String, Property) {
        (key.to_owned(), Property { name, unit, adds_up, meaning: building_data::meaning(key).to_owned() })
    }

    fn of_a_record(key: &str) -> Property {
        let told = match key {
            "bron" => tr("bron", "source").to_owned(),
            "identificatie" => tr("identificatie", "identifier").to_owned(),
            key => key.replace('_', " "),
        };
        let name = told.chars().take(1).flat_map(char::to_uppercase).chain(told.chars().skip(1)).collect();
        Property { name, unit: String::new(), adds_up: key.starts_with("aantal_"), meaning: String::new() }
    }

    fn told(&self, n: f64) -> String {
        let decimals = decimals_that_matter(n);
        let written = format!("{n:.decimals$}");
        let short = if written.contains('.') { written.trim_end_matches('0').trim_end_matches('.') } else { &written };
        with_unit(&if short == "-0" { "0".into() } else { short.with_decimal_mark() }, &self.unit)
    }
}

fn decimals_that_matter(n: f64) -> usize {
    match n.abs() {
        n if n < 1.0 => 4,
        n if n < 1000.0 => 3,
        _ => 2,
    }
}

#[derive(Clone, Debug)]
struct Object {
    id: Uuid,
    group: String,
    parts: Vec<Handle>,
    values: BTreeMap<String, Value>,
}

impl Object {
    fn known_by(&self) -> u64 {
        identity::hash(&self.id.simple().to_string())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Objects {
    all: Vec<Object>,
    properties: BTreeMap<String, BTreeMap<String, Property>>,
}

pub(crate) struct Offered {
    pub(crate) group: String,
    pub(crate) objects: usize,
    pub(crate) properties: Vec<OfferedProperty>,
}

pub(crate) struct OfferedProperty {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) unit: String,
    pub(crate) known: usize,
    pub(crate) meaning: String,
}

fn is_text(e: &EntityType) -> bool {
    matches!(e, EntityType::Text(_) | EntityType::MText(_))
}

#[derive(PartialEq, Eq, Hash)]
struct Spot([i64; 3]);

impl Spot {
    fn at(place: Vector3) -> Spot {
        const PER_UNIT: f64 = 1e3;
        Spot([place.x, place.y, place.z].map(|v| (v * PER_UNIT).round() as i64))
    }

    fn of_a_point(e: &EntityType) -> Option<Spot> {
        match e {
            EntityType::Point(point) if crate::object_data::value(e, "puntnummer").is_some() => Some(Spot::at(point.location)),
            _ => None,
        }
    }

    fn of_a_cross(e: &EntityType) -> Option<Spot> {
        match e {
            EntityType::Line(line) if is_cross(e) => Some(Spot::at((line.start + line.end) * 0.5)),
            _ => None,
        }
    }
}

fn group_of(e: &EntityType) -> String {
    ["objecttype", "imro_type", "thema"].iter().find_map(|key| crate::object_data::value(e, key)).unwrap_or(&e.common().layer).to_owned()
}

impl Objects {
    fn of(doc: &CadDocument, kinds: &Kinds, only: Option<&HashSet<Handle>>) -> Objects {
        let ids = Identities::read(doc, Uuid::nil());
        let mut together: BTreeMap<Uuid, Vec<&EntityType>> = BTreeMap::new();
        let mut crosses: Vec<(Spot, &EntityType)> = Vec::new();
        let mut points: HashMap<Spot, Uuid> = HashMap::new();
        for e in doc.model_space_entities().filter(|e| identity::view_of(e).is_none() && !crate::compare::is_overlay(e) && !crate::tekenblad::is_legend_sample(e)) {
            let by_source = || bridge::object_key(e.common().extended_data.get_record(bridge::XDATA_APP)?).map(|key| identity::from_source(&format!("{key:?}")));
            if let Some(spot) = Spot::of_a_cross(e) {
                crosses.push((spot, e));
                continue;
            }
            let id = if identity::stored_id(e).is_some() { None } else { by_source() };
            let id = id.unwrap_or_else(|| ids.get(e.common().handle).object);
            points.extend(Spot::of_a_point(e).map(|spot| (spot, id)));
            together.entry(id).or_default().push(e);
        }
        for (spot, cross) in crosses {
            if let Some(parts) = points.get(&spot).and_then(|id| together.get_mut(id)) {
                parts.push(cross);
            }
        }
        let mut found = Objects::default();
        for (id, parts) in together.iter().filter(|(_, parts)| only.is_none_or(|only| parts.iter().any(|e| only.contains(&e.common().handle)))) {
            found.add(*id, parts, kinds);
        }
        found.leave_out_what_nobody_has();
        found
    }

    fn leave_out_what_nobody_has(&mut self) {
        let had: BTreeSet<(&str, &str)> = self.all.iter().flat_map(|object| object.values.keys().map(|key| (object.group.as_str(), key.as_str()))).collect();
        for (group, properties) in &mut self.properties {
            properties.retain(|key, _| had.contains(&(group.as_str(), key.as_str())));
        }
        self.properties.retain(|_, properties| !properties.is_empty());
    }

    fn known_by(&self) -> BTreeSet<u64> {
        self.all.iter().map(Object::known_by).collect()
    }

    fn only(&self, chosen: &BTreeSet<u64>) -> Objects {
        let mut some = Objects { all: self.all.iter().filter(|object| chosen.contains(&object.known_by())).cloned().collect(), properties: self.properties.clone() };
        some.leave_out_what_nobody_has();
        some
    }

    pub(crate) fn count(&self) -> usize {
        self.all.len()
    }

    pub(crate) fn offered(&self) -> Vec<Offered> {
        let mut known: HashMap<(&str, &str), usize> = HashMap::new();
        let mut objects: HashMap<&str, usize> = HashMap::new();
        for object in &self.all {
            *objects.entry(&object.group).or_default() += 1;
            for key in object.values.keys() {
                *known.entry((&object.group, key)).or_default() += 1;
            }
        }
        self.properties.iter().map(|(group, properties)| {
            let mut properties: Vec<OfferedProperty> = properties.iter().map(|(key, property)| OfferedProperty {
                key: key.clone(),
                name: property.name.clone(),
                unit: property.unit.clone(),
                known: known.get(&(group.as_str(), key.as_str())).copied().unwrap_or(0),
                meaning: property.meaning.clone(),
            }).collect();
            properties.sort_by_cached_key(|property| property.name.to_lowercase());
            Offered { group: group.clone(), objects: objects.get(group.as_str()).copied().unwrap_or(0), properties }
        }).collect()
    }

    pub(crate) fn chosen(&self, asked: &str, group: Option<&str>) -> Result<(String, String), String> {
        let key = self.key_of(asked, group)?;
        let group = self.properties.iter().find(|(name, properties)| properties.contains_key(&key) && group.is_none_or(|group| group.eq_ignore_ascii_case(name))).map(|(group, _)| group.clone());
        Ok((group.unwrap_or_default(), key))
    }

    pub(crate) fn found(&self, question: &Question) -> Found {
        let groups = matched(self, question);
        let anyone = Question { asked: Asked::default(), ..question.clone() };
        let all = matched(self, &anyone);
        let values: Vec<(&Value, &Property)> = all.iter().flat_map(|group| group.hits.iter().map(|(_, value)| (*value, group.property))).collect();
        let numbers: Vec<f64> = values.iter().filter_map(|(value, _)| value.number()).collect();
        let range = (numbers.len() == values.len()).then(|| Some((numbers.iter().copied().reduce(f64::min)?, numbers.iter().copied().reduce(f64::max)?))).flatten();
        let mut counted: BTreeMap<String, usize> = BTreeMap::new();
        if range.is_none() {
            for (value, property) in values {
                *counted.entry(value.worded(property)).or_default() += 1;
            }
        }
        let mut words: Vec<(String, usize)> = counted.into_iter().collect();
        words.sort_by(|a, b| b.1.cmp(&a.1));
        Found {
            hits: groups.iter().map(|group| group.hits.len()).sum(),
            told: groups.iter().map(|group| group.told(&question.asked)).collect::<Vec<_>>().join(" "),
            range: range.zip(all.first()).map(|((lowest, highest), group)| [lowest, highest].map(|n| group.property.told(n))),
            words,
        }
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
            let mut values: BTreeMap<_, _> = kind.properties.iter().filter_map(|(key, property)| {
                let value = r.value(kind, key);
                let told = match &value {
                    record::Value::Text(text) => Value::Text(property.text_name(text, language)),
                    record::Value::Table(_) | record::Value::Unknown(_) => return None,
                    number => Value::Number(property.for_people(number.number()?.0)),
                };
                Some((key.clone(), told))
            }).collect();
            let known = self.properties.entry(group.clone()).or_insert_with(|| kind.properties.iter().map(|(key, property)| (key.clone(), Property {
                name: property.called(key, language),
                unit: property.unit_for_people().to_owned(),
                adds_up: property.adds_up(),
                meaning: property.defined.get(language).or_else(|| property.defined.get("en")).cloned().unwrap_or_default(),
            })).collect());
            for (name, value) in r.source_columns() {
                let value = match record::Cell::from_source(value) {
                    Some(record::Cell::Text(s)) if !s.trim().is_empty() => Value::Text(s),
                    Some(record::Cell::Number(n)) => Value::Number(n),
                    _ => continue,
                };
                let key = format!("source:{name}");
                known.entry(key.clone()).or_insert_with(|| Property {
                    name: name.clone(), unit: String::new(), adds_up: false, meaning: tr("Kolom van de bron", "Source column").into(),
                });
                values.insert(key, value);
            }
            return self.all.push(Object { id, group, parts: handles(parts), values });
        }
        let parts: Vec<&EntityType> = parts.iter().copied().filter(|e| !is_text(e)).collect();
        let is_building = parts.iter().any(|e| e.common().extended_data.get_record(BUILDING_APP).is_some());
        let mut values = BTreeMap::new();
        for (key, told) in parts.iter().filter(|e| !is_cross(e)).flat_map(|e| crate::object_data::fields(e)) {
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
            known.extend(building_data::properties(false).map(Property::of_a_building));
        }
        for key in values.keys().filter(|key| !known.contains_key(*key)).cloned().collect::<Vec<_>>() {
            let property = Property::of_a_record(&key);
            known.insert(key, property);
        }
        self.all.push(Object { id, group, parts: handles(&parts), values });
        for (nth, ceiling) in parts.iter().filter(|_| is_building).filter(|e| crate::object_data::fields(e).any(|(key, _)| building_data::is_of_an_underpass(key))).enumerate() {
            let group = tr("Onderdoorgangen", "Underpasses").to_owned();
            self.properties.entry(group.clone()).or_insert_with(|| building_data::properties(true).map(Property::of_a_building).collect());
            let values = crate::object_data::fields(ceiling).filter(|(key, _)| building_data::is_of_an_underpass(key)).filter_map(|(key, told)| Some((key.to_owned(), Value::read(told)?))).collect();
            self.all.push(Object { id: identity::from_source(&format!("{id}/{nth}")), group, parts: vec![ceiling.common().handle], values });
        }
    }

    fn key_of(&self, asked: &str, group: Option<&str>) -> Result<String, String> {
        let plain = |text: &str| text.split('(').next().unwrap_or_default().replace('_', " ").trim().to_lowercase();
        let wanted = asked.trim().to_lowercase();
        let within: Vec<_> = self.properties.iter().filter(|(name, _)| group.is_none_or(|group| group.eq_ignore_ascii_case(name))).collect();
        if let (true, Some(group)) = (within.is_empty(), group) {
            return Err(tr_format!("er zijn geen objecten '{group}'. Wel: {}", "there are no objects '{group}'. There is: {}", self.names()));
        }
        let find = |fits: &dyn Fn(&String, &Property) -> bool| within.iter().flat_map(|(group, properties)| {
            let by_key = properties.iter().find(|(key, _)| key.to_lowercase() == wanted);
            let fitting = properties.iter().filter(|(key, property)| by_key.map_or_else(|| fits(key, property), |(own, _)| own == *key));
            fitting.map(|(key, property)| (*group, key, property)).collect::<Vec<_>>()
        }).collect::<Vec<_>>();
        let mut found = find(&|_, property| property.name.to_lowercase() == wanted);
        if found.is_empty() {
            found = find(&|_, property| plain(&property.name) == plain(asked));
        }
        let different: BTreeSet<(&String, &String)> = found.iter().map(|(_, key, property)| (*key, &property.unit)).collect();
        match different.iter().collect::<Vec<_>>().as_slice() {
            [(key, _)] => Ok((*key).clone()),
            [] => Err(tr_format!("geen object heeft de eigenschap '{asked}'. Wel: {}", "no object has the property '{asked}'. There is: {}", self.names())),
            _ => Err(tr_format!("'{asked}' is niet bij alle objecten dezelfde eigenschap: {}. Kies met GROUP= welke objecten je bedoelt", "'{asked}' is not the same property for all objects: {}. Choose with GROUP= which objects you mean", found.iter().map(|(group, key, _)| format!("{group} ({key})")).collect::<Vec<_>>().join(", "))),
        }
    }

    fn names(&self) -> String {
        if self.properties.is_empty() {
            return tr("niets; haal eerst gegevens op", "nothing; get data first").into();
        }
        self.properties.iter().map(|(group, properties)| format!("{group}: {}", properties.values().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join("; ")
    }
}

pub(crate) struct Found {
    pub(crate) hits: usize,
    pub(crate) told: String,
    pub(crate) range: Option<[String; 2]>,
    pub(crate) words: Vec<(String, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Asked {
    pub(crate) least: Option<f64>,
    pub(crate) most: Option<f64>,
    pub(crate) is: Vec<String>,
    pub(crate) word_for_word: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Question {
    pub(crate) group: Option<String>,
    pub(crate) key: String,
    pub(crate) asked: Asked,
}

impl Asked {
    fn of(a: &Args) -> Result<Asked, String> {
        let is = a.str("IS").map(|told| told.split(';').map(|one| one.trim().to_lowercase()).filter(|one| !one.is_empty()).collect()).unwrap_or_default();
        Ok(Asked { least: a.f64("MIN")?, most: a.f64("MAX")?, is, word_for_word: false })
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
            Value::Text(text) if self.word_for_word => text == is,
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

fn matched<'a>(objects: &'a Objects, Question { group, key, asked }: &Question) -> Vec<Matched<'a>> {
    let mut groups: BTreeMap<&str, Matched> = objects.properties.iter()
        .filter(|(name, _)| group.as_ref().is_none_or(|group| group.eq_ignore_ascii_case(name)))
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

fn nothing_matches(groups: &[Matched]) -> bool {
    groups.iter().all(|group| group.hits.is_empty())
}

impl Matched<'_> {
    fn numbers(&self) -> Vec<f64> {
        let mut numbers: Vec<f64> = self.hits.iter().filter_map(|(_, value)| value.number()).collect();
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
        if numbers.len() == hits {
            told.push_str(&match numbers.as_slice() {
                [] => String::new(),
                numbers if self.property.adds_up => tr_format!(", samen {}", ", {} in total", self.property.told(numbers.iter().sum())),
                [only] => format!(", {}", self.property.told(*only)),
                [lowest, .., highest] => {
                    let [lowest, highest, half] = [*lowest, *highest, numbers[hits / 2]].map(|n| self.property.told(n));
                    tr_format!(", van {lowest} tot {highest}, de helft is {half} of meer", ", from {lowest} to {highest}, half are {half} or more")
                }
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Doing {
    Tell,
    Select,
    Colour,
    Uncolour,
    Label,
    Unlabel,
    Table,
}

impl Doing {
    fn read(told: &str) -> Result<Doing, String> {
        Ok(match told.to_lowercase().as_str() {
            "tell" => Doing::Tell,
            "select" => Doing::Select,
            "colour" => Doing::Colour,
            "uncolour" => Doing::Uncolour,
            "label" => Doing::Label,
            "unlabel" => Doing::Unlabel,
            "table" => Doing::Table,
            other => return Err(tr_format!("DO={other} bestaat niet; kies tell, select, colour, uncolour, label, unlabel, table of window", "DO={other} does not exist; choose tell, select, colour, uncolour, label, unlabel, table or window")),
        })
    }
}

pub(crate) struct Swatch {
    pub(crate) name: String,
    pub(crate) objects: usize,
    pub(crate) colour: (u8, u8, u8),
}

#[derive(Default)]
pub(crate) struct Answer {
    pub(crate) found: String,
    pub(crate) done: String,
    pub(crate) legend: Vec<Swatch>,
}

pub(crate) struct Known {
    pub(crate) all: Objects,
    pub(crate) selected: Objects,
    pub(crate) coloured: bool,
    pub(crate) labelled: bool,
}

fn objects(doc: &CadDocument, only_selected: bool) -> Result<Objects, String> {
    let selected: Option<HashSet<Handle>> = only_selected.then(bridge::selection).transpose()?.map(|handles| handles.into_iter().collect());
    Ok(Objects::of(doc, &crate::things::copies::kinds_or_shipped(), selected.as_ref()))
}

pub(crate) fn known() -> Result<Known, String> {
    let doc = bridge::snapshot()?;
    Ok(Known { all: objects(&doc, false)?, selected: objects(&doc, true)?, coloured: shown::is_coloured(&doc) || shown::has_a_legend(&doc), labelled: !shown::labels().is_empty() })
}

pub(crate) fn act(question: &Question, only_selected: bool, doing: Doing, at: Option<[f64; 2]>) -> Result<Answer, String> {
    let doc = bridge::snapshot()?;
    match doing {
        Doing::Uncolour => return Ok(Answer { done: shown::uncoloured(&doc)?, ..Answer::default() }),
        Doing::Unlabel => return Ok(Answer { done: shown::unlabelled()?, ..Answer::default() }),
        _ => {}
    }
    let objects = objects(&doc, only_selected)?;
    let groups = matched(&objects, question);
    api::note("answer", groups.iter().map(Matched::data).collect::<Vec<_>>());
    let of_one_group = if let [only] = groups.as_slice() { Some(only.group.to_owned()) } else { question.group.clone() };
    let question = &Question { group: of_one_group, ..question.clone() };
    let asking = shown::Asking { question, selected: only_selected.then(|| objects.known_by()) };
    let mut answer = Answer { found: groups.iter().map(|group| group.told(&question.asked)).collect::<Vec<_>>().join(" "), ..Answer::default() };
    if groups.is_empty() || doing != Doing::Table && nothing_matches(&groups) {
        return Ok(answer);
    }
    answer.done = match doing {
        Doing::Select => shown::select(&groups)?,
        Doing::Colour => {
            let (told, legend) = shown::colour(&doc, &groups, &asking)?;
            answer.legend = legend;
            told
        }
        Doing::Label => shown::label(&doc, &groups)?,
        Doing::Table => shown::table(&doc, &groups, &asking, at)?,
        Doing::Tell | Doing::Uncolour | Doing::Unlabel => String::new(),
    };
    Ok(answer)
}

fn listed(objects: &Objects) -> String {
    let groups: Vec<Json> = objects.offered().into_iter().map(|offered| json!({
        "group": offered.group,
        "objects": offered.objects,
        "properties": offered.properties.into_iter().map(|p| json!({"property": p.key, "name": p.name, "unit": p.unit, "known": p.known, "meaning": p.meaning})).collect::<Vec<_>>(),
    })).collect();
    api::note("groups", groups);
    tr_format!("Eigenschappen in de tekening: {}.", "Properties in the drawing: {}.", objects.names())
}

pub(crate) fn only_selected(a: &Args) -> bool {
    a.words.iter().any(|w| ["SELECTIE", "SELECTION"].iter().any(|flag| w.eq_ignore_ascii_case(flag)))
}

pub(crate) fn command(a: &Args) -> Result<String, String> {
    let doing = Doing::read(a.str("DO").unwrap_or("tell"))?;
    let only_selected = only_selected(a);
    let key = match (a.str("PROPERTY"), doing) {
        (_, Doing::Uncolour | Doing::Unlabel) => String::new(),
        (Some(property), _) => objects(&bridge::snapshot()?, only_selected)?.key_of(property, a.str("GROUP"))?,
        (None, Doing::Tell) => return Ok(listed(&objects(&bridge::snapshot()?, only_selected)?)),
        (None, _) => return Err(tr("geef PROPERTY=<naam>; zonder DO staat er welke er zijn", "give PROPERTY=<name>; without DO it tells which there are").into()),
    };
    let at = a.points("AT")?.and_then(|points| points.first().copied()).map(bridge::to_drawing);
    let question = Question { group: a.str("GROUP").map(str::to_owned), key, asked: Asked::of(a)? };
    let answer = act(&question, only_selected, doing, at)?;
    let told = [answer.found, answer.done].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
    if answer.legend.is_empty() {
        return Ok(told);
    }
    api::note("legend", answer.legend.iter().map(|Swatch { name, objects, colour: (r, g, b) }| json!({"class": name, "objects": objects, "colour": format!("#{r:02x}{g:02x}{b:02x}")})).collect::<Vec<_>>());
    let classes = answer.legend.iter().map(|class| format!("{}: {}", class.name, class.objects)).collect::<Vec<_>>().join("; ");
    Ok(tr_format!("{told} {classes}. DO=uncolour geeft de eigen kleuren terug.", "{told} {classes}. DO=uncolour gives the own colours back."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coloured;
    use ocs_plugin_api::host::codec::Color;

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
        Asked { least, is: is.iter().map(|one| (*one).to_owned()).collect(), ..Asked::default() }
    }

    #[test]
    fn a_building_in_parts_counts_once_and_what_is_not_known_is_no_zero() {
        let doc = drawing();
        let objects = Objects::of(&doc, &Kinds::default(), None);
        let ask = |key: &str, asked: &Asked| matched(&objects, &Question { group: None, key: key.to_owned(), asked: asked.clone() }).iter().map(|m| (m.hits.len(), m.others, m.unknown.len(), m.numbers().iter().sum::<f64>(), m.hits.iter().map(|(object, _)| object.parts.len()).sum::<usize>())).collect::<Vec<_>>();
        assert_eq!(ask("woningen", &asked(None, &[])), [(2, 0, 1, 12.0, 4)]);
        assert_eq!(ask("gebouwhoogte_m", &asked(Some(15.0), &[])), [(1, 1, 1, 15.2, 3)]);
        assert_eq!(ask("vrije_hoogte_uit", &asked(None, &["aangenomen"])), [(1, 0, 0, 0.0, 1)]);
        assert_eq!(objects.key_of(tr("woningen", "homes"), None).as_deref(), Ok("woningen"));
        assert_eq!(objects.key_of(tr("Hoogte", "Height"), None).as_deref(), Ok("gebouwhoogte_m"));
    }

    #[test]
    fn a_colour_by_property_gives_the_own_colour_back() {
        let doc = drawing();
        let own = doc.model_space_entities().next().unwrap().clone();
        let mut shown = own.clone();
        coloured::cover(&mut shown, Color::Index(1));
        coloured::cover(&mut shown, Color::Index(3));
        assert_eq!((shown.common().color, coloured::own(&shown)), (Color::Index(3), own.common().color));
        assert!(bridge::same_pen(&shown, &own));
        coloured::uncover(&mut shown);
        assert_eq!(shown.common().color, own.common().color);
    }
}
