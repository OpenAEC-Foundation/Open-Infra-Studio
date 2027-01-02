use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::tables::{Layer, Table};
use ocs_plugin_api::host::codec::types::Matrix3;
use ocs_plugin_api::host::codec::entities::{ExtendedEntityData, ViewportRenderMode};
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle, LineWeight, LwPolyline, Text, Vector2, Vector3};
use ocs_plugin_api::host::{LayerConfig, TableOperation, XDataValue};
use ocs_plugin_api::ipc::protocol::PluginRequest;

use crate::basisdata::NlcsOptions;
use crate::beside::Beside;
use crate::bridge;
use crate::emit;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::lang::tr_format;
use crate::nlcs::{self, Element, LayerSpec};

pub(crate) mod beside;
pub(crate) mod front;
mod marks;
mod picture;
pub(crate) mod standing;

use beside::is_in_the_way;
use picture::Pictures;
use standing::Standing;

#[derive(Clone, Debug)]
pub struct SheetInfo {
    pub project: String,
    pub subject: String,
    pub office: String,
    pub drawn_by: String,
    pub client: String,
    pub number: String,
    pub date: String,
    pub sources: String,
    pub status: Option<nlcs::Status>,
    pub stage: String,
    pub revision: String,
    pub checked_by: String,
    pub heights: String,
    pub has_layers_of_its_own: bool,
}

impl Default for SheetInfo {
    fn default() -> Self {
        Self {
            project: String::new(),
            subject: String::new(),
            office: String::new(),
            drawn_by: "Open Infra".into(),
            client: String::new(),
            number: String::new(),
            date: today(),
            sources: String::new(),
            status: None,
            stage: String::new(),
            revision: String::new(),
            checked_by: String::new(),
            heights: String::new(),
            has_layers_of_its_own: false,
        }
    }
}

impl SheetInfo {
    pub fn usual_subject() -> &'static str {
        crate::lang::tr("Situatie bestaand", "Existing situation")
    }

    fn on_the_sheet(cells: &[OldCell; 4]) -> Self {
        let [project, subject, drawn_by, number] = cells.each_ref().map(|cell| cell.said.clone());
        Self { project, subject, drawn_by, number, ..Self::default() }
    }

    fn taken_over_from(&self, cells: &[OldCell; 4]) -> Vec<Handle> {
        let says = [&self.project, &self.subject, &self.drawn_by, &self.number];
        cells.iter().zip(says).filter(|(cell, says)| !cell.said.is_empty() && cell.said == **says).flat_map(|(cell, _)| cell.texts.clone()).collect()
    }

    fn or(self, before: Self) -> Self {
        let first = |new: String, before: String| if new.is_empty() { before } else { new };
        let is_the_usual_name = self.drawn_by == Self::default().drawn_by && !before.drawn_by.is_empty();
        Self {
            project: first(self.project, before.project),
            subject: first(self.subject, before.subject),
            office: first(self.office, before.office),
            drawn_by: if is_the_usual_name { before.drawn_by } else { self.drawn_by },
            client: first(self.client, before.client),
            number: first(self.number, before.number),
            stage: first(self.stage, before.stage),
            revision: first(self.revision, before.revision),
            checked_by: first(self.checked_by, before.checked_by),
            ..self
        }
    }

    fn status_in_words(&self) -> &str {
        if self.stage.is_empty() { self.status.map_or("", nlcs::Status::label) } else { &self.stage }
    }
}

struct OldCell {
    said: String,
    texts: Vec<Handle>,
}

fn cells_of_the_old_sheet(parts: &[EntityType], place: &str) -> [OldCell; 4] {
    let texts: Vec<(XY, &Text)> = parts.iter().filter_map(|e| if let EntityType::Text(text) = e { let text: &Text = text; Some((xy(emit::text_anchor(text)), text)) } else { None }).collect();
    let below = |label: [&str; 2], cell: f64, between: &str, usual: &[&str]| -> OldCell {
        let named = texts.iter().filter(|(_, text)| label.contains(&text.value.as_str())).min_by(|a, b| a.1.height.total_cmp(&b.1.height));
        let is_in_the_cell = |at: &XY| named.is_some_and(|([x, top], named)| {
            let mm = named.height / SMALL_TEXT;
            (at[0] - x).abs() < 0.1 * mm && at[1] < *top && at[1] > top - (cell - BELOW_THE_LINE) * mm
        });
        let mut lines: Vec<&(XY, &Text)> = texts.iter().filter(|(at, _)| is_in_the_cell(at)).collect();
        lines.sort_by(|a, b| b.0[1].total_cmp(&a.0[1]));
        let said = lines.iter().map(|(_, text)| text.value.as_str()).collect::<Vec<_>>().join(between);
        let is_filled_in = said != "—" && !usual.contains(&said.as_str());
        OldCell { said: if is_filled_in { said } else { String::new() }, texts: lines.iter().map(|(_, text)| text.common.handle).collect() }
    };
    [
        below(["project", "project"], 16.0, " ", &[place]),
        below(["onderwerp", "subject"], 16.0, " ", &["Situatie bestaand", "Existing situation"]),
        below(["getekend", "drawn by"], 12.0, "", &[]),
        below(["tekeningnummer", "drawing number"], 12.0, "", &[]),
    ]
}

fn today() -> String {
    chrono::Local::now().format("%d-%m-%Y").to_string()
}

const PAPERS: &[(&str, f64, f64)] = &[("A3", 420.0, 297.0), ("A2", 594.0, 420.0), ("A1", 841.0, 594.0), ("A0", 1189.0, 841.0)];
const STRIP: f64 = 185.0;
const LEGEND_WIDTHS: [f64; 3] = [85.0, 130.0, STRIP];
const LEGEND_RISES: [f64; 6] = [0.0, 30.0, 60.0, 90.0, 120.0, 150.0];
const CLEAR_OF_THE_EDGE: f64 = 5.0;
const TITLE_H: f64 = 88.0;
const FRAME_LINE: f64 = 0.3;
const NLCS: &str = "NLCS 5.02";
const NO_DISCIPLINE: &str = "XX";
const IN_THE_MODEL: &str = "Tekenblad";

const DETAILED: f64 = 1000.0;
const WELL_FILLED: f64 = 1.0 / 3.0;
const WELL_REACHED: f64 = 2.0 / 3.0;
pub const SCALES: [f64; 13] = [50.0, 100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 2500.0, 5000.0, 10000.0, 25000.0, 50000.0, 100000.0];

#[derive(Clone, Copy, Debug)]
pub struct Page {
    pub paper: usize,
    pub scale: usize,
    pub upright: bool,
    pub(crate) legend: usize,
}

impl Page {
    pub fn around(site: &Site) -> Page {
        let pages: Vec<Page> = (0..PAPERS.len()).filter_map(|paper| Page::best_way_up(paper, site)).collect();
        let is_filled = |page: &&Page| page.filled_by(site) >= WELL_FILLED || page.reach_of(site) >= WELL_REACHED;
        let is_handy = |page: &&Page| page.scale() <= DETAILED && page.paper < PAPERS.len() - 1;
        let well_filled = pages.iter().filter(is_filled);
        let fullest = || pages.iter().max_by(|a, b| a.filled_by(site).total_cmp(&b.filled_by(site)));
        well_filled.clone().find(is_handy).or_else(|| well_filled.clone().next()).or_else(fullest).copied().unwrap_or(Page::lying(PAPERS.len() - 1, SCALES.len() - 1))
    }

    pub fn is_the_same_paper_as(self, other: &Page) -> bool {
        (self.paper, self.scale, self.upright) == (other.paper, other.scale, other.upright)
    }

    fn best_way_up(paper: usize, site: &Site) -> Option<Page> {
        let fitting = Page::either_way_up(paper, 0).into_iter().filter_map(|page| Some(Page { scale: page.scale_that_fits(site)?, ..page }));
        fitting.min_by(|a, b| a.scale.cmp(&b.scale).then(a.reach_of(site).total_cmp(&b.reach_of(site))))
    }

    fn shares_of(self, site: &Site) -> [f64; 2] {
        let [w, h] = site.drawing_size_in_metres();
        let [shown_w, shown_h] = self.in_metres(self.fields().map);
        [w / shown_w, h / shown_h]
    }

    fn reach_of(self, site: &Site) -> f64 {
        self.shares_of(site).into_iter().fold(0.0, f64::max)
    }

    fn filled_by(self, site: &Site) -> f64 {
        self.shares_of(site).into_iter().product()
    }

    fn either_way_up(paper: usize, scale: usize) -> [Page; 2] {
        [false, true].map(|upright| Page { upright, ..Page::lying(paper, scale) })
    }

    fn lying(paper: usize, scale: usize) -> Page {
        Page { paper, scale, upright: false, legend: 0 }
    }

    pub fn at_scale(site: &Site, scale: f64) -> Page {
        let scale = SCALES.iter().position(|known| *known >= scale).unwrap_or(SCALES.len() - 1);
        let mut pages = (0..PAPERS.len()).flat_map(|paper| Page::either_way_up(paper, scale));
        pages.find(|page| page.holds(site)).unwrap_or(Page::lying(PAPERS.len() - 1, scale))
    }

    pub fn usual(site: &Site, scale: f64) -> Page {
        Some(Page::at_scale(site, scale)).filter(|page| page.holds(site)).unwrap_or_else(|| Page::around(site))
    }

    pub fn paper(self) -> &'static str {
        PAPERS[self.paper].0
    }

    pub fn named(self) -> String {
        let way_up = if self.upright { crate::lang::tr("staand", "portrait") } else { crate::lang::tr("liggend", "landscape") };
        format!("{} {way_up}", self.paper())
    }

    fn size(self) -> [f64; 2] {
        let (_, long, short) = PAPERS[self.paper];
        if self.upright { [short, long] } else { [long, short] }
    }

    fn fields(self) -> Fields {
        let [w, h] = self.size();
        let (left, bottom, right, top) = (20.0, 10.0, w - 10.0, h - 10.0);
        let (beside, above) = (right - STRIP, bottom + TITLE_H);
        let title = Area { x0: beside, y0: bottom, x1: right, y1: above };
        if self.upright {
            let map = Area { x0: left, y0: above, x1: right, y1: top };
            let over_the_map = Area { x0: left, y0: bottom, x1: beside, y1: above + LEGEND_RISES[self.legend] };
            let legend = Area { x0: 25.0, y0: 15.0, x1: beside - 5.0, y1: over_the_map.y1 - 5.0 };
            return Fields { map, title, legend, over_the_map, free: map.beside(&over_the_map).collect() };
        }
        let side = right - LEGEND_WIDTHS[self.legend];
        Fields {
            map: Area { x0: left, y0: bottom, x1: side, y1: top },
            title,
            over_the_map: title,
            legend: Area { x0: side + 5.0, y0: above + 5.0, x1: right - 5.0, y1: top - 5.0 },
            free: vec![Area { x0: left, y0: above, x1: side, y1: top }, Area { x0: left, y0: bottom, x1: beside, y1: top }],
        }
    }

    fn room_for(self, [w, h]: [f64; 2]) -> Area {
        let taken = |area: &Area| (w / area.width()).max(h / area.height());
        self.fields().free.into_iter().min_by(|a, b| taken(a).total_cmp(&taken(b))).expect("a sheet has a map")
    }

    fn middle_on_paper(self, site: &Site) -> XY {
        let size = site.drawing_size_in_metres();
        let clear = size.map(|metres| metres * 1000.0 / self.scale() + 2.0 * CLEAR_OF_THE_EDGE);
        self.spot_in(self.fields().free, clear).unwrap_or_else(|| self.room_for(size).middle())
    }

    fn spot_in(self, rooms: Vec<Area>, [w, h]: [f64; 2]) -> Option<XY> {
        let wished = self.fields().map.middle();
        let away = |at: &XY| (at[0] - wished[0]).hypot(at[1] - wished[1]);
        let holding = rooms.into_iter().filter(|room| w <= room.width() && h <= room.height());
        let closest = holding.map(|room| [wished[0].clamp(room.x0 + w / 2.0, room.x1 - w / 2.0), wished[1].clamp(room.y0 + h / 2.0, room.y1 - h / 2.0)]);
        closest.min_by(|a, b| away(a).total_cmp(&away(b)))
    }

    fn north_arrow_in(map: &Area) -> XY {
        [map.x1 - 18.0, map.y1 - 26.0]
    }

    fn around_the_north_arrow(map: &Area) -> [f64; 4] {
        let ([x, y], [left, down, right, up]) = (Self::north_arrow_in(map), NORTH_ARROW);
        [x + left, y + down, x + right, y + up]
    }

    fn left_of_the_scale_bar(self) -> f64 {
        let Fields { map, over_the_map, .. } = self.fields();
        if over_the_map.holds(map.x0 + 10.0, map.y0 + SCALE_BAR_UP, 0.0) { over_the_map.x1 } else { map.x0 }
    }

    fn draw_the_scale_bar(self, s: &mut Sheet, scale: f64) {
        scale_bar(s, self.left_of_the_scale_bar() + 10.0, self.fields().map.y0 + SCALE_BAR_UP, scale);
    }

    fn in_metres(self, room: Area) -> [f64; 2] {
        [room.width(), room.height()].map(|mm| mm * self.scale() / 1000.0)
    }

    fn with_a_larger_legend(self, site: &Site) -> Option<Page> {
        let larger = Page { legend: self.legend + 1, ..self };
        let is_there = larger.legend < if self.upright { LEGEND_RISES.len() } else { LEGEND_WIDTHS.len() };
        (is_there && (larger.holds(site) || !self.holds(site))).then_some(larger)
    }

    fn on_larger_paper(self, site: &Site) -> impl Iterator<Item = Page> + '_ {
        let is_enough = move |page: &Page| page.holds(site) || !self.holds(site);
        let both_ways_up = move |paper: usize| [self.upright, !self.upright].map(|upright| Page { paper, upright, legend: 0, ..self });
        (self.paper..PAPERS.len()).flat_map(both_ways_up).filter(move |page| !page.is_the_same_paper_as(&self)).filter(is_enough)
    }

    pub fn scale(self) -> f64 {
        SCALES[self.scale]
    }

    pub fn holds(self, site: &Site) -> bool {
        let [w, h] = site.drawing_size_in_metres();
        let [shown_w, shown_h] = self.in_metres(self.room_for([w, h]));
        w <= shown_w && h <= shown_h
    }

    pub fn scale_that_fits(self, site: &Site) -> Option<usize> {
        (0..SCALES.len()).find(|scale| Page { scale: *scale, ..self }.holds(site))
    }

    pub fn leaves_out(self, site: &Site) -> Option<String> {
        if self.holds(site) {
            return None;
        }
        let [width, height] = self.in_metres(self.room_for(site.drawing_size_in_metres()));
        let shown = tr_format!("Op het blad past {width:.0} × {height:.0} m, uit het midden van je gebied.", "The sheet holds {width:.0} × {height:.0} m, from the middle of your area.");
        Some(match self.scale_that_fits(site) {
            Some(scale) => format!("{shown} {}", tr_format!("Het hele gebied past op 1:{}.", "The whole area fits at 1:{}.", SCALES[scale])),
            None => shown,
        })
    }
}

#[derive(Clone, Copy)]
struct Area {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Area {
    fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    fn height(&self) -> f64 {
        self.y1 - self.y0
    }

    fn middle(&self) -> XY {
        [(self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0]
    }

    fn holds(&self, x: f64, y: f64, margin: f64) -> bool {
        x > self.x0 - margin && x < self.x1 + margin && y > self.y0 - margin && y < self.y1 + margin
    }

    fn beside(self, cover: &Area) -> impl Iterator<Item = Area> {
        let is_covered = cover.x0 < self.x1 && cover.x1 > self.x0 && cover.y0 < self.y1 && cover.y1 > self.y0;
        let above = Area { y0: if is_covered { cover.y1 } else { self.y0 }, ..self };
        let to_the_sides = [Area { x1: self.x1.min(cover.x0), ..self }, Area { x0: self.x0.max(cover.x1), ..self }];
        std::iter::once(above).chain(to_the_sides.into_iter().filter(move |_| is_covered)).filter(|area| area.width() > 0.0 && area.height() > 0.0)
    }

    fn within(&self, [x0, y0, x1, y1]: [f64; 4]) -> Option<Area> {
        let cut = Area { x0: self.x0.max(x0), y0: self.y0.max(y0), x1: self.x1.min(x1), y1: self.y1.min(y1) };
        (cut.width() > 0.0 && cut.height() > 0.0).then_some(cut)
    }
}

struct Fields {
    map: Area,
    title: Area,
    legend: Area,
    over_the_map: Area,
    free: Vec<Area>,
}

struct Ground {
    origin: XY,
    k: f64,
}

impl Ground {
    fn under(middle: XY, [x, y]: XY, scale: f64, f: f64) -> Ground {
        let k = scale / 1000.0 * f;
        Ground { origin: [x - middle[0] * k, y - middle[1] * k], k }
    }

    fn on_paper(&self, [x0, y0, x1, y1]: [f64; 4]) -> [f64; 4] {
        [(x0 - self.origin[0]) / self.k, (y0 - self.origin[1]) / self.k, (x1 - self.origin[0]) / self.k, (y1 - self.origin[1]) / self.k]
    }

