use ocs_plugin_api::host::codec::EntityType;

use super::terrain::Model;
use crate::lang::{current, tr, Lang};

pub const GROUND_CLASSES: [u8; 2] = [2, 9];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroundClaim {
    Ground,
    MoreThanGround,
    Unstated,
}

const MORE_THAN_GROUND: [&str; 2] = ["niet alleen maaiveld: gebouwen en bomen kunnen erin zitten", "not only ground: buildings and trees can be in it"];
const UNSTATED: [&str; 2] = ["de bron zegt niet of dit maaiveld is", "the source does not say whether this is ground"];

impl GroundClaim {
    pub fn of_model(model: Option<Model>) -> GroundClaim {
        match model {
            Some(Model::Ground) => GroundClaim::Ground,
            Some(Model::Surface) => GroundClaim::MoreThanGround,
            None => GroundClaim::Unstated,
        }
    }

    pub fn of_classes(classes: &[u8]) -> GroundClaim {
        if classes.iter().all(|c| GROUND_CLASSES.contains(c)) { GroundClaim::Ground } else { GroundClaim::MoreThanGround }
    }

    pub fn caveat(self) -> Option<&'static str> {
        let [nl, en] = match self {
            GroundClaim::Ground => return None,
            GroundClaim::MoreThanGround => MORE_THAN_GROUND,
            GroundClaim::Unstated => UNSTATED,
        };
        Some(if current() == Lang::Nl { nl } else { en })
    }

    pub fn after(self, text: String) -> String {
        match self.caveat() {
            Some(caveat) => format!("{text}, {caveat}"),
            None => text,
        }
    }

    pub fn heights(self) -> &'static str {
        match self {
            GroundClaim::Ground => tr("maaiveldhoogtes", "ground heights"),
            GroundClaim::MoreThanGround => tr("oppervlaktehoogtes", "surface heights"),
            GroundClaim::Unstated => tr("hoogtes waarvan de bron het model niet noemt", "heights whose source does not name the model"),
        }
    }

    pub fn read(source: &str) -> Option<GroundClaim> {
        if MORE_THAN_GROUND.iter().any(|p| source.contains(p)) {
            return Some(GroundClaim::MoreThanGround);
        }
        if UNSTATED.iter().any(|p| source.contains(p)) {
            return Some(GroundClaim::Unstated);
        }
        cloud_classes(source).map(|classes| GroundClaim::of_classes(&classes))
    }

    pub fn of_heights(e: &EntityType) -> Option<GroundClaim> {
        let value = |key: &str| crate::object_data::value(e, key);
        if let Some(claim) = ["hoogtemodel", "height_model", "bron", "source"].into_iter().filter_map(value).find_map(GroundClaim::read) {
            return Some(claim);
        }
        value("hoogte_nap").or_else(|| value("height_m"))?;
        let label = value("bron").or_else(|| value("source"))?;
        if label.ends_with("dsm_05m") || label.contains("(DSM)") {
            Some(GroundClaim::MoreThanGround)
        } else if label.ends_with("dtm_05m") || label.contains("(DTM)") {
            Some(GroundClaim::Ground)
        } else {
            None
        }
    }
}

pub fn without_caveat(source: &str) -> &str {
    MORE_THAN_GROUND.iter().chain(&UNSTATED).find_map(|p| source.strip_suffix(p)?.strip_suffix(", ")).unwrap_or(source)
}

fn cloud_classes(source: &str) -> Option<Vec<u8>> {
    source.split(", ").find_map(|part| part.strip_prefix("klassen ").or_else(|| part.strip_prefix("classes ")))?.split(';').map(|c| c.parse().ok()).collect()
}
