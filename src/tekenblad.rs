pub(crate) mod front;

use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::tables::{Layer, Table};
use ocs_plugin_api::host::codec::types::Matrix3;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle, LineWeight, LwPolyline, Text, Vector2, Vector3};
use ocs_plugin_api::host::{TableOperation, XDataValue};

use crate::basisdata::NlcsOptions;
use crate::beside::{Boarding, SheetColumn};
use crate::bridge;
use crate::emit;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::nlcs::{self, Element, LayerSpec};

#[derive(Clone, Debug)]
pub struct SheetInfo {
    pub project: String,
    pub subject: String,
    pub drawn_by: String,
    pub number: String,
    pub date: String,
    pub sources: String,
}

impl Default for SheetInfo {
    fn default() -> Self {
        Self {
            project: String::new(),
            subject: String::new(),
            drawn_by: "Open Infra".into(),
            number: String::new(),
            date: today(),
            sources: String::new(),
        }
    }
}

impl SheetInfo {
    pub fn usual_subject() -> &'static str {
        crate::lang::tr("Situatie bestaand", "Existing situation")
    }

    fn on_the_sheet(parts: &[EntityType], place: &str) -> Self {
        let texts: Vec<(XY, &Text)> = parts.iter().filter_map(|e| if let EntityType::Text(text) = e { let text: &Text = text; Some((xy(emit::text_anchor(text)), text)) } else { None }).collect();
        let below = |label: [&str; 2], cell: f64, between: &str| -> String {
            let Some(([x, top], named)) = texts.iter().filter(|(_, text)| label.contains(&text.value.as_str())).min_by(|a, b| a.1.height.total_cmp(&b.1.height)) else { return String::new() };
            let mm = named.height / SMALL_TEXT;
            let is_in_the_cell = |at: &XY| (at[0] - x).abs() < 0.1 * mm && at[1] < *top && at[1] > top - (cell - BELOW_THE_LINE) * mm;
            let mut lines: Vec<&(XY, &Text)> = texts.iter().filter(|(at, _)| is_in_the_cell(at)).collect();
            lines.sort_by(|a, b| b.0[1].total_cmp(&a.0[1]));
            let said = lines.iter().map(|(_, text)| text.value.as_str()).collect::<Vec<_>>().join(between);
            if said == "—" { String::new() } else { said }
        };
        let unless = |said: String, usual: &[&str]| if usual.contains(&said.as_str()) { String::new() } else { said };
        Self {
            project: unless(below(["project", "project"], 16.0, " "), &[place]),
            subject: unless(below(["onderwerp", "subject"], 16.0, " "), &["Situatie bestaand", "Existing situation"]),
            drawn_by: below(["getekend", "drawn by"], 12.0, ""),
            number: below(["tekeningnummer", "drawing number"], 12.0, ""),
            ..Self::default()
        }
    }

    fn or(&self, before: Self) -> Self {
        let first = |new: &str, usual: &str, before: String| if new == usual && !before.is_empty() { before } else { new.to_owned() };
        Self {
            project: first(&self.project, "", before.project),
            subject: first(&self.subject, "", before.subject),
            drawn_by: first(&self.drawn_by, &Self::default().drawn_by, before.drawn_by),
            number: first(&self.number, "", before.number),
            ..self.clone()
        }
    }
}

fn today() -> String {
    chrono::Local::now().format("%d-%m-%Y").to_string()
}

pub(crate) const PLOT_SCALES: &[f64] = &[100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 25_000.0, 50_000.0, 100_000.0];
const PAPERS: &[(&str, f64, f64)] = &[("A3", 420.0, 297.0), ("A2", 594.0, 420.0), ("A1", 841.0, 594.0), ("A0", 1189.0, 841.0)];
const STRIP: f64 = 185.0;
const TITLE_H: f64 = 88.0;

pub fn paper_for(site: &Site, scale: f64) -> (&'static str, f64, f64) {
    let [w, h] = site.drawing_size_in_metres().map(|m| m * 1000.0 / scale);
    PAPERS.iter().copied().find(|(_, pw, ph)| map_area(*pw, *ph).fits(w, h)).unwrap_or(PAPERS[PAPERS.len() - 1])
}

struct Area {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Area {
    fn fits(&self, w: f64, h: f64) -> bool {
        w <= self.x1 - self.x0 && h <= self.y1 - self.y0
    }
}

fn map_area(pw: f64, ph: f64) -> Area {
    Area { x0: 20.0, y0: 10.0, x1: pw - 10.0 - STRIP, y1: ph - 10.0 }
}

pub(crate) fn is_a_frame(e: &EntityType) -> bool {
    let layer = &e.common().layer;
    layer.contains("TEKENBLAD_KADER") || layer.contains("TEKENBLAD_DEELKADER")
}

pub(crate) fn is_a_coordinate_cross(e: &EntityType) -> bool {
    e.common().layer.contains("COORDINAATPUNT") && !matches!(e, EntityType::Text(_))
}

pub(crate) fn column_of(sheet: &[EntityType]) -> Option<SheetColumn> {
    let widest = |layer: &str| {
        let boxes = sheet.iter().filter(|part| part.common().layer.contains(layer)).map(|part| part.as_entity().bounding_box());
        boxes.map(|b| [b.min.x, b.min.y, b.max.x, b.max.y]).max_by(|a, b| ((a[2] - a[0]) * (a[3] - a[1])).total_cmp(&((b[2] - b[0]) * (b[3] - b[1]))))
    };
    let (cut, map) = (widest("TEKENBLAD_KADER_AFSNIJMARKERING")?, widest("TEKENBLAD_DEELKADER")?);
    let k = (cut[2] - map[2]) / (10.0 + STRIP);
    let covers = [map[2] + 5.0 * k, cut[1] + (10.0 + TITLE_H + 5.0) * k, cut[2] - 15.0 * k, cut[3] - 15.0 * k];
    (k > 0.0).then_some(SheetColumn { covers, map, k })
}

struct Sheet {
    origin: XY,
    k: f64,
    out: Vec<(LayerSpec, Vec<EntityType>)>,
    status: nlcs::Status,
    discipline: String,
}

impl Sheet {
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

    fn poly(&mut self, layer: &str, pts: &[(f64, f64)], closed: bool) {
        let spec = self.spec(layer, Element::G);
        let line: Vec<XY> = pts.iter().map(|(x, y)| self.at(*x, *y)).collect();
        let e = emit::polylines(&[(line, closed)], &spec.name, self.k, None);
        self.put(spec, e);
    }

