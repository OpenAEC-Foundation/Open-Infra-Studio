use ocs_plugin_api::host::codec::CadDocument;
use uuid::Uuid;

use super::journal::{self, Named};
use super::place::DELIVERY_PATH;
use crate::bridge;

pub trait Store {
    fn records(&self, path: &[&str]) -> Result<Vec<Named>, String>;
    fn read(&self, path: &[&str], names: &[&str]) -> Result<Vec<Named>, String>;
    fn names(&self, path: &[&str]) -> Result<Vec<String>, String>;
}

pub struct Live;

static LIVE: Live = Live;

fn owned(path: &[&str]) -> Vec<String> {
    path.iter().map(|s| s.to_string()).collect()
}

impl Store for Live {
    fn records(&self, path: &[&str]) -> Result<Vec<Named>, String> {
        bridge::xrecords_list(&owned(path))
    }

    fn read(&self, path: &[&str], names: &[&str]) -> Result<Vec<Named>, String> {
        bridge::xrecords_read(&owned(path), names)
    }

    fn names(&self, path: &[&str]) -> Result<Vec<String>, String> {
        Ok(bridge::xrecord_names(&owned(path)))
    }
}

impl Store for CadDocument {
    fn records(&self, path: &[&str]) -> Result<Vec<Named>, String> {
        Ok(journal::records_in(self, path))
    }

    fn read(&self, path: &[&str], names: &[&str]) -> Result<Vec<Named>, String> {
        Ok(journal::records_in(self, path).into_iter().filter(|(n, _)| names.iter().any(|m| m.eq_ignore_ascii_case(n))).collect())
    }

    fn names(&self, path: &[&str]) -> Result<Vec<String>, String> {
        Ok(journal::names_in(self, path))
    }
}

pub fn of(doc: &CadDocument) -> &dyn Store {
    if journal::dictionary(doc, &["OPENINFRA"]).is_some() || bridge::target().is_none() {
        doc
    } else {
        &LIVE
    }
}

pub fn deliveries(store: &dyn Store) -> Result<Vec<Uuid>, String> {
    Ok(store
        .read(DELIVERY_PATH, &["LIST"])?
        .into_iter()
        .flat_map(|(_, e)| e.into_iter().filter_map(|e| e.value.as_string().and_then(|s| Uuid::parse_str(s).ok())))
        .collect())
}
