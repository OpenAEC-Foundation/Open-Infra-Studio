use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use ocs_plugin_api::dialog::DialogValue as Value;
use ocs_plugin_api::host::codec::Handle;
use serde::{Deserialize, Serialize};

use super::super::section::{self, Calculation, Place, Profile, Request};
use super::super::{num, soil, tf};
use super::Values;
use crate::civiel::api::{self, Args};
use crate::civiel::grading::number;
use crate::civiel::stationing::Typed;
use crate::civiel::CivielOptions;
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::lang::{tr, DecimalMark};

pub(super) const STRAIGHT: usize = 0;
pub(super) const LEVEL: usize = 1;
pub(super) const POINTS: usize = 2;
const NOT_CHOSEN: usize = 3;
const TOP: usize = 1;
const STRENGTH: usize = 2;
pub(super) const LAYER_TEXTS: [&str; 6] = ["name", "top", "gamma", "sat", "c", "phi"];
const SECTION_TEXTS: [&str; 5] = ["station", "width_left", "width_right", "longer_left", "longer_right"];
const INPUT_TEXTS: [&str; 9] = ["base", "left", "right", "inside", "points", "load", "from", "to", "depth"];
const SET_TEXTS: [&str; 1] = ["set_name"];
const TEXTS_WITH_THE_LAYERS: [&str; 2] = ["base", "set_name"];
const EMPTY_IS_ZERO: [&str; 3] = ["load", "longer_left", "longer_right"];
const TEXTS_OF_ONE_LINE: [&str; 9] = ["left", "right", "inside", "points", "load", "from", "to", "longer_left", "longer_right"];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct LineInDrawing {
    tab: Option<u64>,
    line: Handle,
    start_mm: [i64; 2],
}

impl LineInDrawing {
    pub fn new(tab: Option<u64>, line: Handle, start: XY) -> Self {
        Self { tab, line, start_mm: start.map(|v| (v * 1000.0).round() as i64) }
    }
}

#[derive(Clone)]
pub(super) struct Inputs {
    texts: BTreeMap<&'static str, String>,
    pub across: bool,
    pub water: usize,
    pub method: usize,
    pub layers: Vec<Layer>,
    pub layers_taken_over: bool,
    used: bool,
}

impl Default for Inputs {
    fn default() -> Self {
        let settings = crate::civiel::as_chosen();
        Self {
            texts: BTreeMap::from([("depth", typed(0.5)), ("width_left", typed(settings.left)), ("width_right", typed(settings.right))]),
            across: false,
            water: NOT_CHOSEN,
            method: 0,
            layers: vec![Layer::default(), Layer::default()],
            layers_taken_over: false,
            used: false,
        }
    }
}

impl Inputs {
    fn with_layers_of(previous: &Inputs) -> Self {
        let mut inputs = Self { layers: previous.layers.clone(), layers_taken_over: previous.layers.iter().any(|layer| *layer != Layer::default()), ..Self::default() };
        inputs.texts.extend(previous.texts_of(&TEXTS_WITH_THE_LAYERS));
        inputs
    }

