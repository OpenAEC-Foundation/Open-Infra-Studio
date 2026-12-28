use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::{json, Value as Json};

use super::ground::Ground;
use super::kinds::Kind;
use super::record::{Elevation, Record, Value};
use crate::datum::{self, Asked, Datum, Refusal, Shift};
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

struct Moved {
    things: usize,
    accuracy: Option<f64>,
    better: Option<Refusal>,
}

impl Moved {
    fn with(&mut self, shift: &Shift) {
        self.things += 1;
        self.accuracy = self.accuracy.zip(shift.accuracy).map(|(a, b)| a.max(b));
        self.better = self.better.take().or_else(|| shift.better.clone());
    }
}

impl Default for Moved {
    fn default() -> Moved {
        Moved { things: 0, accuracy: Some(0.0), better: None }
    }
}

pub struct Converted {
    to: Datum,
    place: Place,
    asked: Asked,
    moved: BTreeMap<Datum, Moved>,
    left: BTreeMap<(Datum, Refusal), usize>,
    ground_moved: Option<(Datum, Moved)>,
    ground_left: Option<(Datum, Refusal)>,
}

impl Converted {
    pub fn new(to: Datum, place: Place) -> Converted {
        Converted { to, place, asked: Asked::now(), moved: BTreeMap::new(), left: BTreeMap::new(), ground_moved: None, ground_left: None }
    }

    pub fn record(&mut self, r: &Record, kind: &Kind, at: XY) -> Option<Record> {
        let foreign: BTreeSet<Datum> = kind.properties.keys().filter_map(|n| if let Value::Elevation(e) = r.value(kind, n) { e.datum() } else { None }).filter(|d| *d != self.to).collect();
        if foreign.is_empty() {
            return None;
        }
        let place = (self.place)(at);
        let mut shifts: BTreeMap<Datum, Shift> = BTreeMap::new();
        for from in foreign {
            match datum::shift(from, self.to, place, self.asked) {
                Ok(shift) => {
                    self.moved.entry(from).or_default().with(&shift);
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
        match datum::shift(from, self.to, (self.place)(at), self.asked) {
            Ok(shift) => {
                let mut moved = Moved::default();
                moved.with(&shift);
                self.ground_moved = Some((from, moved));
                let (place, to, asked) = (self.place.clone(), self.to, self.asked);
                Some(ground.raised(to, Rc::new(move |p| datum::shift(from, to, place(p), asked).ok().map(|s| s.metres))))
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
        let converted = |what: String, from: &Datum, moved: &Moved| {
            let better = moved.better.as_ref().map(|why| format!("; {}: {}", words("een nauwkeuriger omrekening lukte niet", "a more accurate conversion failed"), why.says())).unwrap_or_default();
            format!("{what}: {} {} {} {to} ({}){better}", words("hoogtes omgerekend van", "levels converted from"), from.name(), words("naar", "to"), within(&moved.accuracy))
        };
        let refused = |what: String, from: &Datum, why: &Refusal| {
            format!("{what}: {} {}, {} {to}; {}", words("hoogtes in", "levels in"), from.name(), words("niet te combineren met", "cannot be combined with"), why.says())
        };
        let surface = || words("Maaiveld", "Ground").to_string();
        let moved = self.moved.iter().map(|(from, moved)| converted(things(moved.things), from, moved));
        let ground_moved = self.ground_moved.iter().map(|(from, moved)| converted(surface(), from, moved));
        let left = self.left.iter().map(|((from, why), n)| refused(things(*n), from, why));
        let ground_left = self.ground_left.iter().map(|(from, why)| refused(surface(), from, why));
        left.chain(ground_left).chain(moved).chain(ground_moved).collect()
    }

    pub fn json(&self) -> Json {
        json!({
            "converted": self.moved.iter().map(|(from, moved)| json!({"from": from.to_string(), "things": moved.things, "accuracy": moved.accuracy, "more_accurate_failed": moved.better.as_ref().map(Refusal::says)})).collect::<Vec<_>>(),
            "not_combined": self.left.iter().map(|((from, why), n)| json!({"datum": from.to_string(), "things": n, "reason": why.says()})).collect::<Vec<_>>(),
        })
    }
}