    fn rect(&mut self, layer: &str, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.poly(layer, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)], true);
    }

    fn sample(&mut self, of: &Layer, symbol: Option<&Symbol>, x: f64, y: f64, row: f64) {
        let spec = self.spec("LEGENDA", Element::G);
        let mark = bridge::object_data([(SAMPLE.0, SAMPLE.1.to_string())]);
        let mut e = if let Some(symbol) = symbol {
            let [x0, y0, x1, y1] = symbol.bounds;
            let fit = (12.0 / (x1 - x0)).min((row - 0.6) / (y1 - y0)).min(2.0);
            let at = self.at(x + 7.0 - fit * (x0 + x1) / 2.0, y - fit * (y0 + y1) / 2.0);
            emit::symbol(at, &symbol.block, fit * self.k, &spec.name, Some(&mark))
        } else if of.name.ends_with("-S") {
            emit::marker(self.at(x + 7.0, y), &spec.name, 0.8 * self.k, Some(&mark))
        } else {
            emit::polyline(&[self.at(x + 1.0, y), self.at(x + 13.0, y)], false, true, &spec.name, self.k, Some(&mark))
        };
        let c = e.common_mut();
        c.color = of.color;
        c.line_weight = match of.line_weight {
            LineWeight::ByLayer | LineWeight::ByBlock | LineWeight::Default => DEFAULT_WEIGHT,
            weight => weight,
        };
        c.linetype = of.line_type.clone();
        self.put(spec, vec![e]);
    }

    fn text(&mut self, layer: &str, x: f64, y: f64, value: &str, mm: f64, left: bool) {
        self.letters(layer, [x, y], value, Letters { mm, wide: 1.0 }, left);
    }

    fn letters(&mut self, layer: &str, [x, y]: XY, value: &str, Letters { mm, wide }: Letters, left: bool) {
        let spec = self.spec(layer, Element::T);
        let mut e = emit::text(self.at(x, y), value, mm * self.k, 0.0, &spec.name, None);
        if let EntityType::Text(t) = &mut e {
            t.width_factor = wide;
            if left {
                t.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
                t.vertical_alignment = ocs_plugin_api::host::codec::entities::TextVerticalAlignment::Middle;
            }
        }
        self.put(spec, vec![e]);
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

fn is_a_standard_layer(name: &str) -> bool {
    nlcs::parse_layer(&name.to_uppercase()).is_ok() || nlcspp::layer::parse(name).is_some()
}

fn is_a_named_layer(name: &str) -> bool {
    let name = name.to_uppercase();
    !["0", "DEFPOINTS"].contains(&name.as_str()) && !(name.starts_with("OI-") && name.ends_with("-LEGENDA"))
}

fn explains_itself(e: &EntityType) -> bool {
    use EntityType::{AttributeEntity, Dimension, Leader, MText, MultiLeader, RasterImage, Text, Viewport, Wipeout};
    matches!(e, AttributeEntity(_) | Dimension(_) | Leader(_) | MText(_) | MultiLeader(_) | RasterImage(_) | Text(_) | Viewport(_) | Wipeout(_))
}

pub struct LegendSource {
    pub layers: Table<Layer>,
    blocks: Blocks,
}

#[derive(Default)]
struct Blocks {
    defs: HashMap<String, Vec<EntityType>>,
    elsewhere: HashSet<Handle>,
    frozen: HashSet<String>,
}

impl LegendSource {
    pub fn of(doc: CadDocument) -> LegendSource {
        let mut blocks = Blocks { frozen: doc.layers.iter().filter(|layer| layer.flags.frozen).map(|layer| layer.name.to_uppercase()).collect(), ..Blocks::default() };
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
        LegendSource { layers: doc.layers, blocks }
    }
}

pub fn legend_source() -> Option<LegendSource> {
    let source = bridge::small_drawing().map(LegendSource::of);
    if source.is_none() {
        bridge::push_info(crate::lang::tr(
            "De legenda toont de NLCS-pennen: de pennen van de lagen in deze tekening zijn niet te lezen.",
            "The legend shows the NLCS pens: the pens of the layers in this drawing cannot be read.",
        ));
    }
    source
}

struct Symbol {
    block: String,
    bounds: [f64; 4],
}

impl Symbol {
    fn new(block: String, source: Option<&LegendSource>) -> Self {
        let saved = source.and_then(|s| s.blocks.defs.get(&block));
        let original = if saved.is_none() { crate::basisdata::symbol_geometry(&block).ok() } else { None };
        let bounds = saved.or(original.as_ref()).into_iter().flatten()
            .filter(|e| !matches!(e, EntityType::AttributeDefinition(_)))
            .map(|e| e.as_entity().bounding_box())
            .map(|b| [b.min.x, b.min.y, b.max.x, b.max.y])
            .reduce(bridge::union).unwrap_or([-1.0, -1.0, 1.0, 1.0]);
        Self { block, bounds }
    }
}

pub struct Legend {
    pub layers: Vec<Layer>,
    symbols: Vec<(Layer, Symbol)>,
    pub note: Option<String>,
}

pub type Window = [XY; 4];

pub fn legend_layers(windows: &[Window], source: Option<&LegendSource>) -> Legend {
    let session = bridge::nlcs_layers();
    let table = source.map(|s| &s.layers);
    let corners = windows.iter().flatten();
    let area = corners.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let shown = |e: &EntityType| legend_layers_of(e, windows, source.map(|s| &s.blocks));
    let read = if windows.is_empty() { Ok(Vec::new()) } else { bridge::layers_touching(area, &shown) };
    match read {
        Ok(found) => {
            let (mut layers, mut without_pen): (Vec<Layer>, Vec<String>) = Default::default();
            let mut symbols: Vec<(Layer, Symbol)> = Vec::new();
            for (layer, block) in found {
                if is_hidden(&layer, table) {
                    continue;
                }
                let Some(name) = legend_name(&layer) else { continue };
                let Some(pen) = legend_layer(&name, table, &session) else {
                    without_pen.push(name);
                    continue;
                };
                if let Some(block) = block {
                    if !symbols.iter().any(|(l, s)| s.block == block && l.name.eq_ignore_ascii_case(&name)) {
                        symbols.push((pen, Symbol::new(block, source)));
                    }
                } else if !layers.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
                    layers.push(pen);
                }
            }
            without_pen.sort();
            let note = if !without_pen.is_empty() {
                let names = without_pen.join(", ");
                Some(crate::lang::tr_format!("Niet in de legenda, omdat hun kleur en lijn niet te lezen zijn: {names}.", "Not in the legend, because their colour and line cannot be read: {names}."))
            } else {
                (layers.is_empty() && symbols.is_empty()).then(|| {
                    crate::lang::tr("De legenda is leeg: in het kaartvlak staan geen lijnen of vlakken op een zichtbare laag met een eigen naam.", "The legend is empty: the map area holds no lines or areas on a visible layer with a name of its own.").to_string()
                })
            };
            Legend { layers, symbols, note }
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
            Legend { layers, symbols: Vec::new(), note: Some(note) }
        }
    }
}

fn legend_layers_of(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>) -> Vec<(String, Option<String>)> {
    if is_legend_sample(e) || blocks.is_some_and(|b| b.elsewhere.contains(&e.common().owner_handle)) {
        return Vec::new();
    }
    let symbol = match e {
        EntityType::Insert(i) if nlcs::is_official_symbol(&i.block_name) => Some(i.block_name.clone()),
        _ => None,
    };
    let mut layers = Vec::new();
    shown_layers(e, windows, if symbol.is_some() { None } else { blocks }, 0, &mut layers);
    layers.into_iter().map(|name| (name, symbol.clone())).collect()
}

fn is_hidden(name: &str, table: Option<&Table<Layer>>) -> bool {
    table.and_then(|table| table.get(name)).is_some_and(|layer| !layer.is_visible())
}

const MAX_NESTING: usize = 16;

