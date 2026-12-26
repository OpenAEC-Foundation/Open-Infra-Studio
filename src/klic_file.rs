use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::bridge::ImportRecord;
use crate::gis::klic::{self, Levering};
use crate::lang::{tr, tr_format};

pub struct KlicFile {
    path: PathBuf,
    number_in_the_drawing: Option<String>,
}

impl From<PathBuf> for KlicFile {
    fn from(path: PathBuf) -> Self {
        Self { path, number_in_the_drawing: None }
    }
}

impl KlicFile {
    pub fn of_the_drawing() -> Result<Self, String> {
        let numbers = ImportRecord::klic_numbers()?;
        let known = on_this_computer();
        let file = |number: &str| known.get(number).and_then(Value::as_str);
        match numbers.as_slice() {
            [] => Err(tr_format!("in deze tekening staat nog geen KLIC-levering. {}", "there is no KLIC delivery in this drawing yet. {}", give_the_file())),
            [number] => match file(number) {
                Some(path) if Path::new(path).exists() => Ok(Self { path: path.into(), number_in_the_drawing: Some(number.clone()) }),
                Some(path) => Err(tr_format!("het bestand van KLIC-levering {number} van deze tekening staat niet meer in {path}. {}", "the file of KLIC delivery {number} of this drawing is no longer at {path}. {}", give_the_file())),
                None => Err(tr_format!("in deze tekening staat KLIC-levering {number}, maar op deze computer is niet bekend waar het bestand staat. {}", "this drawing holds KLIC delivery {number}, but this computer does not know where the file is. {}", give_the_file())),
            },
            several => {
                let places: Vec<String> = several.iter().map(|number| match file(number).filter(|path| Path::new(path).exists()) {
                    Some(path) => format!("{number}: {path}"),
                    None => tr_format!("{number}: bestand niet gevonden op deze computer", "{number}: file not found on this computer"),
                }).collect();
                Err(tr_format!("in deze tekening staan meer KLIC-leveringen. {} Ze staan hier: {}.", "there are several KLIC deliveries in this drawing. {} They are here: {}.", give_the_file(), places.join("; ")))
            }
        }
    }

    pub(crate) fn read(&self) -> Result<Levering, String> {
        let delivery = klic::read(&self.path)?;
        match &self.number_in_the_drawing {
            Some(number) if *number != delivery.meldnummer => Err(tr_format!(
                "niets getekend. In {} zit nu KLIC-levering {}, en in deze tekening staat {number}. {}",
                "nothing was drawn. {} now holds KLIC delivery {}, and this drawing holds {number}. {}",
                self.path.display(), delivery.meldnummer, give_the_file(),
            )),
            _ => Ok(delivery),
        }
    }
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
    if delivery.meldnummer.is_empty() {
        return;
    }
    let _ = crate::settings::update(&list(), |known| {
        known.insert(delivery.meldnummer.clone(), path.to_string_lossy().into());
    });
}