    fn at(&self, x: f64, y: f64) -> XY {
        [self.origin[0] + x * self.k, self.origin[1] + y * self.k]
    }

    fn window(&self, ma: &Area) -> Window {
        [self.at(ma.x0, ma.y0), self.at(ma.x1, ma.y0), self.at(ma.x1, ma.y1), self.at(ma.x0, ma.y1)]
    }
}

pub(crate) fn is_a_frame(e: &EntityType) -> bool {
    let layer = &e.common().layer;
    layer.contains("TEKENBLAD_KADER") || layer.contains("TEKENBLAD_DEELKADER")
}

pub(crate) fn is_a_coordinate_cross(e: &EntityType) -> bool {
    e.common().layer.contains("COORDINAATPUNT") && !matches!(e, EntityType::Text(_))
}

struct Sheet {
    origin: XY,
    k: f64,
    out: Vec<(LayerSpec, Vec<EntityType>)>,
    status: nlcs::Status,
    discipline: String,
}

impl Sheet {
    fn sealed(self) -> Vec<EntityType> {
        self.out.iter().for_each(|(spec, _)| bridge::ensure_nlcs_layer(spec));
        let mut parts: Vec<EntityType> = self.out.into_iter().flat_map(|(_, parts)| parts).collect();
        parts.iter_mut().for_each(marks::seal);
        parts
    }

    fn at(&self, x: f64, y: f64) -> XY {
        [self.origin[0] + x * self.k, self.origin[1] + y * self.k]
    }

    fn spec(&self, name: &str, el: Element) -> LayerSpec {
        let obj = nlcs::object_by_name("AL", name).or_else(|| nlcs::object_by_name("ZZ", name)).expect("NLCS AL object");
        nlcs::layer(obj, self.status, &self.discipline, el)
    }

    fn put(&mut self, spec: LayerSpec, e: Vec<EntityType>) {
        match self.out.iter_mut().find(|(s, _)| s.name == spec.name) {
            Some((_, v)) => v.extend(e),
            None => self.out.push((spec, e)),
        }
    }

    fn put_one(&mut self, spec: LayerSpec, e: EntityType) -> &mut EntityType {
        let at = self.out.iter().position(|(known, _)| known.name == spec.name).unwrap_or_else(|| {
            self.out.push((spec, Vec::new()));
            self.out.len() - 1
        });
        let parts = &mut self.out[at].1;
        parts.push(e);
        parts.last_mut().expect("just put there")
    }

    fn poly(&mut self, layer: &str, pts: &[(f64, f64)], closed: bool) {
        let spec = self.spec(layer, Element::G);
        let line: Vec<XY> = pts.iter().map(|(x, y)| self.at(*x, *y)).collect();
        let e = emit::polylines(&[(line, closed)], &spec.name, self.k, None);
        self.put(spec, e);
    }

    fn rect(&mut self, layer: &str, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.poly(layer, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], true);
    }

    fn band(&self, spec: &LayerSpec, x0: f64, x1: f64, y: f64, height: f64) -> EntityType {
        let mut line = LwPolyline::new();
        for x in [x0, x1] {
            let at = self.at(x, y);
            line.add_point_with_bulge(Vector2::new(at[0], at[1]), 0.0);
        }
        line.constant_width = height * self.k;
        let mut e = EntityType::LwPolyline(line);
        e.common_mut().layer = spec.name.clone();
        e
    }

    fn white(&mut self, layer: &str, element: Element, [x0, y0, x1, y1]: [f64; 4]) {
        let spec = self.spec(layer, element);
        let mut e = self.band(&spec, x0, x1, (y0 + y1) / 2.0, y1 - y0);
        e.common_mut().color = Color::Rgb { r: 255, g: 255, b: 255 };
        self.put(spec, vec![e]);
    }

    fn coordinate(&mut self, x: f64, y: f64, value: &str) {
        self.white("COORDINAATPUNT", Element::G, around_a_coordinate(x, y, value));
        self.text("COORDINAATPUNT", x, y, value, 1.8, false);
    }

    fn narrow_text(&mut self, layer: &str, at: XY, value: &str, letters: Letters) -> &mut EntityType {
        let text = self.text(layer, at[0], at[1], value, letters.mm, true);
        if let EntityType::Text(text) = text {
            text.width_factor = letters.wide;
        }
        if letters.wide < 1.0 {
            text.common_mut().line_weight = nlcs::text_class(SMALL_TEXT).map_or(LineWeight::Default, |(_, lineweight)| LineWeight::from_value(lineweight));
            marks::add(text, [(marks::WIDTH, letters.wide.to_string())]);
        }
        text
    }

    fn text(&mut self, layer: &str, x: f64, y: f64, value: &str, mm: f64, left: bool) -> &mut EntityType {
        let spec = self.spec(layer, Element::T);
        let mut e = emit::text(self.at(x, y), value, mm * self.k, 0.0, &spec.name, None);
        if let EntityType::Text(t) = &mut e {
            t.width_factor = 1.0;
        }
        if left {
            if let EntityType::Text(t) = &mut e {
                t.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
                t.vertical_alignment = ocs_plugin_api::host::codec::entities::TextVerticalAlignment::Middle;
            }
        }
        text_weight(&mut e, mm);
        self.put_one(spec, e)
    }
}

const SAMPLE: (&str, &str) = ("bron", "tekenblad");

pub fn is_legend_sample(e: &EntityType) -> bool {
    e.common().extended_data.get_record(bridge::XDATA_APP).is_some_and(|r| {
        let sources = r.values.iter().filter_map(|v| match v {
            XDataValue::String(s) => s.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(k, _)| *k == SAMPLE.0),
            _ => None,
        });
        sources.last().is_some_and(|(_, v)| v == SAMPLE.1)
    })
}

pub(crate) const DEFAULT_WEIGHT: LineWeight = LineWeight::Value(25);

fn in_legend(name: &str) -> bool {
    !name.contains("-AL-") && !name.rsplit_once('-').is_some_and(|(_, element)| nlcs::element_code(element) == "T")
}

pub struct LegendSource {
    pub layers: Table<Layer>,
    blocks: Option<Blocks>,
}

#[derive(Default)]
struct Blocks {
    defs: HashMap<String, Vec<EntityType>>,
    elsewhere: HashSet<Handle>,
}

impl LegendSource {
    pub fn of(doc: CadDocument) -> LegendSource {
        let mut blocks = Blocks::default();
        for record in doc.block_records.iter() {
            if record.name.eq_ignore_ascii_case("*Model_Space") {
                continue;
            }
            if !record.handle.is_null() {
                blocks.elsewhere.insert(record.handle);
            }
            if record.name.to_uppercase().starts_with("*PAPER_SPACE") {
                continue;
            }
            let base = match doc.get_entity(record.block_entity_handle) {
                Some(EntityType::Block(b)) => b.base_point,
                _ => record.base_point,
            };
            let parts = record
                .entity_handles
                .iter()
                .filter_map(|h| doc.get_entity(*h))
                .filter(|e| !matches!(e, EntityType::AttributeDefinition(_)))
                .map(|e| {
                    let mut e = e.clone();
                    e.as_entity_mut().translate(Vector3::new(-base.x, -base.y, -base.z));
                    e
                })
                .collect();
            blocks.defs.insert(record.name.to_uppercase(), parts);
        }
        LegendSource { layers: doc.layers, blocks: Some(blocks) }
    }
}

pub fn source_of_a_small_drawing() -> Option<LegendSource> {
    bridge::small_drawing().map(LegendSource::of)
}

pub fn legend_source() -> Option<LegendSource> {
    let source = source_of_a_small_drawing();
    if source.is_none() {
        bridge::push_info(crate::lang::tr(
            "De legenda toont de NLCS-pennen: de pennen van de lagen in deze tekening zijn niet te lezen.",
            "The legend shows the NLCS pens: the pens of the layers in this drawing cannot be read.",
        ));
    }
    source
}

#[derive(Default)]
pub struct Legend {
    pub layers: Vec<Layer>,
    pub note: Option<String>,
    pictures: Pictures,
}

pub type Window = [XY; 4];

pub(crate) fn area_of(windows: &[Window]) -> [f64; 4] {
    windows.iter().flatten().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn unseen(source: Option<&LegendSource>) -> HashSet<String> {
    match source {
        Some(source) => source.layers.iter().filter(|layer| layer.flags.off || layer.flags.frozen).map(|layer| layer.name.to_uppercase()).collect(),
        None => crate::bridge::hidden_layers().unwrap_or_default().iter().map(|name| name.to_uppercase()).collect(),
    }
}

const WITHOUT_MEANING: [&str; 2] = ["0", "DEFPOINTS"];

fn drawn_on(name: &str) -> &str {
    name.split_once('/').map_or(name, |(layer, _)| layer)
}

fn symbol_in(name: &str) -> Option<&str> {
    name.split_once('/').map(|(_, block)| block)
}

fn own_layer_name(layer: &str) -> Option<String> {
    let upper = layer.to_uppercase();
    let ours = upper.starts_with("GIS-") || crate::compare::is_overlay_layer(&upper);
    if ours || !in_legend(&upper) || nlcs::parse_layer(&upper).is_ok() || layer.contains('*') {
        return None;
    }
    let name = layer.rsplit(['|', '$']).next().filter(|name| !WITHOUT_MEANING.contains(&name.to_uppercase().as_str()))?;
    Some(match nlcs::parse_layer(&name.to_uppercase()) {
        Ok(of) => crate::words::plain_name(&of.object),
        Err(_) => crate::words::layer_in_words(name),
    })
}

fn own_description(layer: &Layer) -> Option<String> {
    let said = layer.description.trim();
    (!said.is_empty() && !said.starts_with(nlcs::DESCRIBES_AN_OBJECT)).then(|| said.to_owned())
}

fn name_in_the_legend(layer: &Layer) -> Option<String> {
    own_description(layer).or_else(|| own_layer_name(&layer.name))
}

fn without_a_layer_of_nlcs(windows: &[Window], source: Option<&LegendSource>) -> Vec<Layer> {
    if windows.is_empty() {
        return Vec::new();
    }
    let explained = |layer: &String| own_layer_name(layer).is_some();
    let shown = |e: &EntityType| match e {
        EntityType::RasterImage(_) | EntityType::Text(_) | EntityType::MText(_) | EntityType::Dimension(_) | EntityType::Leader(_) | EntityType::MultiLeader(_) => Vec::new(),
        _ => legend_layers_of(e, windows, source.and_then(|s| s.blocks.as_ref())).into_iter().map(|name| drawn_on(&name).to_owned()).filter(explained).collect(),
    };
    let found = bridge::layers_touching(area_of(windows), &shown).unwrap_or_default();
    found.into_iter().map(|name| source.and_then(|source| source.layers.get(&name)).map_or_else(|| Layer::new(&name), |layer| Layer { name: name.clone(), ..layer.clone() })).collect()
}

pub fn legend_as_drawn(windows: &[Window], source: Option<&LegendSource>, drawn_per_mm: f64) -> Legend {
    let mut legend = legend_layers(windows, source);
    let unseen = unseen(source);
    legend.layers.extend(without_a_layer_of_nlcs(windows, source));
    legend.layers.retain(|layer| !unseen.contains(&drawn_on(&layer.name).to_uppercase()));
    let names = legend.layers.iter().filter(|layer| symbol_in(&layer.name).is_none()).filter_map(|layer| Some((layer.name.clone(), name_in_the_legend(layer)?))).collect();
    legend.pictures = Pictures::of(&legend.layers, names, windows, source, drawn_per_mm);
    legend.layers.retain(|layer| !legend.pictures.is_only_words(&layer.name));
    legend.note = match legend.layers.is_empty() {
        true => legend.note.or_else(|| Some(nothing_to_explain())),
        false => legend.note.filter(|note| *note != nothing_to_explain()),
    };
    legend
}

fn nothing_to_explain() -> String {
    crate::lang::tr("De legenda is leeg: in het kaartvlak staat niets dat uitleg nodig heeft.", "The legend is empty: nothing in the map area needs explaining.").to_owned()
}

pub fn legend_layers(windows: &[Window], source: Option<&LegendSource>) -> Legend {
    let session = bridge::nlcs_layers();
    let table = source.map(|s| &s.layers);
    let area = area_of(windows);
    let shown = |e: &EntityType| legend_layers_of(e, windows, source.and_then(|s| s.blocks.as_ref()));
    let read = if windows.is_empty() { Ok(Vec::new()) } else { bridge::layers_touching(area, &shown) };
    match read {
        Ok(found) => {
            let mut layers: Vec<Layer> = Vec::new();
            for found in &found {
                let Some(layer) = legend_name(drawn_on(found)) else { continue };
                let name = symbol_in(found).map_or_else(|| layer.clone(), |block| format!("{layer}/{block}"));
                if !layers.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
                    layers.extend(legend_layer(&layer, table, &session).map(|pen| if symbol_in(&name).is_some() { Layer { name, description: String::new(), ..pen } } else { pen }));
                }
            }
            let note = layers.is_empty().then(nothing_to_explain);
            Legend { layers, note, ..Legend::default() }
        }
        Err(e) => {
            let layers: Vec<Layer> = session.into_iter().filter(|spec| in_legend(&spec.name)).map(|spec| as_drawn(spec, table)).collect();
            let mut note = crate::lang::tr_format!(
                "De legenda toont de lagen die in deze sessie zijn getekend: de lagen in de tekening zijn niet te lezen ({}).",
                "The legend shows the layers drawn in this session: the layers in the drawing cannot be read ({}).",
                e
            );
            if layers.is_empty() {
                note.push_str(crate::lang::tr(" De legenda is leeg.", " The legend is empty."));
            }
            Legend { layers, note: Some(note), ..Legend::default() }
        }
    }
}

fn legend_layers_of(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>) -> Vec<String> {
    let mut layers = Vec::new();
    if e.common().invisible || is_legend_sample(e) || blocks.is_some_and(|b| b.elsewhere.contains(&e.common().owner_handle)) {
        return layers;
    }
    match e {
        EntityType::Insert(symbol) if nlcs::is_official_symbol(&symbol.block_name) || crate::basisdata::is_bgt_cross(e) => {
            shown_layers(e, windows, None, 0, &mut layers);
            layers.into_iter().map(|layer| format!("{layer}/{}", symbol.block_name)).collect()
        }
        _ => {
            shown_layers(e, windows, blocks, 0, &mut layers);
            layers
        }
    }
}

const MAX_NESTING: usize = 16;

fn shown_layers(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>, depth: usize, layers: &mut Vec<String>) {
    let show = match e {
        EntityType::Insert(insert) => match blocks.and_then(|b| b.defs.get(&insert.block_name.to_uppercase())) {
            Some(def) => {
                if depth < MAX_NESTING {
                    for part in insert.explode(def) {
                        shown_layers(&part, windows, blocks, depth + 1, layers);
                    }
                }
                false
            }
            None => {
                let to = Matrix3::arbitrary_axis(insert.normal);
                let points = Outline { paths: insert.array_points().into_iter().map(|p| vec![xy(to * p)]).collect(), filled: false };
                windows.iter().any(|w| points.touches(w))
            }
        },
        _ => match outline(e) {
            Some(o) => windows.iter().any(|w| o.touches(w)),
            None => true,
        },
    };
    let layer = &e.common().layer;
    if show && !layers.iter().any(|l| l.eq_ignore_ascii_case(layer)) {
        layers.push(layer.clone());
    }
}

fn xy(p: Vector3) -> XY {
    [p.x, p.y]
}

struct Outline {
    paths: Vec<Vec<XY>>,
    filled: bool,
}

