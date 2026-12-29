use std::collections::BTreeSet;

use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde_json::Value as Json;

use super::journal::Named;
use super::kinds::{Kind, Kinds};
use super::settle::settle;
use crate::bridge;
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::form_file::accepted_before;
use crate::sources::own_file;
use crate::sources::reader::{self, ReadFrom};
use crate::sources::store;

pub const KIND_PATH: &[&str] = &["OPENINFRA", "KIND"];
pub const FORM_PATH: &[&str] = &["OPENINFRA", "FORM"];

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

pub(super) fn named(name: String, text: &str) -> Named {
    let chars: Vec<char> = text.chars().collect();
    (name, chars.chunks(250).map(|c| XRecordEntry::string(1, c.iter().collect::<String>())).collect())
}

pub(super) fn text(entries: &[XRecordEntry]) -> String {
    entries.iter().filter_map(|e| e.value.as_string()).collect()
}

pub fn kind(kind: &Kind) -> Result<Named, String> {
    Ok(named(kind.id(), &serde_json::to_string(kind).map_err(|e| e.to_string())?))
}

pub fn definitions(ids: &BTreeSet<&str>, brought: Kinds) -> Result<Vec<Named>, String> {
    let written: BTreeSet<String> = kinds_here()?.iter().map(Kind::id).collect();
    let mut ids: BTreeSet<String> = ids.iter().map(|id| id.to_string()).collect();
    ids.extend(brought.iter().map(Kind::id).filter(|id| !written.contains(id)));
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let known = kinds()?.beneath(brought);
    ids.iter().map(|id| known.get(id).ok_or_else(|| format!("{id}: {}", tr("de uitleg van deze soort ontbreekt; er is niets veranderd", "the definition of this kind is missing; nothing was changed"))).and_then(kind)).collect()
}

const KEYS_OF_A_SOURCE_FOR_THE_SECOND_READER: [&str; 6] = ["date", "day_in", "around_1970", "scale", "offset", "sign"];
const UNITS_OF_THE_FIRST_READER: [&str; 19] = ["m", "cm", "mm", "km", "in", "ft", "us-ft", "m2", "ha", "ft2", "acre", "deg", "gon", "rad", "m3/s", "m3/h", "l/s", "1", "%"];

fn is_new_to_the_first_reader(definition: &Json) -> bool {
    let within = |definition: &Json| match definition {
        Json::Object(entries) => entries.values().any(is_new_to_the_first_reader),
        Json::Array(entries) => entries.iter().any(is_new_to_the_first_reader),
        _ => false,
    };
    let new_unit = |unit: &str| if definition.get("quantity").is_some() { unit != "W" } else { !UNITS_OF_THE_FIRST_READER.contains(&unit) };
    let says = |key: &str| definition.get(key).and_then(Json::as_str);
    says("unit").is_some_and(new_unit) || says("type") == Some("date") || says("recipe").is_some_and(|recipe| ["symbol", "body"].contains(&recipe)) || says("quantity") == Some("volume") || says("template").is_some_and(|template| template.contains(":0"))
        || ["follows", "find"].iter().any(|key| definition.get(key).is_some())
        || definition.get("own_file") == Some(&Json::Bool(true))
        || ["from", "geometry", "template"].iter().any(|origin| definition.get(origin).is_some()) && KEYS_OF_A_SOURCE_FOR_THE_SECOND_READER.iter().any(|key| definition.get(key).is_some())
        || within(definition)
}

pub fn reader_needed<'a>(definitions: impl IntoIterator<Item = &'a Named>) -> i32 {
    let new = |(_, entries): &Named| serde_json::from_str(&text(entries)).is_ok_and(|definition| is_new_to_the_first_reader(&definition));
    if definitions.into_iter().any(new) { 2 } else { 1 }
}

