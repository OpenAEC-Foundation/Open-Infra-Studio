use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::EntityCommon;
use ocs_plugin_api::host::codec::{EntityType, Handle, Vector3};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};

use super::beside::{around, overlap};
use super::picture::extent;
use crate::bridge;
use crate::gis::crs::XY;
use crate::object_data::value;
use crate::pen::{self, Written};

const OURS: &str = "oi.";
const DATE: &str = "date";
pub(super) const CELL: &str = "oi.vak";
pub(super) const ROW: &str = "oi.rij";
pub(super) const WHOLE: &str = "oi.voluit";
pub(super) const LINES: &str = "oi.vakregels";
pub(super) const TYPED: &str = "oi.getypt";
pub(super) const SOURCES: &str = "oi.bronregels";
pub(super) const WIDTH: &str = "oi.breedte";
pub(super) const AREA: &str = "gebied";
const HIDDEN_FOR_A_NEIGHBOUR: &str = "oi.buurblad";
const WHOLE_AREA: &str = "oi.gebied";
const PLACE: &str = "oi.plek";
const PEN: &str = "oi.pen";
const COLOUR: &str = "oi.kleur";
const WORDS: &str = "oi.woorden";
const LONGEST: usize = 240;
const HANDLES_IN_A_LINE: usize = 12;
const MOVED_FROM: f64 = 0.05;

pub(super) fn place(e: &EntityType) -> Option<[f64; 4]> {
    match e {
        EntityType::Text(text) => {
            let at = crate::emit::text_anchor(text);
            Some([at.x, at.y, text.height, text.rotation])
        }
        EntityType::Insert(symbol) => Some([symbol.insert_point.x, symbol.insert_point.y, symbol.x_scale(), symbol.rotation]),
        EntityType::Viewport(window) => Some([window.center.x, window.center.y, window.width, window.height]),
        _ => extent(e),
    }
}

pub(super) fn words(e: &EntityType) -> Option<&str> {
    if let EntityType::Text(text) = e { Some(text.value.trim()) } else { None }
}

fn short(text: &str) -> String {
    text.chars().scan(0, |bytes, c| {
        *bytes += c.len_utf8();
        (*bytes <= LONGEST).then_some(c)
    }).collect()
}

fn drawn_with(e: &EntityType) -> String {
    let look = e.common();
    let Written { weight, transparency, .. } = pen::written(look);
    let pattern = match e {
        EntityType::Hatch(hatch) => hatch.pattern.name.as_str(),
        EntityType::Insert(symbol) => symbol.block_name.as_str(),
        _ => "",
    };
    format!("{} {weight} {} {:.4} {transparency} {pattern}", e.as_entity().entity_type(), look.linetype, look.linetype_scale)
}

fn forget(record: &mut ExtendedDataRecord, key: &str) {
    record.values.retain(|known| !matches!(known, XDataValue::String(known) if known.split_once('=').is_some_and(|(known, _)| known == key)));
}

pub(super) fn add<'a>(e: &mut EntityType, pairs: impl IntoIterator<Item = (&'a str, String)>) {
    let data = &mut e.common_mut().extended_data;
    let mut record = data.get_record(bridge::XDATA_APP).cloned().unwrap_or_else(|| ExtendedDataRecord::new(bridge::XDATA_APP));
    for (key, said) in pairs {
        forget(&mut record, key);
        record.add_value(XDataValue::String(format!("{key}={}", short(&said))));
    }
    data.upsert_record(record);
}

pub(super) fn seal(e: &mut EntityType) {
    let Some([a, b, c, d]) = placed(e).or_else(|| place(e)) else { return };
    let mut said = vec![(PLACE, format!("{a:.3} {b:.3} {c:.3} {d:.3}")), (PEN, drawn_with(e)), (COLOUR, pen::written(e.common()).colour)];
    said.extend(words(e).map(|words| (WORDS, words.to_owned())));
    add(e, said);
}