fn outline(e: &EntityType) -> Option<Outline> {
    use crate::geoexport::{arc_points, bulged, hatch_rings};
    let ocs = |normal: Vector3, pts: Vec<[f64; 3]>| -> Vec<XY> {
        let m = Matrix3::arbitrary_axis(normal);
        pts.into_iter().map(|p| xy(m * Vector3::new(p[0], p[1], p[2]))).collect()
    };
    let lines = |paths: Vec<Vec<XY>>| Some(Outline { paths, filled: false });
    let area = |paths: Vec<Vec<XY>>| Some(Outline { paths, filled: true });
    let v3 = |p: &Vector3| [p.x, p.y, p.z];
    match e {
        EntityType::Point(p) => lines(vec![vec![[p.location.x, p.location.y]]]),
        EntityType::Line(l) => lines(vec![vec![[l.start.x, l.start.y], [l.end.x, l.end.y]]]),
        EntityType::LwPolyline(p) => {
            let v: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y, p.elevation], v.bulge)).collect();
            lines(vec![ocs(p.normal, bulged(&v, p.is_closed))])
        }
        EntityType::Polyline2D(p) => {
            let v: Vec<([f64; 3], f64)> = p.vertices.iter().map(|v| ([v.location.x, v.location.y, p.elevation], v.bulge)).collect();
            lines(vec![ocs(p.normal, bulged(&v, p.flags.is_closed()))])
        }
        EntityType::Polyline3D(p) => {
            let mut v: Vec<XY> = p.vertices.iter().map(|v| [v.position.x, v.position.y]).collect();
            if p.flags.closed && !v.is_empty() {
                v.push(v[0]);
            }
            lines(vec![v])
        }
        EntityType::Arc(a) => lines(vec![ocs(a.normal, arc_points(v3(&a.center), a.radius, a.start_angle, a.end_angle))]),
        EntityType::Circle(c) => lines(vec![ocs(c.normal, arc_points(v3(&c.center), c.radius, 0.0, std::f64::consts::TAU))]),
        EntityType::Ellipse(el) => {
            let (major, n) = (el.major_axis, el.normal.normalize());
            let minor = n.cross(&major);
            let mut sweep = el.end_parameter - el.start_parameter;
            if sweep <= 0.0 {
                sweep += std::f64::consts::TAU;
            }
            let steps = ((sweep / (std::f64::consts::PI / 36.0)).ceil() as usize).max(2);
            let pts = (0..=steps)
                .map(|k| {
                    let t = el.start_parameter + sweep * k as f64 / steps as f64;
                    let (c, s) = (t.cos(), t.sin() * el.minor_axis_ratio);
                    [el.center.x + major.x * c + minor.x * s, el.center.y + major.y * c + minor.y * s]
                })
                .collect();
            lines(vec![pts])
        }
        EntityType::Spline(s) => lines(vec![spline_points(s)]),
        EntityType::Hatch(h) => area(hatch_rings(h).into_iter().map(|ring| ocs(h.normal, ring)).collect()),
        EntityType::Text(text) => area(vec![around_the_letters(text)]),
        EntityType::Solid(s) => {
            let c = [s.first_corner, s.second_corner, s.fourth_corner, s.third_corner, s.first_corner];
            area(vec![ocs(s.normal, c.iter().map(v3).collect())])
        }
        _ => {
            let b = e.as_entity().bounding_box();
            let x = [b.min.x, b.min.y, b.max.x, b.max.y];
            if !x.iter().all(|v| v.is_finite()) || x.iter().all(|v| *v == 0.0) {
                return None;
            }
            area(vec![vec![[x[0], x[1]], [x[2], x[1]], [x[2], x[3]], [x[0], x[3]], [x[0], x[1]]]])
        }
    }
}

fn around_the_letters(text: &ocs_plugin_api::host::codec::Text) -> Vec<XY> {
    use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment as Across, TextVerticalAlignment as Up};
    let wide = letter_widths(&text.value) * text.height * text.width_factor;
    let left = match text.horizontal_alignment {
        Across::Left | Across::Aligned | Across::Fit => 0.0,
        Across::Center | Across::Middle => -wide / 2.0,
        Across::Right => -wide,
    };
    let low = match text.vertical_alignment {
        Up::Baseline | Up::Bottom => 0.0,
        Up::Middle => -text.height / 2.0,
        Up::Top => -text.height,
    };
    let (at, (sin, cos)) = (emit::text_anchor(text), text.rotation.sin_cos());
    let corners = [[left, low], [left + wide, low], [left + wide, low + text.height], [left, low + text.height], [left, low]];
    corners.map(|[x, y]| [at.x + x * cos - y * sin, at.y + x * sin + y * cos]).to_vec()
}

pub(crate) fn touches(e: &EntityType, [x0, y0, x1, y1]: [f64; 4]) -> bool {
    outline(e).is_some_and(|drawn| drawn.touches(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1]]))
}

pub(crate) fn extent(e: &EntityType) -> Option<[f64; 4]> {
    outline(e)?.paths.iter().flatten().map(|[x, y]| [*x, *y, *x, *y]).reduce(bridge::union)
}

fn spline_points(s: &ocs_plugin_api::host::codec::entities::Spline) -> Vec<XY> {
    let (p, cp, k) = (s.degree.max(1) as usize, &s.control_points, &s.knots);
    let n = cp.len();
    let spans = n > p && k.len() == n + p + 1 && k[n] > k[p];
    if !spans {
        let src = if s.fit_points.len() >= 2 { &s.fit_points } else { cp };
        return src.iter().map(|q| [q.x, q.y]).collect();
    }
    let w = |i: usize| s.weights.get(i).copied().filter(|w| *w > 0.0).unwrap_or(1.0);
    let at = |t: f64| -> XY {
        let span = (p..n).rev().find(|&i| k[i] <= t).unwrap_or(p);
        let mut d: Vec<[f64; 3]> = (0..=p).map(|j| {
            let i = j + span - p;
            [cp[i].x * w(i), cp[i].y * w(i), w(i)]
        }).collect();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = j + span - p;
                let den = k[i + p + 1 - r] - k[i];
                let a = if den > 0.0 { (t - k[i]) / den } else { 0.0 };
                let blend = [0, 1, 2].map(|c| (1.0 - a) * d[j - 1][c] + a * d[j][c]);
                d[j] = blend;
            }
        }
        [d[p][0] / d[p][2], d[p][1] / d[p][2]]
    };
    let steps = 16 * n;
    (0..=steps).map(|i| at(k[p] + (k[n] - k[p]) * i as f64 / steps as f64)).collect()
}

impl Outline {
    fn touches(&self, w: &Window) -> bool {
        let Some(planes) = inside_planes(w) else {
            return false;
        };
        self.paths.iter().any(|path| match path.as_slice() {
            [] => false,
            [p] => planes.iter().all(|(n, c, eps)| n[0] * p[0] + n[1] * p[1] - c >= -eps),
            _ => path.windows(2).any(|s| clips(s[0], s[1], &planes)),
        }) || (self.filled && encloses(&self.paths, w[0]))
    }
}

fn inside_planes(w: &Window) -> Option<[(XY, f64, f64); 4]> {
    let twice_area: f64 = (0..4).map(|i| w[i][0] * w[(i + 1) % 4][1] - w[(i + 1) % 4][0] * w[i][1]).sum();
    let size = (w[2][0] - w[0][0]).hypot(w[2][1] - w[0][1]).max((w[3][0] - w[1][0]).hypot(w[3][1] - w[1][1]));
    if twice_area == 0.0 || !twice_area.is_finite() {
        return None;
    }
    let eps = 1e-9 * size.max(1.0);
    Some(std::array::from_fn(|i| {
        let (a, b) = (w[i], w[(i + 1) % 4]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]).max(f64::MIN_POSITIVE);
        let s = twice_area.signum() / len;
        let n = [-(b[1] - a[1]) * s, (b[0] - a[0]) * s];
        (n, n[0] * a[0] + n[1] * a[1], eps)
    }))
}

fn clips(a: XY, b: XY, planes: &[(XY, f64, f64); 4]) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let d = [b[0] - a[0], b[1] - a[1]];
    for (n, c, eps) in planes {
        let num = n[0] * a[0] + n[1] * a[1] - c + eps;
        let den = n[0] * d[0] + n[1] * d[1];
        if den == 0.0 {
            if num < 0.0 {
                return false;
            }
            continue;
        }
        let t = -num / den;
        if den > 0.0 {
            t0 = t0.max(t);
        } else {
            t1 = t1.min(t);
        }
        if t0 > t1 {
            return false;
        }
    }
    true
}

fn encloses(rings: &[Vec<XY>], q: XY) -> bool {
    let crossings = |r: &Vec<XY>| {
        (0..r.len())
            .filter(|&i| {
                let (a, b) = (r[i], r[(i + 1) % r.len()]);
                (a[1] > q[1]) != (b[1] > q[1]) && q[0] < a[0] + (q[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
            })
            .count()
    };
    rings.iter().filter(|r| r.len() >= 3).map(crossings).sum::<usize>() % 2 == 1
}

fn legend_name(name: &str) -> Option<String> {
    let upper = name.to_uppercase();
    if !in_legend(&upper) || name.contains(['*', '?']) {
        return None;
    }
    if nlcs::parse_layer(&upper).is_ok() {
        return Some(upper);
    }
    nlcspp::layer::parse(name).map(|_| name.to_string())
}

fn legend_layer(name: &str, table: Option<&Table<Layer>>, session: &[LayerSpec]) -> Option<Layer> {
    let catalogue = || -> Option<LayerSpec> {
        let parts = nlcs::parse_layer(name).ok()?;
        let mut spec = nlcs::layer(nlcs::object_by_name(&parts.group, &parts.object)?, parts.status, &parts.discipline, Element::G);
        spec.name = name.to_string();
        Some(spec)
    };
    let from_nlcspp = || nlcspp::layer::parse(name).map(|_| crate::nlcspp_host::spec(name));
    let spec = session.iter().find(|spec| spec.name.eq_ignore_ascii_case(name)).cloned().map(|spec| LayerSpec { name: name.to_string(), ..spec }).or_else(catalogue).or_else(from_nlcspp);
    match spec {
        Some(spec) => Some(as_drawn(spec, table)),
        None => table.map_or_else(|| Some(Layer::new(name)), |table| table.get(name).map(|layer| Layer { name: name.to_string(), ..layer.clone() })),
    }
}

pub(crate) fn as_drawn(spec: LayerSpec, table: Option<&Table<Layer>>) -> Layer {
    if let Some(layer) = table.and_then(|table| table.get(&spec.name)) {
        return Layer { name: spec.name, ..layer.clone() };
    }
    let mut layer = Layer::new(&spec.name);
    layer.color = bridge::nlcs_color(&spec);
    layer.line_weight = spec.lineweight.map_or(LineWeight::Default, LineWeight::from_value);
    layer.line_type = if nlcs::linetype_pattern(&spec.linetype).is_some() { spec.linetype } else { "Continuous".into() };
    layer
}

pub fn text_pen(e: &mut EntityType, mm: f64) {
    if let Some((color, _)) = nlcs::text_class(mm) {
        e.common_mut().color = Color::Index(color);
    }
    text_weight(e, mm);
}

pub(crate) fn text_weight(e: &mut EntityType, mm: f64) {
    if let Some((_, weight)) = nlcs::text_class(mm) {
        e.common_mut().line_weight = LineWeight::from_value(weight);
    }
}

fn nice(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * p).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
}

#[allow(clippy::too_many_arguments)]
fn furnish(s: &mut Sheet, ground: &Ground, site: &Site, opt: &NlcsOptions, info: &SheetInfo, page: Page, f: f64, seen: Area, drawn: &Legend, beside: &[Beside]) -> Listed {
    let [pw, ph] = page.size();
    let Fields { map: ma, title, legend: key, over_the_map, .. } = page.fields();
    s.rect("TEKENBLAD_KADER_AFSNIJMARKERING", 0.0, 0.0, pw, ph);
    s.rect("TEKENBLAD_KADER", 20.0, 10.0, pw - 10.0, ph - 10.0);
    s.rect("TEKENBLAD_DEELKADER", ma.x0, ma.y0, ma.x1, ma.y1);
    s.white("TEKENBLAD_DEELKADER", Element::G, [title.x0, title.y0 + FRAME_LINE, title.x1 - FRAME_LINE, title.y1]);
    s.rect("TEKENBLAD_DEELKADER", title.x0, title.y0, title.x1, title.y1);
    if page.upright && page.legend > 0 {
        let Area { x0, y0, x1, y1 } = over_the_map;
        s.white("TEKENBLAD_DEELKADER", Element::G, [x0 + FRAME_LINE, y0 + FRAME_LINE, x1, y1]);
        s.rect("TEKENBLAD_DEELKADER", x0, y0, x1, y1);
    }

    let grid = Grid { seen, ..Grid::on(page, ground, site, f, opt.scale, beside) };
    grid.crosses(s);
    grid.labels().iter().for_each(|([x, y], value)| s.coordinate(*x, *y, value));
    let [x, y] = Page::north_arrow_in(&ma);
    north_arrow(s, x, y);
    page.draw_the_scale_bar(s, opt.scale);
    let has_layers_of_its_own = drawn.layers.iter().any(|layer| nlcs::parse_layer(&layer.name).is_err());
    let info = SheetInfo { heights: drawn.pictures.heights(), has_layers_of_its_own, ..info.clone() };
    title_block(s, title.x0, title.x1, &info, opt, &page.named(), &site.crs, &site.label);
    legend(s, &drawn.layers, &drawn.pictures, key.x0, key.x1, key.y0, key.y1)
}

#[derive(Clone, Copy)]
struct Asked<'a> {
    pub site: &'a Site,
    pub opt: &'a NlcsOptions,
    pub info: &'a SheetInfo,
    pub source: &'a LegendSource,
    pub onto: Option<&'a Standing>,
    pub beside: &'a [Beside],
    pub gives_way: &'a GivesWay,
}

pub fn draw(site: &Site, opt: &NlcsOptions, info: SheetInfo, source: Option<&LegendSource>, scale: Option<f64>) -> Result<String, String> {
    let unit = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let onto = standing::around(site);
    let in_the_model = bridge::sheet_around(site.drawing_rect(unit));
    let old_cells = cells_of_the_old_sheet(&in_the_model, &site.label);
    let before = onto.as_ref().and_then(Standing::info).unwrap_or_else(|| SheetInfo::on_the_sheet(&old_cells));
    let info = info.or(SheetInfo { project: if before.project == site.label { String::new() } else { before.project.clone() }, ..before });
    let gives_way = GivesWay { taken_over: info.taken_over_from(&old_cells), stands: !in_the_model.is_empty() };
    let beside = crate::beside::the_map();
    let only_layers;
    let source = match source {
        Some(source) => source,
        None => {
            only_layers = LegendSource { layers: bridge::snapshot()?.layers, blocks: None };
            &only_layers
        }
    };
    let page = match (scale, &onto) {
        (Some(scale), _) => Page::at_scale(site, scale),
        (None, Some(sheet)) => sheet.page_for(site).holding_all(site, &beside),
        (None, None) => Page::usual(site, opt.scale).holding_all(site, &beside),
    };
    lay_out_whole(Asked { site, opt, info: &info, source, onto: onto.as_ref(), beside: &beside, gives_way: &gives_way }, page)
}

struct GivesWay {
    taken_over: Vec<Handle>,
    stands: bool,
}

impl GivesWay {
    fn to_the_layout(&self, label: &str, area: [f64; 4]) -> Result<usize, String> {
        if !self.stands {
            return Ok(0);
        }
        bridge::remove_entities(label, &self.taken_over)?;
        let made_here = bridge::Delivery::placed(crate::gis::crs::Position::made_in_the_drawing());
        let kept = bridge::refresh_own(label, IN_THE_MODEL, Vec::new(), &bridge::Delivery { one_object_around: Some(area), ..made_here })?.yours;
        standing::show_what_hid_for_a_neighbour(label)?;
        Ok(kept)
    }

    fn said(&self, kept: usize) -> Option<String> {
        use crate::lang::{tr, tr_format};
        let kept = match kept {
            0 => String::new(),
            1 => tr(" Eén onderdeel dat je zelf had aangepast staat daar nog.", " One part that you changed yourself is still there.").into(),
            _ => tr_format!(" {kept} onderdelen die je zelf had aangepast staan daar nog.", " {kept} parts that you changed yourself are still there."),
        };
        self.stands.then(|| tr_format!("Het oude blad in Model is hierdoor vervangen.{kept}", "It takes the place of the old sheet in Model.{kept}"))
    }
}

fn lay_out_whole(asked: Asked, page: Page) -> Result<String, String> {
    lay_out(asked, with_the_whole_legend(asked, page)?)
}

fn with_the_whole_legend(asked: Asked, page: Page) -> Result<Page, String> {
    if composed(asked, page)?.listed.is_whole() {
        return Ok(page);
    }
    let is_cut = !page.cuts(asked.site, asked.beside).is_empty();
    for other in page.on_larger_paper(asked.site).filter(|other| is_cut || other.cuts(asked.site, asked.beside).is_empty()) {
        if composed(asked, other)?.listed.is_whole() {
            return Ok(other);
        }
    }
    Ok(page)
}