    fn texts_of(&self, keys: &[&'static str]) -> BTreeMap<&'static str, String> {
        keys.iter().filter_map(|key| Some((*key, self.texts.get(key)?.clone()))).collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Change {
    Nothing,
    Input,
    Section,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Layer {
    pub fields: [String; 6],
    #[serde(default)]
    pub typical: usize,
    #[serde(default)]
    checked: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct LayerSet {
    layers: Vec<Layer>,
    base: String,
}

impl LayerSet {
    fn of(saved: &serde_json::Value) -> Option<Self> {
        let set = Self::deserialize(saved).ok()?;
        (!set.layers.is_empty() && set.layers.iter().all(|layer| layer.typical <= soil::TABLE.len())).then_some(set)
    }
}

type Sets = BTreeMap<String, serde_json::Value>;

#[derive(Clone)]
pub(super) struct Form {
    inputs_of: Option<LineInDrawing>,
    pub inputs: Inputs,
    lines_in_order_of_use: Vec<(LineInDrawing, Inputs)>,
    pointed_at: HashMap<LineInDrawing, String>,
    cleared: BTreeMap<&'static str, String>,
    pub line: Option<Handle>,
    pub selected: usize,
    pub known: Values,
    sets: Result<Sets, String>,
    pub set: usize,
    pub profile: Option<Arc<Profile>>,
    pub older: Vec<String>,
    pub problem: Option<String>,
    pub failed: Option<String>,
    pub sampling: bool,
    pub calculating: bool,
    pub draw_early: bool,
    pub result: Option<(CivielOptions, Arc<Calculation>)>,
    pub run: u64,
    pub sampled: u64,
    pub options: CivielOptions,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            inputs_of: None,
            inputs: Inputs::default(),
            lines_in_order_of_use: Vec::new(),
            pointed_at: HashMap::new(),
            cleared: BTreeMap::new(),
            line: None,
            selected: 0,
            known: Values::new(),
            sets: read_sets(),
            set: 0,
            profile: None,
            older: Vec::new(),
            problem: None,
            failed: None,
            sampling: false,
            calculating: false,
            draw_early: false,
            result: None,
            run: 0,
            sampled: 0,
            options: crate::civiel::as_chosen(),
        }
    }
}

fn typed(v: f64) -> String {
    v.to_string().with_decimal_mark()
}

fn value(text: &str) -> Option<f64> {
    number(text).ok().filter(|v| v.is_finite())
}

fn sets_file() -> PathBuf {
    crate::gis::servers::config_dir().join("slope-layers.json")
}

fn read_sets() -> Result<Sets, String> {
    let file = sets_file();
    let unreadable = |why: String| tf!("{} is niet te lezen ({why}). Herstel dat bestand of haal het weg.", "{} cannot be read ({why}). Repair or remove that file.", file.display());
    match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| unreadable(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Sets::new()),
        Err(e) => Err(unreadable(e.to_string())),
    }
}

fn write_sets(sets: &Sets) -> Result<(), String> {
    let text = serde_json::to_string_pretty(sets).map_err(|e| e.to_string())?;
    let file = sets_file();
    let fresh = file.with_extension("new");
    std::fs::create_dir_all(crate::gis::servers::config_dir()).and_then(|()| std::fs::write(&fresh, text)).and_then(|()| std::fs::rename(&fresh, &file)).map_err(|e| e.to_string())
}

pub(super) fn typical_names() -> Vec<String> {
    std::iter::once(tr("kies…", "choose…").to_string()).chain(soil::TABLE.iter().map(|r| r.label().to_string())).collect()
}

impl Layer {
    pub fn cells(&self, first: bool) -> [String; 6] {
        let mut cells = self.fields.clone();
        if first {
            cells[TOP] = tr("maaiveld", "ground").into();
        }
        cells
    }

    fn origin(&self) -> &'static str {
        if self.is_estimated() {
            tr("≈ schatting", "≈ estimate")
        } else if self.fields[STRENGTH..].iter().all(String::is_empty) {
            ""
        } else {
            tr("opgegeven", "given")
        }
    }

    fn take(&mut self, values: &Values, first: bool) {
        let checked = self.is_checked();
        for (n, key) in LAYER_TEXTS.iter().enumerate().filter(|(n, _)| !(first && *n == TOP)) {
            if let Some(Value::Text(now)) = values.get(*key).filter(|now| **now != Value::Text(self.fields[n].clone())) {
                self.fields[n] = now.clone();
            }
        }
        match values.get("checked") {
            Some(Value::Bool(now)) if *now != checked => self.checked = Some(*now),
            _ => {}
        }
        match values.get("typical") {
            Some(Value::Choice { index, .. }) if *index != self.typical && !(*index == 0 && self.is_estimated()) => {
                self.take_typical_values(*index);
            }
            _ => {}
        }
    }

    pub fn is_checked(&self) -> bool {
        self.typical > 0 && !self.is_estimated()
    }

    pub fn is_estimated(&self) -> bool {
        let Some(row) = self.row() else { return false };
        let untouched = || self.fields[STRENGTH..].iter().zip(row.params().strength()).any(|(field, v)| value(field) == Some(v));
        self.checked.map_or_else(untouched, |checked| !checked)
    }

    fn row(&self) -> Option<&'static soil::Row> {
        self.typical.checked_sub(1).and_then(|i| soil::TABLE.get(i))
    }

    fn take_typical_values(&mut self, typical: usize) {
        let name_was_filled_in = self.fields[0].trim().is_empty() || soil::TABLE.iter().any(|row| row.is_called(&self.fields[0]));
        self.typical = typical;
        let Some(row) = self.row() else { return };
        if name_was_filled_in {
            self.fields[0] = row.label().into();
        }
        for (field, v) in self.fields[STRENGTH..].iter_mut().zip(row.params().strength()) {
            *field = typed(v);
        }
        self.checked = None;
    }

    fn strength(&self) -> Result<[f64; 4], String> {
        let missing = || tr("vul γ, γsat, c' en φ' in", "fill in γ, γsat, c' and φ'").to_string();
        let mut values = [0.0; 4];
        for (v, field) in values.iter_mut().zip(&self.fields[STRENGTH..]) {
            *v = value(field).ok_or_else(missing)?;
        }
        soil::unfit_for_a_slip_circle(values).map_or(Ok(values), |why| Err(why.into()))
    }
}

impl Form {
    pub fn start_again(&mut self) {
        self.sets = read_sets();
        self.options = crate::civiel::settings();
        self.line = None;
        self.profile = None;
        self.result = None;
        self.older.clear();
        self.next_run();
        self.sampling = false;
        self.sampled += 1;
    }