fn shown_layers(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>, depth: usize, layers: &mut Vec<String>) {
    let show = match e {
        EntityType::Insert(_) if blocks.is_some_and(|b| b.frozen.contains(&e.common().layer.to_uppercase())) => false,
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
    if show && (!explains_itself(e) || is_a_standard_layer(layer)) && !layers.iter().any(|l| l.eq_ignore_ascii_case(layer)) {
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
    if name.contains(['*', '?']) {
        return None;
    }
    if nlcs::parse_layer(&upper).is_ok() {
        return Some(upper).filter(|upper| in_legend(upper));
    }
    let shown = if nlcspp::layer::parse(name).is_some() { in_legend(&upper) } else { is_a_named_layer(name) };
    shown.then(|| name.to_string())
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
        None => table.and_then(|table| table.get(name)).map(|layer| Layer { name: name.to_string(), ..layer.clone() }),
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
    if let Some((color, lw)) = nlcs::text_class(mm) {
        let c = e.common_mut();
        c.color = ocs_plugin_api::host::codec::Color::Index(color);
        c.line_weight = LineWeight::from_value(lw);
    }
}

fn nice(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * p).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
}

fn new_layout() -> Result<String, String> {
    let mut number = 1;
    loop {
        let name = if number == 1 { "GIS".to_owned() } else { format!("GIS {number}") };
        match bridge::change_table(TableOperation::LayoutCreate { name: name.clone() }) {
            Ok(_) => return Ok(name),
            Err(e) if e.ends_with("already exists") => number += 1,
            Err(e) => return Err(e),
        }
    }
}

fn print_layout(label: &str, [pw, ph]: XY, [x, y]: XY, k: f64, area: [f64; 4]) -> Result<String, String> {
    let views = bridge::query(serde_json::json!({"type": "VIEWPORT", "xdata_app": bridge::XDATA_APP}))?;
    let previous = views.into_iter().find(|e| {
        crate::object_data::value(e, "blad") == Some(bridge::SHEET_GROUP)
            && crate::object_data::value(e, "gebied").and_then(bridge::corners_read).is_some_and(|old| bridge::are_around_each_other(area, old))
    });
    let name = if let Some(view) = &previous {
        use ocs_plugin_api::host::codec::objects::ObjectType;
        let doc = bridge::snapshot()?;
        doc.objects.values().find_map(|o| match o {
            ObjectType::Layout(l) if l.block_record == view.common().owner_handle => Some(l.name.clone()),
            _ => None,
        }).ok_or(crate::lang::tr("Het tabblad van het tekenblad is niet gevonden.", "Could not find the drawing sheet’s layout tab."))?
    } else {
        new_layout()?
    };
    bridge::change_table(TableOperation::LayoutSetPage { name: name.clone(), paper_size: Some([ph, pw]), rotation: Some(90), scale: Some([1.0, 1.0]) })?;
    bridge::change_table(TableOperation::LayoutSetCurrent { name: name.clone() })?;
    let center = [pw / 2.0, ph / 2.0];
    let target = [x + center[0] * k, y + center[1] * k];
    let mark = bridge::object_data([("blad", bridge::SHEET_GROUP.to_string()), ("gebied", bridge::corners(area))]);
    let mut view = emit::viewport(center, [pw, ph], target, ph * k, 0.0, "0", &mark);
    if let Some(EntityType::Viewport(old)) = previous {
        if let EntityType::Viewport(new) = &mut view {
            new.common = old.common;
            new.common.extended_data.upsert_record(mark);
            new.id = old.id;
            new.frozen_layers = old.frozen_layers;
        }
        bridge::update_entities(label, vec![view])?;
    } else {
        bridge::append_entities(label, None, vec![view], &[])?;
        bridge::zoom_extents();
    }
    Ok(name)
}

pub fn draw(site: &Site, opt: &NlcsOptions, info: &SheetInfo, source: Option<&LegendSource>) -> Result<String, String> {
    let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let f = t.unit_factor;
    let (paper, pw, ph) = paper_for(site, opt.scale);
    let k = opt.scale / 1000.0 * f;
    let ma = map_area(pw, ph);
    let rect = site.drawing_rect(f);
    let centre = [(rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0];
    let origin = [centre[0] - (ma.x0 + ma.x1) / 2.0 * k, centre[1] - (ma.y0 + ma.y1) / 2.0 * k];
    let mut s = Sheet { origin, k, out: Vec::new(), status: nlcs::Status::B, discipline: opt.discipline.clone() };

    s.rect("TEKENBLAD_KADER_AFSNIJMARKERING", 0.0, 0.0, pw, ph);
    s.rect("TEKENBLAD_KADER", 20.0, 10.0, pw - 10.0, ph - 10.0);
    s.rect("TEKENBLAD_DEELKADER", ma.x0, ma.y0, ma.x1, ma.y1);
    let sx = ma.x1;
    s.poly("TEKENBLAD_DEELKADER", &[(sx, 10.0 + TITLE_H), (pw - 10.0, 10.0 + TITLE_H)], false);

    coordinate_crosses(&mut s, site, opt.scale, f, &ma);
    north_arrow(&mut s, ma.x1 - 18.0, ma.y1 - 26.0);
    scale_bar(&mut s, ma.x0 + 10.0, ma.y0 + 10.0, opt.scale);
    let sources = bridge::sources_in_sight(source.map(|source| &source.layers)).join(" · ");
    let info = info.or(SheetInfo::on_the_sheet(&bridge::sheet_around(rect), &site.label));
    let info = &if info.sources.is_empty() { SheetInfo { sources, ..info } } else { info };
    title_block(&mut s, sx, pw - 10.0, info, opt, paper, &site.crs, &site.label);
    let window = [s.at(ma.x0, ma.y0), s.at(ma.x1, ma.y0), s.at(ma.x1, ma.y1), s.at(ma.x0, ma.y1)];
    let drawn = legend_layers(&[window], source);
    let so_far: Vec<EntityType> = s.out.iter().flat_map(|(_, parts)| parts).cloned().collect();
    let boarding = column_of(&so_far).map(|column| column.take_in(&so_far.into_iter().filter(|part| !is_a_frame(part)).collect::<Vec<_>>())).transpose()?;
    let taken = boarding.as_ref().map_or(0.0, |boarding| boarding.height / k);
    let (shown, total) = legend(&mut s, &drawn.layers, &drawn.symbols, sx + 5.0, pw - 15.0, 10.0 + TITLE_H + 5.0 + taken, ph - 15.0);

    let label = crate::lang::tr("NLCS-tekenblad", "NLCS sheet");
    let ([x0, y0], [x1, y1]) = (s.at(0.0, 0.0), s.at(pw, ph));
    let (refreshed, taken_in, layout) = bridge::with_import_undo(label, || {
        bridge::refuse_locked(label, &boarding.iter().flat_map(Boarding::layers).collect::<Vec<_>>())?;
        let mut entities = Vec::new();
        for (spec, parts) in s.out {
            bridge::ensure_nlcs_layer(&spec);
            entities.extend(parts);
        }
        let refreshed = bridge::refresh_own(label, bridge::SHEET_GROUP, entities, &bridge::Delivery { area: Some([x0, y0, x1, y1]), one_object_around: Some(rect), ..bridge::Delivery::placed(crate::gis::crs::Position::made_in_the_drawing()) })?;
        let taken_in = boarding.map(|boarding| boarding.make(label)).transpose()?.unwrap_or_default();
        let layout = print_layout(label, [pw, ph], origin, k, rect)?;
        Ok((refreshed, taken_in, layout))
    })?;
    let n = refreshed.in_drawing();
    let mut msg = if shown == 0 && total > 0 {
        crate::lang::tr_format!("Tekenblad {paper} liggend, schaal 1:{} — {n} elementen, zonder legenda: in de rechterkolom is geen ruimte meer.", "Sheet {paper} landscape, scale 1:{} — {n} entities, without a legend: there is no room left in the right-hand column.", opt.scale)
    } else if shown < total {
        crate::lang::tr_format!("Tekenblad {paper} liggend, schaal 1:{} — {n} elementen, legenda met {shown} van {total} regels (de rest past niet in de kolom).", "Sheet {paper} landscape, scale 1:{} — {n} entities, legend with {shown} of {total} entries (the rest does not fit the column).", opt.scale)
    } else {
        crate::lang::tr_format!("Tekenblad {paper} liggend, schaal 1:{} — {n} elementen, legenda met {shown} regels.", "Sheet {paper} landscape, scale 1:{} — {n} entities, legend with {shown} entries.", opt.scale)
    };
    msg.push_str(&crate::lang::tr_format!(" Tabblad {layout}.", " Layout tab {layout}."));
    let [width, height] = site.drawing_size_in_metres();
    let [map_width, map_height] = [ma.x1 - ma.x0, ma.y1 - ma.y0].map(|mm| mm * opt.scale / 1000.0);
    if width > map_width || height > map_height {
        use crate::lang::DecimalMark;
        let needed = (width / map_width).max(height / map_height) * opt.scale;
        let scale = PLOT_SCALES.iter().copied().find(|&s| s >= needed).unwrap_or_else(|| needed.ceil());
        let shown = [map_width, map_height].map(fmt_m).join(" × ").with_decimal_mark();
        let project = [width, height].map(fmt_m).join(" × ").with_decimal_mark();
        msg.push_str(&crate::lang::tr_format!(
            " Het kaartvlak is {shown} m, dus kies 1:{scale} om het hele project van {project} m te tonen.",
            " The map covers {shown} m, so choose 1:{scale} to show the full {project} m project."
        ));
    }
    msg = refreshed.tell(msg) + &taken_in;
    for note in drawn.note.into_iter().chain(bridge::folders_still_inside()) {
        msg.push(' ');
        msg.push_str(&note);
    }
    Ok(msg)
}

fn coordinate_crosses(s: &mut Sheet, site: &Site, scale: f64, f: f64, ma: &Area) {
    let step = nice(scale / 10.0);
    let arm = 2.5;
    let (origin, k) = (s.origin, s.k);
    let paper = |e: f64, n: f64| -> (f64, f64) {
        let d = site.to_drawing([e, n], f);
        ((d[0] - origin[0]) / k, (d[1] - origin[1]) / k)
    };
    let (lo, hi) = (site.from_drawing(s.at(ma.x0, ma.y0), f), site.from_drawing(s.at(ma.x1, ma.y1), f));
    let tables = crate::beside::the_map();
    let runs_through_a_table = |x: f64, y: f64| {
        let ([west, south], [east, north]) = (s.at(x - arm, y - arm), s.at(x + arm, y + arm));
        tables.iter().any(|table| crate::beside::overlaps(*table, [west, south, east, north]))
    };
    let mut crosses = Vec::new();
    let mut e = (lo[0] / step).ceil() * step;
    let mut labels_x = Vec::new();
    while e <= hi[0] {
        let mut n = (lo[1] / step).ceil() * step;
        while n <= hi[1] {
            let (x, y) = paper(e, n);
            if x - arm > ma.x0 && x + arm < ma.x1 && y - arm > ma.y0 && y + arm < ma.y1 && !runs_through_a_table(x, y) {
                crosses.push((x, y));
            }
            n += step;
        }
        labels_x.push(e);
        e += step;
    }
    for (x, y) in crosses {
        s.poly("COORDINAATPUNT", &[(x - arm, y), (x + arm, y)], false);
        s.poly("COORDINAATPUNT", &[(x, y - arm), (x, y + arm)], false);
    }
    for e in labels_x {
        let (x, _) = paper(e, lo[1]);
        if x > ma.x0 + 8.0 && x < ma.x1 - 8.0 {
            s.text("COORDINAATPUNT", x, ma.y0 - 3.0, &format!("X {e:.0}"), 1.8, false);
        }
    }
    let mut n = (lo[1] / step).ceil() * step;
    while n <= hi[1] {
        let (_, y) = paper(lo[0], n);
        if y > ma.y0 + 6.0 && y < ma.y1 - 6.0 {
            s.text("COORDINAATPUNT", ma.x0 - 8.0, y, &format!("Y {n:.0}"), 1.8, false);
        }
        n += step;
    }
}

fn north_arrow(s: &mut Sheet, x: f64, y: f64) {
    let spec = s.spec("ORIENTATIE", Element::S);
    let outline: Vec<XY> = [(x, y + 10.0), (x + 4.0, y - 6.0), (x, y - 3.0), (x - 4.0, y - 6.0)].iter().map(|(a, b)| s.at(*a, *b)).collect();
    let e = emit::polylines(&[(outline, true)], &spec.name, s.k, None);
    s.put(spec.clone(), e);
    let solid: Vec<XY> = [(x, y + 10.0), (x, y - 3.0), (x + 4.0, y - 6.0)].iter().map(|(a, b)| s.at(*a, *b)).collect();
    let e = emit::polylines(&[(solid, true)], &spec.name, s.k, None);
    s.put(spec, e);
    s.text("ORIENTATIE", x, y + 14.0, "N", 3.5, false);
}

fn scale_bar(s: &mut Sheet, x: f64, y: f64, scale: f64) {
    let total_m = nice(100.0 * scale / 1000.0);
    let cells = 5;
    let cell_mm = total_m / cells as f64 * 1000.0 / scale;
    let h = 2.0;
    s.rect("TEKENBLAD_SCHAALBALK", x, y, x + cell_mm * cells as f64, y + h);
    for i in 0..cells {
        let x0 = x + cell_mm * i as f64;
        if i % 2 == 0 {
            let spec = s.spec("TEKENBLAD_SCHAALBALK", Element::G);
            let mut lw = LwPolyline::new();
            let (a, b) = (s.at(x0, y + h / 2.0), s.at(x0 + cell_mm, y + h / 2.0));
            lw.add_point_with_bulge(Vector2::new(a[0], a[1]), 0.0);
            lw.add_point_with_bulge(Vector2::new(b[0], b[1]), 0.0);
            lw.constant_width = h * s.k;
            let mut e = EntityType::LwPolyline(lw);
            e.common_mut().layer = spec.name.clone();
            s.put(spec, vec![e]);
        }
        let v = total_m / cells as f64 * i as f64;
        s.text("TEKENBLAD_SCHAALBALK", x0, y + h + 2.5, &fmt_m(v), 1.8, false);
    }
    s.text("TEKENBLAD_SCHAALBALK", x + cell_mm * cells as f64, y + h + 2.5, &format!("{} m", fmt_m(total_m)), 1.8, false);
    s.text("TEKENBLAD_SCHAALBALK", x, y - 3.0, &crate::lang::tr_format!("schaal 1:{scale}", "scale 1:{scale}"), 1.8, true);
}

fn fmt_m(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 { format!("{v:.0}") } else { format!("{v}") }
}

const SMALL_TEXT: f64 = 1.8;
const BELOW_THE_LINE: f64 = 2.6;
const NARROW: f64 = 0.7;
const TITLE: &str = "TEKENBLAD_TITELBLOK";
const LOWEST_SOURCE: f64 = 2.7;
const HIGHEST_SOURCE: f64 = 8.3;

#[derive(Clone, Copy)]
struct Letters {
    mm: f64,
    wide: f64,
}

impl Letters {
    fn from_large_to_small(most: f64) -> impl Iterator<Item = Letters> {
        let of_the_standard = [5.0, 3.5, 2.5, SMALL_TEXT].into_iter().filter(move |mm| *mm <= most).map(|mm| Letters { mm, wide: 1.0 });
        let narrow = (0..=15).map(|step| Letters { mm: SMALL_TEXT - 0.1 * f64::from(step), wide: NARROW });
        of_the_standard.chain(narrow)
    }

    fn width_of(self, text: &str) -> f64 {
        letter_widths(text) * self.mm * self.wide
    }

    fn source_lines(self) -> usize {
        ((HIGHEST_SOURCE - LOWEST_SOURCE) / (self.mm * 1.5)) as usize + 1
    }
}

pub(crate) fn letter_widths(text: &str) -> f64 {
    text.chars().map(|c| match c {
        '…' | '—' | '@' | '%' | 'W' | '\u{1100}'..='\u{115f}' | '\u{2e80}'.. => 1.4,
        'm' | 'w' | '&' | '©' | '®' | 'M' => 1.25,
        'i' | 'l' | 'j' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' | '·' => 0.45,
        ' ' | '(' | ')' | '[' | ']' | 't' | 'f' | 'r' | 'I' => 0.5,
        c if c.is_uppercase() || c.is_alphabetic() && c > '\u{2ff}' => 1.05,
        _ => 0.85,
    }).sum()
}

fn in_lines(text: &str, width: f64, letters: Letters) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = &lines[lines.len() - 1];
        let longer = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if letters.width_of(&longer) <= width {
            *lines.last_mut().expect("a line") = longer;
            continue;
        }
        if !line.is_empty() {
            lines.push(String::new());
        }
        for letter in word.chars() {
            if letters.width_of(&format!("{}{letter}", lines[lines.len() - 1])) > width {
                lines.push(String::new());
            }
            lines.last_mut().expect("a line").push(letter);
        }
    }
    lines
}