pub fn form(form: &Form) -> Result<Named, String> {
    let mut drawn = form.naming_exact_kinds();
    if let Some(check) = &mut drawn.check {
        check.kinds.clear();
    }
    let mut record = named(form.key(), &serde_json::to_string(&drawn).map_err(|e| e.to_string())?);
    if matches!(form.read_from, ReadFrom::Program | ReadFrom::Drawing { shipped: true, .. }) {
        record.1.push(XRecordEntry::new(290, XRecordValue::Bool(true)));
    }
    Ok(record)
}

fn digest(form: &str) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, form.as_bytes()))
}

pub fn remember_own_file(taken: &Form, drawn: Option<&Form>) -> Result<Option<bridge::Put>, String> {
    let digest = match drawn.map(|drawn| &drawn.read_from) {
        Some(ReadFrom::Drawing { digest, .. }) => digest.clone(),
        _ => digest(&text(&form(taken)?.1)),
    };
    reader::drawn_as(digest, taken)
}

pub fn kinds_here() -> Result<Vec<Kind>, String> {
    Ok(kinds()?.in_the_drawing().cloned().collect())
}

pub fn kinds_of(records: Vec<Named>) -> Result<Kinds, String> {
    let (mut readable, mut unreadable) = (Vec::new(), Vec::new());
    for (id, e) in records {
        match Kind::parse(&text(&e)) {
            Ok(kind) => readable.push(kind),
            Err(_) => unreadable.push(id),
        }
    }
    Ok(Kinds::shipped()?.beneath(Kinds::default().with(readable)?.of_the_drawing().with_unreadable(unreadable)))
}

pub fn kinds() -> Result<Kinds, String> {
    kinds_of(bridge::xrecords_list(&path(KIND_PATH))?)
}

pub fn kinds_or_shipped() -> Kinds {
    kinds().or_else(|_| Kinds::shipped()).unwrap_or_default()
}

fn reading_in(key: &str) -> u32 {
    key.split_once('.').and_then(|(_, reading)| reading.parse::<u32>().ok()).map_or(0, |reading| reading.saturating_sub(1))
}

pub fn forms_of(records: Vec<Named>, kinds: &Kinds) -> Vec<Form> {
    records.into_iter().filter_map(|(key, e)| {
        let written = text(&e);
        let shipped = e.iter().any(|entry| entry.code == 290 && entry.value.as_bool() == Some(true));
        let read_from = ReadFrom::Drawing { digest: digest(&written), shipped };
        Some(Form { reading: reading_in(key.rsplit('@').next()?), read_from, ..accepted_before(&written, kinds)? })
    }).collect()
}

fn revision_and_reading(key: &str) -> Option<(&str, u32, u32)> {
    let (id, told) = key.rsplit_once('@')?;
    Some((id, told.split('.').next()?.parse().ok()?, reading_in(told)))
}

fn another_dataset(own: &Form, drawn: &Form) -> String {
    let asks = |form: &Form| format!("{} ({})", form.url, form.layers.iter().map(|layer| layer.name.as_str()).collect::<Vec<_>>().join(", "));
    format!("{} · {} {}. {} {}. {} GIS_UPDATE FORM={}", own.id,
        tr("het formulier op deze computer vraagt een andere bron, die niet is opgevraagd:", "the form on this computer names another source, which was not requested:"), asks(own),
        tr("De tekening gebruikt haar eigen bron:", "The drawing uses its own source:"), asks(drawn),
        tr("Gebruik voor deze bron", "For this source use"), drawn.key())
}

#[derive(Clone)]
pub struct Drawn {
    pub kinds: Kinds,
    pub forms: Vec<Form>,
    pub unreadable_forms: Vec<String>,
}

impl Drawn {
    pub fn read() -> Result<Drawn, String> {
        let kinds = kinds()?;
        let records = bridge::xrecords_list(&path(FORM_PATH))?;
        let keys: Vec<String> = records.iter().map(|(key, _)| key.clone()).collect();
        let forms = forms_of(records, &kinds);
        let unreadable_forms = keys.into_iter().filter(|key| forms.iter().all(|form| form.key() != *key)).collect();
        Ok(Drawn { kinds, forms, unreadable_forms })
    }