fn composed(asked: Asked, page: Page) -> Result<OnPaper, String> {
    let Asked { site, opt, info, source, onto, beside, .. } = asked;
    let f = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let opt = NlcsOptions { scale: page.scale(), ..opt.clone() };
    let project = site.drawing_rect(f);
    let layers = Layers::of(&source.layers);
    let turned_off = onto.map(|sheet| sheet.unseen_layers(&layers)).unwrap_or_default();
    let sheets_beside = bridge::layers_of_the_sheets_beside(project)?;
    let on_paper = |page: Page| -> Result<OnPaper, String> {
        let over_the_map = page.fields().over_the_map;
        let ground = page.ground(site, beside, f);
        let whole_map = page.glass(&ground, project, beside);
        let map = onto.and_then(|sheet| sheet.edge_by_hand(page)).and_then(|edge| whole_map.within(edge)).unwrap_or(whole_map);
        let clouds = layers_of_points(&ground, &map)?;
        let look = bridge::look_of_the_model();
        let nets = if look == ViewportRenderMode::Wireframe2D { layers_of_nets(&ground, &map)? } else { HashSet::new() };
        let is_off = |layer: &str| [&clouds, &nets, &turned_off].iter().any(|off| off.contains(&layer.to_uppercase()));
        let is_beside = |layer: &str| sheets_beside.contains(&layer.to_uppercase());
        let left_out = |layer: &str| is_off(layer) || is_beside(layer);
        let windows: Vec<Window> = map.beside(&over_the_map).map(|area| ground.window(&area)).collect();
        let mut drawn = legend_as_drawn(&windows, Some(source), ground.k);
        drawn.layers.retain(|layer| !left_out(drawn_on(&layer.name)));
        drawn.pictures.heights_only_of(|layer| !left_out(layer));
        drawn.pictures.typed = onto.map(Standing::typed_names).unwrap_or_default();
        let sources = if info.sources.is_empty() { bridge::sources_in_sight(&|layer| left_out(layer) || unseen(Some(source)).contains(&layer.to_uppercase())).join(" · ") } else { info.sources.clone() };
        let seen = SheetInfo { sources: if sources.is_empty() { "—".into() } else { sources }, ..info.clone() };
        let mut sheet = Sheet { origin: [0.0, 0.0], k: 1.0, out: Vec::new(), status: nlcs::Status::B, discipline: opt.discipline.clone() };
        let listed = furnish(&mut sheet, &ground, site, &opt, &seen, page, f, map, &drawn, beside);
        let view = sheet.spec("TEKENBLAD_VIEWPORT", Element::G);
        let inside = map.within(ground.on_paper(project));
        let cut = if inside.is_some() { layers_to_cut(&ground, &map, project)? } else { HashSet::new() };
        let is_cut = |layer: &str| cut.contains(&layer.to_uppercase());
        let window = |area: &Area, is_not_here: &dyn Fn(&str) -> bool| {
            let mut window = window_on(&ground, area, layers.frozen(|layer| left_out(layer) || is_not_here(layer)), look, &view.name);
            let for_a_neighbour = layers.frozen(|layer| is_beside(layer) && !is_off(layer) && !is_not_here(layer));
            if !for_a_neighbour.is_empty() {
                marks::hides_for_a_neighbour(&mut window, &for_a_neighbour);
            }
            window
        };
        let mut windows = vec![window(&map, &is_cut)];
        marks::belongs_at(&mut windows[0], whole_map.middle(), [whole_map.width(), whole_map.height()]);
        marks::add(&mut windows[0], [(marks::AREA, bridge::corners(project))]);
        if page.holds(site) {
            marks::made_for_the_whole_area(&mut windows[0], project);
        }
        windows.extend(inside.filter(|_| !cut.is_empty()).map(|inside| window(&inside, &|layer| !is_cut(layer))));
        sheet.out.insert(0, (view, windows));
        Ok(OnPaper { sheet, page, listed, note: drawn.note, without_points: !clouds.is_empty(), without_nets: !nets.is_empty(), shows_lighter: layers.any_is_locked(|layer| !left_out(layer)) })
    };
    let mut made = on_paper(page)?;
    let keeps_all_whole = |page: Page, larger: &Page| larger.cuts(site, beside).is_empty() || !page.cuts(site, beside).is_empty();
    while let Some(larger) = made.page.with_a_larger_legend(site).filter(|larger| made.listed.is_cramped(made.page) && keeps_all_whole(made.page, larger)) {
        made = on_paper(larger)?;
    }
    Ok(made)
}

fn lay_out(asked: Asked, page: Page) -> Result<String, String> {
    let Asked { site, opt, info, onto, beside, gives_way, .. } = asked;
    let f = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let opt = NlcsOptions { scale: page.scale(), ..opt.clone() };
    let [w, s0, e, n] = site.drawing_rect(f);
    let made = composed(asked, page)?;
    let OnPaper { sheet: s, page, listed: Listed { shown: named, total, .. }, note, without_points, without_nets, shows_lighter } = made;
    let [pw, ph] = page.size();

    let label = crate::lang::tr("Tekenblad", "Drawing sheet");
    let view = s.spec("TEKENBLAD_VIEWPORT", Element::G).name;
    let (name, kept_of_the_old) = bridge::with_import_undo(label, || {
        let kept_of_the_old = gives_way.to_the_layout(label, [w, s0, e, n])?;
        let name = onto.map_or_else(|| new_layout(&info.subject), |sheet| Ok(sheet.name.clone()))?;
        bridge::change_table(TableOperation::LayoutSetPage { name: name.clone(), paper_size: Some([pw, ph]), rotation: Some(0), scale: Some([1.0, 1.0]) })?;
        if !onto.is_some_and(|sheet| sheet.says_transparency) {
            plots_transparency(&name);
        }
        bridge::change_table(TableOperation::LayoutSetCurrent { name: name.clone() })?;
        bridge::show_paper([pw, ph]);
        let entities = s.sealed();
        match onto {
            Some(sheet) => sheet.exchanged_for(entities, page).write(label, sheet.space)?,
            None => drop(bridge::append_entities(label, None, entities, &[])?),
        }
        bridge::request(PluginRequest::ModifyLayer(LayerConfig { name: view, plottable: Some(false), ..Default::default() }))?;
        Ok((name, kept_of_the_old))
    })?;
    bridge::change_table(TableOperation::LayoutSetCurrent { name: name.clone() })?;
    bridge::show_whole_sheet();
    let mut says = match onto {
        Some(_) => crate::lang::tr_format!("Blad \"{name}\" is bijgewerkt: {}, 1:{}. Wat je er zelf op hebt gezet is blijven staan.", "Sheet \"{name}\" is up to date: {}, 1:{}. What you put on it yourself is still there.", page.named(), opt.scale),
        None => crate::lang::tr_format!("Blad \"{name}\" staat klaar: {}, 1:{}.", "Sheet \"{name}\" is ready: {}, 1:{}.", page.named(), opt.scale),
    };
    if named < total {
        says.push_str(&crate::lang::tr_format!(" De legenda toont {named} van {total} regels; de rest past niet.", " The legend shows {named} of {total} rows; the rest does not fit."));
    }
    for more in gives_way.said(kept_of_the_old).into_iter().chain(page.leaves_out(site)).into_iter().chain(page.cuts_off(site, beside)).chain(page.does_not_reach(site, beside)).chain(note).chain(without_points.then(points_stay_off_the_paper)).chain(without_nets.then(nets_stay_off_the_paper)).chain(onto.filter(|sheet| sheet.loses_its_edge(page)).map(|_| shows_the_whole_map_again())).chain(shows_lighter.then(locked_look_lighter)).chain(bridge::folders_still_inside()) {
        says.push(' ');
        says.push_str(&more);
    }
    Ok(says)
}

struct Listed {
    shown: usize,
    total: usize,
    columns: usize,
}

impl Listed {
    fn is_whole(&self) -> bool {
        self.shown == self.total
    }

    fn is_cramped(&self, page: Page) -> bool {
        !self.is_whole() || self.columns > 1 && page.legend == 0 && !page.upright
    }
}

struct OnPaper {
    sheet: Sheet,
    page: Page,
    listed: Listed,
    note: Option<String>,
    without_points: bool,
    without_nets: bool,
    shows_lighter: bool,
}

struct Layers {
    named: Vec<(String, Handle)>,
    locked: HashSet<String>,
}

impl Layers {
    fn read(source: Option<&LegendSource>) -> Result<Layers, String> {
        match source {
            Some(source) => Ok(Layers::of(&source.layers)),
            None => bridge::snapshot().map(|drawing| Layers::of(&drawing.layers)),
        }
    }

    fn of(layers: &Table<Layer>) -> Layers {
        Layers {
            named: layers.iter().map(|layer| (layer.name.clone(), layer.handle)).collect(),
            locked: layers.iter().filter(|layer| layer.flags.locked).map(|layer| layer.name.clone()).collect(),
        }
    }

    fn names_of(&self, is_one: impl Fn(&Handle) -> bool) -> HashSet<String> {
        self.named.iter().filter(|(_, handle)| is_one(handle)).map(|(name, _)| name.to_uppercase()).collect()
    }

    fn frozen(&self, is_off: impl Fn(&str) -> bool) -> Vec<Handle> {
        self.named.iter().filter(|(name, _)| is_off(name)).map(|(_, handle)| *handle).collect()
    }

    fn any_is_locked(&self, is_shown: impl Fn(&str) -> bool) -> bool {
        self.locked.iter().any(|name| is_shown(name))
    }
}

fn points_stay_off_the_paper() -> String {
    crate::lang::tr("De puntenwolk staat niet op het blad, want punten komen niet mee in de afdruk.", "The point cloud is not on the sheet, because points do not come along in a print.").to_owned()
}

fn locked_look_lighter() -> String {
    crate::lang::tr("Vergrendelde lagen zijn op het scherm lichter; in de PDF staan ze in hun eigen kleur.", "Locked layers are lighter on the screen; in the PDF they have their own colour.").to_owned()
}

fn shows_the_whole_map_again() -> String {
    crate::lang::tr("Het kaartvenster dat je had aangepast, toont weer de hele kaart, want de indeling van het blad is veranderd.", "The map window that you had changed shows the whole map again, because the layout of the sheet changed.").to_owned()
}

fn nets_stay_off_the_paper() -> String {
    crate::lang::tr("Het driehoeksnet van het terrein staat niet op het blad.", "The triangle net of the terrain is not on the sheet.").to_owned()
}

fn layers_of_nets(ground: &Ground, map: &Area) -> Result<HashSet<String>, String> {
    let is_a_net = |layer: &str| nlcs::parse_layer(&layer.to_uppercase()).is_ok_and(|layer| layer.object.ends_with("TRIANGULATIE"));
    let mut layers = HashSet::new();
    bridge::visit_query(serde_json::json!({"type": "MESH", "bounds": area_of(&[ground.window(map)])}), |net| {
        layers.extend(Some(&net.common().layer).filter(|layer| is_a_net(layer)).cloned());
        Ok(())
    })?;
    without_layers_that_hold(layers, |e| !matches!(e, EntityType::Mesh(_)))
}

fn layers_of_points(ground: &Ground, map: &Area) -> Result<HashSet<String>, String> {
    let is_cloud = |e: &EntityType| matches!(e, EntityType::Extended(extended) if matches!(extended.data, ExtendedEntityData::PointCloudEx(_)));
    let mut layers = HashSet::new();
    bridge::visit_query(serde_json::json!({"type": "Extended Entity", "bounds": area_of(&[ground.window(map)])}), |e| {
        layers.extend(Some(&e).filter(|e| is_cloud(e)).map(|cloud| cloud.common().layer.clone()));
        Ok(())
    })?;
    without_layers_that_hold(layers, |e| !is_cloud(e))
}

fn layers_to_cut(ground: &Ground, map: &Area, project: [f64; 4]) -> Result<HashSet<String>, String> {
    let area = area_of(&[ground.window(map)]);
    let edge = ground.k / 2.0;
    let sticks_out = |e: &EntityType| {
        picture::extent(e).is_some_and(|b| b[0] < project[0] - edge || b[1] < project[1] - edge || b[2] > project[2] + edge || b[3] > project[3] + edge)
    };
    let brought_in = bridge::handles_brought_in();
    let mut layers = HashSet::new();
    bridge::visit_query(serde_json::json!({"type": "MESH", "bounds": area}), |body| {
        if brought_in.contains(&body.common().handle) && sticks_out(&body) {
            layers.insert(body.common().layer.clone());
        }
        Ok(())
    })?;
    without_layers_that_hold(layers, |e| !brought_in.contains(&e.common().handle) && sticks_out(e))
}

fn without_layers_that_hold(layers: HashSet<String>, other: impl Fn(&EntityType) -> bool) -> Result<HashSet<String>, String> {
    let mut left = HashSet::new();
    for layer in layers {
        let mut holds_other = false;
        bridge::visit_query(serde_json::json!({"layer": layer}), |e| {
            holds_other |= other(&e);
            Ok(())
        })?;
        if !holds_other {
            left.insert(layer.to_uppercase());
        }
    }
    Ok(left)
}

fn new_layout(subject: &str) -> Result<String, String> {
    let plain: String = subject.chars().map(|c| if "<>/\\\":;?*|,=`".contains(c) || c.is_control() { ' ' } else { c }).take(60).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = if words.is_empty() { crate::lang::tr("Tekenblad", "Sheet").to_owned() } else { words };
    let mut tried = name.clone();
    for number in 2.. {
        match bridge::change_table(TableOperation::LayoutCreate { name: tried.clone() }) {
            Ok(_) => break,
            Err(why) if why.contains("already exists") && number < 1000 => tried = format!("{name} {number}"),
            Err(why) => return Err(why),
        }
    }
    Ok(tried)
}

const PLOT_TRANSPARENCY: i16 = 1071;

pub(crate) fn plots_transparency(layout: &str) {
    let _ = bridge::change_table(TableOperation::LayoutSetPlotSettings { name: layout.to_owned(), texts: Vec::new(), reals: Vec::new(), ints: vec![(PLOT_TRANSPARENCY, 1)] });
}

fn window_on(ground: &Ground, area: &Area, frozen: Vec<Handle>, look: ViewportRenderMode, layer: &str) -> EntityType {
    let [x, y] = area.middle();
    let mut window = emit::viewport([x, y], [area.width(), area.height()], ground.at(x, y), area.height() * ground.k, 0.0, layer, &bridge::object_data([]));
    if let EntityType::Viewport(window) = &mut window {
        window.frozen_layers = frozen;
        window.render_mode = look;
    }
    window
}

const CROSS_ARM: f64 = 2.5;
const OUTSIDE_THE_FRAME: f64 = 3.0;

fn around_a_coordinate(x: f64, y: f64, value: &str) -> [f64; 4] {
    let half = source_mm(value) / 2.0 + 1.0;
    [x - half, y - 1.5, x + half, y + 1.5]
}

fn lines_across(site: &Site, step: f64, axis: usize) -> impl Iterator<Item = f64> {
    let bounds = site.bbox();
    let (low, high) = (bounds[axis], bounds[axis + 2]);
    std::iter::successors(Some((low / step).ceil() * step), move |at| Some(at + step)).take_while(move |at| *at <= high)
}

struct Grid<'a> {
    ground: &'a Ground,
    site: &'a Site,
    unit: f64,
    step: f64,
    map: Area,
    seen: Area,
    has_room_below: bool,
    taken: Vec<[f64; 4]>,
}

impl<'a> Grid<'a> {
    fn on(page: Page, ground: &'a Ground, site: &'a Site, unit: f64, scale: f64, beside: &[Beside]) -> Grid<'a> {
        let Fields { map, over_the_map, .. } = page.fields();
        let taken = beside.iter().map(|one| ground.on_paper(one.covers)).chain([Page::around_the_north_arrow(&map), over_the_map.rect()]).collect();
        let steps = [0.1, 0.05, 0.02].map(|paper| nice(scale * paper));
        let step = steps.into_iter().find(|step| (0..2).all(|axis| lines_across(site, *step, axis).nth(1).is_some())).unwrap_or(steps[2]);
        Grid { ground, site, unit, step, map, seen: map, has_room_below: !page.upright, taken }
    }

    fn on_paper(&self, east: f64, north: f64) -> XY {
        let [x, y] = self.site.to_drawing([east, north], self.unit);
        [(x - self.ground.origin[0]) / self.ground.k, (y - self.ground.origin[1]) / self.ground.k]
    }

    fn lines(&self, axis: usize) -> impl Iterator<Item = f64> {
        lines_across(self.site, self.step, axis)
    }

    fn cross_places(&self) -> Vec<XY> {
        let (arm, ma) = (CROSS_ARM, &self.seen);
        let places = self.lines(0).flat_map(|east| self.lines(1).map(move |north| self.on_paper(east, north)));
        places.filter(|[x, y]| x - arm > ma.x0 && x + arm < ma.x1 && y - arm > ma.y0 && y + arm < ma.y1 && !is_in_the_way([x - arm, y - arm, x + arm, y + arm], &self.taken)).collect()
    }

    fn crosses(&self, s: &mut Sheet) {
        let arm = CROSS_ARM;
        for [x, y] in self.cross_places() {
            s.white("COORDINAATPUNT", Element::G, [x - arm, y - 0.4, x + arm, y + 0.4]);
            s.white("COORDINAATPUNT", Element::G, [x - 0.4, y - arm, x + 0.4, y + arm]);
            s.poly("COORDINAATPUNT", &[(x - arm, y), (x + arm, y)], false);
            s.poly("COORDINAATPUNT", &[(x, y - arm), (x, y + arm)], false);
        }
    }

    fn labels(&self) -> Vec<(XY, String)> {
        let ma = &self.map;
        let [west, south] = self.site.from_drawing(self.ground.at(ma.x0, ma.y0), self.unit);
        let along = if self.has_room_below { ma.y0 - OUTSIDE_THE_FRAME } else { ma.y1 + OUTSIDE_THE_FRAME };
        let easts = self.lines(0).map(|east| (self.on_paper(east, south)[0], east)).filter(|(x, _)| *x > ma.x0 + 8.0 && *x < ma.x1 - 8.0);
        let norths = self.lines(1).map(|north| (self.on_paper(west, north)[1], north)).filter(|(y, _)| *y > ma.y0 + 6.0 && *y < ma.y1 - 6.0);
        let aside = |(y, north): (f64, f64)| {
            let value = format!("Y {north:.0}");
            ([ma.x0 - 2.0 - source_mm(&value) / 2.0, y], value)
        };
        easts.map(|(x, east)| ([x, along], format!("X {east:.0}"))).chain(norths.map(aside)).collect()
    }
}

const NORTH_ARROW: [f64; 4] = [-6.0, -8.0, 6.0, 17.5];

