use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::EntityType;
use serde_json::{json, Value as Json};
use unicode_width::UnicodeWidthChar;
use uuid::Uuid;

use super::{fixed, height_of, level, number, tag, Drawn, Levels, Looks, Sheet, Shown, State, Stored};
use crate::areas;
use crate::bridge;
use crate::gis::crs::XY;
use crate::sources::fetch::Area;
use crate::sources::meaning::undotted;
use crate::things::shape::Geometry;
use crate::things::change::LIES;
use crate::things::copies::FORM_PATH;
use crate::things::kinds::{with_unit, Count, Kind, Kinds, Plan, Quantity, Unit};
use crate::things::levels;
use crate::things::border::Borders;
use crate::things::place::{placed_in, runs_on, status_of};
use crate::things::record::{Layer, Lies, Status, Value};

pub const WHAT: &str = "quantities";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    Count,
    Length,
    Area,
}

impl Rule {
    pub fn unit(self, looks: &Looks) -> &'static str {
        match (self, looks.feet()) {
            (Rule::Count, _) => looks.words("st", "pcs"),
            (Rule::Length, false) => "m",
            (Rule::Length, true) => "ft",
            (Rule::Area, false) => "m²",
            (Rule::Area, true) => "ft²",
        }
    }

    pub fn converted(self, looks: &Looks, amount: f64) -> f64 {
        match self {
            Rule::Count => amount,
            Rule::Length => looks.from_metres(amount),
            Rule::Area => looks.from_metres(looks.from_metres(amount)),
        }
    }

    pub fn formatted(self, looks: &Looks, amount: f64) -> String {
        fixed(self.converted(looks, amount), if self == Rule::Count { 0 } else { 1 }, looks.language)
    }
}