pub(super) fn belongs_at(window: &mut EntityType, [x, y]: [f64; 2], [width, height]: [f64; 2]) {
    add(window, [(PLACE, format!("{x:.3} {y:.3} {width:.3} {height:.3}"))]);
}

pub(super) fn placed(e: &EntityType) -> Option<[f64; 4]> {
    let numbers: Vec<f64> = value(e, PLACE)?.split(' ').filter_map(|number| number.parse().ok()).collect();
    numbers.try_into().ok()
}

pub(super) fn moved(e: &EntityType, [x, y]: [f64; 2]) -> EntityType {
    let mut moved = e.clone();
    moved.common_mut().handle = Handle::NULL;
    moved.as_entity_mut().translate(Vector3::new(x, y, 0.0));
    if let Some([a, b, c, d]) = placed(e) {
        add(&mut moved, [(PLACE, format!("{:.3} {:.3} {c:.3} {d:.3}", a + x, b + y))]);
    }
    moved
}

pub(super) fn near(one: [f64; 4], other: [f64; 4]) -> bool {
    one.iter().zip(other).all(|(one, other)| (one - other).abs() < MOVED_FROM)
}

pub(super) fn is_ours(e: &EntityType) -> bool {
    value(e, PLACE).is_some()
}

pub(super) fn is_where_we_put_it(e: &EntityType) -> bool {
    let there = placed(e).zip(place(e)).is_some_and(|(then, now)| near(then, now));
    there && value(e, COLOUR) == Some(pen::written(e.common()).colour.as_str())
}

pub(super) fn is_retyped(e: &EntityType) -> bool {
    words(e).is_some_and(|now| value(e, WORDS).unwrap_or_default() != short(now))
}

pub(super) fn takes_the_place_of(new: &EntityType, old: &EntityType) -> bool {
    std::mem::discriminant(new) == std::mem::discriminant(old) && placed(new).zip(placed(old)).is_some_and(|(new, old)| near(new, old))
}

pub(super) fn say_the_same(old: &mut EntityType, new: &EntityType) {
    if let (EntityType::Text(old), Some(words)) = (&mut *old, words(new)) {
        old.value = words.to_owned();
    }
    if let Some(words) = words(new) {
        let whole = value(new, WHOLE).map(|whole| (WHOLE, whole.to_owned()));
        add(old, std::iter::once((WORDS, words.to_owned())).chain(whole));
    }
}

fn width(e: &EntityType) -> f64 {
    value(e, WIDTH).and_then(|width| width.parse().ok()).unwrap_or(1.0)
}

fn seen_through(e: &EntityType) -> Option<[f64; 4]> {
    let EntityType::Viewport(window) = e else { return None };
    Some([window.view_target.x + window.view_center.x, window.view_target.y + window.view_center.y, window.view_height, window.twist_angle])
}

pub(super) fn made_for_the_whole_area(window: &mut EntityType, area: [f64; 4]) {
    let Some(seen) = seen_through(window) else { return };
    let numbers: Vec<String> = area.iter().chain(&seen).map(|number| format!("{number:.4}")).collect();
    add(window, [(WHOLE_AREA, numbers.join(" "))]);
}

pub(super) fn hidden_for_a_neighbour(window: &EntityCommon) -> HashSet<Handle> {
    let said = window.extended_data.get_record(bridge::XDATA_APP).into_iter().flat_map(|record| &record.values);
    let handles = said.filter_map(|said| if let XDataValue::String(said) = said { said.strip_prefix(HIDDEN_FOR_A_NEIGHBOUR)?.strip_prefix('=') } else { None }).flat_map(|handles| handles.split(' '));
    handles.filter_map(|handle| u64::from_str_radix(handle, 16).ok()).map(Handle::new).collect()
}

