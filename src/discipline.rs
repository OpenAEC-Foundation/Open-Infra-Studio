use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use ocs_plugin_api::host::codec::EntityType;

use crate::{bridge, nlcs, object_data};

pub(crate) const USUAL: &str = "WE";
pub(crate) const DESIGN: &str = "";
pub(crate) const GWSW: &str = "GWSW";
pub(crate) const HEIGHTS: &str = "AHN";

#[derive(Clone, Default)]
pub(crate) struct Disciplines(BTreeMap<String, BTreeMap<&'static str, usize>>);

fn on_the_layer(name: &str) -> Option<&'static str> {
    let layer = nlcs::parse_layer(name).ok().filter(|layer| layer.group != "AL" && layer.discipline != "AL")?;
    nlcs::disciplines().iter().map(|(code, _)| *code).find(|code| *code == layer.discipline)
}

pub(crate) fn source_of(e: &EntityType) -> Option<&str> {
    e.common().extended_data.get_record(bridge::XDATA_APP)?;
    let from_gwsw = || object_data::value(e, "dataset").filter(|dataset| dataset.contains("gwsw")).map(|_| GWSW);
    let stated = object_data::value(e, "bron").map(|source| if source.starts_with(HEIGHTS) { HEIGHTS } else { source });
    Some(stated.or_else(from_gwsw).unwrap_or(DESIGN))
}

fn most_used<'a>(counts: impl Iterator<Item = (&'a &'static str, &'a usize)>) -> Option<&'static str> {
    let mut total: BTreeMap<&'static str, usize> = BTreeMap::new();
    counts.for_each(|(discipline, n)| *total.entry(discipline).or_default() += n);
    total.into_iter().max_by_key(|(_, n)| *n).map(|(discipline, _)| discipline)
}

impl Disciplines {
    pub(crate) fn of<'a>(entities: impl Iterator<Item = &'a EntityType>) -> Self {
        let mut found = Self::default();
        for e in entities {
            if let (Some(source), Some(discipline)) = (source_of(e), on_the_layer(&e.common().layer)) {
                *found.0.entry(source.to_owned()).or_default().entry(discipline).or_default() += 1;
            }
        }
        found
    }

    pub(crate) fn of_source(&self, source: &str) -> &'static str {
        let others = || most_used(self.0.iter().filter(|(source, _)| *source != bridge::KLIC_GROUP).flat_map(|(_, counts)| counts));
        self.0.get(source).and_then(|counts| most_used(counts.iter())).or_else(others).unwrap_or(USUAL)
    }
}

pub(crate) fn in_the_drawing(source: &str) -> Result<&'static str, String> {
    static READ: Mutex<Option<(u64, BTreeSet<&'static str>, Disciplines)>> = Mutex::new(None);
    let Some(tab) = bridge::target().map(|target| target.tab_id) else { return Ok(USUAL) };
    let on_layers: BTreeSet<&'static str> = bridge::all_layer_names()?.iter().filter_map(|name| on_the_layer(name)).collect();
    if on_layers.iter().all(|discipline| *discipline == USUAL) {
        return Ok(USUAL);
    }
    let known = READ.lock().unwrap().clone().filter(|(of, layers, _)| *of == tab && *layers == on_layers);
    let disciplines = match known {
        Some((_, _, disciplines)) => disciplines,
        None => {
            let disciplines = Disciplines::of(bridge::own_elements()?.iter());
            *READ.lock().unwrap() = Some((tab, on_layers, disciplines.clone()));
            disciplines
        }
    };
    Ok(disciplines.of_source(source))
}