pub fn rules(kind: &Kind) -> Vec<Rule> {
    kind.count
        .iter()
        .map(|c| match c {
            Count::Count { .. } => Rule::Count,
            Count::Length { .. } => Rule::Length,
            Count::Area { .. } => Rule::Area,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    number_bits: Option<u64>,
    text: Option<String>,
    measured: bool,
    conflicting: bool,
}

impl Key {
    fn known(&self) -> bool {
        self.text.is_some() || self.number_bits.is_some()
    }

    fn order(&self, other: &Key) -> Ordering {
        let number = |k: &Key| k.number_bits.map(f64::from_bits);
        match (self.known(), other.known()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => number(self).partial_cmp(&number(other)).unwrap_or(Ordering::Equal).then_with(|| self.text.cmp(&other.text)),
        }
    }
}

pub(crate) struct Rows {
    pub(crate) entries: Vec<Row>,
    things: usize,
    cut: usize,
    facts: u64,
    words: u64,
}

impl Rows {
    pub(crate) fn differ_only_in_words<'a>(&self, before: impl IntoIterator<Item = &'a EntityType>) -> bool {
        before.into_iter().find_map(|e| Some((crate::identity::facts_of(e)?, crate::identity::words_of(e)))).is_some_and(|(facts, words)| facts == self.facts && words != Some(self.words))
    }
}

pub(crate) struct Wording(Vec<[String; 2]>);

impl Wording {
    fn of(rows: &[Row]) -> Wording {
        Wording(rows.iter().map(|r| r.worded.clone()).collect())
    }

    pub(crate) fn print(&self) -> u64 {
        super::facts(self.0.iter().map(|worded| worded.join("\n")))
    }

    pub(crate) fn stands_in(&self, texts: &HashSet<&str>) -> bool {
        (0..2).any(|language| self.0.iter().all(|worded| description_lines(&worded[language], DESCRIPTION_COLUMNS).into_iter().all(|line| texts.contains(line))))
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub kind: String,
    pub kind_name: String,
    pub rule: Rule,
    pub by: Vec<String>,
    pub unknown: Vec<String>,
    pub amount: f64,
    pub things: Vec<Uuid>,
    pub sources: Vec<String>,
    keys: Vec<Key>,
    on_another: usize,
    in_another_row: f64,
    worded: [String; 2],
}

impl Row {
    pub fn unit(&self, looks: &Looks) -> String {
        self.rule.unit(looks).to_string()
    }

    pub fn shown_amount(&self, looks: &Looks) -> f64 {
        self.rule.converted(looks, self.amount)
    }

    pub fn amount_text(&self, looks: &Looks) -> String {
        self.rule.formatted(looks, self.amount)
    }

    pub fn description(&self, looks: &Looks) -> String {
        described(self.rule, &self.by, looks)
    }
}

fn described(rule: Rule, by: &[String], looks: &Looks) -> String {
    if by.is_empty() {
        return match rule {
            Rule::Count => looks.words("aantal", "count"),
            Rule::Length => looks.words("lengte", "length"),
            Rule::Area => looks.words("oppervlakte, zonder binnenplaatsen", "area, without courtyards"),
        }
        .to_string();
    }
    by.join(", ")
}

fn label_unit(kind: &Kind, property: &str) -> Option<Unit> {
    kind.plan.iter().find_map(|p| match p {
        Plan::Label { text, .. } => crate::things::kinds::placeholders(text).ok()?.into_iter().find(|(n, _)| n == property).and_then(|(_, u)| u.as_deref().and_then(Unit::parse)),
        Plan::Hatch | Plan::Outline => None,
    })
}

fn unit_text(unit: Unit) -> String {
    serde_json::to_value(unit).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

fn key(kind: &Kind, group: &Kind, shown: &Shown, property: &str, marked: &HashSet<Uuid>) -> Key {
    let r = &shown.record;
    let conflicting = property == levels::DEPTH && marked.contains(&shown.id) && !matches!(r.layer_of(property), Some(Layer::Corrected | Layer::Designed));
    let (number, text) = if conflicting {
        (None, None)
    } else if property == "status" {
        (Some(status_of(r) as u8 as f64), None)
    } else if property == LIES {
        (Some(State::of(r).lies.map_or(Lies::ALL.len() as f64, |lies| lies as u8 as f64)), None)
    } else {
        match r.value(kind, property) {
            Value::Text(t) if !t.trim().is_empty() => {
                let rank = group.property(property).and_then(|p| p.terms.iter().position(|x| *x == t)).map(|i| i as f64);
                (rank, Some(undotted(&t).to_owned()))
            }
            Value::Number(n) => (Some(n), None),
            Value::Elevation(e) => (Some(e.metres()), None),
            _ => (None, None),
        }
    };
    let measured = (number.is_some() || text.is_some()) && r.measured(property).is_some();
    let number_bits = number.map(|n| if n.is_nan() { f64::NAN.to_bits() } else { n.to_bits() });
    Key { number_bits, text, measured, conflicting }
}

fn label(kind: &Kind, group: &Kind, shown: &Shown, property: &str, looks: &Looks, key: &Key) -> String {
    if key.conflicting {
        return format!("{} {}", group.property_name(property, looks.language), looks.words("onbekend, hoogtes spreken elkaar tegen", "unknown, levels contradict each other"));
    }
    let text = if property == "status" {
        match status_of(&shown.record) {
            Status::Unknown => looks.words("status niet vermeld", "status not stated").to_string(),
            status => looks.status_word(status).to_string(),
        }
    } else if property == LIES {
        looks.lies_apart(State::of(&shown.record).lies).to_string()
    } else {
        match shown.record.value(kind, property) {
            Value::Text(t) if !t.trim().is_empty() => group.property(property).map_or_else(|| t.clone(), |p| p.text_name(&t, looks.language)),
            Value::Number(n) => match (label_unit(group, property), group.property(property)) {
                (_, Some(p)) if matches!(p.quantity, Some(Quantity::Number | Quantity::Flow)) => {
                    format!("{} {}", group.property_name(property, looks.language), with_unit(&number(p.for_people(n), looks.language), p.unit_for_people()))
                }
                (Some(u), _) => format!("{} {}", number(n / u.to_si(), looks.language), unit_text(u)),
                (None, _) => format!("{} {}", number(looks.from_metres(n), looks.language), looks.length_unit()),
            },
            Value::Elevation(e) => level(e.metres(), looks.language),
            _ => format!("{} {}", group.property_name(property, looks.language), looks.words("onbekend", "unknown")),
        }
    };
    if key.measured { format!("{text} ({})", looks.words("gemeten", "measured")) } else { text }
}

fn source(shown: &Shown) -> String {
    shown.record.origin.as_ref().and_then(|o| o.source.clone()).unwrap_or_else(|| shown.id.to_string())
}

fn wanted(view: &Stored) -> Vec<&str> {
    view.spec["kinds"].as_array().into_iter().flatten().filter_map(Json::as_str).filter_map(|s| s.split('@').next()).collect()
}

pub(crate) fn needs_levels(view: &Stored, kinds: &Kinds) -> bool {
    let selected = wanted(view);
    kinds.iter().any(|k| (selected.is_empty() || selected.contains(&k.kind.as_str())) && k.count.iter().any(|rule| {
        let (Count::Count { by } | Count::Length { by, .. } | Count::Area { by }) = rule;
        by.iter().any(|property| property == levels::DEPTH)
    }))
}

pub(crate) fn kinds_off_the_ground<'a>(shown: impl IntoIterator<Item = &'a Shown>) -> HashSet<String> {
    let name = |s: &Shown| s.record.kind.split('@').next().unwrap_or_default().to_owned();
    shown.into_iter().filter(|s| matches!(State::of(&s.record).lies, Some(Lies::Under | Lies::Above))).map(name).collect()
}

pub fn rows<'a>(shown: impl IntoIterator<Item = &'a Shown>, kinds: &Kinds, wanted: &[String], looks: &Looks, marked: &HashSet<Uuid>) -> Vec<Row> {
    let selected: Vec<_> = wanted.iter().filter_map(|s| s.split('@').next()).collect();
    grouped(shown, kinds, &selected, looks, marked, &|_, _| false, true).entries
}

fn counted_together(a: &Kind, b: &Kind) -> bool {
    a.kind == b.kind && a.count == b.count
}

fn newest_of_each_group<'k>(found: impl Iterator<Item = &'k Kind>) -> Vec<&'k Kind> {
    let mut groups: Vec<&Kind> = Vec::new();
    for kind in found {
        match groups.iter_mut().find(|g| counted_together(g, kind)) {
            Some(newest) if newest.revision < kind.revision => *newest = kind,
            Some(_) => {}
            None => groups.push(kind),
        }
    }
    groups
}