    pub fn choose(&mut self, chosen: LineInDrawing, across: bool, middle: String, pointed_at: Option<String>) {
        self.line = Some(chosen.line);
        if let Some(station) = &pointed_at {
            self.pointed_at.insert(chosen, station.clone());
        }
        let mut station = pointed_at;
        if self.inputs_of != Some(chosen) {
            self.leave_line();
            let earlier = self.lines_in_order_of_use.iter().position(|(line, _)| *line == chosen);
            let previous = self.lines_in_order_of_use.iter().rev().find(|(line, _)| line.tab == chosen.tab).map(|(_, inputs)| inputs);
            self.cleared.clear();
            self.inputs = match (earlier, previous) {
                (Some(at), _) => Inputs { layers_taken_over: false, ..self.lines_in_order_of_use.remove(at).1 },
                (None, Some(previous)) => {
                    self.cleared = previous.texts_of(&TEXTS_OF_ONE_LINE);
                    Inputs { across, ..Inputs::with_layers_of(previous) }
                }
                (None, None) => Inputs { across, ..Inputs::default() },
            };
            if earlier.is_none() {
                station = station.or_else(|| self.pointed_at.get(&chosen).cloned()).or(Some(middle));
            }
            self.selected = 0;
            self.inputs_of = Some(chosen);
        }
        if let Some(station) = station {
            self.inputs.texts.insert("station", station.with_decimal_mark());
        }
    }

    fn leave_line(&mut self) {
        let inputs = std::mem::take(&mut self.inputs);
        if let Some(line) = self.inputs_of.take().filter(|_| inputs.used) {
            self.lines_in_order_of_use.push((line, inputs));
        }
    }

    pub fn use_inputs(&mut self) {
        self.inputs.used = true;
    }

    fn layers_are_given_here(&mut self) {
        self.inputs.layers_taken_over = false;
        self.use_inputs();
    }

    pub fn when_empty(&self, key: &str, meaning: &str) -> String {
        let says_something = |was: &&str| !was.is_empty() && !(EMPTY_IS_ZERO.contains(&key) && value(was) == Some(0.0));
        match self.cleared.get(key).map(|was| was.trim()).filter(says_something) {
            Some(was) => format!("{meaning} (was {was})").trim_start().into(),
            None => meaning.into(),
        }
    }

    pub fn next_run(&mut self) -> u64 {
        self.run += 1;
        self.calculating = false;
        self.draw_early = false;
        self.result = None;
        self.failed = None;
        self.run
    }

    pub fn text(&self, key: &str) -> &str {
        self.inputs.texts.get(key).map_or("", String::as_str)
    }

    fn number(&self, key: &str) -> Option<f64> {
        value(self.text(key))
    }