pub(super) fn hides_for_a_neighbour(window: &mut EntityType, layers: &[Handle]) {
    let data = &mut window.common_mut().extended_data;
    let mut record = data.get_record(bridge::XDATA_APP).cloned().unwrap_or_else(|| ExtendedDataRecord::new(bridge::XDATA_APP));
    forget(&mut record, HIDDEN_FOR_A_NEIGHBOUR);
    for layers in layers.chunks(HANDLES_IN_A_LINE) {
        let handles: Vec<String> = layers.iter().map(|layer| format!("{:X}", layer.value())).collect();
        record.add_value(XDataValue::String(format!("{HIDDEN_FOR_A_NEIGHBOUR}={}", handles.join(" "))));
    }
    data.upsert_record(record);
}

pub(super) fn without_the_neighbour(window: &EntityType, still_hidden: impl Fn(&Handle) -> bool) -> Option<EntityType> {
    let (stays, shows): (Vec<Handle>, Vec<Handle>) = hidden_for_a_neighbour(window.common()).into_iter().partition(still_hidden);
    let mut window = Some(window).filter(|_| !shows.is_empty())?.clone();
    if let EntityType::Viewport(window) = &mut window {
        window.frozen_layers.retain(|layer| !shows.contains(layer));
    }
    hides_for_a_neighbour(&mut window, &stays);
    Some(window)
}

fn looks_at(e: &EntityType) -> String {
    let EntityType::Viewport(window) = e else { return String::new() };
    let mut frozen = window.frozen_layers.clone();
    frozen.sort();
    let numbers = [window.center.x, window.center.y, window.width, window.height, window.view_target.x, window.view_target.y, window.view_target.z, window.view_center.x, window.view_center.y, window.view_height, window.twist_angle];
    format!("{} {:?} {frozen:?}", numbers.map(|number| format!("{number:.5}")).join(" "), window.render_mode)
}

pub(super) fn drawn_as(e: &EntityType) -> String {
    format!("{} {} {}", [PLACE, PEN, COLOUR, WORDS, ROW, AREA, WHOLE_AREA].map(|key| value(e, key).unwrap_or_default()).join("|"), width(e), looks_at(e))
}

pub(super) fn cells<'a>(parts: impl IntoIterator<Item = &'a EntityType>) -> HashMap<String, String> {
    let mut lines: HashMap<&str, Vec<&EntityType>> = HashMap::new();
    for e in parts {
        if let Some(key) = value(e, CELL).filter(|_| words(e).is_some()) {
            lines.entry(key).or_default().push(e);
        }
    }
    let said = |(key, mut lines): (&str, Vec<&EntityType>)| {
        from_the_top(&mut lines);
        let now = || lines.iter().filter_map(|line| words(line)).collect::<Vec<_>>().join(" ");
        let whole = if is_as_we_wrote_it(&lines) { value(lines[0], WHOLE).map_or_else(now, str::to_owned) } else { now() };
        (key.to_owned(), if whole == "—" { String::new() } else { whole })
    };
    lines.into_iter().map(said).collect()
}

pub(super) fn from_the_top(lines: &mut [&EntityType]) {
    let height = |e: &EntityType| placed(e).map_or(f64::MAX, |at| at[1]);
    lines.sort_by(|a, b| height(b).total_cmp(&height(a)));
}

pub(super) fn is_as_we_wrote_it(lines: &[&EntityType]) -> bool {
    let number = lines.first().and_then(|line| value(line, LINES).or_else(|| value(line, SOURCES))).and_then(|number| number.parse().ok());
    number.is_none_or(|number: usize| number == lines.len()) && !lines.iter().any(|line| is_retyped(line))
}

pub(super) fn typed_names<'a>(parts: impl IntoIterator<Item = &'a EntityType>) -> HashMap<String, String> {
    let mut rows: HashMap<&str, Vec<&EntityType>> = HashMap::new();
    for e in parts {
        if let Some(row) = value(e, ROW).filter(|_| words(e).is_some()) {
            rows.entry(row).or_default().push(e);
        }
    }
    let typed = |(row, mut lines): (&str, Vec<&EntityType>)| {
        let height = |e: &EntityType| place(e).map_or(0.0, |at| at[1]);
        lines.sort_by(|a, b| height(b).total_cmp(&height(a)));
        let now = lines.iter().filter_map(|line| words(line)).collect::<Vec<_>>().join(" ");
        let by_hand = lines.iter().any(|line| is_retyped(line) || value(line, TYPED).is_some());
        (by_hand && !now.is_empty()).then(|| (row.to_owned(), now))
    };
    rows.into_iter().filter_map(typed).collect()
}