fn grouped<'a>(shown: impl IntoIterator<Item = &'a Shown>, kinds: &Kinds, selected: &[&str], looks: &Looks, marked: &HashSet<Uuid>, runs_on: &dyn Fn(&Kind, &Shown) -> bool, details: bool) -> Rows {
    let counted: Vec<(&Shown, &Kind)> = shown
        .into_iter()
        .filter_map(|s| Some((s, kinds.get(&s.record.kind)?)))
        .filter(|(_, kind)| !kind.count.is_empty() && (selected.is_empty() || selected.contains(&kind.kind.as_str())))
        .collect();
    let groups = newest_of_each_group(counted.iter().map(|(_, kind)| *kind));
    let things = counted.len();
    let cut = counted.iter().filter(|(s, kind)| runs_on(kind, s)).count();
    let apart = kinds_off_the_ground(counted.iter().map(|(s, _)| *s));
    let mut found = Vec::new();
    let mut at = HashMap::new();
    let (mut in_row, mut in_kind) = (areas::Counted::default(), areas::Counted::default());
    for (s, kind) in counted {
        let Some((g, group)) = groups.iter().enumerate().find(|(_, g)| counted_together(g, kind)) else { continue };
        for (n, count) in kind.count.iter().enumerate() {
            if matches!(count, Count::Area { .. }) && !matches!(s.geometry, Geometry::Areas(_)) {
                continue;
            }
            let (rule, by, amount) = match count {
                Count::Count { by } => (Rule::Count, by, 1.0),
                Count::Length { by, .. } => (Rule::Length, by, s.length / looks.unit_factor),
                Count::Area { by } => (Rule::Area, by, s.area / (looks.unit_factor * looks.unit_factor)),
            };
            let by: Vec<&str> = by.iter().map(String::as_str).chain(apart.contains(&kind.kind).then_some(LIES)).collect();
            let keys: Vec<_> = by.iter().map(|p| key(kind, group, s, p, marked)).collect();
            let id = (g, n, keys);
            let i = *at.entry(id).or_insert_with_key(|(_, _, keys)| {
                let unknown = by.iter().zip(keys).filter(|(_, k)| !k.known()).map(|(p, _)| p.to_string()).collect();
                let labels = |looks: &Looks| by.iter().zip(keys).map(|(p, k)| label(kind, group, s, p, looks, k)).collect::<Vec<_>>();
                found.push(Row {
                    kind: group.id(),
                    kind_name: looks.kind_name(group),
                    rule,
                    by: labels(looks),
                    unknown,
                    amount: 0.0,
                    things: Vec::new(),
                    sources: Vec::new(),
                    keys: keys.clone(),
                    on_another: 0,
                    in_another_row: 0.0,
                    worded: ["nl", "en"].map(|language| Looks { language, ..*looks }).map(|looks| described(rule, &labels(&looks), &looks)),
                });
                found.len() - 1
            });
            let row = &mut found[i];
            let (mut again, mut elsewhere) = (false, false);
            if rule == Rule::Area {
                let surface = (status_of(&s.record), height_of(&s.record));
                let outline = areas::outline(&s.geometry, looks.unit_factor);
                again = in_row.before((i, surface.clone()), outline, s.area);
                elsewhere = in_kind.before((g, n, surface), outline, s.area);
            }
            row.on_another += usize::from(elsewhere);
            if !again {
                row.amount += amount;
                row.in_another_row += if elsewhere { amount } else { 0.0 };
            }
            if details || row.things.is_empty() {
                row.things.push(s.id);
            }
            if details {
                row.sources.push(source(s));
            }
        }
    }
    found.sort_by(|a, b| {
        a.kind_name.cmp(&b.kind_name).then(a.kind.cmp(&b.kind)).then(a.rule.cmp(&b.rule)).then_with(|| {
            a.keys.iter().zip(&b.keys).map(|(x, y)| x.order(y)).find(|o| *o != Ordering::Equal).unwrap_or(Ordering::Equal)
        })
    });
    let (facts, words) = (facts(&found), Wording::of(&found).print());
    Rows { entries: found, things, cut, facts, words }
}

