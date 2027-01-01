use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::Viewport;
use ocs_plugin_api::host::codec::objects::ObjectType;
use ocs_plugin_api::host::{DrawOrderPlacement, HostSettingValue};
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle, Vector3};

use super::front::{corners_on_the_ground, ground_under};
use super::picture::extent;
use super::{marks, Area, Fields, Layers, Page, SheetInfo, LEGEND_RISES, LEGEND_WIDTHS, PAPERS, SCALES, TITLE_H};
use crate::bridge;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::lang::tr;
use crate::nlcs::Status;

const WINDOW: &str = "TEKENBLAD_VIEWPORT";
const EDGE: &str = "TEKENBLAD_KADER_AFSNIJMARKERING";
const BOX: &str = "TEKENBLAD_DEELKADER";
const VIEW_OF_THE_MODEL: &str = "blad";
const SOURCES_BELOW: f64 = 11.0;
const TITLE: &str = "TEKENBLAD_TITELBLOK";
const TRANSPARENCY_OF_A_LAYOUT: &str = "PLOTTRANSPARENCY";

#[derive(Clone)]
pub struct Standing {
    pub name: String,
    pub page: Page,
    pub(super) space: Handle,
    pub(super) says_transparency: bool,
    window: Viewport,
    windows: Vec<Viewport>,
    pub(super) parts: Vec<EntityType>,
    copied: Vec<EntityType>,
}

pub fn in_the_drawing() -> Vec<Standing> {
    if bridge::may_name(WINDOW) || bridge::may_name(&format!("{VIEW_OF_THE_MODEL}={}", bridge::SHEET_GROUP)) { bridge::snapshot().map(|drawing| sheets(&drawing)).unwrap_or_default() } else { Vec::new() }
}

#[derive(Default)]
pub(super) struct Exchange {
    pub gone: Vec<Handle>,
    pub changed: Vec<EntityType>,
    pub added: Vec<EntityType>,
    pub beneath: Vec<Handle>,
}

impl Exchange {
    pub fn write(self, label: &str, space: Handle) -> Result<(), String> {
        let asked = self.gone.len();
        if bridge::remove_entities(label, &self.gone)? < asked {
            return Err(tr("Een deel van het blad is niet te vervangen. Staat een laag van het blad op slot?", "Part of the sheet cannot be replaced. Is a layer of the sheet locked?").into());
        }
        bridge::update_entities(label, self.changed)?;
        let mut added = self.added;
        added.iter_mut().for_each(|e| e.common_mut().owner_handle = space);
        if !added.is_empty() {
            let added = bridge::append_entities(label, None, added, &[])?;
            let laid = if self.beneath.is_empty() { Ok(()) } else { bridge::set_draw_order(added, DrawOrderPlacement::Under(self.beneath)) };
            if let Err(why) = laid {
                crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
            }
        }
        Ok(())
    }
}

fn raised_in(doc: &CadDocument, space: Handle) -> HashMap<Handle, Handle> {
    let tables = doc.objects.values().filter_map(|object| if let ObjectType::SortEntitiesTable(table) = object { Some(table) } else { None });
    tables.filter(|table| table.block_owner_handle == space).flat_map(|table| table.entries().map(|entry| (entry.entity_handle, entry.sort_handle))).collect()
}

fn sheets(doc: &CadDocument) -> Vec<Standing> {
    let mut layouts: Vec<_> = doc.objects.values().filter_map(|object| if let ObjectType::Layout(layout) = object { Some(layout) } else { None }).filter(|layout| !layout.name.eq_ignore_ascii_case("Model")).collect();
    layouts.sort_by_key(|layout| layout.tab_order);
    let of = |layout: &_| -> Option<Standing> {
        let ocs_plugin_api::host::codec::objects::Layout { name, handle, block_record, .. } = layout;
        let record = doc.block_records.iter().find(|record| record.handle == *block_record)?;
        let mut parts: Vec<EntityType> = record.entity_handles.iter().filter_map(|handle| doc.get_entity(*handle)).cloned().collect();
        let raised = raised_in(doc, *block_record);
        parts.sort_by_key(|e| raised.get(&e.common().handle).copied().unwrap_or(e.common().handle).value());
        let says_transparency = doc.object_xdata(*handle).is_some_and(|data| data.get_record(TRANSPARENCY_OF_A_LAYOUT).is_some());
        Standing::of(name, *block_record, says_transparency, parts)
    };
    layouts.into_iter().filter_map(|layout| of(layout)).collect()
}

