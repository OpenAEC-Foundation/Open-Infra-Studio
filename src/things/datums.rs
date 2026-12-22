use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::{json, Value as Json};

use super::ground::Ground;
use super::kinds::Kind;
use super::record::{Elevation, Record, Value};
use crate::datum::{self, Datum, Refusal, Shift};
use crate::gis::crs::{Transformer, XY};
use crate::gis::site::Site;

pub type Place = Rc<dyn Fn(XY) -> Option<XY>>;

pub fn place(site: Option<Site>, unit_factor: f64) -> Place {
    let transformer: OnceCell<Option<Transformer>> = OnceCell::new();
    Rc::new(move |p| {
        let site = site.as_ref()?;
        transformer.get_or_init(|| Transformer::new(&site.crs, "EPSG:4326").ok()).as_ref()?.apply(site.from_drawing(p, unit_factor)).ok()
    })
}

pub struct Converted {
    to: Datum,
    place: Place,
    moved: BTreeMap<Datum, (usize, Option<f64>)>,
    left: BTreeMap<(Datum, Refusal), usize>,
    ground_moved: Option<(Datum, Option<f64>)>,
    ground_left: Option<(Datum, Refusal)>,
}

fn coarser(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    a.zip(b).map(|(a, b)| a.max(b))
}

impl Converted {
    pub fn new(to: Datum, place: Place) -> Converted {
        Converted { to, place, moved: BTreeMap::new(), left: BTreeMap::new(), ground_moved: None, ground_left: None }
    }

    pub fn record(&mut self, r: &Record, kind: &Kind, at: XY) -> Option<Record> {
        let foreign: BTreeSet<Datum> = kind.properties.keys().filter_map(|n| if let Value::Elevation(e) = r.value(kind, n) { e.datum() } else { None }).filter(|d| *d != self.to).collect();
        if foreign.is_empty() {
            return None;
        }
        let place = (self.place)(at);
        let mut shifts: BTreeMap<Datum, Shift> = BTreeMap::new();
        for from in foreign {
            match datum::shift(from, self.to, place) {
                Ok(shift) => {
                    let (things, accuracy) = self.moved.entry(from).or_insert((0, Some(0.0)));
                    *things += 1;
                    *accuracy = coarser(*accuracy, shift.accuracy);
                    shifts.insert(from, shift);
                }
                Err(why) => *self.left.entry((from, why)).or_default() += 1,
            }
        }
        let mut moved = r.clone();
        for (_, value) in moved.properties.values_mut().flatten() {
            if let Value::Elevation(e) = value {
                if let Some(shift) = e.datum().and_then(|d| shifts.get(&d)) {
                    *e = Elevation::new(e.metres() + shift.metres, Some(self.to));
                }
            }
        }
        (!shifts.is_empty()).then_some(moved)
    }

    pub fn ground(&mut self, ground: &Ground, at: XY) -> Option<Ground> {
        let from = ground.datum.filter(|d| *d != self.to)?;
        match datum::shift(from, self.to, (self.place)(at)) {
            Ok(shift) => {
                self.ground_moved = Some((from, shift.accuracy));
                let (place, to) = (self.place.clone(), self.to);
                Some(ground.raised(to, Rc::new(move |p| datum::shift(from, to, place(p)).ok().map(|s| s.metres))))
            }
            Err(why) => {
                self.ground_left = Some((from, why));
                None
            }
        }
    }

    pub fn says(&self, words: &dyn Fn(&'static str, &'static str) -> &'static str) -> Vec<String> {
        let to = self.to.name();
        let within = |accuracy: &Option<f64>| accuracy.map_or_else(|| words("nauwkeurigheid niet gepubliceerd", "accuracy not published").to_string(), |a| format!("±{a} m"));
        let things = |n: usize| format!("{n} {}", if n == 1 { words("object", "object") } else { words("objecten", "objects") });
        let converted = |what: String, from: &Datum, accuracy: &Option<f64>| format!("{what}: {} {} {} {to} ({})", words("hoogtes omgerekend van", "levels converted from"), from.name(), words("naar", "to"), within(accuracy));
        let refused = |what: String, from: &Datum, why: &Refusal| {
            format!("{what}: {} {}, {} {to}; {}", words("hoogtes in", "levels in"), from.name(), words("niet te combineren met", "cannot be combined with"), why.says())
        };
        let surface = || words("Maaiveld", "Ground").to_string();
        let moved = self.moved.iter().map(|(from, (n, accuracy))| converted(things(*n), from, accuracy));
        let ground_moved = self.ground_moved.iter().map(|(from, accuracy)| converted(surface(), from, accuracy));
        let left = self.left.iter().map(|((from, why), n)| refused(things(*n), from, why));
        let ground_left = self.ground_left.iter().map(|(from, why)| refused(surface(), from, why));
        left.chain(ground_left).chain(moved).chain(ground_moved).collect()
    }

    pub fn json(&self) -> Json {
        json!({
            "converted": self.moved.iter().map(|(from, (n, accuracy))| json!({"from": from.to_string(), "things": n, "accuracy": accuracy})).collect::<Vec<_>>(),
            "not_combined": self.left.iter().map(|((from, why), n)| json!({"datum": from.to_string(), "things": n, "reason": why.says()})).collect::<Vec<_>>(),
        })
    }
}
