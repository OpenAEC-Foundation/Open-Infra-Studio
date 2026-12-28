use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use ocs_plugin_api::host::codec::Handle;
use serde_json::{Map, Value};

use crate::bridge::{self, ImportRecord};
use crate::gis::klic::{self, Levering};
use crate::klic_unrecorded;
use crate::lang::{tr, tr_format};

pub struct KlicFile {
    path: PathBuf,
    in_the_drawing: Option<InTheDrawing>,
}

struct InTheDrawing {
    number: String,
    standing: BTreeMap<String, Vec<Handle>>,
}

impl From<PathBuf> for KlicFile {
    fn from(path: PathBuf) -> Self {
        Self { path, in_the_drawing: None }
    }
}

impl KlicFile {
    pub fn of_the_drawing() -> Result<Self, String> {
        let standing = ImportRecord::standing_klic()?;
        let known = on_this_computer();
        let path = |number: &str| known.get(number).and_then(Value::as_str);
        let of_the_kadaster: Vec<&String> = standing.keys().filter(|number| klic::is_as_the_kadaster_numbers(number)).collect();
        if let [number] = of_the_kadaster[..] {
            if let Some(path) = path(number).filter(|path| Path::new(path).exists()) {
                return Ok(Self { path: path.into(), in_the_drawing: Some(InTheDrawing { number: number.clone(), standing }) });
            }
        }
        let names: Vec<&str> = standing.keys().map(String::as_str).collect();
        Err(match (&of_the_kadaster[..], &names[..]) {
            (_, []) => tr_format!("in deze tekening staat nog geen KLIC-levering. {}", "there is no KLIC delivery in this drawing yet. {}", give_the_file()),
            ([number], _) => {
                let without_the_file = match path(number) {
                    Some(path) => tr_format!("het bestand van KLIC-levering {number} van deze tekening staat niet meer in {path}.", "the file of KLIC delivery {number} of this drawing is no longer at {path}."),
                    None => tr_format!("in deze tekening staat KLIC-levering {number}, maar op deze computer is niet bekend waar het bestand staat.", "this drawing holds KLIC delivery {number}, but this computer does not know where the file is."),
                };
                let others: Vec<&str> = names.iter().copied().filter(|other| other != number).collect();
                let beside_it = if others.is_empty() { String::new() } else {
                    tr_format!(
                        " Er staat ook {}. Zonder het bestand is niet te zien of dat dezelfde levering is.",
                        " It also holds {}. Without the file it cannot be seen whether that is the same delivery.",
                        imports_without_a_number(&others),
                    )
                };
                format!("{without_the_file}{beside_it} {}", give_the_file())
            }
            ([], [name]) => tr_format!(
                "in deze tekening staat een KLIC-levering {}. Daarvan onthoudt deze computer niet waar het bestand staat. {}",
                "this drawing holds a KLIC delivery {}. This computer does not remember where the file of such a delivery is. {}",
                without_a_number(name), give_the_file(),
            ),
            _ => several(&standing, &known),
        })
    }

    pub(crate) fn read(&self) -> Result<Levering, String> {
        let delivery = klic::read(&self.path)?;
        let Some(InTheDrawing { number, standing }) = &self.in_the_drawing else { return Ok(delivery) };
        if *number != delivery.meldnummer {
            return Err(tr_format!(
                "niets getekend. In {} zit nu KLIC-levering {}, en in deze tekening staat {number}. {}",
                "nothing was drawn. {} now holds KLIC delivery {}, and this drawing holds {number}. {}",
                self.path.display(), delivery.meldnummer, give_the_file(),
            ));
        }
        let in_the_delivery = klic_unrecorded::ids(&delivery);
        let mut without_ids = Vec::new();
        for (other, elements) in standing.iter().filter(|(other, _)| *other != number) {
            match are_all_of(elements, &in_the_delivery)? {
                Some(true) => {}
                Some(false) => return Err(several(standing, &on_this_computer())),
                None => without_ids.push(other.as_str()),
            }
        }
        if without_ids.is_empty() {
            return Ok(delivery);
        }
        Err(tr_format!(
            "in deze tekening staat KLIC-levering {number}, en ook {}. Of dat dezelfde levering is, is niet te zien: de elementen hebben geen objectgegevens. {}",
            "this drawing holds KLIC delivery {number}, and also {}. Whether that is the same delivery cannot be seen: its elements have no feature attributes. {}",
            imports_without_a_number(&without_ids), give_the_file(),
        ))
    }
}

fn are_all_of(elements: &[Handle], in_the_delivery: &HashSet<String>) -> Result<Option<bool>, String> {
    let standing = bridge::entities(elements)?;
    let mut objects = standing.iter().flatten().filter_map(klic_unrecorded::id).peekable();
    Ok(objects.peek().is_some().then(|| objects.all(|id| in_the_delivery.contains(id))))
}

fn several(standing: &BTreeMap<String, Vec<Handle>>, known: &Map<String, Value>) -> String {
    let places: Vec<String> = standing.keys().map(|number| {
        let named = if klic::is_as_the_kadaster_numbers(number) { number.clone() } else { without_a_number(number) };
        match known.get(number).and_then(Value::as_str).filter(|path| Path::new(path).exists()) {
            Some(path) => format!("{named}: {path}"),
            None => tr_format!("{named}: bestand niet gevonden op deze computer", "{named}: file not found on this computer"),
        }
    }).collect();
    tr_format!("in deze tekening staan meer KLIC-leveringen. {} Ze staan hier: {}.", "there are several KLIC deliveries in this drawing. {} They are here: {}.", give_the_file(), places.join("; "))
}

fn without_a_number(name: &str) -> String {
    let without = tr("zonder meldnummer", "without a notification number");
    if name.is_empty() { without.to_owned() } else { format!("{without} (\"{name}\")") }
}

fn imports_without_a_number(names: &[&str]) -> String {
    let imports: Vec<String> = names.iter().map(|name| tr_format!("een KLIC-import {}", "a KLIC import {}", without_a_number(name))).collect();
    imports.join(tr(" en ", " and "))
}

fn give_the_file() -> &'static str {
    tr("Geef het bestand erbij: CIV_KLIC3D <zip of GI_…xml> [VERGROOT=1].", "Give the file with it: CIV_KLIC3D <zip or GI_…xml> [VERGROOT=1].")
}

fn list() -> PathBuf {
    crate::gis::servers::config_dir().join("klic-leveringen.json")
}

fn on_this_computer() -> Map<String, Value> {
    std::fs::read_to_string(list()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

pub(crate) fn remember(delivery: &Levering) {
    let Ok(path) = std::path::absolute(&delivery.source) else { return };
    if !klic::is_as_the_kadaster_numbers(&delivery.meldnummer) {
        return;
    }
    let _ = crate::settings::update(&list(), |known| {
        known.insert(delivery.meldnummer.clone(), path.to_string_lossy().into());
    });
}