fn fitting(text: &str, width: f64, most: f64, lines_of: impl Fn(Letters) -> usize) -> (Vec<String>, Letters) {
    let ways = || Letters::from_large_to_small(most).map(|letters| (in_lines(text, width, letters), letters));
    ways().find(|(lines, letters)| lines.len() <= lines_of(*letters)).or_else(|| ways().last()).expect("a size of letters")
}

#[allow(clippy::too_many_arguments)]
fn title_block(s: &mut Sheet, x0: f64, x1: f64, info: &SheetInfo, opt: &NlcsOptions, paper: &str, crs: &str, place: &str) {
    use crate::lang::{tr, tr_format};
    let y0 = 10.0;
    let rows = [0.0, 14.0, 26.0, 38.0, 54.0, 70.0, TITLE_H];
    for r in &rows[1..rows.len() - 1] {
        s.poly(TITLE, &[(x0, y0 + r), (x1, y0 + r)], false);
    }
    let w = x1 - x0;
    for frac in [0.25, 0.5, 0.75] {
        s.poly(TITLE, &[(x0 + w * frac, y0 + rows[1]), (x0 + w * frac, y0 + rows[3])], false);
    }
    let label = |s: &mut Sheet, x: f64, y: f64, l: &str| s.text(TITLE, x + 2.0, y - BELOW_THE_LINE, l, SMALL_TEXT, true);
    let put = |s: &mut Sheet, x: f64, middle: f64, apart: f64, lines: &[String], letters: Letters| {
        let highest = middle + apart * (lines.len() - 1) as f64 / 2.0;
        for (i, line) in lines.iter().enumerate() {
            s.letters(TITLE, [x + 2.0, highest - apart * i as f64], line, letters, true);
        }
    };
    let value = |s: &mut Sheet, x: f64, y: f64, v: &str, mm: f64, width: f64, most_lines: usize| {
        let (lines, letters) = fitting(if v.is_empty() { "—" } else { v }, width - 3.0, mm, |letters| if letters.mm > 2.5 { 1 } else { most_lines });
        put(s, x, y, 3.9, &lines, letters);
    };

    label(s, x0, y0 + rows[1], tr("bronnen", "sources"));
    let (lines, letters) = fitting(if info.sources.is_empty() { "—" } else { &info.sources }, w - 4.0, SMALL_TEXT, Letters::source_lines);
    let apart = ((HIGHEST_SOURCE - LOWEST_SOURCE) / lines.len().saturating_sub(1).max(1) as f64).min(letters.mm * 1.55);
    put(s, x0, y0 + 5.5_f64.min(HIGHEST_SOURCE - apart * (lines.len() - 1) as f64 / 2.0), apart, &lines, letters);
    let cells = [
        (tr("tekeningnummer", "drawing number"), info.number.clone()),
        (tr("tekenstatus", "drawing status"), opt.status.label().to_string()),
        (tr("coördinatenstelsel", "coordinate system"), crs.to_string()),
        (tr("formaat", "paper size"), tr_format!("{paper} liggend", "{paper} landscape")),
    ];
    for (i, (l, v)) in cells.iter().enumerate() {
        let x = x0 + w * 0.25 * i as f64;
        label(s, x, y0 + rows[2], l);
        value(s, x, y0 + rows[1] + 4.0, v, 2.5, w * 0.25, 1);
    }
    let cells = [
        (tr("schaal", "scale"), format!("1:{}", opt.scale)),
        (tr("datum", "date"), info.date.clone()),
        (tr("getekend", "drawn by"), info.drawn_by.clone()),
        (tr("discipline", "discipline"), opt.discipline.clone()),
    ];
    for (i, (l, v)) in cells.iter().enumerate() {
        let x = x0 + w * 0.25 * i as f64;
        label(s, x, y0 + rows[3], l);
        value(s, x, y0 + rows[2] + 4.0, v, 2.5, w * 0.25, 1);
    }
    label(s, x0, y0 + rows[4], tr("onderwerp", "subject"));
    value(s, x0, y0 + rows[3] + 6.0, if info.subject.is_empty() { SheetInfo::usual_subject() } else { &info.subject }, 3.5, w, 2);
    label(s, x0, y0 + rows[5], "project");
    value(s, x0, y0 + rows[4] + 6.0, if info.project.is_empty() { place } else { &info.project }, 3.5, w, 2);
    s.text(TITLE, x0 + 2.0, y0 + rows[5] + 9.5, "OPEN INFRA", 5.0, true);
    s.text(TITLE, x1 - 2.0 - 40.0, y0 + rows[5] + 9.5, "NLCS 5.02", 2.5, true);
    s.text(TITLE, x0 + 2.0, y0 + rows[5] + 3.5, "OpenAEC Foundation — Open CAD Studio", SMALL_TEXT, true);
}