pub(crate) fn rooms_on_the_ground(doc: &CadDocument) -> Vec<[f64; 4]> {
    sheets(doc).iter().filter(|sheet| !sheet.parts.iter().any(shows_the_sheet_in_the_model)).map(Standing::room_on_the_ground).collect()
}

fn height_of_the_legend(parts: &[EntityType], [x, y]: XY) -> usize {
    let is_as_high = |rise: f64| {
        let is_it = |e: &EntityType| extent(e).is_some_and(|[x0, y0, _, y1]| (x0 - x - 20.0).abs() < 1.0 && (y0 - y - 10.0).abs() < 1.0 && (y1 - y - 10.0 - TITLE_H - rise).abs() < 1.0);
        parts.iter().any(|e| e.common().layer.to_uppercase().contains(BOX) && is_it(e))
    };
    LEGEND_RISES.iter().rposition(|rise| *rise > 0.0 && is_as_high(*rise)).unwrap_or(0)
}

fn scale_through(window: &Viewport) -> Option<f64> {
    let unit = bridge::target()?.unit_factor;
    Some(window.view_height / window.height / unit * 1000.0)
}

fn page_on(edge: &EntityType, window: &Viewport, scale: f64, parts: &[EntityType]) -> Option<Page> {
    let [x0, y0, x1, y1] = extent(edge)?;
    let [w, h] = [x1 - x0, y1 - y0];
    let is = |a: f64, b: f64| (a - b).abs() < 1.0;
    let paper = PAPERS.iter().position(|(_, long, short)| is(w.max(h), *long) && is(w.min(h), *short))?;
    let is_the_map = |[left, low, _, high]: &[f64; 4]| is(left - x0, 20.0) && is(low - y0, 10.0) && is(y1 - high, 10.0);
    let frame = parts.iter().filter(|e| e.common().layer.to_uppercase().contains(BOX)).filter_map(extent).find(is_the_map);
    let end_of_the_map = frame.map_or(window.center.x + window.width / 2.0, |[_, _, right, _]| right);
    let beside_the_map = w - 10.0 - end_of_the_map;
    let legend = if h > w { height_of_the_legend(parts, [x0, y0]) } else { LEGEND_WIDTHS.iter().position(|width| is(*width, beside_the_map)).unwrap_or(0) };
    let off = |known: f64| (known / scale).ln().abs();
    let scale = (0..SCALES.len()).min_by(|a, b| off(SCALES[*a]).total_cmp(&off(SCALES[*b])))?;
    Some(Page { paper, scale, upright: h > w, legend })
}

pub fn around(site: &Site) -> Option<Standing> {
    let area = site.drawing_rect(bridge::target()?.unit_factor);
    let [w, s, e, n] = area;
    let [x, y] = [(w + e) / 2.0, (s + n) / 2.0];
    let shows_the_area = |sheet: &Standing| {
        let [west, south, east, north] = corners_on_the_ground(&sheet.window);
        west < x && x < east && south < y && y < north
    };
    let is_of_the_area = |sheet: &Standing| sheet.area().map_or_else(|| shows_the_area(sheet), |of| bridge::are_around_each_other(of, area));
    let in_front = bridge::variable("CTAB");
    let is_in_front = |sheet: &Standing| matches!(&in_front, Some(HostSettingValue::Text(name)) if sheet.name.eq_ignore_ascii_case(name));
    let scale = |sheet: &Standing| sheet.window.view_height / sheet.window.height;
    in_the_drawing().into_iter().rev().filter(is_of_the_area).min_by(|a, b| is_in_front(b).cmp(&is_in_front(a)).then(scale(a).total_cmp(&scale(b))))
}