    pub fn form(&self, key: &str) -> Option<&Form> {
        self.forms.iter().find(|form| form.key() == key)
    }

    pub fn unreadable_form(&self, id: &str) -> Option<&str> {
        self.unreadable_forms.iter().find(|key| key.split('@').next() == Some(id)).map(String::as_str)
    }

    pub fn latest(&self, id: &str) -> Option<&Form> {
        self.forms.iter().filter(|form| form.id == id).max_by_key(|form| (form.revision, form.reading))
    }

    pub fn now(&self, id: &str) -> Option<(Form, Option<String>)> {
        let drawn = self.latest(id)?;
        let unlike_the_drawn = |own: &Form| self.clone().settle(own).map_or(true, |(settled, _)| self.form(&settled.key()).is_none());
        let another_file = |own: &Form| own_file::is_name(&drawn.url) && !own_file::read_the_same(own, drawn);
        let moved = |own: &Form| matches!(own.read_from, ReadFrom::Program) && (
            (own.revision > drawn.revision && matches!(drawn.read_from, ReadFrom::Drawing { shipped: true, .. }))
            || crate::gis::routes::follows(&drawn.follows, &own.url)
            || crate::gis::routes::follows(&own.follows, &drawn.url)
        );
        Some(match store::open(id) {
            Ok((own, _)) if !own.same_dataset(drawn) && !moved(&own) => (drawn.clone(), Some(another_dataset(&own, drawn))),
            Ok((own, _)) if another_file(&own) => (drawn.clone(), None),
            Ok((own, None)) if own.revision >= drawn.revision && unlike_the_drawn(&own) => (own, None),
            Ok((own, Some(why))) if unlike_the_drawn(&own) => (drawn.clone(), Some(format!("{id} · {} {why}", tr("gebruikt is het formulier uit deze tekening, niet dat van deze computer:", "the form in this drawing was used, not the one on this computer:")))),
            _ => (drawn.clone(), None),
        })
    }

    pub fn others(&self, form: &Form) -> Vec<Form> {
        self.forms.iter().filter(|other| other.id == form.id && other.key() != form.key()).cloned().collect()
    }

    pub fn settle(&mut self, form: &Form) -> Result<(Form, Vec<String>), String> {
        let (mut form, mut said) = settle(form, &self.kinds, &self.forms)?;
        let reads_as = form.reads_as();
        let drawn = || self.forms.iter().filter(|other| other.id == form.id && other.revision >= form.revision);
        if let Some(same) = drawn().filter(|other| other.reads_as() == reads_as).min_by_key(|other| (other.revision, other.reading)) {
            (form.revision, form.reading) = (same.revision, same.reading);
        } else {
            let unreadable = self.unreadable_forms.iter().filter_map(|key| revision_and_reading(key)).filter(|(id, revision, _)| (*id, *revision) == (form.id.as_str(), form.revision)).map(|(_, _, reading)| reading);
            if let Some(last) = drawn().filter(|other| other.revision == form.revision).map(|other| other.reading).chain(unreadable).max() {
                form.reading = last + 1;
                said.push(format!("{}@{} · {}", form.id, form.revision, tr("dit formulier leest de bron nu anders dan toen het hier getekend werd, onder hetzelfde revision; wat je nu plaatst of overneemt wordt op de nieuwe manier gelezen, de rest blijft zoals het was", "this form now reads the source differently than when it was drawn here, under the same revision; what you place or take over now is read the new way, the rest stays as it was")));
            }
            self.forms.push(form.clone());
        }
        self.kinds = std::mem::take(&mut self.kinds).beneath(form.kinds.clone());
        Ok((form, said))
    }
}

pub fn form_here(named: &str, kinds: &Kinds) -> Result<Option<Form>, String> {
    let records = bridge::xrecords_list(&path(FORM_PATH))?.into_iter().filter(|(key, _)| key == named || key.split('@').next() == Some(named)).collect();
    Ok(forms_of(records, kinds).into_iter().max_by_key(|form| (form.revision, form.reading)))
}
