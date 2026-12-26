use ocs_plugin_api::host::XRecordEntry;
use serde_json::{json, Map, Value};

use super::{copies, journal::Named};
use crate::bridge;

pub const VERSION: &str = "v2026.52.2";
const RELEASES: &str = "https://github.com/OpenAEC-Foundation/ifcx-schema/releases/download/";
const FILE: &str = "/openaec.ifcx";
pub const PATH: &[&str] = &["IFCX"];
const RECORD: &str = "FILE";

fn address(version: &str) -> String {
    format!("{RELEASES}{version}{FILE}")
}

fn version_of(import: &Value) -> Option<Vec<u32>> {
    order(import["uri"].as_str()?.strip_prefix(RELEASES)?.strip_suffix(FILE)?)
}

fn order(version: &str) -> Option<Vec<u32>> {
    version.strip_prefix('v')?.split('.').map(|part| part.parse().ok()).collect()
}

fn with_version(content: &str) -> Option<String> {
    let mut file: Map<String, Value> = if content.is_empty() { Map::new() } else { serde_json::from_str(content).ok()? };
    let imports = file.entry("imports").or_insert_with(|| json!([])).as_array_mut()?;
    let ours = order(VERSION);
    if imports.iter().any(|import| version_of(import) >= ours) {
        return None;
    }
    imports.retain(|import| version_of(import).is_none());
    imports.push(json!({"uri": address(VERSION)}));
    serde_json::to_string(&file).ok()
}

pub fn missing() -> Result<Option<Named>, String> {
    let stored: Vec<(String, Vec<XRecordEntry>)> = bridge::xrecords_read(&super::path(PATH), &[RECORD])?;
    let content = stored.first().map(|(_, entries)| copies::text(entries)).unwrap_or_default();
    Ok(with_version(&content).map(|text| copies::named(RECORD.into(), &text)))
}

pub fn state() -> Result<(), String> {
    match missing()? {
        Some(record) => bridge::xrecords_write(&super::path(PATH), vec![record]),
        None => Ok(()),
    }
}