pub(super) fn show_what_hid_for_a_neighbour(label: &str) -> Result<(), String> {
    let mut changed = Vec::new();
    for sheet in in_the_drawing() {
        let hides = |e: &&EntityType| !marks::hidden_for_a_neighbour(e.common()).is_empty();
        let windows: Vec<&EntityType> = sheet.parts.iter().filter(hides).collect();
        let Some(area) = sheet.area().filter(|_| !windows.is_empty()) else { continue };
        let beside = bridge::layers_of_the_sheets_beside(area)?;
        let still_hidden = Layers::read(None)?.frozen(|layer| beside.contains(&layer.to_uppercase()));
        changed.extend(windows.into_iter().filter_map(|window| marks::without_the_neighbour(window, |layer| still_hidden.contains(layer))));
    }
    if !changed.is_empty() {
        bridge::update_entities(label, changed)?;
    }
    Ok(())
}

impl Standing {
    fn room_on_the_ground(&self) -> [f64; 4] {
        let Fields { map, free, .. } = self.page.fields();
        let [west, south] = ground_under(&self.window, [map.x0, map.y0]);
        let k = self.window.view_height / self.window.height;
        let widest = free.into_iter().max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height()))).unwrap_or(map);
        [west + (widest.x0 - map.x0) * k, south + (widest.y0 - map.y0) * k, west + (widest.x1 - map.x0) * k, south + (widest.y1 - map.y0) * k]
    }

    fn area(&self) -> Option<[f64; 4]> {
        self.parts.iter().filter(|e| matches!(e, EntityType::Viewport(_))).find_map(|window| crate::object_data::value(window, marks::AREA).and_then(bridge::corners_read))
    }

    fn edge_of_the_map(&self) -> Option<[f64; 4]> {
        let is_the_map = |e: &&EntityType| crate::object_data::value(e, marks::AREA).is_some();
        let windows = || self.parts.iter().filter(|e| matches!(e, EntityType::Viewport(_)));
        let window = windows().find(is_the_map).or_else(|| windows().find(|e| e.common().handle == self.window.common.handle))?;
        let (then, now) = marks::placed(window).zip(marks::place(window))?;
        let [x, y, width, height] = now;
        (!marks::near(then, now)).then_some([x - width / 2.0, y - height / 2.0, x + width / 2.0, y + height / 2.0])
    }

    fn is_laid_out_as(&self, page: Page) -> bool {
        marks::near(self.page.fields().map.rect(), page.fields().map.rect())
    }

    pub(super) fn edge_by_hand(&self, page: Page) -> Option<[f64; 4]> {
        self.edge_of_the_map().filter(|_| self.is_laid_out_as(page))
    }

    pub(super) fn loses_its_edge(&self, page: Page) -> bool {
        self.edge_of_the_map().is_some() && !self.is_laid_out_as(page)
    }

    pub fn holds(&self, [w, s, e, n]: [f64; 4]) -> bool {
        let [west, south, east, north] = corners_on_the_ground(&self.window);
        west <= w && south <= s && east >= e && north >= n
    }

    pub fn page_for(&self, site: &Site) -> Page {
        if self.page.holds(site) { self.page } else { Page::usual(site, self.page.scale()) }
    }

    fn of(name: &str, space: Handle, says_transparency: bool, mut parts: Vec<EntityType>) -> Option<Standing> {
        let on = |e: &EntityType, layer: &str| e.common().layer.to_uppercase().contains(layer);
        if parts.iter().any(|e| crate::object_data::value(e, "bladen").is_some()) {
            return None;
        }
        let copied = marks::taken_from_copies(&mut parts);
        let windows: Vec<Viewport> = parts.iter().filter(|e| marks::is_ours(e) && on(e, WINDOW) || shows_the_sheet_in_the_model(e)).filter_map(|e| if let EntityType::Viewport(window) = e { Some((**window).clone()) } else { None }).filter(|window| window.height > 0.0 && window.view_height > 0.0).collect();
        let window = windows.iter().max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))?.clone();
        let scale = scale_through(&window)?;
        let edge = parts.iter().find(|e| marks::is_ours(e) && on(e, EDGE)).or_else(|| parts.iter().find(|e| shows_the_sheet_in_the_model(e)))?;
        let page = page_on(edge, &window, scale, &parts)?;
        Some(Standing { name: name.to_owned(), page, space, says_transparency, window, windows, parts, copied })
    }

    pub(super) fn unseen_layers(&self, layers: &Layers) -> HashSet<String> {
        layers.names_of(|handle| self.windows.iter().all(|window| window.frozen_layers.contains(handle) && !marks::hidden_for_a_neighbour(&window.common).contains(handle)))
    }

    pub(super) fn typed_names(&self) -> HashMap<String, String> {
        marks::typed_names(&self.parts)
    }

    pub fn info(&self) -> Option<SheetInfo> {
        let mut cells = Some(marks::cells(&self.parts)).filter(|cells| !cells.is_empty())?;
        let mut cell = |key: &str| cells.remove(key).unwrap_or_default();
        let is_ours = |said: &str| [Status::B, Status::N, Status::T, Status::V].map(Status::label).contains(&said);
        Some(SheetInfo {
            project: cell("project"),
            client: cell("client"),
            subject: cell("subject"),
            number: cell("number"),
            revision: cell("revision"),
            office: cell("office"),
            drawn_by: cell("drawn_by"),
            checked_by: cell("checked_by"),
            stage: Some(cell("status")).filter(|said| !is_ours(said)).unwrap_or_default(),
            ..SheetInfo::default()
        })
    }

    fn drawn_over_it_by_the_user(&self) -> Vec<Handle> {
        let is_ours = |e: &EntityType| marks::is_ours(e) || shows_the_sheet_in_the_model(e);
        self.parts.iter().skip_while(|e| !is_ours(e)).filter(|e| !is_ours(e)).map(|e| e.common().handle).collect()
    }

    pub(super) fn exchanged_for(&self, new: Vec<EntityType>, page: Page) -> Exchange {
        let mut exchange = self.exchange_of_ours(new, page);
        exchange.changed.extend(self.copied.iter().cloned());
        Exchange { beneath: self.drawn_over_it_by_the_user(), ..exchange }
    }

    fn exchange_of_ours(&self, mut new: Vec<EntityType>, page: Page) -> Exchange {
        let ours: Vec<&EntityType> = self.parts.iter().filter(|e| marks::is_ours(e)).collect();
        let is_a_frame = |e: &&EntityType| e.common().layer.to_uppercase().contains(BOX);
        let frames_stay = new.iter().filter(is_a_frame).all(|new| ours.iter().any(|old| marks::takes_the_place_of(new, old)));
        let [title, new_title] = [self.page, page].map(|page| page.fields().title);
        let sources_are_typed = ours.iter().any(|e| is_a_source_line(e, &title) && marks::is_retyped(e));
        if sources_are_typed {
            new.retain(|e| !is_a_source_line(e, &new_title));
        }
        let ours: Vec<&EntityType> = ours.into_iter().filter(|e| !(sources_are_typed && frames_stay && is_a_source_line(e, &title))).collect();
        if frames_stay {
            return exchange(&ours, new);
        }
        let goes_along = |e: &EntityType| sources_are_typed && is_a_source_line(e, &title) || is_by_hand(e) && is_of_the_title(e);
        let mut along: Vec<EntityType> = ours.iter().filter(|e| goes_along(e)).map(|e| marks::moved(e, [new_title.x0 - title.x0, new_title.y0 - title.y0])).collect();
        for kept in &mut along {
            if let Some(at) = new.iter().position(|new| marks::takes_the_place_of(new, kept)) {
                let new = new.remove(at);
                if !marks::is_retyped(kept) {
                    marks::say_the_same(kept, &new);
                }
            }
        }
        new.retain(|new| !ours.iter().any(|old| is_by_hand(old) && !goes_along(old) && marks::takes_the_place_of(new, old)));
        new.extend(along);
        let views_of_the_model = self.parts.iter().filter(|e| shows_the_sheet_in_the_model(e));
        let gone = ours.into_iter().filter(|e| goes_along(e) || !is_by_hand(e)).chain(views_of_the_model).map(|e| e.common().handle).collect();
        Exchange { gone, added: new, ..Exchange::default() }
    }
}