    pub fn read(&mut self, values: &Values) -> Change {
        let mut change = Change::Nothing;
        let mut take = |keys: &[&'static str], means: Change| {
            for key in keys {
                if let Some(Value::Text(now)) = values.get(*key) {
                    if self.inputs.texts.get(key).map_or("", String::as_str) != now {
                        self.inputs.texts.insert(key, now.clone());
                        change = means;
                    }
                }
            }
        };
        take(&SET_TEXTS, Change::Nothing);
        take(&INPUT_TEXTS, Change::Input);
        take(&SECTION_TEXTS, Change::Section);
        let chosen = |key: &str, now: usize| match values.get(key) {
            Some(Value::Choice { index, .. }) => *index,
            _ => now,
        };
        self.set = chosen("set", self.set);
        let inputs = (chosen("water", self.inputs.water), chosen("method", self.inputs.method));
        if inputs != (self.inputs.water, self.inputs.method) {
            (self.inputs.water, self.inputs.method) = inputs;
            change = Change::Input;
        }
        let across = chosen("across", usize::from(self.inputs.across)) == 1;
        if across != self.inputs.across {
            self.inputs.across = across;
            change = Change::Section;
        }
        let first = self.selected == 0;
        let layer = &mut self.inputs.layers[self.selected];
        let before = layer.clone();
        layer.take(values, first);
        if *layer != before {
            self.layers_are_given_here();
            if change == Change::Nothing {
                change = Change::Input;
            }
        }
        if change != Change::Nothing {
            self.use_inputs();
        }
        self.known = values.clone();
        change
    }

    pub fn add_layer(&mut self) {
        self.layers_are_given_here();
        self.selected += 1;
        self.inputs.layers.insert(self.selected, Layer::default());
    }

    pub fn remove_layer(&mut self, row: usize) {
        self.layers_are_given_here();
        if row < self.inputs.layers.len() {
            self.inputs.layers.remove(row);
        }
        if self.inputs.layers.is_empty() {
            self.inputs.layers.push(Layer::default());
        }
        if row < self.selected {
            self.selected -= 1;
        }
        self.select(self.selected);
    }

    pub fn select(&mut self, row: usize) {
        self.selected = row.min(self.inputs.layers.len() - 1);
    }

    pub fn layer(&self) -> &Layer {
        &self.inputs.layers[self.selected]
    }

    pub fn rows(&self) -> Vec<Vec<String>> {
        let row = |(i, layer): (usize, &Layer)| {
            let mark = if i == self.selected { "▸" } else { "" };
            std::iter::once(mark.to_string()).chain(layer.cells(i == 0)).chain([layer.origin().to_string()]).collect()
        };
        self.inputs.layers.iter().enumerate().map(row).collect()
    }

    pub fn layer_values(&self) -> Values {
        let layer = self.layer();
        let typical = Value::Choice { index: layer.typical, text: typical_names()[layer.typical].clone() };
        let texts = LAYER_TEXTS.iter().zip(layer.cells(self.selected == 0)).map(|(key, text)| (key.to_string(), Value::Text(text)));
        texts.chain([("typical".into(), typical), ("checked".into(), Value::Bool(layer.is_checked())), ("layers".into(), Value::Table(self.rows()))]).collect()
    }

    pub fn place(&self) -> Result<Place, String> {
        let line = self.line.ok_or_else(|| tr("Kies een lijn of as.", "Pick a line or alignment.").to_string())?;
        if !self.inputs.across {
            return Ok(Place::Line(Some(line)));
        }
        if self.text("station").trim().is_empty() {
            return Err(tr("Vul de kilometrering in.", "Enter the station.").into());
        }
        let station = Typed::parse(self.text("station"))?;
        let width = |key| self.number(key).filter(|w| (0.5..=1000.0).contains(w)).ok_or_else(|| tr("Geef links en rechts een breedte van 0,5 tot 1000 m.", "Enter a width of 0.5 to 1000 m left and right.").to_string());
        Ok(Place::Axis { axis: Some(line), station, left: width("width_left")?, right: width("width_right")? })
    }

    pub fn extension(&self) -> Result<XY, String> {
        let one = |key| match self.text(key).trim() {
            "" => Ok(0.0),
            _ => self.number(key).filter(|m| (0.0..=500.0).contains(m)).ok_or_else(|| tr("Verlengen kan met 0 tot 500 m.", "The section can be lengthened by 0 to 500 m.").to_string()),
        };
        Ok([one("longer_left")?, one("longer_right")?])
    }