fn facts(rows: &[Row]) -> u64 {
    let shared = |r: &Row| if r.on_another > 0 { format!(" {} {:.3}", r.on_another, r.in_another_row) } else { String::new() };
    super::facts(rows.iter().map(|r| format!("{} {:?} {:?} {:.3}{}", r.kind, r.rule, r.keys, r.amount, shared(r))))
}

fn on_another_note(rows: &[Row], looks: &Looks) -> Option<String> {
    crate::hoeveelheden::on_another_note(rows.iter().map(|r| r.on_another).sum(), looks)
}

pub(crate) fn facts_now<'a>(view: &Stored, shown: impl IntoIterator<Item = &'a Shown> + Clone, kinds: &Kinds, ground: u64) -> Result<(u64, Wording), String> {
    let (rows, _) = prepare(view, shown, kinds, &Levels { marked: HashSet::new(), ground }, &[], false)?;
    Ok((rows.facts, Wording::of(&rows.entries)))
}

pub(crate) fn report(rows: &[Row], looks: &Looks) -> Json {
    Json::Array(rows.iter().map(|r| {
        json!({
            "kind": r.kind,
            "rule": format!("{:?}", r.rule).to_lowercase(),
            "description": r.description(looks),
            "by": r.by,
            "unknown": r.unknown,
            "amount": r.amount,
            "shown": r.amount_text(looks),
            "unit": r.unit(looks),
            "count": r.things.len(),
            "things": r.things,
            "sources": r.sources,
        })
    }).collect())
}