fn shows_the_sheet_in_the_model(e: &EntityType) -> bool {
    matches!(e, EntityType::Viewport(_)) && crate::object_data::value(e, VIEW_OF_THE_MODEL) == Some(bridge::SHEET_GROUP)
}

fn is_by_hand(e: &EntityType) -> bool {
    marks::is_ours(e) && !matches!(e, EntityType::Viewport(_)) && !marks::is_of_the_legend(e) && (!marks::is_where_we_put_it(e) || marks::is_retyped(e) && !marks::has_a_cell_we_fill_in(e))
}

fn is_of_the_title(e: &EntityType) -> bool {
    e.common().layer.to_uppercase().contains(TITLE)
}

fn is_a_source_line(e: &EntityType, title: &Area) -> bool {
    is_of_the_title(e) && marks::words(e).is_some() && marks::placed(e).is_some_and(|at| at[1] < title.y0 + SOURCES_BELOW)
}

fn is_white(e: &EntityType) -> bool {
    matches!(e.common().color, Color::Rgb { r: 255, g: 255, b: 255 })
}

fn exchange(old: &[&EntityType], new: Vec<EntityType>) -> Exchange {
    let mut added: Vec<Option<EntityType>> = new.into_iter().map(Some).collect();
    let (mut gone, mut changed) = (Vec::new(), Vec::new());
    let mut left: Vec<&EntityType> = Vec::new();
    let in_its_place = |old: &EntityType, mut new: EntityType| {
        new.common_mut().handle = old.common().handle;
        new.common_mut().owner_handle = old.common().owner_handle;
        new
    };
    let moved_together = marks::moved_together(old.iter().filter(|e| marks::is_of_the_legend(e)).copied());
    for part in old {
        let at = added.iter().position(|new| new.as_ref().is_some_and(|new| marks::takes_the_place_of(new, part)));
        let is_legend = marks::is_of_the_legend(part);
        let by_hand = is_by_hand(part);
        match (at.and_then(|at| added[at].take()), by_hand) {
            (Some(new), true) => {
                if !marks::is_retyped(part) {
                    let mut kept = (*part).clone();
                    marks::say_the_same(&mut kept, &new);
                    changed.extend(Some(kept).filter(|kept| kept != *part));
                }
            }
            (None, true) => {}
            (Some(new), false) => {
                let new = in_its_place(part, shifted(new, moved_together.filter(|_| is_legend)));
                changed.extend(Some(new).filter(|new| !marks::is_ours(part) || marks::drawn_as(new) != marks::drawn_as(part) || marks::is_retyped(part)));
            }
            (None, false) => left.push(part),
        }
    }
    let (mut white, coloured): (Vec<&EntityType>, Vec<&EntityType>) = left.into_iter().partition(|e| is_white(e));
    for new in added.iter_mut().filter(|new| new.as_ref().is_some_and(is_white)) {
        if let Some(at) = white.iter().position(|old| old.common().layer == new.as_ref().map_or("", |new| &new.common().layer)) {
            changed.extend(new.take().map(|new| in_its_place(white.remove(at), new)));
        }
    }
    gone.extend(white.into_iter().chain(coloured).map(|e| e.common().handle));
    let added = added.into_iter().flatten().map(|new| if marks::is_of_the_legend(&new) { shifted(new, moved_together) } else { new }).collect();
    Exchange { gone, changed, added, ..Exchange::default() }
}