    pub fn lengthen(&mut self) {
        let Some((_, calculation)) = &self.result else { return };
        let [left, right] = calculation.extension;
        self.inputs.texts.insert("longer_left", typed(left));
        self.inputs.texts.insert("longer_right", typed(right));
    }

    pub fn surface(&self) -> Option<&[XY]> {
        self.profile.as_ref().map(|p| p.surface.as_slice())
    }

    pub fn tops(&self) -> Vec<Option<f64>> {
        let highest = self.surface().map(|s| s.iter().map(|p| p[1]).fold(f64::MIN, f64::max));
        self.inputs.layers.iter().enumerate().map(|(i, layer)| if i == 0 { highest.map(|z| (z * 100.0).ceil() / 100.0) } else { value(&layer.fields[1]) }).collect()
    }

    pub fn base(&self) -> Option<f64> {
        self.number("base")
    }

    fn soil(&self) -> Result<Vec<(&'static str, String)>, String> {
        let about = |i: usize, why: &str| tf!("Laag {}: {why}.", "Layer {}: {why}.", i + 1);
        let mut given: BTreeMap<String, [f64; 4]> = BTreeMap::new();
        let mut estimated = Vec::new();
        let mut layers = Vec::new();
        let mut above = f64::INFINITY;
        for (i, (layer, top)) in self.inputs.layers.iter().zip(self.tops()).enumerate() {
            let name = layer.fields[0].trim();
            if name.is_empty() {
                return Err(about(i, tr("geef een naam", "enter a name")));
            }
            if name.contains([';', ':', '"']) {
                return Err(about(i, tr("de naam mag geen ; : of \" bevatten", "the name cannot contain ; : or \"")));
            }
            let top = top.ok_or_else(|| about(i, tr("vul de bovenkant in", "enter the top")))?;
            if top >= above {
                return Err(about(i, tr("de bovenkant moet lager liggen dan die van de laag erboven", "the top must be below the top of the layer above")));
            }
            above = top;
            let values = layer.strength().map_err(|why| about(i, &format!("{name}, {why}")))?;
            let code = soil::code(name);
            if given.insert(code.clone(), values).is_some_and(|earlier| earlier != values) {
                return Err(about(i, tr("een andere laag met deze naam heeft andere waarden", "another layer with this name has other values")));
            }
            if layer.is_estimated() && !estimated.contains(&code) {
                estimated.push(code.clone());
            }
            layers.push(format!("{top}:{code}"));
        }
        let base = self.base().ok_or_else(|| tr("Vul de onderkant van de laatste laag in.", "Enter the base of the last layer.").to_string())?;
        if base >= above || self.surface().is_some_and(|s| s.iter().any(|p| p[1] <= base)) {
            return Err(tr("De onderkant moet onder alle lagen en onder het maaiveld liggen.", "The base must be below all layers and below the ground.").into());
        }
        let strength = given.iter().map(|(code, [g, sat, c, phi])| format!("{code}:g={g},gsat={sat},c={c},phi={phi}")).collect::<Vec<_>>().join(";");
        let mut pairs = vec![("LAGEN", layers.join(";")), ("BASIS", base.to_string()), ("GROND", strength)];
        if !estimated.is_empty() {
            pairs.push(("SCHATTING", estimated.join(";")));
        }
        Ok(pairs)
    }

    pub fn levels(&self) -> Result<[Option<f64>; 2], String> {
        let one = |key| match self.text(key).trim() {
            "" => Ok(None),
            _ => self.number(key).map(Some).ok_or_else(|| tr("Het buitenwater is geen getal.", "The outside water is not a number.").to_string()),
        };
        Ok([one("left")?, one("right")?])
    }

