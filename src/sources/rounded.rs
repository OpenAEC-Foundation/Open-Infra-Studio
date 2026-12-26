use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::gis::crs::{self, Accuracy};
use crate::lang::tr;

const ENOUGH: usize = 20_000;
const BY_CHANCE_AT_MOST: f64 = 0.05;
const WORTH_TELLING: f64 = 0.01;
const LEVELS_NAMED: usize = 3;
const OBJECTS_NAMED: usize = 3;

pub struct Rounded {
    pub metres: f64,
    coarser: Vec<Coarser>,
    objects: usize,
}

struct Coarser {
    metres: f64,
    count: usize,
    named: Vec<String>,
}

struct Written {
    decimals: usize,
    vertices: i32,
    row: usize,
    at: [f64; 2],
}

fn each_point(coordinates: &Json, seen: &mut dyn FnMut([f64; 2])) {
    let Some(items) = coordinates.as_array() else { return };
    match items.as_slice() {
        [x, y, ..] if x.is_number() && y.is_number() => seen([x, y].map(|n| n.as_f64().unwrap_or(f64::NAN))),
        _ => items.iter().for_each(|item| each_point(item, seen)),
    }
}

fn sampled(features: &[&Json]) -> Vec<[f64; 2]> {
    let mut sample = Vec::new();
    for feature in features {
        if sample.len() >= ENOUGH {
            break;
        }
        each_point(&feature["geometry"]["coordinates"], &mut |p| sample.push(p));
    }
    sample
}

pub fn metres(features: &[Json], system: &str) -> f64 {
    crs::rounding(&sampled(&features.iter().collect::<Vec<_>>()), system)
}

impl Written {
    fn of(row: usize, feature: &Json, as_fine_as_most: usize) -> Option<Written> {
        let mut found: Option<Written> = None;
        each_point(&feature["geometry"]["coordinates"], &mut |at| {
            let written = found.get_or_insert(Written { decimals: 0, vertices: 0, row, at });
            written.vertices = written.vertices.saturating_add(1);
            if written.decimals < as_fine_as_most {
                written.decimals = written.decimals.max(crs::decimals(at));
            }
        });
        found
    }

    fn so_coarse_by_chance(&self, decimals: usize, finest: usize) -> f64 {
        10f64.powi(-2 * (finest - decimals) as i32).powi(self.vertices)
    }
}

impl Rounded {
    pub fn of(features: &[&Json], system: &str, called: &dyn Fn(usize) -> Option<String>) -> Rounded {
        let sample = sampled(features);
        let as_fine_as_most = sample.iter().map(|p| crs::decimals(*p)).max().unwrap_or(0);
        let written: Vec<Written> = features.iter().enumerate().filter_map(|(row, feature)| Written::of(row, feature, as_fine_as_most)).collect();
        let metres = crs::rounding(&sample, system);
        let finest = written.iter().map(|w| w.decimals).max().unwrap_or(0);
        let mut by_decimals: BTreeMap<usize, Vec<&Written>> = BTreeMap::new();
        written.iter().filter(|w| w.decimals < finest).for_each(|w| by_decimals.entry(w.decimals).or_default().push(w));
        let mut so_far = 0;
        let coarser = by_decimals.into_iter().filter_map(|(decimals, there)| {
            so_far += there.len();
            let by_chance: f64 = written.iter().map(|w| w.so_coarse_by_chance(decimals, finest)).sum();
            let within = there.iter().map(|w| crs::written_to(decimals, w.at, system)).fold(0.0, f64::max);
            (by_chance <= BY_CHANCE_AT_MOST * so_far as f64 && within > metres).then(|| Coarser { metres: within, count: there.len(), named: there.iter().filter_map(|w| called(w.row)).take(OBJECTS_NAMED).collect() })
        }).collect();
        Rounded { metres, coarser, objects: written.len() }
    }

    fn worse_than(&self, elsewhere: Accuracy) -> Vec<&Coarser> {
        let least = Some(elsewhere.metres()).filter(|metres| metres.is_finite()).unwrap_or(0.0).max(WORTH_TELLING);
        self.coarser.iter().filter(|c| c.metres > least).collect()
    }

    pub fn worst(&self, elsewhere: Accuracy) -> f64 {
        self.worse_than(elsewhere).iter().map(|c| c.metres).fold(elsewhere.metres(), f64::max)
    }

    fn told(&self, elsewhere: Accuracy) -> Option<String> {
        let worse = self.worse_than(elsewhere);
        let count: usize = worse.iter().map(|c| c.count).sum();
        let levels: Vec<String> = worse.iter().take(LEVELS_NAMED).map(|level| {
            let more = if level.count > level.named.len() { ", …" } else { "" };
            let named = if level.named.is_empty() { String::new() } else { format!(" ({}{more})", level.named.join(", ")) };
            let count = if worse.len() > 1 { format!("{} ", level.count) } else { String::new() };
            format!("{count}{}{named}", Accuracy::Within(level.metres).describe())
        }).collect();
        let more = if worse.len() > LEVELS_NAMED { tr("; de rest nauwkeuriger", "; the rest more exactly") } else { "" };
        (count > 0).then(|| format!("{} {count} {} {} {}: {}{more}", tr("de leverancier geeft", "the supplier gives"), tr("van de", "of the"), self.objects,
            tr("objecten met minder decimalen, dus minder nauwkeurig", "objects with fewer decimals, so less exactly"), levels.join(", ")))
    }

    pub fn beside(&self, position: String, elsewhere: Accuracy) -> String {
        match self.told(elsewhere) {
            Some(told) => format!("{}; {told}.", position.trim_end_matches('.')),
            None => position,
        }
    }
}