fn shifted(mut e: EntityType, by: Option<XY>) -> EntityType {
    if let Some([x, y]) = by.filter(|by| by.iter().any(|by| by.abs() > 1e-6)) {
        e.as_entity_mut().translate(Vector3::new(x, y, 0.0));
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::basisdata::NlcsOptions;
    use crate::nlcs::{self, Element};
    use crate::tekenblad::test_drawing::{drawing, in_drawing};
    use crate::tekenblad::{as_drawn, legend, title_block, Pictures, Sheet};

    const PAGE: Page = Page { paper: 0, scale: 5, upright: false, legend: 0 };

    fn sheet_with(info: &SheetInfo, kerb: Color) -> Vec<EntityType> {
        let fields = PAGE.fields();
        let [w, h] = PAGE.size();
        let mut sheet = Sheet { origin: [0.0, 0.0], k: 1.0, out: Vec::new(), status: nlcs::Status::B, discipline: "XX".into() };
        sheet.rect("TEKENBLAD_KADER_AFSNIJMARKERING", 0.0, 0.0, w, h);
        title_block(&mut sheet, fields.title.x0, fields.title.x1, info, &NlcsOptions::default(), "A3", "EPSG:28992", "");
        let spec = nlcs::layer(nlcs::object_by_name("VH", "KANTOPSLUITING_TROTTOIRBAND_180X200").unwrap(), nlcs::Status::B, "XX", Element::G);
        let mut layer = as_drawn(spec, None);
        layer.color = kerb;
        legend(&mut sheet, &[layer], &Pictures::default(), fields.legend.x0, fields.legend.x1, fields.legend.y0, fields.legend.y1);
        let map = fields.map;
        let view = sheet.spec("TEKENBLAD_VIEWPORT", Element::G);
        let window = crate::emit::viewport(map.middle(), [map.width(), map.height()], [500.0, 500.0], map.height(), 0.0, &view.name, &bridge::object_data([]));
        sheet.put(view, vec![window]);
        let mut parts: Vec<EntityType> = sheet.out.into_iter().flat_map(|(_, parts)| parts).collect();
        parts.iter_mut().for_each(marks::seal);
        parts
    }

    fn standing(parts: &[EntityType]) -> Standing {
        in_drawing(9_120, drawing(&[]), || Standing::of("Situation", Handle::new(7), true, parts.to_vec())).0.expect("a sheet of ours")
    }

    fn renewed(parts: &[EntityType], new: Vec<EntityType>) -> Vec<EntityType> {
        written(parts, standing(parts).exchanged_for(new, PAGE))
    }

    fn written(parts: &[EntityType], Exchange { gone, changed, added, .. }: Exchange) -> Vec<EntityType> {
        let kept = parts.iter().filter(|e| !gone.contains(&e.common().handle));
        let now = |e: &EntityType| changed.iter().find(|new| new.common().handle == e.common().handle).unwrap_or(e).clone();
        kept.map(now).chain(added).enumerate().map(|(at, mut e)| {
            e.common_mut().handle = Handle::new(1_000 + at as u64);
            e
        }).collect()
    }

    fn text<'a>(parts: &'a mut [EntityType], says: &str) -> &'a mut ocs_plugin_api::host::codec::entities::Text {
        parts.iter_mut().find_map(|e| if let EntityType::Text(text) = e { Some(text).filter(|text| text.value == says) } else { None }).unwrap_or_else(|| panic!("{says} is on the sheet"))
    }

    #[test]
    fn a_sheet_that_is_made_again_keeps_what_the_user_put_on_it() {
        let info = |subject: &str, stage: &str| SheetInfo { subject: subject.into(), stage: stage.into(), number: "7".into(), sources: "Survey".into(), office: "Office".into(), ..SheetInfo::default() };
        let mut parts = renewed(&sheet_with(&info("Before", "Draft"), Color::Index(6)), sheet_with(&info("Before", "Draft"), Color::Index(6)));
        let made = parts.len();
        text(&mut parts, "Draft").value = "Definitive".into();
        text(&mut parts, "7").insertion_point.x += 3.0;
        text(&mut parts, "7").alignment_point.iter_mut().for_each(|at| at.x += 3.0);
        let moved_to = crate::emit::text_anchor(text(&mut parts, "7"));
        let mut note = crate::emit::text([200.0, 200.0], "Mind the cable", 2.5, 0.0, "NOTES", None);
        note.common_mut().handle = Handle::new(9_000);
        parts.push(note);

        let cells = marks::cells(&parts);
        assert_eq!(cells["status"], "Definitive");
        assert_eq!(cells["number"], "7");
        let after = || sheet_with(&info("After", &cells["status"]), Color::Index(1));
        let mut now = renewed(&parts, after());
        assert_eq!(now.len(), made + 1);
        for says in ["Definitive", "After", "Mind the cable"] {
            text(&mut now, says);
        }
        assert_eq!(crate::emit::text_anchor(text(&mut now, "7")), moved_to);
        assert!(!now.iter().any(|e| matches!(e, EntityType::Text(text) if text.value == "Before" || text.value == "Draft")));
        assert!(now.iter().any(|e| marks::is_of_the_legend(e) && e.common().color == Color::Index(1)));
        assert!(!now.iter().any(|e| e.common().color == Color::Index(6)));
        let again = standing(&now).exchanged_for(after(), PAGE);
        assert!(again.gone.is_empty() && again.changed.is_empty() && again.added.is_empty(), "a sheet that is up to date stays as it is");
    }
}