fn north_arrow(s: &mut Sheet, x: f64, y: f64) {
    let [left, down, right, up] = NORTH_ARROW;
    s.white("ORIENTATIE", Element::S, [x + left, y + down, x + right, y + up]);
    let spec = s.spec("ORIENTATIE", Element::S);
    let outline: Vec<XY> = [(x, y + 10.0), (x + 4.0, y - 6.0), (x, y - 3.0), (x - 4.0, y - 6.0)].iter().map(|(a, b)| s.at(*a, *b)).collect();
    let e = emit::polylines(&[(outline, true)], &spec.name, s.k, None);
    s.put(spec.clone(), e);
    let solid: Vec<XY> = [(x, y + 10.0), (x, y - 3.0), (x + 4.0, y - 6.0)].iter().map(|(a, b)| s.at(*a, *b)).collect();
    let e = emit::polylines(&[(solid, true)], &spec.name, s.k, None);
    s.put(spec, e);
    s.text("ORIENTATIE", x, y + 14.0, "N", 3.5, false);
}

fn said(scale: f64) -> String {
    format!("1:{scale}")
}

const SCALE_BAR_UP: f64 = 10.0;
const SCALE_BAR_TOP: f64 = SCALE_BAR_UP + 8.0;

fn scale_bar(s: &mut Sheet, x: f64, y: f64, scale: f64) {
    let total_m = nice(100.0 * scale / 1000.0);
    let cells = 5;
    let cell_mm = total_m / cells as f64 * 1000.0 / scale;
    let h = 2.0;
    s.white("TEKENBLAD_SCHAALBALK", Element::G, [x - 3.0, y - 5.0, x + cell_mm * cells as f64 + 7.0, y + h + 5.0]);
    s.rect("TEKENBLAD_SCHAALBALK", x, y, x + cell_mm * cells as f64, y + h);
    for i in 0..cells {
        let x0 = x + cell_mm * i as f64;
        if i % 2 == 0 {
            let spec = s.spec("TEKENBLAD_SCHAALBALK", Element::G);
            let cell = s.band(&spec, x0, x0 + cell_mm, y + h / 2.0, h);
            s.put(spec, vec![cell]);
        }
        let v = total_m / cells as f64 * i as f64;
        s.text("TEKENBLAD_SCHAALBALK", x0, y + h + 2.5, &fmt_m(v), 1.8, false);
    }
    s.text("TEKENBLAD_SCHAALBALK", x + cell_mm * cells as f64, y + h + 2.5, &format!("{} m", fmt_m(total_m)), 1.8, false);
    s.text("TEKENBLAD_SCHAALBALK", x, y - 3.0, &crate::lang::tr_format!("schaal {}", "scale {}", said(scale)), 1.8, true);
}

fn fmt_m(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 { format!("{v:.0}") } else { format!("{v}") }
}

const SMALL_TEXT: f64 = 1.8;
const BELOW_THE_LINE: f64 = 2.6;
const NARROW: f64 = 0.7;
const SMALLER_STEPS: i32 = 15;
const SOURCE_RISE_MM: f64 = 1.9;
const LOWEST_SOURCE_MM: f64 = 2.7;
const HIGHEST_SOURCE_MM: f64 = 8.3;

#[derive(Clone, Copy)]
struct Letters {
    mm: f64,
    wide: f64,
}

impl Letters {
    fn sizes() -> impl Iterator<Item = Letters> {
        let normal = Letters { mm: SMALL_TEXT, wide: 1.0 };
        let narrow = (0..=SMALLER_STEPS).map(|step| Letters { mm: SMALL_TEXT - 0.1 * f64::from(step), wide: NARROW });
        std::iter::once(normal).chain(narrow)
    }

    fn width_of(self, text: &str) -> f64 {
        letter_widths(text) * self.mm * self.wide
    }

    fn room_for_sources(self) -> f64 {
        HIGHEST_SOURCE_MM - LOWEST_SOURCE_MM + SMALL_TEXT - self.mm
    }

    fn source_lines(self) -> usize {
        let closest = self.mm * if self.mm < SMALL_TEXT { 1.35 } else { 1.55 };
        (self.room_for_sources() / closest) as usize + 1
    }

    fn pitch_of(self, lines: usize) -> f64 {
        (self.room_for_sources() / lines.saturating_sub(1).max(1) as f64).min(self.mm * 2.8 / SMALL_TEXT)
    }
}

pub(crate) fn letter_widths(text: &str) -> f64 {
    source_mm(text) / SMALL_TEXT
}

fn source_mm(text: &str) -> f64 {
    text.chars().map(|c| match c {
        '…' | '—' | '@' | '%' | 'W' | '\u{1100}'..='\u{115f}' | '\u{2e80}'.. => 2.7,
        'V' => 2.4,
        'm' | 'w' | '&' | '©' | '®' => 2.2,
        'i' | 'l' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' => 0.9,
        '(' | ')' | '[' | ']' => 1.2,
        c if c.is_uppercase() || c.is_alphabetic() && c > '\u{2ff}' => 2.2,
        _ => 1.8,
    }).sum()
}

fn broken_into_lines(sources: &str, width: f64, letters: Letters, sources_stay_whole: bool) -> Vec<String> {
    let fits = |line: &str, more: &str| letters.width_of(line) + letters.width_of(more) <= width;
    let mut done: Vec<String> = Vec::new();
    let mut line = String::new();
    for source in sources.split(" · ").filter(|source| !source.is_empty()) {
        if sources_stay_whole && !line.is_empty() && !fits(&line, &format!(" · {source}")) && fits("", source) {
            done.push(std::mem::take(&mut line));
        }
        for (i, word) in source.split_whitespace().enumerate() {
            let gap = match i {
                _ if line.is_empty() => "",
                0 => " · ",
                _ => " ",
            };
            if fits(&line, &format!("{gap}{word}")) {
                line.push_str(gap);
                line.push_str(word);
                continue;
            }
            if !line.is_empty() {
                done.push(std::mem::take(&mut line));
            }
            for letter in word.chars() {
                if !fits(&line, letter.encode_utf8(&mut [0; 4])) {
                    done.push(std::mem::take(&mut line));
                }
                line.push(letter);
            }
        }
    }
    done.push(if line.is_empty() { "—".into() } else { line });
    done
}

fn source_lines(sources: &str, width: f64) -> (Vec<String>, Letters) {
    let ways = Letters::sizes().flat_map(|letters| [true, false].map(|sources_stay_whole| (letters, sources_stay_whole)));
    let mut tried = (Vec::new(), Letters { mm: SMALL_TEXT, wide: 1.0 });
    for (letters, sources_stay_whole) in ways {
        tried = (broken_into_lines(sources, width, letters, sources_stay_whole), letters);
        if tried.0.len() <= letters.source_lines() {
            break;
        }
    }
    tried
}

fn is_in_the_netherlands(crs: &str) -> bool {
    ["28992", "7415"].iter().any(|code| crs.ends_with(code))
}

const TITLE_ROWS: [f64; 8] = [0.0, 14.0, 24.5, 35.0, 45.5, 58.5, 71.5, TITLE_H];
const TITLE: &str = "TEKENBLAD_TITELBLOK";

const LINES_APART: f64 = 3.9;
const LARGEST_ON_TWO_LINES: f64 = 2.5;
const ROOM_FOR_TWO_LINES: f64 = 13.0;

struct Cell<'a> {
    key: &'static str,
    label: &'a str,
    value: String,
    quarters: f64,
}

struct TitleBlock<'a> {
    sheet: &'a mut Sheet,
    x0: f64,
    y0: f64,
    width: f64,
}

impl TitleBlock<'_> {
    fn label(&mut self, x: f64, top: f64, label: &str) {
        self.sheet.text(TITLE, x + 2.0, self.y0 + top - 2.6, label, 1.8, true);
    }

    fn fitted(&mut self, key: &'static str, [x, up]: XY, value: &str, room: f64, most: f64) {
        let (lines, letters) = self.lines_of(value, room - 4.0, most, 1);
        self.put_lines(key, [x, up], value, &lines, letters);
    }

    fn put_lines(&mut self, key: &'static str, [x, up]: XY, value: &str, lines: &[String], letters: Letters) {
        let highest = up + (lines.len() - 1) as f64 * LINES_APART * 0.6;
        for (at, line) in lines.iter().enumerate() {
            let text = self.sheet.narrow_text(TITLE, [x + 2.0, self.y0 + highest - at as f64 * LINES_APART], if line.is_empty() { "—" } else { line }, letters);
            marks::add(text, [(marks::CELL, key.to_owned()), (marks::WHOLE, value.to_owned()), (marks::LINES, lines.len().to_string())]);
        }
    }

    fn lines_of(&self, value: &str, room: f64, most: f64, lines: usize) -> (Vec<String>, Letters) {
        let usual = crate::nlcs_check::TEXT_CLASSES.iter().copied().rev().filter(|mm| *mm <= most && *mm > SMALL_TEXT);
        let usual: Vec<Letters> = usual.map(|mm| Letters { mm, wide: 1.0 }).collect();
        let smaller: Vec<Letters> = std::iter::once(Letters { mm: 2.5, wide: NARROW }).chain(Letters::sizes()).collect();
        let on_one_line = |ways: &[Letters]| ways.iter().find(|letters| letters.width_of(value) <= room).map(|letters| (vec![value.to_owned()], *letters));
        let on_more_lines = || {
            let ways = usual.iter().filter(|letters| letters.mm <= LARGEST_ON_TWO_LINES).chain(&smaller);
            ways.map(|letters| (broken_into_lines(value, room, *letters, true), *letters)).find(|(broken, _)| broken.len() <= lines)
        };
        let found = on_one_line(&usual).or_else(|| if lines > 1 { on_more_lines() } else { None }).or_else(|| on_one_line(&smaller));
        found.unwrap_or_else(|| (vec![value.to_owned()], smaller[smaller.len() - 1]))
    }

    fn row(&mut self, [bottom, top]: [f64; 2], cells: &[Cell], up: f64, most: f64) {
        let mut x = self.x0;
        for (at, cell) in cells.iter().enumerate() {
            let width = self.width * cell.quarters / 4.0;
            if at > 0 {
                self.sheet.poly(TITLE, &[(x, self.y0 + bottom), (x, self.y0 + top)], false);
            }
            self.label(x, top, cell.label);
            let (lines, letters) = self.lines_of(&cell.value, width - 4.0, most, if top - bottom < ROOM_FOR_TWO_LINES { 1 } else { 2 });
            self.put_lines(cell.key, [x, bottom + up], &cell.value, &lines, letters);
            x += width;
        }
    }
}

fn sources_row(block: &mut TitleBlock, sources: &str) {
    block.label(block.x0, TITLE_ROWS[1], crate::lang::tr("bronnen", "sources"));
    let (lines, letters) = source_lines(sources, block.width - 4.0);
    let highest = (4.5 + SOURCE_RISE_MM * (lines.len() - 1) as f64).min(HIGHEST_SOURCE_MM);
    for (i, line) in lines.iter().enumerate() {
        let up = highest - letters.pitch_of(lines.len()) * i as f64;
        let text = block.sheet.narrow_text(TITLE, [block.x0 + 2.0, block.y0 + up], line, letters);
        marks::add(text, [(marks::SOURCES, lines.len().to_string())]);
    }
}

fn standards_cell(value: &str) -> Cell<'static> {
    Cell { key: "standard", label: crate::lang::tr("standaard", "standard"), value: value.to_owned(), quarters: 1.0 }
}

fn people_row(block: &mut TitleBlock, info: &SheetInfo, norm: Option<Cell>) {
    use crate::lang::tr;
    let cell = |key: &'static str, label: &'static str, value: &str, quarters: f64| Cell { key, label, value: value.to_owned(), quarters };
    let heights = (!info.heights.is_empty()).then(|| cell("heights", tr("hoogten ten opzichte van", "heights above"), &info.heights, 1.0));
    let about: Vec<Cell> = heights.into_iter().chain(norm).collect();
    let each = if about.is_empty() { 2.0 } else { 1.0 };
    let people = [cell("drawn_by", tr("getekend", "drawn by"), &info.drawn_by, each), cell("checked_by", tr("gecontroleerd", "checked by"), &info.checked_by, each)];
    let rest = 2.0 / about.len().max(1) as f64;
    block.row([TITLE_ROWS[1], TITLE_ROWS[2]], &people.into_iter().chain(about.into_iter().map(|cell| Cell { quarters: rest, ..cell })).collect::<Vec<_>>(), 3.5, 2.5);
}

fn map_row(block: &mut TitleBlock, scale: &str, paper: &str, crs: &str) {
    use crate::lang::tr;
    let cell = |key: &'static str, label: &'static str, value: &str, quarters: f64| Cell { key, label, value: value.to_owned(), quarters };
    let cells = [
        cell("scale", tr("schaal", "scale"), scale, 1.0),
        cell("paper", tr("formaat", "paper size"), paper, 1.0),
        cell("crs", tr("coördinatenstelsel", "coordinate system"), &crs, 2.0),
    ];
    block.row([TITLE_ROWS[2], TITLE_ROWS[3]], &cells, 3.5, 2.5);
}

fn assignment_row(block: &mut TitleBlock, project: &str, client: &str) {
    let quarters = if client.is_empty() { 4.0 } else { 2.0 };
    let project = Cell { key: "project", label: "project", value: project.to_owned(), quarters };
    let client = (!client.is_empty()).then(|| Cell { key: "client", label: crate::lang::tr("opdrachtgever", "client"), value: client.to_owned(), quarters });
    block.row([TITLE_ROWS[5], TITLE_ROWS[6]], &std::iter::once(project).chain(client).collect::<Vec<_>>(), 4.5, 3.5);
}

#[allow(clippy::too_many_arguments)]
fn title_block(s: &mut Sheet, x0: f64, x1: f64, info: &SheetInfo, opt: &NlcsOptions, paper: &str, crs: &str, place: &str) {
    use crate::lang::tr;
    let mut block = TitleBlock { sheet: s, x0, y0: 10.0, width: x1 - x0 };
    for up in &TITLE_ROWS[1..TITLE_ROWS.len() - 1] {
        block.sheet.poly(TITLE, &[(x0, block.y0 + up), (x1, block.y0 + up)], false);
    }
    let row = |at: usize| [TITLE_ROWS[at], TITLE_ROWS[at + 1]];
    let cell = |key: &'static str, label: &'static str, value: &str, quarters: f64| Cell { key, label, value: value.to_owned(), quarters };

    sources_row(&mut block, &info.sources);
    let norm = if opt.discipline != NO_DISCIPLINE {
        Some(cell("discipline", tr("discipline", "discipline"), &opt.discipline, 1.0))
    } else {
        (is_in_the_netherlands(crs) && !info.has_layers_of_its_own).then(|| standards_cell(NLCS))
    };
    people_row(&mut block, info, norm);
    map_row(&mut block, &said(opt.scale), paper, crs);
    let drawing = [
        cell("number", tr("tekeningnummer", "drawing number"), &info.number, 1.0),
        cell("revision", tr("revisie", "revision"), &info.revision, 1.0),
        cell("status", tr("tekenstatus", "drawing status"), info.status_in_words(), 1.0),
        cell("date", tr("datum", "date"), &info.date, 1.0),
    ];
    block.row(row(3), &drawing, 3.5, 2.5);
    block.row(row(4), &[cell("subject", tr("onderwerp", "subject"), if info.subject.is_empty() { SheetInfo::usual_subject() } else { &info.subject }, 4.0)], 4.5, 3.5);
    assignment_row(&mut block, if info.project.is_empty() { place } else { &info.project }, &info.client);
    let [bottom, top] = row(6);
    block.label(x0, top, tr("bureau", "office"));
    block.fitted("office", [x0, bottom + 4.5], &info.office, block.width, if info.office.is_empty() { 2.5 } else { 5.0 });
}

const WHERE_A_LEGEND_IS_LONG: f64 = 0.7;
const LEGEND_ROWS: [f64; 4] = [5.0, 4.5, 4.0, 3.5];

const LEGEND_LINE: f64 = 2.6;
const HEADING: &str = "*";
const THE_LEGEND_ITSELF: &str = "";

enum Slot {
    Heading(f64, f64, String),
    Layer(f64, f64, usize),
}

struct LegendArea {
    x0: f64,
    y0: f64,
    top: f64,
    columns: usize,
    column: f64,
}

fn legend_slots(rows: &[(&str, usize)], row: f64, area: &LegendArea) -> Vec<Slot> {
    let (mut col, mut y) = (0, area.top);
    let mut group = if rows.iter().all(|(group, _)| *group == REST) { REST } else { "" };
    let mut slots = Vec::new();
    for (i, (g, lines)) in rows.iter().enumerate() {
        let tall = row + lines.saturating_sub(1) as f64 * LEGEND_LINE;
        let need = if *g != group { row + tall } else { tall };
        if y - need < area.y0 && col + 1 < area.columns {
            col += 1;
            y = area.top;
        }
        if y - need < area.y0 {
            break;
        }
        let x = area.x0 + col as f64 * area.column;
        if *g != group {
            slots.push(Slot::Heading(x, y, g.to_string()));
            y -= row;
            group = g;
        }
        slots.push(Slot::Layer(x, y, i));
        y -= tall;
    }
    slots
}

pub(crate) fn wrapped(text: &str, letters: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        for (at, piece) in broken_off(word, letters).into_iter().enumerate() {
            match lines.last_mut().filter(|line| at == 0 && line.chars().count() + 1 + piece.chars().count() <= letters) {
                Some(line) => {
                    line.push(' ');
                    line.push_str(&piece);
                }
                None => lines.push(piece),
            }
        }
    }
    lines
}