pub fn csv(rows: &[Row], looks: &Looks) -> String {
    let sep = if looks.language == "en" { ',' } else { ';' };
    let field = |s: &str| if s.contains(sep) || s.contains('"') || s.contains('\n') { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() };
    let header = if looks.language == "en" { ["Kind", "Description", "Quantity", "Unit", "Things"] } else { ["Soort", "Omschrijving", "Hoeveelheid", "Eenheid", "Objecten"] };
    let mut out = header.join(&sep.to_string());
    out.push('\n');
    for r in rows {
        let amount = format!("{:.*}", if r.rule == Rule::Count { 0 } else { 2 }, r.shown_amount(looks));
        let amount = if looks.language == "en" { amount } else { amount.replace('.', ",") };
        let cells = [field(&r.kind_name), field(&r.description(looks)), amount, field(&r.unit(looks)), field(&r.sources.join(" "))];
        out.push_str(&cells.join(&sep.to_string()));
        out.push('\n');
    }
    out
}

pub(crate) fn sources_credited() -> Vec<String> {
    let path: Vec<String> = FORM_PATH.iter().map(|s| s.to_string()).collect();
    let mut out: Vec<String> = bridge::xrecords_list(&path)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(_, e)| serde_json::from_str::<Json>(&e.iter().filter_map(|e| e.value.as_string()).collect::<String>()).ok())
        .filter_map(|f| f["attribution"].as_str().map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    out
}

