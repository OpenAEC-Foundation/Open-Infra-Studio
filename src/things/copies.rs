use std::collections::BTreeSet;

use ocs_plugin_api::host::XRecordEntry;

use super::journal::Named;
use super::kinds::{Kind, Kinds};
use crate::bridge;
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::form_file::accepted_before;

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
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let known = kinds()?.beneath(brought);
    ids.iter().map(|id| known.get(id).ok_or_else(|| format!("{id}: {}", tr("de uitleg van deze soort ontbreekt; er is niets veranderd", "the definition of this kind is missing; nothing was changed"))).and_then(kind)).collect()
}

pub fn form(form: &Form) -> Result<Named, String> {
    let mut drawn = form.naming_exact_kinds();
    if let Some(check) = &mut drawn.check {
        check.kinds.clear();
    }
    Ok(named(format!("{}@{}", form.id, form.revision), &serde_json::to_string(&drawn).map_err(|e| e.to_string())?))
}

pub fn kinds_here() -> Result<Vec<Kind>, String> {
    Ok(parsed(bridge::xrecords_list(&path(KIND_PATH))?))
}

fn parsed(records: Vec<Named>) -> Vec<Kind> {
    records.into_iter().filter_map(|(_, e)| Kind::parse(&text(&e)).ok()).collect()
}

pub fn kinds_of(records: Vec<Named>) -> Result<Kinds, String> {
    Ok(Kinds::shipped()?.beneath(Kinds::default().with(parsed(records))?))
}

pub fn kinds() -> Result<Kinds, String> {
    kinds_of(bridge::xrecords_list(&path(KIND_PATH))?)
}

pub fn kinds_or_shipped() -> Kinds {
    kinds().or_else(|_| Kinds::shipped()).unwrap_or_default()
}

pub fn forms_of(records: Vec<Named>, kinds: &Kinds) -> Vec<Form> {
    records.into_iter().filter_map(|(_, e)| accepted_before(&text(&e), kinds)).collect()
}

pub fn other_revisions(form: &Form, kinds: &Kinds) -> Result<Vec<Form>, String> {
    let all = forms_of(bridge::xrecords_list(&path(FORM_PATH))?, kinds);
    Ok(all.into_iter().filter(|other| other.id == form.id && other.revision != form.revision).collect())
}

pub fn newer_in_program(form: &Form) -> Option<Form> {
    crate::sources::store::open(&form.id).ok().filter(|(own, finished)| *finished && own.revision > form.revision).map(|(own, _)| own)
}

pub fn form_here(id: &str, kinds: &Kinds) -> Result<Option<Form>, String> {
    let mut found: Vec<Form> = bridge::xrecords_list(&path(FORM_PATH))?
        .into_iter()
        .filter(|(name, _)| name == id || name.split('@').next() == Some(id))
        .filter_map(|(_, e)| accepted_before(&text(&e), kinds))
        .collect();
    found.sort_by_key(|f| f.revision);
    Ok(found.pop())
}