fn broken_off(word: &str, letters: usize) -> Vec<String> {
    const LEAST: usize = 3;
    let mut left: Vec<char> = word.chars().collect();
    let mut pieces = Vec::new();
    while left.len() > letters.max(LEAST) {
        let most = letters.max(LEAST) - 1;
        let longest = most.min(left.len() - LEAST).max(1);
        let taken = (LEAST.max(longest / 2)..=longest).rev().find(|at| starts_a_syllable(&left, *at)).unwrap_or(longest);
        pieces.push(left.drain(..taken).chain(['-']).collect());
    }
    pieces.push(left.into_iter().collect());
    pieces
}

fn starts_a_syllable(word: &[char], at: usize) -> bool {
    const SOUNDS_OF_SEVERAL_LETTERS: [&str; 6] = ["sch", "ch", "sh", "th", "ph", "qu"];
    let is_vowel = |at: usize| word.get(at).is_some_and(|letter| "aeiouyáéèëïóöü".contains(letter.to_lowercase().next().unwrap_or(*letter)));
    let stands_at = |sound: &str, from: usize| sound.chars().enumerate().all(|(n, letter)| word.get(from + n) == Some(&letter));
    let is_inside_a_sound = SOUNDS_OF_SEVERAL_LETTERS.iter().any(|sound| (1..sound.len()).any(|back| at >= back && stands_at(sound, at - back)));
    let sound = SOUNDS_OF_SEVERAL_LETTERS.iter().find(|sound| stands_at(sound, at)).map_or(1, |sound| sound.len());
    !is_vowel(at) && !is_inside_a_sound && is_vowel(at + sound)
}

fn legend_key(name: &str) -> LegendKey {
    if let Some(block) = symbol_in(name) {
        let (group, object, parts) = legend_key(drawn_on(name));
        return match nlcs::bgt_symbol_label(block) {
            Some(label) => (nlcs::BGT_SYMBOLS.into(), label.to_uppercase(), parts),
            None => (group, object, parts),
        };
    }
    let name = name.to_uppercase();
    if let Ok(p) = nlcs::parse_layer(&name) {
        return (p.group, p.object, [p.status.code().to_string(), p.discipline, p.element]);
    }
    if let Some(p) = nlcspp::layer::parse(&name) {
        let body = name.split_once("-OI-KL-").and_then(|(_, rest)| rest.rsplit_once('-')).map_or("", |(body, _)| body);
        return ("KL".into(), body.to_string(), [p.status, "OI".into(), p.element]);
    }
    let parts: Vec<&str> = name.splitn(5, '-').collect();
    let part = |i: usize| parts.get(i).copied().unwrap_or("").to_string();
    (part(2), part(3), [part(0), part(1), part(4)])
}

const REST: &str = "ZZ";

type LegendKey = (String, String, [String; 3]);

#[derive(Clone)]
struct Row<'a> {
    key: LegendKey,
    layers: Vec<&'a Layer>,
    as_bodies: bool,
    own_name: Option<String>,
}

impl Row<'_> {
    fn is_of(&self, key: &LegendKey) -> bool {
        self.key.0 == key.0 && self.key.1 == key.1 && self.key.2[..2] == key.2[..2]
    }
}

fn rows_as_drawn<'a>(drawn: &'a [Layer], pictures: &Pictures) -> Vec<Row<'a>> {
    let mut rows: Vec<Row> = Vec::new();
    for layer in drawn.iter().filter(|layer| !pictures.has_only_bodies(layer)) {
        let own_name = pictures.name(&layer.name).map(str::to_owned);
        let key = if own_name.is_some() { (REST.to_owned(), layer.name.clone(), Default::default()) } else { legend_key(&layer.name) };
        let belongs = |row: &&mut Row| row.is_of(&key) && !row.layers.iter().any(|other| pictures.are_marks_of_two_sources(other, layer)) || own_name.is_some() && row.own_name == own_name && row.layers.iter().any(|other| pictures.are_one_object(other, layer));
        match rows.iter_mut().find(belongs) {
            Some(row) => row.layers.push(layer),
            None => rows.push(Row { key, layers: vec![layer], as_bodies: false, own_name }),
        }
    }
    let mut rows = one_for_each_look(rows, pictures);
    let (named, shared): (Vec<&Layer>, Vec<&Layer>) = drawn.iter().filter(|layer| pictures.has_bodies(layer)).partition(|layer| pictures.in_the_panel(&layer.name).is_some());
    let mut bodies: Vec<Row> = Vec::new();
    for layer in named.into_iter().chain(shared) {
        let key = legend_key(&layer.name);
        let source = pictures.in_the_panel(&layer.name);
        let belongs = |row: &&mut Row| match source {
            Some(source) => row.own_name.as_deref() == Some(source),
            None => row.key.0 == key.0 && crate::words::in_common(&row.key.1, &key.1).is_some(),
        };
        match bodies.iter_mut().find(belongs) {
            Some(row) => row.layers.push(layer),
            None => bodies.push(Row { key, layers: vec![layer], as_bodies: true, own_name: source.map(str::to_owned) }),
        }
    }
    rows.extend(bodies);
    rows.sort_by(|a, b| (&a.key, a.as_bodies).cmp(&(&b.key, b.as_bodies)));
    rows
}

fn one_for_each_look<'a>(rows: Vec<Row<'a>>, pictures: &Pictures) -> Vec<Row<'a>> {
    let is_named = |row: &Row| row.own_name.is_some() || row.layers.iter().any(|layer| pictures.is_described(layer));
    let is_beside = |one: &Row, other: &Row| !is_named(one) && !is_named(other) && one.key.0 == other.key.0 && one.key.2[..2] == other.key.2[..2];
    let is_under = |object: &str, name: &str| object.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('_'));
    let fits_another_look = |name: &str, row: &Row| rows.iter().any(|other| is_beside(other, row) && is_under(&other.key.1, name) && !are_alike(other, row, pictures));
    let mut apart: Vec<Row> = Vec::new();
    for row in &rows {
        let like = apart.iter_mut().filter(|other| is_beside(other, row) && are_alike(other, row, pictures)).find_map(|other| {
            let shared = crate::words::in_common(&other.key.1, &row.key.1).filter(|name| !fits_another_look(name, row))?;
            Some((other, shared))
        });
        match like {
            Some((other, name)) => other.key.1 = name,
            None => apart.push(row.clone()),
        }
    }
    apart
}

fn legend_names(rows: &[Row], pictures: &Pictures) -> Vec<String> {
    let in_the_panel: Vec<Option<&str>> = rows.iter().map(|row| row.layers.iter().find_map(|layer| pictures.in_the_panel(&layer.name))).collect();
    let alone = |name: &&str| in_the_panel.iter().filter(|other| **other == Some(*name)).count() == 1;
    let name = |(row, panel): (&Row, &Option<&str>)| {
        if let Some(own) = row.own_name.as_ref().filter(|_| !row.as_bodies) {
            let layer = crate::words::layer_in_words(&row.layers[0].name);
            let is_the_only_one = rows.iter().filter(|other| !other.as_bodies && other.own_name.as_ref() == Some(own)).count() == 1;
            return if is_the_only_one || layer.eq_ignore_ascii_case(own) { own.clone() } else { format!("{own} ({layer})") };
        }
        if let Some(said) = row.layers.iter().find(|layer| pictures.is_described(layer)).and_then(|layer| pictures.in_the_panel(&layer.name)) {
            return said.to_owned();
        }
        let [status, discipline, _] = &row.key.2;
        let same = || rows.iter().filter(|other| other.key.0 == row.key.0 && other.key.1 == row.key.1);
        let status = same().any(|other| other.key.2[0] != *status).then(|| crate::words::status_in_words(status));
        let discipline = same().any(|other| other.key.2[1] != *discipline).then_some(discipline.as_str());
        let as_bodies = (row.as_bodies && same().any(|other| !other.as_bodies)).then_some("3D");
        let beside = |is_thinner: &dyn Fn(&Layer, &Layer) -> bool| rows.iter().filter(|other| other.key.0 == row.key.0).any(|other| other.layers.iter().any(|other| row.layers.iter().any(|own| is_thinner(own, other))));
        let line = match (beside(&|own, other| pictures.is_thinner(own, other)), beside(&|own, other| pictures.is_thinner(other, own))) {
            (true, false) => Some(crate::lang::tr("dunne lijn", "thin line")),
            (false, true) => Some(crate::lang::tr("dikke lijn", "thick line")),
            _ => None,
        };
        if let Some(name) = panel.filter(alone) {
            return with_differences(name, [status, discipline, None, line]);
        }
        with_differences(&crate::words::plain_name(&row.key.1), [status, discipline, as_bodies, line])
    };
    rows.iter().zip(&in_the_panel).map(name).collect()
}

fn are_alike(one: &Row, other: &Row, pictures: &Pictures) -> bool {
    !one.as_bodies && !other.as_bodies && pictures.look_of(&one.layers) == pictures.look_of(&other.layers)
}

fn both_names(one: &str, other: &str) -> String {
    let split = |name: &str| name.strip_suffix(')').and_then(|name| name.split_once(" (")).map(|(name, more)| (name.to_owned(), more.to_owned()));
    match (split(one), split(other)) {
        (Some((name, more)), Some((_, same))) if more == same => format!("{name}, {other}"),
        (Some((name, more)), Some((same, other))) if name == same => format!("{name} ({more}, {other})"),
        _ => format!("{one}, {}", without_the_same_beginning(one, other)),
    }
}

fn without_the_same_beginning<'a>(one: &str, other: &'a str) -> &'a str {
    let same: usize = one.split_inclusive(' ').zip(other.split_inclusive(' ')).take_while(|(one, other)| one == other).map(|(word, _)| word.len()).sum();
    if other[same..].is_empty() { other } else { &other[same..] }
}

fn says_what_looks_alike<'a>(rows: Vec<Row<'a>>, names: Vec<String>, pictures: &Pictures) -> (Vec<Row<'a>>, Vec<String>) {
    let is_typed = |row: &Row| row.layers.iter().any(|layer| pictures.typed_name(layer).is_some());
    let mut told: Vec<(Row, String)> = Vec::new();
    for (row, name) in rows.into_iter().zip(names) {
        let like = told.iter_mut().find(|(other, _)| other.key.0 == row.key.0 && !is_typed(other) && !is_typed(&row) && are_alike(other, &row, pictures));
        match like {
            Some((_, first)) if *first == name => {}
            Some((_, first)) => *first = both_names(first, &name),
            None => told.push((row, name)),
        }
    }
    let elsewhere: Vec<Vec<String>> = told
        .iter()
        .map(|(row, _)| {
            let groups: BTreeSet<String> = told.iter().filter(|(other, _)| other.key.0 != row.key.0 && !is_typed(row) && are_alike(other, row, pictures)).map(|(other, _)| pictures.heading(&other.key.0)).collect();
            groups.into_iter().collect()
        })
        .collect();
    told.into_iter()
        .zip(elsewhere)
        .map(|((row, name), groups)| {
            let told = groups.join(", ");
            let name = if groups.is_empty() { name } else { crate::lang::tr_format!("{name}, zelfde teken als bij {told}", "{name}, same symbol as under {told}") };
            (row, name)
        })
        .unzip()
}

fn with_differences(name: &str, differences: [Option<&str>; 4]) -> String {
    let differences: Vec<&str> = differences.into_iter().flatten().collect();
    if differences.is_empty() { name.to_owned() } else { format!("{name} ({})", differences.join(", ")) }
}

fn legend(s: &mut Sheet, drawn: &[Layer], pictures: &Pictures, x0: f64, x1: f64, y0: f64, y1: f64) -> Listed {
    let rows = rows_as_drawn(drawn, pictures);
    let names = legend_names(&rows, pictures);
    let (rows, names) = says_what_looks_alike(rows, names, pictures);
    let typed: Vec<Option<&String>> = rows.iter().map(|row| row.layers.iter().find_map(|layer| pictures.typed_name(layer))).collect();
    let names: Vec<String> = names.into_iter().zip(&typed).map(|(name, typed)| typed.map_or(name, |typed| (*typed).clone())).collect();
    let total = rows.len();
    let laid_out = |wide: f64, row: f64, columns: usize, y0: f64| {
        let column = (x1 - x0) / columns as f64;
        let area = LegendArea { x0, y0, top: y1 - 12.0, columns, column };
        let letters = ((column - 18.0) / (1.8 * wide)).max(4.0) as usize;
        let names: Vec<Vec<String>> = names.iter().map(|name| wrapped(name, letters)).collect();
        let tall: Vec<(&str, usize)> = rows.iter().zip(&names).map(|(row, lines)| (row.key.0.as_str(), lines.len())).collect();
        let slots = legend_slots(&tall, row, &area);
        let shown = slots.iter().filter(|slot| matches!(slot, Slot::Layer(..))).count();
        (slots, names, shown, row, columns, wide)
    };
    let ways = LEGEND_ROWS.into_iter().flat_map(|row| [1, 2].map(|columns| (WHERE_A_LEGEND_IS_LONG, row, columns)));
    let ways = LEGEND_ROWS.map(|row| (1.0, row, 1)).into_iter().chain(ways);
    let least = LEGEND_ROWS[LEGEND_ROWS.len() - 1];
    let whole = ways.map(|(wide, row, columns)| laid_out(wide, row, columns, y0)).find(|(_, _, shown, ..)| *shown == total);
    let (slots, names, shown, row, columns, wide) = whole.unwrap_or_else(|| laid_out(WHERE_A_LEGEND_IS_LONG, least, 2, y0 + least));
    let put = |x: f64, y: f64, value: &str, mm: f64, marked: Vec<(&'static str, String)>, s: &mut Sheet| {
        let text = s.text("LEGENDA", x, y, value, mm, true);
        if let EntityType::Text(text) = text {
            text.width_factor = wide;
        }
        marks::add(text, marked);
    };
    let heading = |x: f64, y: f64, of: &str, mm: f64, s: &mut Sheet| {
        let typed = pictures.typed_heading(of).map(|_| (marks::TYPED, "1".to_owned()));
        put(x, y, &pictures.heading(of), mm, [(marks::ROW, format!("{HEADING}{of}"))].into_iter().chain(typed).collect(), s);
    };
    heading(x0, y1 - 3.0, THE_LEGEND_ITSELF, 3.5, s);
    for slot in &slots {
        match slot {
            Slot::Heading(x, y, g) => heading(*x, *y, g, 2.5, s),
            Slot::Layer(x, y, i) => {
                s.sample(&rows[*i].layers, rows[*i].as_bodies, pictures, *x, *y, row);
                for (at, line) in names[*i].iter().enumerate() {
                    let marked = [(marks::ROW, rows[*i].layers[0].name.clone())].into_iter().chain(typed[*i].map(|_| (marks::TYPED, "1".to_owned()))).collect();
                    put(x + 16.0, y - at as f64 * LEGEND_LINE, line, 1.8, marked, s);
                }
            }
        }
    }
    if shown < total {
        let rest = total - shown;
        let more = crate::lang::tr_format!("… en nog {rest} regels", "… and {rest} more lines");
        put(x0 + (x1 - x0) / 2.0, y0 + row / 2.0, &more, 1.8, Vec::new(), s);
    }
    Listed { shown, total, columns }
}

pub struct Parts(Sheet);

impl Parts {
    pub fn new(origin: XY, k: f64, opt: &NlcsOptions) -> Parts {
        Parts(Sheet { origin, k, out: Vec::new(), status: nlcs::Status::B, discipline: opt.discipline.clone() })
    }

    pub fn frame(&mut self, w: f64, h: f64) {
        self.0.rect("TEKENBLAD_KADER_AFSNIJMARKERING", 0.0, 0.0, w, h);
        self.0.rect("TEKENBLAD_KADER", 20.0, 10.0, w - 10.0, h - 10.0);
    }

    pub fn rect(&mut self, layer: &str, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.0.rect(layer, x0, y0, x1, y1);
    }

    pub fn line(&mut self, layer: &str, pts: &[(f64, f64)]) {
        self.0.poly(layer, pts, false);
    }

    pub fn text(&mut self, layer: &str, x: f64, y: f64, value: &str, mm: f64, left: bool) {
        self.0.text(layer, x, y, value, mm, left);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn title_block(&mut self, x0: f64, x1: f64, info: &SheetInfo, opt: &NlcsOptions, paper: &str, crs: &str, place: &str) {
        title_block(&mut self.0, x0, x1, info, opt, paper, crs, place);
    }

    pub const TITLE_H: f64 = TITLE_H;

    pub fn legend(&mut self, drawn: &[Layer], x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
        let Listed { shown, total, .. } = legend(&mut self.0, drawn, &Pictures::default(), x0, x1, y0, y1);
        (shown, total)
    }

    pub fn legend_as_drawn(&mut self, drawn: &Legend, x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
        let Listed { shown, total, .. } = legend(&mut self.0, &drawn.layers, &drawn.pictures, x0, x1, y0, y1);
        (shown, total)
    }

    pub fn scale_bar(&mut self, x: f64, y: f64, scale: f64) {
        scale_bar(&mut self.0, x, y, scale);
    }

    pub fn finish(self) -> Vec<(LayerSpec, Vec<EntityType>)> {
        self.0.out
    }
}

#[cfg(test)]
pub(crate) mod test_drawing {
    use super::*;
    use ocs_plugin_api::host::codec::Line;
    use ocs_plugin_api::host::{ExtendedDataRecord, PluginRequestSender};
    use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};
    use ocs_plugin_api::shm::{DocumentSnapshotStore, DocumentViewDataV4, EntityViewV4};