    pub fn water_line(&self) -> Result<Vec<XY>, String> {
        let surface = self.surface().ok_or_else(|| tr("Wacht op het maaiveld.", "Waiting for the ground.").to_string())?;
        let [first, last] = [surface[0], surface[surface.len() - 1]];
        let sides = self.levels()?;
        let line = match self.inputs.water {
            STRAIGHT => straight_line(surface, sides)?,
            LEVEL => {
                let z = self.number("inside").ok_or_else(|| tr("Vul het grondwaterpeil in bij Waterlijn.", "Enter the groundwater level under Water line.").to_string())?;
                vec![[first[0], z], [last[0], z]]
            }
            POINTS => {
                let args = Args::of(&[("points", self.text("points").replace(' ', ""))]);
                let points = args.pairs("POINTS").ok().flatten().filter(|p| p.len() > 1);
                points.ok_or_else(|| tr("Geef de waterlijn als afstand:peil; afstand:peil.", "Enter the water line as distance:level; distance:level.").to_string())?.into_iter().map(|(x, z)| [x, z]).collect()
            }
            _ => return Err(tr("Kies het grondwater in de dijk bij Waterlijn.", "Choose the groundwater in the dike under Water line.").into()),
        };
        if line.windows(2).any(|p| p[1][0] <= p[0][0]) || line[0][0] > first[0] || line[line.len() - 1][0] < last[0] {
            return Err(tf!("De waterlijn moet oplopen van {} tot {} m.", "The water line must run from {} to {} m.", num(first[0], 2), num(last[0], 2)));
        }
        for (side, [x, ground]) in [first, last].into_iter().enumerate() {
            let z = section::level_at(&line, x);
            let agrees = sides[side].map_or(z <= ground + 1e-8, |level| level > ground && (level - z).abs() < 1e-8);
            if !agrees {
                let side = if side == 0 { tr("links", "left") } else { tr("rechts", "right") };
                return Err(tf!(
                    "Het water klopt {side} niet: de waterlijn ligt daar op {} m en het maaiveld op {} m. Pas het buitenwater of de waterlijn aan.",
                    "The water does not agree on the {side}: the water line is at {} m and the ground at {} m there. Change the outside water or the water line.",
                    nap(z, 2), nap(ground, 2)
                ));
            }
        }
        Ok(line)
    }

    fn load(&self) -> Result<Option<String>, String> {
        let given = ["load", "from", "to"];
        if given.iter().all(|key| self.text(key).trim().is_empty()) {
            return Ok(None);
        }
        let [x0, x1] = self.surface().map_or([f64::MIN, f64::MAX], |s| [s[0][0], s[s.len() - 1][0]]);
        match given.map(|key| self.number(key)) {
            [Some(q), Some(from), Some(to)] if q >= 0.0 && from < to && from >= x0 && to <= x1 => Ok(Some(format!("{q}:{from}:{to}"))),
            _ => Err(tr("Bovenbelasting: vul kPa, van en tot in, binnen de doorsnede. Laat alle drie leeg als er geen is.", "Surcharge: enter kPa, from and to within the section. Leave all three empty for none.").into()),
        }
    }

    pub fn load_extent(&self) -> [Option<f64>; 2] {
        if self.surface().is_some() && matches!(self.load(), Ok(Some(_))) { [self.number("from"), self.number("to")] } else { [None, None] }
    }

    pub fn command(&self) -> Result<String, String> {
        let place = self.place()?;
        let mut pairs = self.soil()?;
        let water = self.water_line()?;
        let level = water.iter().all(|p| p[1] == water[0][1]);
        pairs.push(("FREATISCH", if level { water[0][1].to_string() } else { section::spelled_line(&water) }));
        pairs.extend(self.load()?.map(|load| ("BELASTING", load)));
        pairs.push(("METHODE", if self.inputs.method == 1 { "fellenius" } else { "bishop" }.into()));
        let depth = self.number("depth").filter(|d| (0.05..=20.0).contains(d)).ok_or_else(|| tr("Kies een minimale diepte van 0,05 tot 20 m.", "Choose a minimum depth of 0.05 to 20 m.").to_string())?;
        pairs.push(("MINDIEPTE", depth.to_string()));
        let extension = self.extension()?;
        if extension != [0.0; 2] {
            pairs.push(("VERLENG", format!("{}:{}", extension[0], extension[1])));
        }
        let options = pairs.iter().map(|(key, v)| format!("{key}={}", api::quoted(v))).collect::<Vec<_>>().join(" ");
        Ok(format!("CIV_SLOPE_STABILITY {} {options}", place.spelled(self.line.unwrap_or(Handle::NULL))))
    }