pub(crate) fn prepare<'a>(view: &Stored, shown: impl IntoIterator<Item = &'a Shown> + Clone, kinds: &Kinds, Levels { marked, ground }: &Levels, placed_in: &[Area], details: bool) -> Result<(Rows, Looks), String> {
    let scale = view.spec["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(500.0);
    let looks = super::looks(scale)?;
    let selected = wanted(view);
    let site = bridge::site().filter(|_| !placed_in.is_empty());
    let borders = site.as_ref().map(|site| Borders::new(site, looks.unit_factor));
    let runs_on = |kind: &Kind, s: &Shown| s.record.origin.is_some() && borders.as_ref().is_some_and(|borders| runs_on(&s.geometry, kind, placed_in, borders));
    let mut rows = grouped(shown.clone(), kinds, &selected, &looks, marked, &runs_on, details);
    if !marked.is_empty() {
        Rows { facts: rows.facts, words: rows.words, .. } = grouped(shown, kinds, &selected, &looks, &HashSet::new(), &|_, _| false, false);
    }
    if needs_levels(view, kinds) {
        rows.facts = rows.facts.wrapping_add(*ground);
    }
    Ok((rows, looks))
}

pub(crate) fn layout(view: &Stored, rows: &Rows, looks: &Looks, credits: &[String]) -> Drawn {
    let at = view.spec.get("at").and_then(|p| Some([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).unwrap_or([0.0, 0.0]);
    render(view.id, rows, looks, at, credits)
}

pub(crate) fn complete(view: &Stored, rows: &Rows, looks: &Looks) -> Drawn {
    let mut drawn = layout(view, rows, looks, &sources_credited());
    drawn.report["rows"] = report(&rows.entries, looks);
    drawn.report["cut_at_area"] = json!(rows.cut);
    drawn
}

pub fn draw<'a>(view: &Stored, shown: impl IntoIterator<Item = &'a Shown> + Clone, kinds: &Kinds, levels: &Levels) -> Result<Drawn, String> {
    let (rows, looks) = prepare(view, shown, kinds, levels, &placed_in(), true)?;
    Ok(complete(view, &rows, &looks))
}

const COLUMNS: [f64; 5] = [0.0, 32.0, 112.0, 137.0, 154.0];
const DESCRIPTION_COLUMNS: usize = ((COLUMNS[2] - COLUMNS[1] - 4.0) / 2.0) as usize;

fn description_lines(mut words: &str, columns: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    loop {
        let mut used = 0;
        let limit = words.char_indices().find(|&(_, c)| {
            used += c.width().unwrap_or(0);
            used > columns
        });
        let Some((end, next)) = limit else {
            lines.push(words);
            return lines;
        };
        let split = if end == 0 {
            next.len_utf8()
        } else if next.is_whitespace() {
            end
        } else {
            words[..end].rfind(char::is_whitespace).filter(|&i| i > 0).unwrap_or(end)
        };
        lines.push(words[..split].trim_end());
        words = words[split..].trim_start();
    }
}

pub fn table(view: Uuid, rows: &[Row], looks: &Looks, at: XY, credits: &[String]) -> Drawn {
    let things = rows.iter().flat_map(|r| r.things.iter()).collect::<HashSet<_>>().len();
    let mut drawn = render(view, &Rows { entries: rows.to_vec(), things, cut: 0, facts: facts(rows), words: Wording::of(rows).print() }, looks, at, credits);
    drawn.report["rows"] = report(rows, looks);
    drawn
}

fn render(view: Uuid, Rows { entries: rows, things, cut, facts, words }: &Rows, looks: &Looks, at: XY, credits: &[String]) -> Drawn {
    let lines = looks.sheet(Sheet::Table, false);
    let texts = looks.sheet(Sheet::Table, true);
    let k = looks.paper(1.0);
    let cols = COLUMNS;
    let row_h = 6.0;
    let p = |x: f64, y: f64| [at[0] + x * k, at[1] - y * k];
    let mut out: Vec<(crate::nlcs::LayerSpec, EntityType)> = Vec::new();
    let mut written: Vec<(crate::nlcs::LayerSpec, EntityType)> = Vec::new();
    let mut text = |x: f64, y: f64, s: &str, mm: f64, h: TextHorizontalAlignment, thing: Uuid, what: &str| {
        let mut e = crate::emit::text(p(x, y), s, mm * k, 0.0, &texts.layer.name, None);
        if let EntityType::Text(t) = &mut e {
            t.horizontal_alignment = h;
            t.vertical_alignment = TextVerticalAlignment::Middle;
        }
        crate::tekenblad::text_pen(&mut e, mm);
        written.push((texts.layer.clone(), tag(e, thing, what, view)));
        written.len() - 1
    };
    use TextHorizontalAlignment::{Left, Right};
    text(0.0, -5.0, looks.words("HOEVEELHEDEN", "QUANTITIES"), 3.5, Left, view, "quantity-frame");
    let header = [looks.words("soort", "kind"), looks.words("omschrijving", "description"), looks.words("hoeveelheid", "quantity"), looks.words("eenheid", "unit")];
    for (i, h) in header.iter().enumerate() {
        let right = i == 2;
        text(if right { cols[3] - 2.0 } else { cols[i] + 2.0 }, row_h / 2.0, h, 2.0, if right { Right } else { Left }, view, "quantity-frame");
    }
    let mut y = row_h;
    let mut separators = vec![0.0, row_h];
    let mut dividers = Vec::new();
    let mut subtotal_start = 0;
    let mut after_wrapped_row = false;
    for (n, r) in rows.iter().enumerate() {
        let description = r.description(looks);
        let lines = description_lines(&description, DESCRIPTION_COLUMNS);
        let line_h = 3.5;
        let height = row_h + (lines.len() - 1) as f64 * line_h;
        let middle = y + height / 2.0;
        let first = n == 0 || r.kind != rows[n - 1].kind;
        if first && n > 0 {
            separators.push(y);
        } else if n > subtotal_start && (after_wrapped_row || lines.len() > 1) {
            dividers.push(y);
        }
        after_wrapped_row = lines.len() > 1;
        let thing = r.things.first().copied().unwrap_or(view);
        if first {
            text(cols[0] + 2.0, middle, &r.kind_name, 2.0, Left, thing, "quantity");
        }
        for (i, words) in lines.into_iter().enumerate() {
            text(cols[1] + 2.0, y + row_h / 2.0 + i as f64 * line_h, words, 2.0, Left, thing, "quantity");
        }
        text(cols[3] - 2.0, middle, &r.amount_text(looks), 2.0, Right, thing, "quantity");
        text(cols[3] + 2.0, middle, &r.unit(looks), 2.0, Left, thing, "quantity");
        y += height;
        let last = rows.get(n + 1).is_none_or(|o| o.kind != r.kind || o.rule != r.rule);
        if last && n > subtotal_start {
            let total = rows[subtotal_start..=n].iter().map(|o| o.amount - o.in_another_row).sum();
            dividers.push(y);
            text(cols[1] + 2.0, y + row_h / 2.0, looks.words("totaal", "total"), 2.0, Left, view, "quantity-total");
            text(cols[3] - 2.0, y + row_h / 2.0, &r.rule.formatted(looks, total), 2.0, Right, view, "quantity-total");
            text(cols[3] + 2.0, y + row_h / 2.0, &r.unit(looks), 2.0, Left, view, "quantity-total");
            y += row_h;
        }
        if last {
            subtotal_start = n + 1;
        }
    }
    separators.push(y);
    let width = cols[4];
    let mut line = |x0: f64, y0: f64, x1: f64, y1: f64| {
        let e = crate::emit::polyline(&[p(x0, y0), p(x1, y1)], false, false, &lines.layer.name, 1.0, None);
        out.push((lines.layer.clone(), tag(e, view, "quantity-frame", view)));
    };
    for s in &separators {
        line(0.0, *s, width, *s);
    }
    for t in &dividers {
        line(cols[1], *t, width, *t);
    }
    for x in cols {
        line(x, 0.0, x, y);
    }
    if rows.is_empty() {
        text(cols[1] + 2.0, y + row_h / 2.0, looks.words("geen objecten met een telregel", "no things with a count rule"), 2.0, Left, view, "quantity-frame");
        y += row_h;
    }
    let mut foot = y + row_h * 0.8;
    let made = chrono::Local::now().format("%Y-%m-%d").to_string();
    let note = format!("{} {} · {} {made}", things, looks.words("objecten geteld uit de tekening", "things counted from the drawing"), looks.words("stand", "as of"));
    let noted = text(0.0, foot, &note, 1.8, Left, view, "quantity-frame");
    let on_another = on_another_note(rows, looks);
    if let Some(note) = &on_another {
        foot += row_h * 0.6;
        text(0.0, foot, note, 1.8, Left, view, "quantity-frame");
    }
    if *cut > 0 {
        foot += row_h * 0.6;
        text(0.0, foot, &format!("{cut} {}", looks.words("afgesneden op de rand van het projectgebied; alleen het deel erbinnen telt mee", "cut at the edge of the project area; only the part inside is counted")), 1.8, Left, view, "quantity-frame");
    }
    if !credits.is_empty() {
        foot += row_h * 0.6;
        text(0.0, foot, &format!("{}: {}", looks.words("Bronnen", "Sources"), credits.join("; ")), 1.8, Left, view, "quantity-frame");
    }
    crate::identity::state_facts(&mut written[noted].1, *facts);
    crate::identity::state_words(&mut written[noted].1, *words);
    out.append(&mut written);
    Drawn { entities: out, report: json!({"rows": [], "notes": on_another, "at": at, "size": [width * k, (foot + 3.0) * k]}), things: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_as_a_drafter_writes_them() {
        assert_eq!(fixed(1234.56, 1, "nl"), "1.234,6");
        assert_eq!(fixed(1234.56, 1, "en"), "1,234.6");
        assert_eq!(fixed(-0.04, 1, "nl"), "0,0");
        assert_eq!(level(-0.01, "nl"), "-0,01");
        assert_eq!(level(16.15, "en"), "+16.15");
    }
}