pub(super) fn has_a_cell_we_fill_in(e: &EntityType) -> bool {
    value(e, CELL).is_some_and(|cell| cell != DATE)
}

pub(super) fn taken_by_the_user(parts: &mut [EntityType]) -> Vec<EntityType> {
    let mut placed_at: HashMap<(&'static str, String), Vec<&EntityType>> = HashMap::new();
    for e in parts.iter() {
        if let Some(at) = value(e, PLACE) {
            placed_at.entry((e.as_entity().entity_type(), at.to_owned())).or_default().push(e);
        }
    }
    let copies_of = |alike: Vec<&EntityType>| -> Vec<Handle> {
        let original = alike.iter().min_by_key(|e| (!is_where_we_put_it(e), e.common().handle)).and_then(|e| place(e));
        let is_elsewhere = |e: &&EntityType| original.zip(place(e)).is_some_and(|(original, at)| !near(original, at));
        alike.into_iter().filter(is_elsewhere).map(|e| e.common().handle).collect()
    };
    let mut theirs: HashSet<Handle> = placed_at.into_values().filter(|alike| alike.len() > 1).flat_map(copies_of).collect();
    theirs.extend(notes_made_of_the_legend(parts));
    let mut taken = Vec::new();
    for part in parts.iter_mut().filter(|e| theirs.contains(&e.common().handle)) {
        let data = &mut part.common_mut().extended_data;
        if let Some(mut record) = data.get_record(bridge::XDATA_APP).cloned() {
            record.values.retain(|known| !matches!(known, XDataValue::String(known) if known.starts_with(OURS) || known.split_once('=').is_some_and(|(key, _)| key == AREA)));
            data.upsert_record(record);
        }
        taken.push(part.clone());
    }
    taken
}

fn notes_made_of_the_legend(parts: &[EntityType]) -> Vec<Handle> {
    let legend: Vec<(&EntityType, XY)> = parts.iter().filter(|e| is_of_the_legend(e)).filter_map(|e| Some((e, moved_by(e)?))).collect();
    let as_far = |by: &XY| legend.iter().filter(|(_, other)| is_as_far(*by, *other)).count();
    let Some(whole_legend) = legend.iter().map(|(_, by)| *by).max_by_key(as_far) else { return Vec::new() };
    let (in_place, moved_alone): (Vec<_>, Vec<_>) = legend.iter().partition(|(_, by)| is_as_far(*by, whole_legend));
    let Some(area) = in_place.iter().filter_map(|(e, _)| extent(e)).reduce(around) else { return Vec::new() };
    let is_off_the_legend = |e: &EntityType| extent(e).is_some_and(|at| !overlap(at, area));
    moved_alone.into_iter().filter(|(e, _)| is_retyped(e) && is_off_the_legend(e)).map(|(e, _)| e.common().handle).collect()
}

fn moved_by(e: &EntityType) -> Option<XY> {
    placed(e).zip(place(e)).map(|(then, now)| [now[0] - then[0], now[1] - then[1]])
}

fn is_as_far(one: XY, other: XY) -> bool {
    one.iter().zip(other).all(|(one, other)| (one - other).abs() <= 2.0 * MOVED_FROM)
}

pub(super) fn is_of_the_legend(e: &EntityType) -> bool {
    e.common().layer.to_uppercase().contains("-AL-LEGENDA-")
}

pub(super) fn moved_together<'a>(legend: impl Iterator<Item = &'a EntityType>) -> Option<[f64; 2]> {
    let mut moved = legend.filter_map(moved_by);
    let first = moved.next()?;
    moved.all(|other| is_as_far(first, other)).then_some(first)
}