    pub fn request(&self) -> Result<(CivielOptions, Arc<Profile>, Request), String> {
        if let Some(why) = self.problem.clone() {
            return Err(why);
        }
        let profile = self.profile.clone().ok_or_else(|| self.place().err().unwrap_or_else(|| tr("Het maaiveld wordt gelezen…", "Reading the ground…").into()))?;
        let (options, request) = Request::of(&Args::of_a_line(&self.command()?), &self.options)?;
        Ok((options, profile, request))
    }

    pub fn set_names(&self) -> Result<Vec<String>, String> {
        self.sets.as_ref().map(|sets| sets.keys().cloned().collect()).map_err(String::clone)
    }

    pub fn open_set(&mut self) {
        let Some((name, saved)) = self.sets.iter().flatten().nth(self.set) else { return };
        let Some(set) = LayerSet::of(saved) else {
            self.failed = Some(tf!("De bewaarde lagen {name} zijn onvolledig of horen bij een andere versie. Ze zijn niet geopend.", "The saved layers {name} are incomplete or belong to another version. They were not opened."));
            return;
        };
        self.inputs.texts.insert("set_name", name.clone());
        self.inputs.texts.insert("base", set.base);
        self.inputs.layers = set.layers;
        self.selected = 0;
        self.layers_are_given_here();
        self.next_run();
    }

    pub fn save_set(&mut self) {
        let name = self.text("set_name").trim().to_string();
        if name.is_empty() {
            self.failed = Some(tr("Geef de lagen een naam om ze te bewaren.", "Name these layers to save them.").into());
            return;
        }
        let set = LayerSet { layers: self.inputs.layers.clone(), base: self.text("base").into() };
        self.change_sets(|sets| {
            sets.insert(name.clone(), serde_json::json!(set));
        });
        self.set = self.sets.iter().flatten().position(|(n, _)| *n == name).unwrap_or(0);
    }

    pub fn remove_set(&mut self) {
        let Some(name) = self.sets.iter().flatten().nth(self.set).map(|(name, _)| name.clone()) else { return };
        self.change_sets(|sets| {
            sets.remove(&name);
        });
        self.set = 0;
    }

    fn change_sets(&mut self, change: impl FnOnce(&mut Sets)) {
        let changed = read_sets().and_then(|mut sets| {
            change(&mut sets);
            write_sets(&sets).map(|()| sets)
        });
        match changed {
            Ok(sets) => {
                self.sets = Ok(sets);
                self.failed = None;
            }
            Err(why) => self.failed = Some(tf!("Bewaren is niet gelukt: {why}", "Could not save: {why}")),
        }
    }
}

fn straight_line(surface: &[XY], sides: [Option<f64>; 2]) -> Result<Vec<XY>, String> {
    let (a, b) = (surface[0][0], surface[surface.len() - 1][0]);
    let Some(z) = sides[0].or(sides[1]) else {
        return Err(tr("Een rechte waterlijn vraagt buitenwater aan één kant. Kies anders een vast peil of eigen punten.", "A straight water line needs outside water on one side. Otherwise choose one level or your own points.").into());
    };
    let flat = [[a, z], [b, z]];
    if sides[0] == sides[1] {
        return Ok(flat.to_vec());
    }
    let shore = |reversed: bool, z: f64| {
        let crosses = |p: &[XY]| {
            let [low, high] = if reversed { [p[1], p[0]] } else { [p[0], p[1]] };
            (low[1] < z && high[1] >= z).then(|| [low[0] + (high[0] - low[0]) * (z - low[1]) / (high[1] - low[1]), z])
        };
        let found = if reversed { surface.windows(2).rev().find_map(crosses) } else { surface.windows(2).find_map(crosses) };
        found.ok_or_else(|| tr("Op dit peil ligt geen oever. Controleer het buitenwater.", "There is no shore at this level. Check the outside water.").to_string())
    };
    Ok(match sides {
        [Some(left), Some(right)] => vec![[a, left], shore(false, left)?, shore(true, right)?, [b, right]],
        [Some(left), None] => section::one_bank(surface, &flat, shore(false, left)?, 1.0),
        _ => section::one_bank(surface, &flat, shore(true, z)?, -1.0),
    })
}
