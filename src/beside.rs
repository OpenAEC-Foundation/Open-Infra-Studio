use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::types::Vector3;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use crate::bridge;
use crate::by_property::Told;
use crate::gis::crs::XY;
use crate::lang::{tr, tr_format};
use crate::quantity_table::{self, Counted};
use crate::things::views::make_way::tie_of;

type Rect = [f64; 4];

const RECORD: &str = "BESIDE_THE_MAP";
const CLEAR_OF_THE_AREA_MM: f64 = 15.0;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Shows {
    Profile(String),
    Quantities(Counted),
    Legend(Told),
    ByProperty(Told),
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct FoundItsPlace {
    beside: Rect,
    corner: XY,
}

impl FoundItsPlace {
    pub(crate) fn at(corner: XY) -> Option<FoundItsPlace> {
        let unit_factor = bridge::target()?.unit_factor;
        Some(FoundItsPlace { beside: bridge::site()?.drawing_rect(unit_factor), corner })
    }

    pub(crate) fn still_stands(&self, parts: &[EntityType]) -> bool {
        const MOVED_BY_HAND: f64 = 1e-3;
        quantity_table::corner(parts).is_some_and(|now| (0..2).all(|i| (now[i] - self.corner[i]).abs() < MOVED_BY_HAND))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sheet {
    pub(crate) shows: Shows,
    pub(crate) handles: Vec<u64>,
}

impl Sheet {
    pub(crate) fn new(shows: Shows, handles: &[Handle]) -> Sheet {
        Sheet { shows, handles: handles.iter().map(|handle| handle.value()).collect() }
    }

    fn name(&self) -> String {
        match &self.shows {
            Shows::Profile(name) => format!("{} {name}", tr("lengteprofiel", "longitudinal profile")),
            Shows::Quantities(_) => tr("hoeveelhedenstaat", "bill of quantities").to_owned(),
            Shows::Legend(_) => tr("legenda", "legend").to_owned(),
            Shows::ByProperty(told) => tr_format!("tabel {}", "table {}", told.title),
        }
    }

    pub(crate) fn told(&self) -> Option<&Told> {
        match &self.shows {
            Shows::Legend(told) | Shows::ByProperty(told) => Some(told),
            _ => None,
        }
    }

    pub(crate) fn told_mut(&mut self) -> Option<&mut Told> {
        match &mut self.shows {
            Shows::Legend(told) | Shows::ByProperty(told) => Some(told),
            _ => None,
        }
    }

    fn grows(&self) -> bool {
        matches!(&self.shows, Shows::Quantities(counted) if counted.whole_drawing)
    }

    fn holds(&self) -> HashSet<Handle> {
        self.handles.iter().copied().map(Handle::from).collect()
    }

    pub(crate) fn parts(&self) -> Result<Vec<EntityType>, String> {
        let handles: Vec<Handle> = self.handles.iter().copied().map(Handle::from).collect();
        Ok(bridge::entities(&handles)?.into_iter().flatten().collect())
    }
}

pub(crate) fn sheets() -> Vec<Sheet> {
    bridge::json_record_read(RECORD).and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

pub(crate) fn remember(sheets: &[Sheet]) -> Result<(), String> {
    bridge::json_record_write(RECORD, &serde_json::to_string(sheets).map_err(|e| e.to_string())?)
}

pub(crate) fn placed(sheet: Sheet) -> Result<(), String> {
    let mut all = sheets();
    all.push(sheet);
    remember(&all)
}

pub(crate) fn covered(e: &EntityType) -> Option<Rect> {
    if matches!(e, EntityType::Viewport(_) | EntityType::Ray(_) | EntityType::XLine(_)) {
        return None;
    }
    if matches!(e, EntityType::Text(_)) {
        return crate::tekenblad::extent(e);
    }
    let bounds = e.as_entity().bounding_box();
    let rect = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
    rect.iter().all(|v| v.is_finite()).then_some(rect)
}

fn around(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn with_air([x0, y0, x1, y1]: Rect, air: f64) -> Rect {
    [x0 - air, y0 - air, x1 + air, y1 + air]
}

fn shared(a: Rect, b: Rect) -> f64 {
    (a[2].min(b[2]) - a[0].max(b[0])).max(0.0) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.0)
}

pub(crate) fn overlaps(a: Rect, b: Rect) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

fn gets_covered(sheet: Rect, before: Rect, now: Rect) -> bool {
    let stood_on_the_map = 2.0 * shared(sheet, before) >= shared(sheet, sheet);
    !stood_on_the_map && shared(sheet, now) > shared(sheet, before)
}

fn free_spot_under(area: Rect, size: XY, gap: f64, taken: &[Rect]) -> Rect {
    let mut top = area[1] - gap;
    loop {
        let spot = [area[0], top - size[1], area[0] + size[0], top];
        match taken.iter().filter(|there| overlaps(spot, **there)).map(|there| there[1]).reduce(f64::min) {
            Some(lowest) => top = lowest - gap,
            None => return spot,
        }
    }
}

pub(crate) struct SheetColumn {
    pub(crate) covers: Rect,
    pub(crate) map: Rect,
    pub(crate) k: f64,
}

impl SheetColumn {
    const APART_MM: f64 = 4.0;
    const AT_MOST: f64 = 0.7;

    fn standing(unit_factor: f64) -> Option<SheetColumn> {
        crate::tekenblad::column_of(&bridge::sheet_around(bridge::site()?.drawing_rect(unit_factor)))
    }

    fn leaves_clear(&self, spot: Rect) -> bool {
        let with_title_block = [self.covers[0], self.map[1], self.covers[2], self.covers[3]];
        !overlaps(spot, with_title_block) || around(self.covers, spot) == self.covers
    }

    fn free_spot(&self, size: XY, taken: &[Rect]) -> Option<Rect> {
        let [x, mut bottom, right, top] = self.covers;
        loop {
            let spot = [x, bottom, x + size[0], bottom + size[1]];
            if spot[2] > right || spot[3] > top {
                return None;
            }
            match taken.iter().filter(|there| overlaps(spot, **there)).map(|there| there[3]).reduce(f64::max) {
                Some(highest) => bottom = highest + Self::APART_MM * self.k,
                None => return Some(spot),
            }
        }
    }

    fn spots(&self, coming: &[Rect], stays: &[Rect]) -> Vec<Option<Rect>> {
        let mut stuck: Vec<Rect> = Vec::new();
        loop {
            let mut taken = [stays, &stuck].concat();
            let spots: Vec<Option<Rect>> = coming.iter().map(|from| {
                let to = self.free_spot([from[2] - from[0], from[3] - from[1]], &taken).filter(|_| !stuck.contains(from))?;
                taken.push(to);
                Some(to)
            }).collect();
            let before = stuck.len();
            let without_a_spot = coming.iter().zip(&spots).filter(|(_, spot)| spot.is_none()).map(|(from, _)| *from);
            stuck.extend(without_a_spot.filter(|from| !stuck.contains(from)).collect::<Vec<_>>());
            if stuck.len() == before {
                return spots;
            }
        }
    }

    pub(crate) fn take_in(&self, on_the_map: &[EntityType]) -> Result<Boarding, String> {
        let in_the_way: Vec<Rect> = on_the_map.iter().filter_map(covered).collect();
        let (mut coming, mut staying) = (Vec::new(), Vec::new());
        for sheet in sheets() {
            let parts = sheet.parts()?;
            let Some(from) = parts.iter().filter_map(covered).reduce(around) else { continue };
            let of_this_map = sheet.told().is_some_and(|told| told.still_stands(&parts) && told.place.as_ref().is_some_and(|place| bridge::are_around_each_other(place.beside, self.map)));
            let on_the_map_already = around(self.map, from) == self.map && !in_the_way.iter().any(|there| overlaps(from, *there));
            if of_this_map && !on_the_map_already {
                coming.push((sheet, parts, from));
            } else {
                staying.push(from);
            }
        }
        coming.sort_by_key(|(sheet, ..)| !matches!(sheet.shows, Shows::Legend(_)));
        let as_drawn = bridge::Imported::of(bridge::SHEET_GROUP)?;
        let of_this_sheet: Vec<EntityType> = bridge::sheet_around(self.map).into_iter().filter(|part| as_drawn.left_as_drawn(part.common().handle)).collect();
        let drawn_anew: HashSet<Handle> = of_this_sheet.iter().chain(coming.iter().flat_map(|(_, parts, _)| parts)).map(|e| e.common().handle).collect();
        let stays = bridge::query(serde_json::json!({"layout": "Model", "bounds": self.covers}))?;
        let taken: Vec<Rect> = stays.iter().filter(|e| !drawn_anew.contains(&e.common().handle) && !crate::tekenblad::is_a_frame(e)).filter_map(covered).collect();
        let room = SheetColumn { covers: [self.covers[0], self.covers[1], self.covers[2], self.covers[1] + (self.covers[3] - self.covers[1]) * Self::AT_MOST], ..*self };
        let spots = room.spots(&coming.iter().map(|(.., from)| *from).collect::<Vec<_>>(), &taken);
        let (mut moves, mut left) = (Vec::new(), Vec::new());
        for ((sheet, parts, from), to) in coming.into_iter().zip(spots) {
            match to {
                Some(to) => moves.push(Move { name: sheet.name(), parts, by: [to[0] - from[0], to[1] - from[1]] }),
                None if around(self.covers, from) != self.covers => left.push(sheet.name()),
                None => {}
            }
            staying.push(to.unwrap_or(from));
        }
        let top = staying.into_iter().filter(|there| overlaps(*there, self.covers)).map(|there| there[3].min(self.covers[3]) + Self::APART_MM * self.k).reduce(f64::max);
        Ok(Boarding { moves, height: top.map_or(0.0, |top| top - self.covers[1]), left })
    }
}

pub(crate) struct Boarding {
    moves: Vec<Move>,
    pub(crate) height: f64,
    left: Vec<String>,
}

impl Boarding {
    pub(crate) fn layers(&self) -> Vec<String> {
        self.moves.iter().flat_map(|sheet| &sheet.parts).map(|part| part.common().layer.clone()).collect()
    }

    pub(crate) fn make(self, label: &str) -> Result<String, String> {
        let taken_in = shift(self.moves, label)?;
        let told = |names: &[String], nl: &str, en: &str| if names.is_empty() { String::new() } else { format!(" {} {}.", tr(nl, en), names.join(", ")) };
        Ok(told(&taken_in, "In de rechterkolom van het blad gezet:", "Put in the right-hand column of the sheet:") + &told(&self.left, "Past niet in de rechterkolom van het blad en blijft staan waar het stond:", "Does not fit in the right-hand column of the sheet and stays where it was:"))
    }
}

pub(crate) fn scale(unit_factor: f64) -> f64 {
    SheetColumn::standing(unit_factor).map_or(crate::basisdata::NlcsOptions::default().scale / 1000.0 * unit_factor, |column| column.k)
}

fn gap(unit_factor: f64) -> f64 {
    CLEAR_OF_THE_AREA_MM * crate::basisdata::NlcsOptions::default().scale / 1000.0 * unit_factor
}

pub(crate) struct Stood {
    pub(crate) corner: XY,
    pub(crate) handles: HashSet<Handle>,
}

pub(crate) fn the_map() -> Vec<Rect> {
    let drawing = if sheets().is_empty() { None } else { bridge::model_once_free() };
    drawing.map_or_else(Vec::new, |drawing| other_sheets(&drawing, &HashSet::new()))
}

fn other_sheets(drawing: &CadDocument, gone: &HashSet<Handle>) -> Vec<Rect> {
    sheets().iter().map(Sheet::holds).filter(|parts| parts.is_disjoint(gone)).filter_map(|parts| covered_by(drawing, &parts)).collect()
}

fn lands_on_something(now: Rect, before: Option<Rect>, sheets: &[Rect], map: Option<Rect>) -> bool {
    const A_TOUCH: f64 = 1e-3;
    let is_new = |there: Rect| shared(now, there) > before.map_or(0.0, |before| shared(before, there)) + A_TOUCH * shared(now, now);
    let beside_the_map = map.filter(|map| 2.0 * shared(now, *map) < shared(now, now));
    sheets.iter().copied().chain(beside_the_map).any(is_new)
}

fn your_work_and_your_sheets(drawing: &CadDocument, gone: &HashSet<Handle>) -> Vec<Rect> {
    let (imported, on_a_sheet) = (bridge::handles_of_every_import(), bridge::handles_on_the_sheets());
    let is_yours = |e: &EntityType| {
        let handle = e.common().handle;
        !gone.contains(&handle) && (on_a_sheet.contains(&handle) || !imported.contains(&handle)) && tie_of(e).is_none()
    };
    drawing.model_space_entities().filter(|e| is_yours(e) && !crate::tekenblad::is_a_frame(e) && !crate::tekenblad::is_a_coordinate_cross(e)).filter_map(covered).collect()
}

fn frames(drawing: &CadDocument) -> Vec<Rect> {
    drawing.model_space_entities().filter(|e| crate::tekenblad::is_a_frame(e)).filter_map(covered).collect()
}

fn part_of_a_sheet(frames: &[Rect], stood: Rect) -> Option<Rect> {
    let middle = [(stood[0] + stood[2]) / 2.0, (stood[1] + stood[3]) / 2.0];
    let size = |frame: &Rect| shared(*frame, *frame);
    frames.iter().copied()
        .filter(|frame| frame[0] < middle[0] && middle[0] < frame[2] && frame[1] < middle[1] && middle[1] < frame[3])
        .min_by(|a, b| size(a).total_cmp(&size(b)))
}

fn grows_into_its_sheet(drawing: &CadDocument, stood: Rect, now: Rect) -> bool {
    let of_a_sheet = bridge::handles_on_the_sheets();
    let off_its_part = part_of_a_sheet(&frames(drawing), stood).is_some_and(|part| around(part, stood) == part && around(part, now) != part);
    let stands_there = |e: &EntityType| of_a_sheet.contains(&e.common().handle) && !crate::tekenblad::is_a_frame(e) && !crate::tekenblad::is_a_coordinate_cross(e);
    off_its_part || drawing.model_space_entities().filter(|e| stands_there(e)).filter_map(covered).any(|there| overlaps(now, there) && !overlaps(stood, there))
}

fn grows_over_something(drawing: &CadDocument, former: &HashSet<Handle>, stood: Rect, now: Rect) -> bool {
    let imported = bridge::handles_of_every_import();
    let is_yours = |e: &EntityType| !former.contains(&e.common().handle) && !imported.contains(&e.common().handle) && tie_of(e).is_none();
    lands_on_something(now, Some(stood), &other_sheets(drawing, former), None)
        || drawing.model_space_entities().any(|e| is_yours(e) && crate::tekenblad::touches(e, now) && !crate::tekenblad::touches(e, stood))
}

fn names_it_runs_through(drawing: &CadDocument, table: &[EntityType], air: f64) -> Option<Rect> {
    let imported = bridge::handles_of_every_import();
    let (words, lines): (Vec<_>, Vec<_>) = table.iter().partition(|e| matches!(e, EntityType::Text(_)));
    let takes: Vec<Rect> = lines.into_iter().filter_map(covered).reduce(around).into_iter().chain(words.into_iter().filter_map(covered))
        .map(|taken| with_air(taken, air)).collect();
    let is_a_name = |e: &EntityType| matches!(e, EntityType::Text(_) | EntityType::MText(_)) && imported.contains(&e.common().handle) && tie_of(e).is_none();
    drawing.model_space_entities().filter(|e| is_a_name(e) && takes.iter().any(|taken| crate::tekenblad::touches(e, *taken))).filter_map(covered).reduce(around)
}

pub(crate) fn hanging_from([x, top]: XY, size: XY) -> Rect {
    [x, top - size[1], x + size[0], top]
}

fn covered_by(drawing: &CadDocument, parts: &HashSet<Handle>) -> Option<Rect> {
    drawing.model_space_entities().filter(|e| parts.contains(&e.common().handle)).filter_map(covered).reduce(around)
}

pub(crate) fn put_by_hand(drawing: &CadDocument, former: &HashSet<Handle>, now: Rect) -> Landed {
    match covered_by(drawing, former) {
        Some(stood) if grows_over_something(drawing, former, stood, now) => Landed::OverSomething,
        _ => Landed::WhereAsked,
    }
}

const STAYS: XY = [0.0; 2];

fn beside_its_former_place(drawing: &CadDocument, former: &HashSet<Handle>, stood: Rect, now: Rect, must_leave: bool, unit_factor: f64) -> Option<(XY, Landed)> {
    let map = bridge::site().map(|site| site.drawing_rect(unit_factor));
    let was_put_on_the_map = map.is_some_and(|map| around(map, stood) == map);
    let has_to_move = must_leave || lands_on_something(now, Some(stood), &other_sheets(drawing, former), map) || grows_into_its_sheet(drawing, stood, now);
    if was_put_on_the_map || !has_to_move {
        return Some((STAYS, if grows_over_something(drawing, former, stood, now) { Landed::OverSomething } else { Landed::WhereAsked }));
    }
    match on_its_sheet(drawing, former, stood, now, unit_factor) {
        OnItsSheet::Moves(by) => Some((by, Landed::Aside)),
        OnItsSheet::NoRoom => Some((STAYS, Landed::OverSomething)),
        OnItsSheet::NotOnOne => None,
    }
}

pub(crate) fn clear_of_the_others(before: &[EntityType], new: &[EntityType]) -> Result<(XY, Landed), String> {
    let of = |parts: &[EntityType]| parts.iter().filter_map(covered).reduce(around);
    let (stood, Some(now)) = (of(before), of(new)) else { return Ok((STAYS, Landed::WhereAsked)) };
    let unit_factor = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let gone: HashSet<Handle> = before.iter().map(|e| e.common().handle).collect();
    let drawing = bridge::model_once_free().ok_or_else(|| tr("de tekening is nu niet te lezen", "the drawing cannot be read right now").to_owned())?;
    let (sheets, map) = (other_sheets(&drawing, &gone), bridge::site().map(|site| site.drawing_rect(unit_factor)));
    let apart = SheetColumn::APART_MM * scale(unit_factor);
    let mut names = None;
    if let Some(stood) = stood {
        if let Some(kept) = beside_its_former_place(&drawing, &gone, stood, now, false, unit_factor) {
            return Ok(kept);
        }
    } else {
        let lies_on_the_map = map.is_some_and(|map| around(map, now) == map);
        names = if lies_on_the_map { None } else { names_it_runs_through(&drawing, new, apart / 2.0) };
        if names.is_none() && !lands_on_something(now, None, &sheets, map) {
            return Ok((STAYS, Landed::WhereAsked));
        }
        if let OnItsSheet::Moves(by) = on_its_sheet(&drawing, &gone, now, now, unit_factor) {
            return Ok((by, Landed::Aside));
        }
    }
    let yours = your_work_and_your_sheets(&drawing, &gone);
    let drawn: Vec<Rect> = drawing.model_space_entities().filter(|e| !gone.contains(&e.common().handle)).filter_map(covered).collect();
    let is_free = |spot: Rect| {
        let on_the_map = map.is_some_and(|map| around(map, spot) == map);
        let is_clear_of = |all: &[Rect]| !all.iter().any(|there| overlaps(with_air(spot, apart / 2.0), *there));
        !lands_on_something(spot, None, &sheets, map) && is_clear_of(&yours) && (on_the_map || is_clear_of(&drawn))
    };
    let in_the_way: Vec<Rect> = sheets.iter().copied().chain(map).chain(names).collect();
    let size = [now[2] - now[0], now[3] - now[1]];
    let way = nearest_way_out(now, &in_the_way, apart, is_free)
        .or_else(|| nearest_free_spot(&drawing, size, unit_factor, &gone).map(|[left, top]| [left - now[0], top - now[3]]));
    Ok(way.map_or((STAYS, Landed::OverSomething), |by| (by, Landed::Aside)))
}

enum OnItsSheet {
    Moves(XY),
    NoRoom,
    NotOnOne,
}

fn on_its_sheet(drawing: &CadDocument, gone: &HashSet<Handle>, stood: Rect, now: Rect, unit_factor: f64) -> OnItsSheet {
    let frames = frames(drawing);
    let Some(part) = part_of_a_sheet(&frames, stood) else { return OnItsSheet::NotOnOne };
    let map = bridge::site().map(|site| site.drawing_rect(unit_factor));
    let on_the_map = |spot: Rect| map.is_some_and(|map| around(map, spot) == map);
    let stood_on_the_map = on_the_map(stood);
    let counts = |e: &EntityType| !gone.contains(&e.common().handle) && !crate::tekenblad::is_a_frame(e) && !crate::tekenblad::is_a_coordinate_cross(e);
    let mut taken: Vec<Rect> = other_sheets(drawing, gone).into_iter().chain(frames.into_iter().filter(|frame| around(part, *frame) == part && *frame != part)).collect();
    if stood_on_the_map {
        taken.extend(your_work_and_your_sheets(drawing, gone));
    } else {
        taken.extend(map.into_iter().chain(drawing.model_space_entities().filter(|e| counts(e)).filter_map(covered)));
    }
    taken.retain(|there| overlaps(part, *there));
    let step = SheetColumn::APART_MM * scale(unit_factor);
    let apart = step / 2.0;
    let is_free = |[x, y]: &XY| {
        let spot = [now[0] + x, now[1] + y, now[2] + x, now[3] + y];
        let takes = with_air(spot, apart);
        around(part, takes) == part && (!stood_on_the_map || on_the_map(spot)) && !taken.iter().any(|there| overlaps(takes, *there))
    };
    let steps = |low: usize, high: usize| {
        let least = ((part[low] - now[low]) / step).floor() as i64;
        let most = ((part[high] - now[high]) / step).ceil() as i64;
        (least..=most).map(move |n| n as f64 * step)
    };
    let mut ways: Vec<XY> = steps(0, 2).flat_map(|x| steps(1, 3).map(move |y| [x, y])).collect();
    ways.sort_by(|a, b| a[0].hypot(a[1]).total_cmp(&b[0].hypot(b[1])));
    ways.into_iter().find(is_free).map_or(OnItsSheet::NoRoom, OnItsSheet::Moves)
}

fn nearest_way_out(from: Rect, in_the_way: &[Rect], gap: f64, is_free: impl Fn(Rect) -> bool) -> Option<XY> {
    let steps = |low: usize, high: usize| -> Vec<f64> {
        in_the_way.iter().flat_map(|there| [there[high] + gap - from[low], there[low] - gap - from[high]]).chain([0.0]).collect()
    };
    let down = steps(1, 3);
    let mut ways: Vec<XY> = steps(0, 2).into_iter().flat_map(|x| down.iter().map(move |y| [x, *y])).collect();
    ways.sort_by(|a, b| a[0].hypot(a[1]).total_cmp(&b[0].hypot(b[1])));
    ways.into_iter().find(|[x, y]| is_free([from[0] + x, from[1] + y, from[2] + x, from[3] + y]))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Landed {
    WhereAsked,
    Aside,
    OverSomething,
}

impl Landed {
    pub(crate) fn said(self) -> &'static str {
        match self {
            Landed::WhereAsked => "",
            Landed::Aside => tr(" Op die plek stond al iets. Daarom staat het op de dichtstbijzijnde vrije plek.", " Something stood in that place already, so it was put in the nearest free place."),
            Landed::OverSomething => tr(" De tabel is groter geworden en blijft op zijn plek staan. Hij ligt nu over iets anders heen of over de rand van het blad.", " The table takes more room now and stays in its place, so it runs across something else or across the edge of the sheet."),
        }
    }
}

pub(crate) fn free_spot(drawing: &CadDocument, size: XY, unit_factor: f64, stood: Option<Stood>) -> Option<(XY, Landed)> {
    let gone = stood.as_ref().map(|stood| stood.handles.clone()).unwrap_or_default();
    let Some([x, y]) = stood.map(|stood| stood.corner) else {
        return nearest_free_spot(drawing, size, unit_factor, &gone).map(|spot| (spot, Landed::WhereAsked));
    };
    let again = hanging_from([x, y], size);
    let on_the_column = SheetColumn::standing(unit_factor).is_some_and(|column| !column.leaves_clear(again));
    match beside_its_former_place(drawing, &gone, covered_by(drawing, &gone).unwrap_or(again), again, on_the_column, unit_factor) {
        Some((by, landed)) => Some(([x + by[0], y + by[1]], landed)),
        None => nearest_free_spot(drawing, size, unit_factor, &gone).map(|spot| (spot, Landed::Aside)),
    }
}

fn nearest_free_spot(drawing: &CadDocument, size: XY, unit_factor: f64, gone: &HashSet<Handle>) -> Option<XY> {
    let there: Vec<&EntityType> = drawing.model_space_entities().filter(|e| !gone.contains(&e.common().handle)).collect();
    let in_the_column = SheetColumn::standing(unit_factor).and_then(|column| {
        let taken: Vec<Rect> = there.iter().filter(|e| !crate::tekenblad::is_a_frame(e)).filter_map(|e| covered(e)).collect();
        column.free_spot(size, &taken)
    });
    if let Some(spot) = in_the_column {
        return Some([spot[0], spot[3]]);
    }
    let taken: Vec<Rect> = there.into_iter().filter_map(covered).collect();
    let area = bridge::site().map(|site| site.drawing_rect(unit_factor)).or_else(|| taken.iter().copied().reduce(around))?;
    let spot = free_spot_under(area, size, gap(unit_factor), &taken);
    Some([spot[0], spot[3]])
}

struct Standing {
    name: String,
    grows: bool,
    parts: Vec<EntityType>,
}

struct Move {
    name: String,
    parts: Vec<EntityType>,
    by: XY,
}

#[derive(Default)]
pub(crate) struct Way(Vec<Move>);

pub(crate) fn moved(parts: impl IntoIterator<Item = EntityType>, by: XY) -> Vec<EntityType> {
    parts.into_iter().map(|mut part| {
        part.as_entity_mut().translate(Vector3::new(by[0], by[1], 0.0));
        part
    }).collect()
}

fn shift(moves: Vec<Move>, label: &str) -> Result<Vec<String>, String> {
    let names = moves.iter().map(|sheet| sheet.name.clone()).collect();
    let went: HashMap<u64, XY> = moves.iter().flat_map(|sheet| sheet.parts.iter().map(|e| (e.common().handle.value(), sheet.by))).collect();
    let parts = moves.into_iter().flat_map(|Move { parts, by, .. }| moved(parts, by)).collect();
    bridge::entity_batches(parts, |batch| bridge::update_drawn(label, batch).map(drop))?;
    let (mut all, mut found_another_place) = (sheets(), false);
    for sheet in &mut all {
        let by = sheet.handles.iter().find_map(|handle| went.get(handle)).copied();
        if let (Some([x, y]), Some(place)) = (by, sheet.told_mut().and_then(|told| told.place.as_mut())) {
            place.corner = [place.corner[0] + x, place.corner[1] + y];
            found_another_place = true;
        }
    }
    if found_another_place {
        remember(&all)?;
    }
    Ok(names)
}

fn moves(standing: Vec<Standing>, drawn: &[EntityType], before: Rect, now: Rect, gap: f64) -> Vec<Move> {
    let mut covered_by_the_map: Vec<(Standing, Rect)> = standing.into_iter()
        .filter_map(|sheet| sheet.parts.iter().filter_map(covered).reduce(around).map(|covers| (sheet, covers)))
        .filter(|(_, covers)| gets_covered(*covers, before, now))
        .collect();
    covered_by_the_map.sort_by(|(a, a_covers), (b, b_covers)| a.grows.cmp(&b.grows).then(b_covers[3].total_cmp(&a_covers[3])));
    let leaving: HashSet<Handle> = covered_by_the_map.iter().flat_map(|(sheet, _)| &sheet.parts).map(|e| e.common().handle).collect();
    let mut taken: Vec<Rect> = drawn.iter().filter(|e| !leaving.contains(&e.common().handle)).filter_map(covered).collect();
    covered_by_the_map.into_iter().map(|(Standing { name, parts, .. }, from)| {
        let to = free_spot_under(now, [from[2] - from[0], from[3] - from[1]], gap, &taken);
        taken.push(to);
        Move { name, parts, by: [to[0] - from[0], to[1] - from[1]] }
    }).collect()
}

impl Way {
    pub(crate) fn out_of(before: Rect, now: Rect, unit_factor: f64) -> Result<Way, String> {
        let sheets = if around(before, now) == before { Vec::new() } else { sheets() };
        if sheets.is_empty() {
            return Ok(Way(Vec::new()));
        }
        let drawing = bridge::model_once_free().ok_or_else(|| tr("de tekening is nu niet te lezen", "the drawing cannot be read right now").to_owned())?;
        let drawn: Vec<EntityType> = drawing.model_space_entities().cloned().collect();
        let in_the_model = |sheet: &Sheet| {
            let holds = sheet.holds();
            drawn.iter().filter(|e| holds.contains(&e.common().handle)).cloned().collect()
        };
        let standing = sheets.iter().map(|sheet| Standing { name: sheet.name(), grows: sheet.grows(), parts: in_the_model(sheet) }).collect();
        Ok(Way(moves(standing, &drawn, before, now, gap(unit_factor))))
    }

    pub(crate) fn is_free(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn make(self, label: &str) -> Result<String, String> {
        let names = shift(self.0, label)?;
        Ok(tr_format!("Verplaatst tot onder je projectgebied, zodat de kaart er niet overheen komt: {}.", "Moved to below your project area, so that the map does not cover it: {}.", names.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_beside_the_old_area_moves_below_the_new_one_and_one_on_the_map_stays() {
        let line = |handle: u64, x: f64, y: f64| {
            let mut e = crate::emit::polylines(&[(vec![[x, y], [x + 40.0, y - 20.0]], false)], "0", 0.0, None).remove(0);
            e.common_mut().handle = Handle::from(handle);
            e
        };
        let sheets = [("below", line(1, 0.0, -10.0)), ("a little over the edge", line(2, 95.0, 60.0)), ("on the map", line(3, 20.0, 60.0))];
        let drawn: Vec<EntityType> = sheets.iter().map(|(_, e)| e.clone()).chain([line(4, -40.0, -90.0)]).collect();
        let standing = sheets.into_iter().map(|(name, e)| Standing { name: name.to_owned(), grows: false, parts: vec![e] }).collect();
        let moved = moves(standing, &drawn, [0.0, 0.0, 100.0, 100.0], [-50.0, -50.0, 150.0, 150.0], 5.0);
        let told: Vec<_> = moved.iter().map(|sheet| (sheet.name.as_str(), sheet.by)).collect();
        assert_eq!(told, [("a little over the edge", [-145.0, -115.0]), ("below", [-50.0, -105.0])]);
    }
}