    pub(crate) struct Drawing {
        pub entities: Vec<EntityType>,
        pub blocks: HashMap<String, Vec<EntityType>>,
        pub unreadable: bool,
        pub queries: std::sync::Mutex<Vec<serde_json::Value>>,
        pub view: Option<DocumentSnapshotStore<DocumentViewDataV4>>,
    }

    impl Drawing {
        pub(crate) fn with_blocks(self, doc: &CadDocument) -> Drawing {
            Drawing { blocks: LegendSource::of(doc.clone()).blocks.expect("a drawing of its own has its blocks").defs, ..self }
        }

        fn extents(&self, e: &EntityType) -> [f64; 4] {
            let parts = match e {
                EntityType::Insert(i) => self.blocks.get(&i.block_name.to_uppercase()).map(|def| i.explode(def)),
                _ => None,
            };
            let boxes: Vec<_> = parts.map_or_else(|| vec![e.as_entity().bounding_box()], |p| p.iter().map(|e| e.as_entity().bounding_box()).collect());
            boxes.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, x| [b[0].min(x.min.x), b[1].min(x.min.y), b[2].max(x.max.x), b[3].max(x.max.y)])
        }
    }

    impl PluginRequestSender for Drawing {
        fn request(&self, req: Q) -> Result<A, ocs_plugin_api::host::PluginRequestError> {
            use ocs_plugin_api::host::EntityPage;
            Ok(match req {
                Q::QueryEntities { query } => {
                    let q: serde_json::Value = serde_json::from_str(&query).unwrap();
                    self.queries.lock().unwrap().push(q.clone());
                    if self.unreadable {
                        return Ok(A::EntityPage(Err("query: drawing busy".into())));
                    }
                    let b: Vec<f64> = q["bounds"].as_array().expect("a spatial query").iter().map(|v| v.as_f64().unwrap()).collect();
                    let hits: Vec<EntityType> = self
                        .entities
                        .iter()
                        .filter(|e| q["handles"].as_array().is_none_or(|h| h.iter().any(|h| *h == format!("{:X}", e.common().handle.value()))))
                        .filter(|e| {
                            let x = self.extents(e);
                            !(x[2] < b[0] || x[3] < b[1] || x[0] > b[2] || x[1] > b[3])
                        })
                        .cloned()
                        .collect();
                    let (offset, limit) = (q["offset"].as_u64().unwrap_or(0) as usize, q["limit"].as_u64().unwrap_or(1000) as usize);
                    let count = hits.len();
                    let page: Vec<EntityType> = hits.into_iter().skip(offset).take(limit).collect();
                    let next = (offset + page.len() < count).then_some((offset + page.len()) as u64);
                    A::EntityPage(Ok(EntityPage { entities: page, count: count as u64, next_offset: next }))
                }
                Q::OpenDocumentViewV4 { .. } => A::DocumentViewV4 { path: self.view.as_ref().unwrap().path().display().to_string(), version: 1 },
                Q::CloseDocumentViewV4 { .. } => A::Ok,
                Q::AddLayer(_) => A::OptHandle(None),
                Q::TableOperation { .. } => A::TableResult(Ok(ocs_plugin_api::host::codec::Handle::NULL)),
                Q::PushInfo(_) => A::Ok,
                other => panic!("unexpected request: {other:?}"),
            })
        }
    }

    pub(crate) fn element(layer: &str, e: [f64; 4]) -> EntityType {
        let mut line = EntityType::Line(Line::from_points(Vector3::new(e[0], e[1], 0.0), Vector3::new(e[2], e[3], 0.0)));
        line.common_mut().layer = layer.to_string();
        line
    }

    pub(crate) fn legacy_sample(layer: &str, e: [f64; 4]) -> EntityType {
        let mut sample = element(layer, e);
        let mut record = ExtendedDataRecord::new(bridge::XDATA_APP);
        record.add_value(XDataValue::String(format!("{}={}", SAMPLE.0, SAMPLE.1)));
        sample.common_mut().extended_data.add_record(record);
        sample
    }

    pub(crate) fn drawing(entities: &[(&str, [f64; 4])]) -> Drawing {
        Drawing { entities: entities.iter().map(|(l, e)| element(l, *e)).collect(), blocks: HashMap::new(), unreadable: false, queries: Default::default(), view: None }
    }

    pub(crate) fn define(doc: &mut CadDocument, name: &str, parts: Vec<EntityType>) {
        let mut record = ocs_plugin_api::host::codec::tables::BlockRecord::new(name);
        record.handle = doc.allocate_handle();
        let owner = record.handle;
        doc.block_records.add(record).unwrap();
        for mut e in parts {
            e.common_mut().owner_handle = owner;
            doc.add_entity(e).unwrap();
        }
    }

    pub(crate) fn symbol(layer: &str, block: &str, at: XY, rotation: f64) -> EntityType {
        let mut i = ocs_plugin_api::host::codec::entities::Insert::new(block, Vector3::new(at[0], at[1], 0.0));
        i.rotation = rotation;
        let mut e = EntityType::Insert(i.into());
        e.common_mut().layer = layer.to_string();
        e
    }

    pub(crate) fn in_drawing<R>(tab: u64, mut drawing: Drawing, f: impl FnOnce() -> R) -> (R, std::sync::Arc<Drawing>) {
        for (i, e) in drawing.entities.iter_mut().enumerate() {
            e.common_mut().handle = Handle::new(i as u64 + 1);
        }
        let mut view = DocumentSnapshotStore::new(tab, 1 << 24).unwrap();
        view.publish(&DocumentViewDataV4 { layers: Vec::new(), app_ids: Vec::new(), entities: drawing.entities.iter().map(EntityViewV4::from).collect() }).unwrap();
        drawing.view = Some(view);
        let host = std::sync::Arc::new(drawing);
        let target = bridge::Target { sender: host.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        (bridge::with_command_context(target, None, None, f), host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::Color;

    fn drawn(group: &str, name: &str, element: Element) -> LayerSpec {
        nlcs::layer(nlcs::object_by_name(group, name).expect("NLCS object"), nlcs::Status::B, "XX", element)
    }

    fn samples(layers: &[Layer]) -> Vec<EntityType> {
        let mut parts = Parts::new([1000.0, 2000.0], 0.5, &NlcsOptions::default());
        assert_eq!(parts.legend(layers, 0.0, 170.0, 0.0, 200.0), (layers.len(), layers.len()));
        let out = parts.finish();
        for (spec, ents) in &out {
            assert!(spec.name.contains("-AL-"), "sheet part on content layer {}", spec.name);
            for e in ents {
                assert_eq!(e.common().layer, spec.name);
            }
        }
        let samples: Vec<EntityType> = out.into_iter().filter(|(spec, _)| spec.name == "B-XX-AL-LEGENDA-G").flat_map(|(_, e)| e).collect();
        assert!(samples.iter().all(is_legend_sample), "marked as sheet");
        samples
    }

    fn look(e: &EntityType) -> (Color, LineWeight, String) {
        (e.common().color, e.common().line_weight, e.common().linetype.clone())
    }

    #[test]
    fn legend_samples_sit_on_the_legend_layer_in_the_style_of_their_layer() {
        let axis = drawn("AM", "AS_WEG", Element::G);
        let symbol = drawn("GR", "SOORTAANDUIDING", Element::S);
        let mut cable = drawn("AM", "AS", Element::G);
        cable.true_color = Some((12, 34, 56));
        let samples = samples(&[axis.clone(), symbol.clone(), cable.clone()].map(|spec| as_drawn(spec, None)));
        assert_eq!(samples.len(), 3);
        let lw = |spec: &LayerSpec| LineWeight::from_value(spec.lineweight.expect("NLCS lineweight"));
        assert_eq!(look(&samples[0]), (Color::Rgb { r: 12, g: 34, b: 56 }, lw(&cable), "AM-AS-SO".to_string()));
        assert_eq!(look(&samples[1]), (Color::Index(axis.color), lw(&axis), "AM-AS-SO".to_string()));
        assert!(matches!(samples[1], EntityType::LwPolyline(_)));
        assert!((samples[1].common().linetype_scale - 0.5 * 12.0 / 26.0).abs() < 1e-9, "the whole pattern shows in the sample");
        assert!(matches!(samples[2], EntityType::Circle(_)), "a symbol sample is a marker");
        assert_eq!(look(&samples[2]), (Color::Index(symbol.color), lw(&symbol), "Continuous".to_string()));
    }

    #[test]
    fn a_legend_sample_shows_the_pen_its_layer_has_in_the_drawing() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let axis = drawn("AM", "AS_WEG", Element::G);
        let mut doc = CadDocument::new();
        let mut layer = Layer::new(&asphalt.name);
        layer.color = Color::Index(5);
        layer.line_weight = LineWeight::Value(35);
        layer.line_type = "DASHED".into();
        let _ = doc.layers.add(layer);
        let samples = samples(&[as_drawn(asphalt.clone(), Some(&doc.layers)), as_drawn(axis.clone(), Some(&doc.layers))]);
        assert_eq!(look(&samples[0]), (Color::Index(axis.color), LineWeight::from_value(axis.lineweight.unwrap()), "AM-AS-SO".to_string()));
        assert_eq!(look(&samples[1]), (Color::Index(5), LineWeight::Value(35), "DASHED".to_string()));
    }

    #[test]
    fn a_mark_with_spaces_is_a_legend_sample_too() {
        use ocs_plugin_api::host::{codec::Point, ExtendedDataRecord};
        let mut record = ExtendedDataRecord::new(bridge::XDATA_APP);
        record.add_value(XDataValue::String(" bron = tekenblad ".into()));
        let mut sample = EntityType::Point(Point::default());
        sample.common_mut().extended_data.add_record(record);
        assert!(is_legend_sample(&sample));
    }

    #[test]
    fn the_last_source_of_an_element_decides() {
        use ocs_plugin_api::host::{codec::Point, ExtendedDataRecord};
        let mut record = ExtendedDataRecord::new(bridge::XDATA_APP);
        record.add_value(XDataValue::String("bron=tekenblad".into()));
        record.add_value(XDataValue::String("bron=BGT".into()));
        let mut element = EntityType::Point(Point::default());
        element.common_mut().extended_data.add_record(record);
        assert!(!is_legend_sample(&element));
    }

    #[test]
    fn a_legend_sample_of_a_layer_on_the_default_lineweight_keeps_that_weight() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let mut doc = CadDocument::new();
        let mut layer = Layer::new(&asphalt.name);
        layer.line_weight = LineWeight::Default;
        let _ = doc.layers.add(layer);
        let samples = samples(&[as_drawn(asphalt, Some(&doc.layers))]);
        assert_eq!(samples[0].common().line_weight, DEFAULT_WEIGHT);
        assert_eq!(DEFAULT_WEIGHT, LineWeight::Value(25));
    }
    use test_drawing::{define, drawing, element, in_drawing, legacy_sample, symbol, Drawing};

    const WINDOW: &[Window] = &[[[1000.0, 2000.0], [1100.0, 2000.0], [1100.0, 2080.0], [1000.0, 2080.0]]];

    fn names(legend: &Legend) -> Vec<String> {
        let mut n: Vec<String> = legend.layers.iter().map(|l| l.name.clone()).collect();
        n.sort();
        n
    }

    #[test]
    fn the_legend_lists_the_layers_of_the_drawing_in_the_map_window() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let canal = drawn("AM", "AS_WATERGANG", Element::G);
        let hedge = drawn("GR", "HAAG", Element::G);
        let mut doc = CadDocument::new();
        for spec in [&asphalt, &grass, &canal, &hedge] {
            let _ = doc.layers.add(Layer::new(&spec.name));
        }
        let mut blue = Layer::new(&asphalt.name);
        blue.color = Color::Index(5);
        let _ = doc.layers.remove(&asphalt.name);
        let _ = doc.layers.add(blue);
        for name in ["B-XX-AL-LEGENDA-G", "B-XX-VH-GESLOTENVERHARDING_ASFALT-T", "0"] {
            let _ = doc.layers.add(Layer::new(name));
        }
        let host = drawing(&[
            (&asphalt.name, [1010.0, 2010.0, 1020.0, 2020.0]),
            (&grass.name, [1090.0, 2040.0, 1200.0, 2050.0]),
            (&hedge.name, [1090.0, 1990.0, 1200.0, 2010.0]),
            (&canal.name, [3000.0, 3000.0, 3100.0, 3100.0]),
            ("B-XX-AL-LEGENDA-G", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("B-XX-VH-GESLOTENVERHARDING_ASFALT-T", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("0", [1010.0, 2010.0, 1020.0, 2020.0]),
        ]);
        let (legend, _) = in_drawing(9_101, host, || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(names(&legend), vec![grass.name.clone(), asphalt.name.clone()]);
        let shown = legend.layers.iter().find(|l| l.name == asphalt.name).unwrap();
        assert_eq!(shown.color, Color::Index(5), "the pen of the drawing");
        assert!(legend.note.is_none(), "{:?}", legend.note);
    }

    #[test]
    fn a_large_drawing_gives_its_layers_from_one_look_at_the_host() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let mut entities: Vec<(&str, [f64; 4])> = vec![(&grass.name, [1050.0, 2050.0, 1051.0, 2051.0]), ("B-XX-AL-KADER-G", [1000.0, 2000.0, 1100.0, 2080.0])];
        entities.extend(std::iter::repeat_n((asphalt.name.as_str(), [1010.0, 2010.0, 1020.0, 2020.0]), 2500));
        let (legend, host) = in_drawing(9_102, drawing(&entities), || legend_layers(WINDOW, None));
        assert_eq!(names(&legend), vec![grass.name.clone(), asphalt.name.clone()]);
        assert_eq!(legend.layers[0].color, Color::Index(if legend.layers[0].name == asphalt.name { asphalt.color } else { grass.color }));
        let queries = host.queries.lock().unwrap();
        assert_eq!(queries.len(), 1, "{queries:?}");
        assert!(legend.note.is_none(), "{:?}", legend.note);
    }

    #[test]
    fn a_large_drawing_keeps_a_cable_layer_in_small_letters() {
        let cable = drawn("KL", "ET_MS_10 kV", Element::G);
        let mut entities: Vec<(&str, [f64; 4])> = vec![("B-XX-KL-ET_MS_10 kV-G", [1050.0, 2050.0, 1051.0, 2051.0])];
        entities.extend(std::iter::repeat_n(("0", [1010.0, 2010.0, 1020.0, 2020.0]), 2500));
        let (legend, _) = in_drawing(9_190, drawing(&entities), || legend_layers(WINDOW, None));
        assert_eq!(names(&legend), vec!["B-XX-KL-ET_MS_10 KV-G".to_string()]);
        assert_eq!(legend.layers[0].color, Color::Index(cable.color));
    }

    #[test]
    fn an_unreadable_drawing_falls_back_to_the_session_and_says_so() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let unreadable = || Drawing { unreadable: true, ..drawing(&[(&asphalt.name, [1010.0, 2010.0, 1020.0, 2020.0])]) };
        let (legend, _) = in_drawing(9_103, unreadable(), || legend_layers(WINDOW, None));
        assert!(legend.layers.is_empty());
        assert!(legend.note.is_some(), "an empty legend is never silent");
        let (legend, _) = in_drawing(9_104, unreadable(), || {
            bridge::ensure_nlcs_layer(&asphalt);
            legend_layers(WINDOW, None)
        });
        assert_eq!(names(&legend), vec![asphalt.name.clone()]);
        assert!(legend.note.is_some(), "says the drawing could not be read");
    }

    #[test]
    fn an_empty_map_window_is_said() {
        let (legend, _) = in_drawing(9_105, drawing(&[("0", [1010.0, 2010.0, 1020.0, 2020.0])]), || legend_layers(WINDOW, Some(&LegendSource::of(CadDocument::new()))));
        assert!(legend.layers.is_empty());
        assert!(legend.note.is_some());
    }

    #[test]
    fn a_layer_in_lower_case_keeps_its_nlcs_name() {
        let symbol = drawn("GR", "GRAS", Element::S);
        let lower = symbol.name.to_lowercase();
        let mut doc = CadDocument::new();
        let mut layer = Layer::new(&lower);
        layer.color = Color::Index(3);
        let _ = doc.layers.add(layer);
        let (legend, _) = in_drawing(9_106, drawing(&[(&lower, [1010.0, 2010.0, 1020.0, 2020.0])]), || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(names(&legend), vec![symbol.name.clone()]);
        assert_eq!(legend.layers[0].color, Color::Index(3));
        let samples = samples(&legend.layers);
        assert!(matches!(samples[0], EntityType::Circle(_)), "a symbol sample");
    }

    #[test]
    fn a_long_legend_closes_up_and_counts_what_does_not_fit() {
        let layers: Vec<Layer> = (0..20_000u32)
            .filter_map(crate::nlcs::object)
            .filter(|o| o.group == "VH" && o.name.len() < 28)
            .zip((1..=250).cycle())
            .map(|(o, color)| Layer { color: Color::Index(color), ..as_drawn(nlcs::layer(o, nlcs::Status::B, "XX", Element::G), None) })
            .take(250)
            .collect();
        let mut parts = Parts::new([0.0, 0.0], 1.0, &NlcsOptions::default());
        let (shown, total) = parts.legend(&layers, 0.0, 175.0, 0.0, 180.0);
        assert!(shown < total, "{shown} of {total}");
        assert!(shown > 70, "rows close up: {shown}");
        let texts: Vec<String> = parts.finish().into_iter().flat_map(|(_, e)| e).filter_map(|e| match e {
            EntityType::Text(t) => Some(t.value),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|t| t.contains(&(total - shown).to_string())), "the rest is counted: {texts:?}");
    }

    fn legend_texts(layers: &[Layer]) -> Vec<String> {
        let mut parts = Parts::new([0.0, 0.0], 1.0, &NlcsOptions::default());
        parts.legend(layers, 0.0, 170.0, 0.0, 200.0);
        parts
            .finish()
            .into_iter()
            .flat_map(|(_, e)| e)
            .filter_map(|e| match e {
                EntityType::Text(t) => Some(t.value),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_legacy_legend_sample_is_no_element_of_its_layer() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let mut doc = CadDocument::new();
        for spec in [&asphalt, &grass] {
            let _ = doc.layers.add(Layer::new(&spec.name));
        }
        let inside = [1010.0, 2010.0, 1020.0, 2020.0];
        let only_sample = || Drawing { entities: vec![legacy_sample(&asphalt.name, inside), element(&grass.name, inside)], ..drawing(&[]) };
        let sample_first = || Drawing { entities: vec![legacy_sample(&asphalt.name, inside), element(&asphalt.name, inside)], ..drawing(&[]) };
        let source = LegendSource::of(doc);
        for (tab, source) in [(9_107u64, Some(&source)), (9_108, None)] {
            let (legend, _) = in_drawing(tab, only_sample(), || legend_layers(WINDOW, source));
            assert_eq!(names(&legend), vec![grass.name.clone()], "with the layer table: {}", source.is_some());
        }
        for (tab, source) in [(9_109u64, Some(&source)), (9_110, None)] {
            let (legend, _) = in_drawing(tab, sample_first(), || legend_layers(WINDOW, source));
            assert_eq!(names(&legend), vec![asphalt.name.clone()], "with the layer table: {}", source.is_some());
        }
    }

    #[test]
    fn an_nlcspp_revision_layer_stays_in_the_legend() {
        let revision = "R-OI-KL-DATA_TELECOM_AANSLUITNET-G";
        let mut doc = CadDocument::new();
        let mut layer = Layer::new(revision);
        layer.color = Color::Index(200);
        let _ = doc.layers.add(layer);
        let host = || drawing(&[(revision, [1010.0, 2010.0, 1020.0, 2020.0])]);
        let (legend, _) = in_drawing(9_111, host(), || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(names(&legend), vec![revision.to_string()]);
        assert_eq!(legend.layers[0].color, Color::Index(200));
        let spec = crate::nlcspp_host::spec(revision);
        let (legend, _) = in_drawing(9_112, host(), || {
            bridge::ensure_nlcs_layer(&spec);
            legend_layers(WINDOW, None)
        });
        assert_eq!(names(&legend), vec![revision.to_string()]);
        assert_eq!(legend.layers[0].color, bridge::nlcs_color(&spec));
        assert_eq!(samples(&legend.layers).len(), 1);
        assert!(legend_texts(&legend.layers).iter().any(|t| *t == crate::words::plain_name("DATA_TELECOM_AANSLUITNET")), "{:?}", legend_texts(&legend.layers));
    }

    #[test]
    fn each_layer_has_a_row_of_its_own() {
        let grass = drawn("GR", "GRAS", Element::G);
        let new_grass = nlcs::layer(nlcs::object_by_name("GR", "GRAS").unwrap(), nlcs::Status::N, "XX", Element::G);
        let canal = drawn("GW", "WATERGANG", Element::G);
        let works = drawn("GW", "WATERGANG-WERK", Element::G);
        let mut doc = CadDocument::new();
        for (name, color) in [(&new_grass.name, 200), (&works.name, 201)] {
            let mut pen = Layer::new(name);
            pen.color = Color::Index(color);
            let _ = doc.layers.add(pen);
        }
        let layers: Vec<Layer> = [&grass, &new_grass, &canal, &works].into_iter().map(|spec| as_drawn(spec.clone(), Some(&doc.layers))).collect();
        let colors: Vec<Color> = samples(&layers).iter().map(|e| e.common().color).collect();
        assert_eq!(colors.len(), 4);
        assert_eq!(colors.iter().filter(|c| **c == Color::Index(200)).count(), 1, "{colors:?}");
        let texts = legend_texts(&layers);
        let named = crate::words::plain_name;
        let grass = |status: &str| format!("{} ({})", named("GRAS"), crate::words::status_in_words(status));
        for label in [grass("B"), grass("N"), named("WATERGANG"), named("WATERGANG-WERK")] {
            assert!(texts.iter().any(|t| *t == label), "{label} in {texts:?}");
        }
    }

    const DIAMOND: &[Window] = &[[[1050.0, 2000.0], [1100.0, 2050.0], [1050.0, 2100.0], [1000.0, 2050.0]]];

    #[test]
    fn a_block_reference_counts_by_what_it_draws_in_the_window() {
        let tree = drawn("GR", "BOOM", Element::S);
        let hydrant = drawn("KL", "WATER_BRANDLEIDING_BRANDHYDRANT", Element::S);
        let mark = drawn("GR", "SOORTAANDUIDING", Element::S);
        let mut doc = CadDocument::new();
        for spec in [&tree, &hydrant, &mark] {
            let _ = doc.layers.add(Layer::new(&spec.name));
        }
        define(&mut doc, "Pijl", vec![element("0", [0.0, 0.0, 40.0, 0.0])]);
        let symbols = || {
            let entities = vec![
                symbol(&tree.name, "PIJL", [1120.0, 2060.0], std::f64::consts::PI),
                symbol(&hydrant.name, "PIJL", [1060.0, 2005.0], 0.0),
                symbol(&mark.name, "PIJL", [1030.0, 2050.0], 0.0),
            ];
            Drawing { entities, ..drawing(&[]) }.with_blocks(&doc)
        };
        let source = LegendSource::of(doc.clone());
        let (legend, _) = in_drawing(9_113, symbols(), || legend_layers(DIAMOND, Some(&source)));
        assert_eq!(names(&legend), vec![tree.name.clone(), mark.name.clone()]);
        let (legend, _) = in_drawing(9_114, symbols(), || legend_layers(DIAMOND, None));
        assert_eq!(names(&legend), vec![mark.name.clone()], "by insertion point");
    }

    #[test]
    fn an_element_counts_by_its_geometry_in_a_turned_window() {
        use ocs_plugin_api::host::codec::{Arc, Vector3};
        let w = &DIAMOND[0];
        let shows = |e: EntityType| !legend_layers_of(&e, DIAMOND, None).is_empty();
        let line = |a: XY, b: XY| element("0", [a[0], a[1], b[0], b[1]]);
        assert!(shows(line([990.0, 2060.0], [1110.0, 2060.0])), "a line through the window");
        assert!(!shows(line([1080.0, 2005.0], [1099.0, 2030.0])), "a line in the lower right corner");
        let arc = |c: XY, r: f64, a0: f64, a1: f64| EntityType::Arc(Arc { center: Vector3::new(c[0], c[1], 0.0), radius: r, start_angle: a0, end_angle: a1, ..Arc::default() });
        assert!(shows(arc([1050.0, 1990.0], 15.0, 0.0, std::f64::consts::PI)), "an arc bulging into the window");
        assert!(!shows(arc([1095.0, 2005.0], 5.0, 0.0, std::f64::consts::PI)), "an arc in the corner");
        let mut around = LwPolyline::new();
        for p in [[990.0, 1990.0], [1110.0, 1990.0], [1110.0, 2110.0], [990.0, 2110.0]] {
            around.add_point(Vector2::new(p[0], p[1]));
        }
        around.is_closed = true;
        assert!(!shows(EntityType::LwPolyline(around)), "an outline around the window shows none of its lines");
        assert!(Outline { paths: vec![vec![[990.0, 1990.0], [1110.0, 1990.0], [1110.0, 2110.0], [990.0, 2110.0], [990.0, 1990.0]]], filled: true }.touches(w), "an area around the window");
    }

    #[test]
    fn an_element_of_a_paper_space_or_a_block_definition_is_not_in_the_plan() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let canal = drawn("AM", "AS_WATERGANG", Element::G);
        let mut doc = CadDocument::new();
        for spec in [&asphalt, &grass, &canal] {
            let _ = doc.layers.add(Layer::new(&spec.name));
        }
        let inside = [1010.0, 2010.0, 1020.0, 2020.0];
        define(&mut doc, "VAK", vec![element(&grass.name, inside)]);
        let owned = |layer: &str, record: &str| {
            let owner = doc.block_records.get(record).unwrap().handle;
            assert!(!owner.is_null(), "{record}");
            let mut e = element(layer, inside);
            e.common_mut().owner_handle = owner;
            e
        };
        let model = owned(&canal.name, "*Model_Space");
        let entities = vec![owned(&asphalt.name, "*Paper_Space"), owned(&grass.name, "VAK"), model];
        let (legend, _) = in_drawing(9_115, Drawing { entities, ..drawing(&[]) }, || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(names(&legend), vec![canal.name.clone()]);
    }

    #[test]
    fn what_cannot_be_told_apart_on_the_map_says_so_in_the_legend() {
        let layers: Vec<Layer> = [("OG", "BEBOUWING_LUIFEL"), ("OG", "TERREIN_ERF"), ("VH", "OPEN_VERHARDING")]
            .map(|(group, object)| {
                let mut layer = Layer::new(format!("B-WE-{group}-{object}-G"));
                layer.color = Color::Index(3);
                layer
            })
            .into();
        let texts = legend_texts(&layers).join(" ");
        let [canopy, ground, paving] = ["BEBOUWING_LUIFEL", "TERREIN_ERF", "OPEN_VERHARDING"].map(crate::words::plain_name);
        let [below, paved] = ["OG", "VH"].map(crate::words::group_in_words);
        let refers = |group: &str| crate::lang::tr_format!(", zelfde teken als bij {group}", ", same symbol as under {group}");
        assert!(texts.contains(&format!("{canopy}, {ground}{}", refers(&paved))), "{texts}");
        assert!(texts.contains(&format!("{paving}{}", refers(&below))), "{texts}");
    }

    #[test]
    fn mixed_case_nlcspp_rows_are_told_apart_by_status() {
        let template = include_str!("../nlcspp/assets/lagen-alliander.txt");
        let existing = "B-OI-KL-ET_HS_AARDING_Cu VERTIND_25-G";
        let revision = "R-OI-KL-ET_HS_AARDING_Cu VERTIND_25-G";
        for name in [existing, revision] {
            assert!(template.lines().any(|l| l.trim() == name), "{name} in the template");
        }
        let mut doc = CadDocument::new();
        for (name, color) in [(existing, 1), (revision, 2)] {
            let mut pen = Layer::new(name);
            pen.color = Color::Index(color);
            let _ = doc.layers.add(pen);
        }
        let at = [1010.0, 2010.0, 1020.0, 2020.0];
        let (legend, _) = in_drawing(9_116, drawing(&[(existing, at), (revision, at)]), || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(legend.layers.len(), 2, "{:?}", names(&legend));
        let texts = legend_texts(&legend.layers);
        for status in ["B", "R"].map(|status| format!("({})", crate::words::status_in_words(status))) {
            assert_eq!(texts.iter().filter(|t| t.ends_with(&status)).count(), 1, "{status} in {texts:?}");
        }
    }

    #[test]
    fn the_legend_has_one_row_for_what_looks_the_same_and_cuts_no_name() {
        let spec = |name: &str| as_drawn(drawn("RI", name, Element::G), None);
        let sewers = ["GWA_RIOOLLEIDING_BETON_300", "GWA_RIOOLLEIDING_BETON_1000", "GWA_RIOOLLEIDING_PVC_160", "HWA_RIOOLLEIDING_BETON_300"].map(spec);
        let long = as_drawn(drawn("BV", "GELEIDECONSTRUCTIE_GELEIDEBARRIER_ANTIVERBLINDINGSSCHERM", Element::G), None);
        let texts = legend_texts(&sewers.iter().cloned().chain([long.clone()]).collect::<Vec<_>>());
        let whole = |object: &str| crate::words::plain_name(object).split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let said: Vec<String> = texts.iter().flat_map(|text| text.split_whitespace()).map(str::to_owned).collect();
        for object in ["GWA_RIOOLLEIDING", "HWA_RIOOLLEIDING_BETON_300", "GELEIDECONSTRUCTIE_GELEIDEBARRIER_ANTIVERBLINDINGSSCHERM"] {
            let words = whole(object);
            assert!(said.windows(words.len()).any(|some| some == words), "{object} in {texts:?}");
        }
        assert!(!texts.iter().any(|text| text.contains('…') || text.contains("160") || text.contains("1000")), "{texts:?}");
    }

    #[test]
    fn rows_of_the_legend_that_look_different_have_different_names() {
        let paving = |object: &str, color: u8| {
            let mut layer = as_drawn(drawn("VH", object, Element::G), None);
            layer.color = Color::Index(color);
            layer
        };
        let one = ["OPENVERHARDING_BETONSTRAATSTEEN", "OPENVERHARDING_STRAATBAKSTEEN"].map(|object| paving(object, 3));
        let other = ["OPENVERHARDING_TEGEL", "OPENVERHARDING_BASALT"].map(|object| paving(object, 4));
        let said = legend_texts(&[one, other].concat()).join(" ");
        let paving = crate::words::plain_name("OPENVERHARDING");
        for object in ["OPENVERHARDING_BETONSTRAATSTEEN", "OPENVERHARDING_STRAATBAKSTEEN", "OPENVERHARDING_TEGEL", "OPENVERHARDING_BASALT"] {
            let kind = crate::words::plain_name(object).replace(&paving, "");
            assert!(said.contains(kind.trim_start_matches([',', ' '])), "{kind} in {said}");
        }
        assert_eq!(said.matches(&paving).count(), 2, "{said}");
    }

    #[test]
    fn a_placed_block_puts_the_layers_of_its_members_in_the_legend() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let mut doc = CadDocument::new();
        for spec in [&asphalt, &grass] {
            let _ = doc.layers.add(Layer::new(&spec.name));
        }
        define(&mut doc, "VAK", vec![element(&asphalt.name, [0.0, 0.0, 10.0, 10.0])]);
        define(&mut doc, "ELDERS", vec![element(&grass.name, [0.0, 0.0, 10.0, 10.0])]);
        let mut copy = element(&asphalt.name, [1010.0, 2010.0, 1020.0, 2020.0]);
        copy.common_mut().owner_handle = doc.block_records.get("VAK").unwrap().handle;
        let source = LegendSource::of(doc.clone());
        let unplaced = Drawing { entities: vec![copy.clone()], ..drawing(&[]) }.with_blocks(&doc);
        let (legend, _) = in_drawing(9_117, unplaced, || legend_layers(WINDOW, Some(&source)));
        assert!(legend.layers.is_empty(), "{:?}", names(&legend));
        let entities = vec![copy, symbol("0", "VAK", [1010.0, 2010.0], 0.0), symbol("0", "ELDERS", [3000.0, 3000.0], 0.0)];
        let placed = Drawing { entities, ..drawing(&[]) }.with_blocks(&doc);
        let (legend, _) = in_drawing(9_118, placed, || legend_layers(WINDOW, Some(&source)));
        assert_eq!(names(&legend), vec![asphalt.name.clone()]);
    }

    #[test]
    fn long_texts_in_the_title_block_are_whole_and_stay_in_their_cell() {
        let long = |word: &str| [word; 14].join(" ");
        let info = SheetInfo { project: long("Harbour"), subject: long("Kerbs"), number: "2026-0412-REV-C-014".into(), sources: long("survey.csv ·"), ..SheetInfo::default() };
        let mut parts = Parts::new([0.0, 0.0], 1.0, &NlcsOptions::default());
        parts.title_block(100.0, 230.0, &info, &NlcsOptions::default(), "A3", "EPSG:28992", "");
        let texts: Vec<_> = parts.finish().into_iter().flat_map(|(_, e)| e).filter_map(|e| match e {
            EntityType::Text(text) => Some(text),
            _ => None,
        }).collect();
        for text in &texts {
            let letters = Letters { mm: text.height, wide: text.width_factor };
            assert!(text.insertion_point.x + letters.width_of(&text.value) <= 230.0, "{} runs out of the frame", text.value);
            assert!(text.insertion_point.y > 10.5, "{} lies below the frame", text.value);
        }
        let words = |word: &str| texts.iter().map(|text| text.value.matches(word).count()).sum::<usize>();
        assert_eq!([words("Harbour"), words("Kerbs"), words("survey.csv"), words("2026-0412-REV-C-014")], [14, 14, 14, 1]);
    }
}