const LEGEND_ROWS: [f64; 4] = [5.0, 4.5, 4.0, 3.5];

enum Slot {
    Heading(f64, f64, String),
    Layer(f64, f64, usize),
}

fn legend_slots(groups: &[&str], row: f64, x0: f64, x1: f64, y0: f64, top: f64) -> Vec<Slot> {
    let col_w = (x1 - x0) / 2.0;
    let (mut col, mut y) = (0, top);
    let mut group = "";
    let mut slots = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let need = if *g != group { 2.0 * row } else { row };
        if col == 0 && y - need < y0 {
            (col, y) = (1, top);
        }
        if y - need < y0 {
            break;
        }
        let x = x0 + col as f64 * col_w;
        if *g != group {
            slots.push(Slot::Heading(x, y, g.to_string()));
            y -= row;
            group = g;
        }
        slots.push(Slot::Layer(x, y, i));
        y -= row;
    }
    slots
}

fn clip(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

const OTHER_LAYERS: &str = "~";

fn legend_heading(group: &str) -> String {
    match group {
        OTHER_LAYERS => crate::lang::tr("Overige lagen", "Other layers").into(),
        "BGT" => crate::lang::tr("BGT-symbolen", "BGT symbols").into(),
        group => format!("{group} — {}", nlcs::group_name(group)),
    }
}

fn legend_key(as_named: &str) -> (String, String, [String; 3]) {
    let name = as_named.to_uppercase();
    if let Ok(p) = nlcs::parse_layer(&name) {
        return (p.group, p.object, [p.status.code().to_string(), p.discipline, p.element]);
    }
    if let Some(p) = nlcspp::layer::parse(&name) {
        let body = name.split_once("-OI-KL-").and_then(|(_, rest)| rest.rsplit_once('-')).map_or("", |(body, _)| body);
        return ("KL".into(), body.to_string(), [p.status, "OI".into(), p.element]);
    }
    (OTHER_LAYERS.into(), as_named.into(), Default::default())
}

fn legend_labels(keys: &[(String, String, [String; 3])]) -> Vec<(String, String)> {
    keys.iter()
        .map(|(group, object, parts)| {
            let same: Vec<&[String; 3]> = keys.iter().filter(|k| &k.0 == group && &k.1 == object).map(|k| &k.2).collect();
            let differ: Vec<&str> = (0..3).filter(|i| same.iter().any(|o| o[*i] != parts[*i])).map(|i| parts[i].as_str()).collect();
            let suffix = if differ.is_empty() { String::new() } else { format!(" ({})", differ.join(", ")) };
            (if group == OTHER_LAYERS { object.clone() } else { nlcs::humanize(object) }, suffix)
        })
        .collect()
}

fn fit((object, suffix): &(String, String), chars: usize) -> String {
    let room = chars.saturating_sub(suffix.chars().count());
    if room < 4 {
        return clip(&format!("{object}{suffix}"), chars);
    }
    format!("{}{suffix}", clip(object, room))
}

fn fitted_labels(labels: &[(String, String)], groups: &[&str], chars: usize) -> Vec<String> {
    let fitted: Vec<String> = labels.iter().map(|label| fit(label, chars)).collect();
    let mut texts = fitted.clone();
    for i in 0..fitted.len() {
        let alike: Vec<usize> = (0..fitted.len()).filter(|&j| groups[j] == groups[i] && fitted[j] == fitted[i]).collect();
        if alike.len() < 2 || alike[0] != i {
            continue;
        }
        let objects: Vec<Vec<char>> = alike.iter().map(|&j| labels[j].0.chars().collect()).collect();
        let shortest = objects.iter().map(Vec::len).min().unwrap_or(0);
        let prefix = (0..shortest).take_while(|&k| objects.iter().all(|o| o[k] == objects[0][k])).count();
        let suffix = (0..shortest - prefix).take_while(|&k| objects.iter().all(|o| o[o.len() - 1 - k] == objects[0][objects[0].len() - 1 - k])).count();
        let made: Vec<Option<String>> = alike
            .iter()
            .zip(&objects)
            .map(|(&j, object)| distinct(object, prefix, object.len() - suffix, chars.saturating_sub(labels[j].1.chars().count())).map(|text| text + &labels[j].1))
            .collect();
        let unique = made.iter().enumerate().all(|(k, m)| m.is_some() && !made[..k].contains(m));
        if unique {
            for (&j, text) in alike.iter().zip(made) {
                texts[j] = text.unwrap_or_default();
            }
        }
    }
    for i in 0..texts.len() {
        let alike: Vec<usize> = (0..texts.len()).filter(|&j| groups[j] == groups[i] && texts[j] == texts[i]).collect();
        if alike.len() < 2 {
            continue;
        }
        for (n, &j) in alike.iter().enumerate() {
            let tag = format!(" {}", n + 1);
            texts[j] = clip(&texts[j], chars.saturating_sub(tag.chars().count())) + &tag;
        }
    }
    texts
}

fn distinct(object: &[char], from: usize, to: usize, room: usize) -> Option<String> {
    let gap = |c: char| c == ' ' || c == '-';
    let (mut a, mut b) = (from, to.max(from));
    if a > 0 && a < object.len() && !gap(object[a - 1]) && !gap(object[a]) {
        while a > 0 && !gap(object[a - 1]) {
            a -= 1;
        }
    }
    if b > 0 && b < object.len() && !gap(object[b - 1]) && !gap(object[b]) {
        while b < object.len() && !gap(object[b]) {
            b += 1;
        }
    }
    if a >= b {
        b = a;
        while a > 0 && !gap(object[a - 1]) {
            a -= 1;
        }
    }
    if a >= b || object.len() <= room {
        return None;
    }
    let (head, words, tail) = (&object[..a], &object[a..b], &object[b..]);
    let least = if head.len() <= 4 { head.len() } else { 5 };
    let space = room.checked_sub(least)?;
    let middle: Vec<char> = if words.len() <= space {
        words.to_vec()
    } else {
        (3..words.len()).rev().map(|k| abbreviate(words, k)).find(|m| m.len() + 1 <= space)?
    };
    let left = space - middle.len();
    let end: String = if tail.len() <= left { tail.iter().collect() } else { "…".into() };
    let room = room.checked_sub(middle.len() + end.chars().count())?;
    if room < least {
        return None;
    }
    let mut text: String = if head.len() <= room { head.iter().collect() } else { head[..room - 1].iter().collect::<String>() + "…" };
    text.extend(middle);
    text.push_str(&end);
    Some(text)
}

fn abbreviate(words: &[char], letters: usize) -> Vec<char> {
    let mut out = Vec::new();
    for part in words.split_inclusive(|&c| c == ' ' || c == '-') {
        let (word, gap) = match part.last() {
            Some(&c) if c == ' ' || c == '-' => (&part[..part.len() - 1], Some(c)),
            _ => (part, None),
        };
        if word.len() > letters + 1 {
            out.extend(&word[..letters]);
            out.push('.');
        } else {
            out.extend(word);
        }
        out.extend(gap);
    }
    out
}

fn legend(s: &mut Sheet, drawn: &[Layer], symbols: &[(Layer, Symbol)], x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
    let mut rows: Vec<_> = drawn.iter().map(|l| (l, None, legend_key(&l.name))).collect();
    rows.extend(symbols.iter().map(|(layer, symbol)| {
        let (group, object, parts) = legend_key(&layer.name);
        let key = match nlcs::bgt_symbol_label(&symbol.block) {
            Some(name) if group == OTHER_LAYERS => (group, format!("{object} – {name}"), parts),
            Some(name) => ("BGT".into(), name, parts),
            None => (group, object, parts),
        };
        (layer, Some(symbol), key)
    }));
    rows.sort_by(|(la, _, ka), (lb, _, kb)| (&ka.0, &ka.1, &la.name).cmp(&(&kb.0, &kb.1, &lb.name)));
    rows.dedup_by(|a, b| a.1.is_none() && b.1.is_none() && a.0.name.eq_ignore_ascii_case(&b.0.name));
    let keys: Vec<_> = rows.iter().map(|(_, _, key)| key.clone()).collect();
    let labels = legend_labels(&keys);
    let groups: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
    let top = y1 - 12.0;
    let total = rows.len();
    let all_at = |row: f64| legend_slots(&groups, row, x0, x1, y0, top).iter().filter(|slot| matches!(slot, Slot::Layer(..))).count() == total;
    let (row, slots) = match LEGEND_ROWS.into_iter().find(|row| all_at(*row)) {
        Some(row) => (row, legend_slots(&groups, row, x0, x1, y0, top)),
        None => {
            let row = LEGEND_ROWS[LEGEND_ROWS.len() - 1];
            (row, legend_slots(&groups, row, x0, x1, y0 + row, top))
        }
    };
    if slots.is_empty() && (total > 0 || top < y0) {
        return (0, total);
    }
    s.text("LEGENDA", x0, y1 - 3.0, crate::lang::tr("LEGENDA", "LEGEND"), 3.5, true);
    let col_w = (x1 - x0) / 2.0;
    let (label_chars, heading_chars) = (((col_w - 18.0) / 1.25).max(4.0) as usize, ((col_w - 2.0) / 1.75).max(4.0) as usize);
    let wide = if labels.iter().all(|(object, suffix)| object.chars().count() + suffix.chars().count() <= label_chars) { 1.0 } else { NARROW };
    let texts = fitted_labels(&labels, &groups, (label_chars as f64 / wide) as usize);
    let mut shown = 0;
    for slot in &slots {
        match slot {
            Slot::Heading(x, y, g) => s.text("LEGENDA", *x, *y, &clip(&legend_heading(g), heading_chars), 2.5, true),
            Slot::Layer(x, y, i) => {
                let (layer, symbol, _) = &rows[*i];
                s.sample(layer, *symbol, *x, *y, row);
                s.letters("LEGENDA", [x + 16.0, *y], &texts[*i], Letters { mm: SMALL_TEXT, wide }, true);
                shown += 1;
            }
        }
    }
    if shown < total {
        let rest = total - shown;
        let more = crate::lang::tr_format!("… en {rest} regels meer", "… and {rest} more entries");
        s.text("LEGENDA", x0 + col_w, y0 + row / 2.0, &more, 1.8, true);
    }
    (shown, total)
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
        legend(&mut self.0, drawn, &[], x0, x1, y0, y1)
    }

    pub(crate) fn map_legend(&mut self, drawn: &Legend, x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
        legend(&mut self.0, &drawn.layers, &drawn.symbols, x0, x1, y0, y1)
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
            Drawing { blocks: LegendSource::of(doc.clone()).blocks.defs, ..self }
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
        assert_eq!(samples[1].common().linetype_scale, 0.5, "paper millimetre linetype");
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
        for name in ["B-XX-AL-LEGENDA-G", "B-XX-VH-GESLOTENVERHARDING_ASFALT-T", "0", "My-kerb"] {
            let _ = doc.layers.add(Layer::new(name));
        }
        let mut hidden = Layer::new("My hidden kerb");
        hidden.turn_off();
        let _ = doc.layers.add(hidden);
        let host = drawing(&[
            (&asphalt.name, [1010.0, 2010.0, 1020.0, 2020.0]),
            (&grass.name, [1090.0, 2040.0, 1200.0, 2050.0]),
            (&hedge.name, [1090.0, 1990.0, 1200.0, 2010.0]),
            (&canal.name, [3000.0, 3000.0, 3100.0, 3100.0]),
            ("B-XX-AL-LEGENDA-G", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("B-XX-VH-GESLOTENVERHARDING_ASFALT-T", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("0", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("My-kerb", [1010.0, 2010.0, 1020.0, 2020.0]),
            ("My hidden kerb", [1010.0, 2010.0, 1020.0, 2020.0]),
        ]);
        let (legend, _) = in_drawing(9_101, host, || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(names(&legend), vec![grass.name.clone(), asphalt.name.clone(), "My-kerb".to_string()]);
        assert!(legend_texts(&legend.layers).iter().any(|text| text == "My-kerb"), "a layer of the user keeps its name");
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
    fn a_sheet_made_again_keeps_what_was_filled_in() {
        let filled = SheetInfo { project: ["Harbour"; 14].join(" "), subject: "Kerbs".into(), drawn_by: "J. Smit".into(), number: "2026-0412-REV-C-014".into(), ..SheetInfo::default() };
        let read_back = |info: &SheetInfo| {
            let mut parts = Parts::new([5000.0, 7000.0], 0.5, &NlcsOptions::default());
            parts.title_block(100.0, 285.0, info, &NlcsOptions::default(), "A3", "EPSG:28992", "Quay");
            let parts: Vec<EntityType> = parts.finish().into_iter().flat_map(|(_, parts)| parts).collect();
            SheetInfo::default().or(SheetInfo::on_the_sheet(&parts, "Quay"))
        };
        let fields = |info: SheetInfo| [info.project, info.subject, info.drawn_by, info.number];
        assert_eq!(fields(read_back(&filled)), fields(filled.clone()));
        assert_eq!(fields(read_back(&SheetInfo::default())), fields(SheetInfo::default()));
        let typed = SheetInfo { subject: "Trees".into(), ..SheetInfo::default() }.or(read_back(&filled));
        assert_eq!([typed.subject.as_str(), typed.number.as_str()], ["Trees", "2026-0412-REV-C-014"]);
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
            .filter(|o| o.group != "AL" && o.group != "ZZ")
            .map(|o| as_drawn(nlcs::layer(o, nlcs::Status::B, "XX", Element::G), None))
            .take(150)
            .collect();
        let mut parts = Parts::new([0.0, 0.0], 1.0, &NlcsOptions::default());
        let (shown, total) = parts.legend(&layers, 0.0, 175.0, 0.0, 180.0);
        assert!(shown < total, "{shown} of {total}");
        assert!(shown > 60, "rows close up: {shown}");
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
        assert!(legend_texts(&legend.layers).iter().any(|t| t == "Data telecom aansluitnet"), "{:?}", legend_texts(&legend.layers));
    }

    #[test]
    fn each_layer_has_a_row_of_its_own() {
        let grass = drawn("GR", "GRAS", Element::G);
        let new_grass = nlcs::layer(nlcs::object_by_name("GR", "GRAS").unwrap(), nlcs::Status::N, "XX", Element::G);
        let canal = drawn("GW", "WATERGANG", Element::G);
        let works = drawn("GW", "WATERGANG-WERK", Element::G);
        let mut doc = CadDocument::new();
        let mut pen = Layer::new(&new_grass.name);
        pen.color = Color::Index(200);
        let _ = doc.layers.add(pen);
        let layers: Vec<Layer> = [&grass, &new_grass, &canal, &works].into_iter().map(|spec| as_drawn(spec.clone(), Some(&doc.layers))).collect();
        let colors: Vec<Color> = samples(&layers).iter().map(|e| e.common().color).collect();
        assert_eq!(colors.len(), 4);
        assert_eq!(colors.iter().filter(|c| **c == Color::Index(200)).count(), 1, "{colors:?}");
        let texts = legend_texts(&layers);
        for label in ["Gras (B)", "Gras (N)", "Watergang", "Watergang-werk"] {
            assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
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
    fn mixed_case_nlcspp_rows_are_told_apart_by_status() {
        let template = include_str!("../nlcspp/assets/lagen-alliander.txt");
        let existing = "B-OI-KL-ET_HS_AARDING_Cu VERTIND_25-G";
        let revision = "R-OI-KL-ET_HS_AARDING_Cu VERTIND_25-G";
        for name in [existing, revision] {
            assert!(template.lines().any(|l| l.trim() == name), "{name} in the template");
        }
        let mut doc = CadDocument::new();
        for name in [existing, revision] {
            let _ = doc.layers.add(Layer::new(name));
        }
        let at = [1010.0, 2010.0, 1020.0, 2020.0];
        let (legend, _) = in_drawing(9_116, drawing(&[(existing, at), (revision, at)]), || legend_layers(WINDOW, Some(&LegendSource::of(doc.clone()))));
        assert_eq!(legend.layers.len(), 2, "{:?}", names(&legend));
        let texts = legend_texts(&legend.layers);
        for label in ["Et hs aarding cu vertind 25 (B)", "Et hs aarding cu vertind 25 (R)"] {
            assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
        }
    }

    #[test]
    fn catalogue_kerbs_keep_labels_of_their_own() {
        let keys: Vec<_> = ["B-XX-VH-KANTOPSLUITING_TROTTOIRBAND_180X200-G", "B-XX-VH-KANTOPSLUITING_TROTTOIRBAND_180X200-OP DE KOP-G"].iter().map(|n| legend_key(n)).collect();
        assert_ne!(keys[0].1, keys[1].1, "two objects");
        let labels = legend_labels(&keys);
        assert_eq!(fit(&labels[0], 31), fit(&labels[1], 31), "alike when only cut");
        let groups: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
        let texts = fitted_labels(&labels, &groups, 31);
        assert_ne!(texts[0], texts[1], "{texts:?}");
        for text in &texts {
            assert_eq!(text.chars().count(), 31, "{text}");
            assert!(text.starts_with("Kantopsluiting"), "{text}");
        }
        assert!(texts[1].to_lowercase().ends_with("op de kop"), "{texts:?}");
        assert_eq!(fitted_labels(&labels, &groups, 80), [fit(&labels[0], 80), fit(&labels[1], 80)]);
        assert_eq!(fitted_labels(&labels, &["VH", "GR"], 31), [fit(&labels[0], 31), fit(&labels[1], 31)]);
    }

    #[test]
    fn catalogue_glare_screens_keep_labels_of_their_own() {
        let names = [
            "B-XX-BV-GELEIDECONSTRUCTIE_GELEIDEBARRIER_ANTIVERBLINDINGSSCHERM-G",
            "B-XX-BV-GELEIDECONSTRUCTIE_GELEIDERAIL_ANTIVERBLINDINGSSCHERM-G",
            "N-XX-BV-GELEIDECONSTRUCTIE_GELEIDEBARRIER_ANTIVERBLINDINGSSCHERM-G",
            "N-XX-BV-GELEIDECONSTRUCTIE_GELEIDERAIL_ANTIVERBLINDINGSSCHERM-G",
        ];
        let keys: Vec<_> = names.iter().map(|n| legend_key(n)).collect();
        let labels = legend_labels(&keys);
        let groups: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
        assert_eq!(fit(&labels[0], 31), fit(&labels[1], 31), "alike when only cut");
        let texts = fitted_labels(&labels, &groups, 31);
        for (i, text) in texts.iter().enumerate() {
            assert!(text.chars().count() <= 31, "{text}");
            assert!(text.starts_with("Gele"), "{text}");
            assert!(text.contains(if i % 2 == 0 { "geleidebarrier" } else { "geleiderail" }), "{texts:?}");
            assert!(text.ends_with(if i < 2 { " (B)" } else { " (N)" }), "{texts:?}");
            assert!(!texts[..i].contains(text), "{texts:?}");
        }
    }

    #[test]
    fn catalogue_guide_rails_with_long_words_keep_labels_of_their_own() {
        let names = [
            "B-XX-BV-GELEIDECONSTRUCTIE_GELEIDERAIL_AARDENBAAN-G",
            "B-XX-BV-GELEIDECONSTRUCTIE_GELEIDERAIL_ANTIVERBLINDINGSSCHERM_FLEXLAMELLEN-G",
        ];
        let keys: Vec<_> = names.iter().map(|n| legend_key(n)).collect();
        let labels = legend_labels(&keys);
        let groups: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
        assert_eq!(fit(&labels[0], 31), fit(&labels[1], 31), "alike when only cut");
        let texts = fitted_labels(&labels, &groups, 31);
        assert_ne!(texts[0], texts[1], "{texts:?}");
        for text in &texts {
            assert!(text.chars().count() <= 31, "{text}");
            assert!(text.starts_with("Gele"), "{text}");
        }
        assert!(texts[0].contains("aardenbaan"), "{texts:?}");
        assert!(texts[1].contains("antiv") && texts[1].contains("flexl"), "{texts:?}");
    }

    #[test]
    fn rows_still_alike_are_numbered() {
        let labels = vec![("Aaaa bbbb cccc dddd eeee ffff gggg".to_string(), String::new()); 3];
        let texts = fitted_labels(&labels, &["GR", "GR", "VH"], 12);
        assert_ne!(texts[0], texts[1], "{texts:?}");
        assert!(texts[0].ends_with(" 1") && texts[1].ends_with(" 2"), "{texts:?}");
        assert!(texts.iter().all(|t| t.chars().count() <= 12), "{texts:?}");
        assert_eq!(texts[2], fit(&labels[2], 12), "a row of another group stays as fitted");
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
    fn a_shortened_label_keeps_its_status() {
        let label = ("Kantopsluiting trottoirband 180x200".to_string(), " (B)".to_string());
        assert_eq!(fit(&label, 31), "Kantopsluiting trottoirban… (B)");
        assert_eq!(fit(&label, 31).chars().count(), 31);
        assert_eq!(fit(&label, 60), "Kantopsluiting trottoirband 180x200 (B)");
        assert_eq!(fit(&("Gras".to_string(), String::new()), 31), "Gras");
    }
}
