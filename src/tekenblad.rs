//! An NLCS drawing sheet in model space around the import area: frame,
//! title block, legend of the NLCS layers used, north arrow, scale bar and
//! RD coordinate crosses — all on the NLCS "AL" (algemeen) layers and sized
//! for the plot scale.

use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::tables::{Layer, Table};
use ocs_plugin_api::host::codec::types::Matrix3;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle, LineWeight, LwPolyline, Vector2, Vector3};
use ocs_plugin_api::host::XDataValue;

use crate::basisdata::NlcsOptions;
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
    /// Data sources for the title block.
    pub sources: String,
}

impl Default for SheetInfo {
    fn default() -> Self {
        Self {
            project: String::new(),
            subject: "Situatie bestaand".into(),
            drawn_by: "Open Infra".into(),
            number: "OI-001".into(),
            date: today(),
            // Empty: the sources the imports into this drawing recorded.
            sources: String::new(),
        }
    }
}

fn today() -> String {
    chrono::Local::now().format("%d-%m-%Y").to_string()
}

/// Landscape A-formats (mm).
const PAPERS: &[(&str, f64, f64)] = &[("A3", 420.0, 297.0), ("A2", 594.0, 420.0), ("A1", 841.0, 594.0), ("A0", 1189.0, 841.0)];
/// Width of the legend / title block column (mm).
const STRIP: f64 = 185.0;
const TITLE_H: f64 = 88.0;

/// Paper format whose map area holds the site at the plot scale.
pub fn paper_for(site: &Site, scale: f64) -> (&'static str, f64, f64) {
    let (w, h) = (site.width * 1000.0 / scale, site.height * 1000.0 / scale);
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

/// The map part of the sheet: 20 mm binding margin left, 10 mm elsewhere,
/// the legend column on the right.
fn map_area(pw: f64, ph: f64) -> Area {
    Area { x0: 20.0, y0: 10.0, x1: pw - 10.0 - STRIP, y1: ph - 10.0 }
}

struct Sheet {
    /// Drawing position of the paper's lower-left corner.
    origin: XY,
    /// Drawing units per paper millimetre.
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

    /// The legend sample of layer `of` at paper position (`x`, `y`): a short
    /// line, or a marker for a symbol layer, in the colour, lineweight and
    /// linetype of `of`. It sits on the sheet's legend layer, so removing
    /// the sheet's AL layers removes the whole sheet (#142), and is marked
    /// as sheet for the NLCS check and a BGT mutation.
    fn sample(&mut self, of: &Layer, x: f64, y: f64) {
        let spec = self.spec("LEGENDA", Element::G);
        let mark = bridge::object_data([(SAMPLE.0, SAMPLE.1.to_string())]);
        let mut e = if of.name.ends_with("-S") {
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

    /// Text at paper position; `left` aligns left instead of centred.
    fn text(&mut self, layer: &str, x: f64, y: f64, value: &str, mm: f64, left: bool) {
        let spec = self.spec(layer, Element::T);
        let mut e = emit::text(self.at(x, y), value, mm * self.k, 0.0, &spec.name, None);
        if left {
            if let EntityType::Text(t) = &mut e {
                t.horizontal_alignment = ocs_plugin_api::host::codec::entities::TextHorizontalAlignment::Left;
                t.vertical_alignment = ocs_plugin_api::host::codec::entities::TextVerticalAlignment::Middle;
            }
        }
        text_pen(&mut e, mm);
        self.put(spec, vec![e]);
    }
}

/// The object data that marks a legend sample.
const SAMPLE: (&str, &str) = ("bron", "tekenblad");

/// Whether `e` is a legend sample of a drawing sheet: its object data's
/// last `bron` is `tekenblad`, read as other object data (trimmed).
pub fn is_legend_sample(e: &EntityType) -> bool {
    e.common().extended_data.get_record(bridge::XDATA_APP).is_some_and(|r| {
        let sources = r.values.iter().filter_map(|v| match v {
            XDataValue::String(s) => s.split_once('=').map(|(k, v)| (k.trim(), v.trim())).filter(|(k, _)| *k == SAMPLE.0),
            _ => None,
        });
        sources.last().is_some_and(|(_, v)| v == SAMPLE.1)
    })
}

/// The weight of a layer on the default lineweight ("Standaard" in Layer
/// management): OCS draws it as one screen pixel (0.26 mm), AutoCAD as
/// LWDEFAULT (0.25 mm unless set). A legend sample cannot keep "Default"
/// itself: on an element it means the weight of the legend layer.
pub(crate) const DEFAULT_WEIGHT: LineWeight = LineWeight::Value(25);

/// Whether a legend shows NLCS layer `name`: not the sheet's own layers,
/// not text layers.
fn in_legend(name: &str) -> bool {
    !name.contains("-AL-") && !name.ends_with("-T")
}

/// The drawing as the legend of a sheet reads it: its layers with their
/// pens, and its block definitions for placing what a block reference
/// draws. Read before anything is written, so no write waits for it (see
/// [`legend_source`]).
pub struct LegendSource {
    pub layers: Table<Layer>,
    blocks: Blocks,
}

/// The block definitions of a drawing.
#[derive(Default)]
struct Blocks {
    /// The elements of each block (by its name in capitals), relative to
    /// its base point.
    defs: HashMap<String, Vec<EntityType>>,
    /// The block records other than model space: paper spaces and block
    /// definitions. No plan window shows what they own.
    elsewhere: HashSet<Handle>,
}

impl LegendSource {
    /// The layers and block definitions of drawing `doc`.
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
                // A reference draws its attributes, not their definitions.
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

/// The drawing for the legend of a sheet: read before anything is written,
/// so no write waits for it. A drawing too large to read whole gives
/// `None`: its legend shows the plug-in's pens (knownbugs.md 143), and a
/// note says so.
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

/// The legend of a sheet, and what the command says about it.
pub struct Legend {
    pub layers: Vec<Layer>,
    /// Why the legend is empty, or not read from the drawing.
    pub note: Option<String>,
}

/// A map window in drawing units: its corners in order. A plan window of a
/// sheet set is turned with its alignment.
pub type Window = [XY; 4];

/// The NLCS layers with elements in the map `windows`, read from the
/// drawing, each with its pen in `source` (see [`legend_source`]). With
/// it, one query per layer it names (and per layer drawn in this session,
/// which an import that this sheet is part of drew after it was read) asks
/// the host whether that layer has an element in the rectangle around the
/// windows; without it (a drawing too large for it) the elements in that
/// rectangle come in pages. The host finds an element by its extents; it
/// counts only when its geometry reaches into a window itself, and a legend
/// sample of an earlier sheet never does (see [`legend_layers_of`]). A
/// block reference, on any layer (layer 0 too), puts in the legend the
/// layers of what it shows in a window: one more query, for the block
/// references in that rectangle. When the drawing cannot be read, the
/// layers drawn in this session, as before, and the note says so.
pub fn legend_layers(windows: &[Window], source: Option<&LegendSource>) -> Legend {
    let session = bridge::nlcs_layers();
    let table = source.map(|s| &s.layers);
    let corners = windows.iter().flatten();
    let area = corners.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let shown = |e: &EntityType| legend_layers_of(e, windows, source.map(|s| &s.blocks));
    let read = || -> Result<Vec<String>, String> {
        if windows.is_empty() {
            return Ok(Vec::new());
        }
        let mut found = match table {
            Some(table) => {
                let mut candidates: Vec<String> = Vec::new();
                for name in table.names().chain(session.iter().map(|spec| spec.name.as_str())) {
                    if let Some(name) = legend_name(name) {
                        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(&name)) {
                            candidates.push(name);
                        }
                    }
                }
                let mut found = Vec::new();
                for name in candidates {
                    if bridge::layer_touches(&name, area, &|e: &EntityType| shown(e).iter().any(|l| l.eq_ignore_ascii_case(&name)))? {
                        found.push(name);
                    }
                }
                found
            }
            None => bridge::layers_touching(serde_json::json!({"layer": "*-*-*-*-*"}), area, &shown)?,
        };
        // Block references on a layer of any name: the layers of the
        // elements they show (a member on layer 0 on the reference's layer).
        let placed = |e: &EntityType| if matches!(e, EntityType::Insert(_)) { shown(e) } else { Vec::new() };
        found.extend(bridge::layers_touching(serde_json::json!({"type": "INSERT"}), area, &placed)?);
        Ok(found)
    };
    let read = read();
    match read {
        Ok(found) => {
            let mut layers: Vec<Layer> = Vec::new();
            for name in found.iter().filter_map(|name| legend_name(name)) {
                if !layers.iter().any(|l| l.name.eq_ignore_ascii_case(&name)) {
                    layers.extend(legend_layer(&name, table, &session));
                }
            }
            let note = layers.is_empty().then(|| {
                crate::lang::tr("De legenda is leeg: geen NLCS-laag heeft elementen in het kaartvlak.", "The legend is empty: no NLCS layer has elements in the map area.").to_string()
            });
            Legend { layers, note }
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
            Legend { layers, note: Some(note) }
        }
    }
}

/// The layers element `e`, found by its extents in the rectangle around
/// `windows`, puts in the legend: none for a legend sample (a sheet made
/// before the samples moved to the legend layer left them on their source
/// layer) or an element of a paper space or a block definition (the host
/// searches those too); else the layers of what a window shows of it,
/// not only the rectangle around them (see [`shown_layers`]). Without the
/// drawing's `blocks` (a drawing too large to read whole), whose element
/// it is stays unknown.
fn legend_layers_of(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>) -> Vec<String> {
    let mut layers = Vec::new();
    if !is_legend_sample(e) && !blocks.is_some_and(|b| b.elsewhere.contains(&e.common().owner_handle)) {
        shown_layers(e, windows, blocks, 0, &mut layers);
    }
    layers
}

/// Deepest nesting of blocks the legend follows, as Open CAD Studio does.
const MAX_NESTING: usize = 16;

/// The layers a window shows element `e` on, added to `layers`: its own
/// when its outline (see [`outline`]) reaches into one. A block reference
/// shows what its definition in `blocks` draws, placed as the reference
/// places it (scale, rotation, array), each member on its own layer and a
/// member on layer 0 on the reference's; a block the legend does not know
/// (a drawing too large to read whole, or a block defined after it was
/// read) shows on the reference's layer by its insertion points.
fn shown_layers(e: &EntityType, windows: &[Window], blocks: Option<&Blocks>, depth: usize, layers: &mut Vec<String>) {
    let show = match e {
        EntityType::Insert(insert) => match blocks.and_then(|b| b.defs.get(&insert.block_name.to_uppercase())) {
            Some(def) => {
                if depth < MAX_NESTING {
                    // `explode` puts a member on layer 0 on the reference's layer.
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
            // Nothing to place it by: as the host found it.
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

/// What a window can show of an element, in drawing units: its paths (a
/// point is a path of one), and whether it fills the area they enclose.
struct Outline {
    paths: Vec<Vec<XY>>,
    filled: bool,
}

/// The outline of element `e` (not a block reference): its lines, arcs and
/// curves traced, a hatch or a solid as filled area. An element it does
/// not trace (a text, a dimension, …) is the rectangle of its extents,
/// filled; `None` when not even those are known.
fn outline(e: &EntityType) -> Option<Outline> {
    use crate::geoexport::{arc_points, bulged, hatch_rings};
    // The object coordinates of a planar element, in drawing units.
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
        EntityType::Solid(s) => {
            let c = [s.first_corner, s.second_corner, s.fourth_corner, s.third_corner, s.first_corner];
            area(vec![ocs(s.normal, c.iter().map(v3).collect())])
        }
        _ => {
            let b = e.as_entity().bounding_box();
            let x = [b.min.x, b.min.y, b.max.x, b.max.y];
            // All zero: the extents of an element that does not measure itself.
            if !x.iter().all(|v| v.is_finite()) || x.iter().all(|v| *v == 0.0) {
                return None;
            }
            area(vec![vec![[x[0], x[1]], [x[2], x[1]], [x[2], x[3]], [x[0], x[3]], [x[0], x[1]]]])
        }
    }
}

/// Points along spline `s`: the curve itself from its knots and control
/// points (weights included), else its fit points or control points.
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
        // De Boor: the span of `t`, then p rounds of blending in homogeneous coordinates.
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
    /// Whether this outline and window `w` (convex) meet: a path reaches
    /// into it (its edge included), or the window lies in the filled area.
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

/// The half-planes of convex window `w`: for each edge its inward unit
/// normal `n`, offset `c` (inside where `n·p ≥ c`), and a little room for
/// the rounding of a turned window's corners. `None` for a window without
/// area.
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
        // Left of the edge for corners counter-clockwise, right for clockwise.
        let s = twice_area.signum() / len;
        let n = [-(b[1] - a[1]) * s, (b[0] - a[0]) * s];
        (n, n[0] * a[0] + n[1] * a[1], eps)
    }))
}

/// Whether the segment from `a` to `b` reaches into the window of `planes`
/// (Cyrus–Beck: the part of the segment inside every half-plane).
fn clips(a: XY, b: XY, planes: &[(XY, f64, f64); 4]) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    let d = [b[0] - a[0], b[1] - a[1]];
    for (n, c, eps) in planes {
        // Inside where num + den·t ≥ 0.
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

/// Whether point `q` lies in the area the closed `rings` enclose (even-odd,
/// as a hatch fills its islands).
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

/// The NLCS name of layer `name` when a legend shows it: an NLCS name in
/// capitals, or an NLCS++ cables-and-pipes name (status `R` for revision
/// included) as the drawing writes it.
fn legend_name(name: &str) -> Option<String> {
    let upper = name.to_uppercase();
    // The host reads `*` and `?` in a layer filter as wildcards.
    if !in_legend(&upper) || name.contains(['*', '?']) {
        return None;
    }
    if nlcs::parse_layer(&upper).is_ok() {
        return Some(upper);
    }
    nlcspp::layer::parse(name).map(|_| name.to_string())
}

/// Legend layer `name` (an NLCS name, see [`legend_name`]): its pen in
/// `table`, else the pen this session gave it, else its NLCS pen (for an
/// NLCS++ layer: the pen its import gives it).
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
        // Not in the NLCS catalogue: the pen the drawing gives it.
        None => table.and_then(|table| table.get(name)).map(|layer| Layer { name: name.to_string(), ..layer.clone() }),
    }
}

/// Layer `spec` with the pen `table` gives it, else with the pen the
/// plug-in gives it. It keeps its NLCS name, also when the drawing writes
/// it in other capitals: the name decides the sample's shape and group.
pub(crate) fn as_drawn(spec: LayerSpec, table: Option<&Table<Layer>>) -> Layer {
    if let Some(layer) = table.and_then(|table| table.get(&spec.name)) {
        return Layer { name: spec.name, ..layer.clone() };
    }
    let mut layer = Layer::new(&spec.name);
    layer.color = bridge::nlcs_color(&spec);
    layer.line_weight = spec.lineweight.map_or(LineWeight::Default, LineWeight::from_value);
    // Its NLCS linetype only when the drawing can define it (see
    // `bridge::ensure_nlcs_layer`).
    layer.line_type = if nlcs::linetype_pattern(&spec.linetype).is_some() { spec.linetype } else { "Continuous".into() };
    layer
}

/// NLCS text class: a text's colour and lineweight follow its height.
pub fn text_pen(e: &mut EntityType, mm: f64) {
    if let Some((color, lw)) = nlcs::text_class(mm) {
        let c = e.common_mut();
        c.color = ocs_plugin_api::host::codec::Color::Index(color);
        c.line_weight = LineWeight::from_value(lw);
    }
}

/// A round number near `v` (1, 2, 2.5 or 5 × 10ⁿ).
fn nice(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * p).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(v)
}

/// Draw the sheet around the project area. `source`: the drawing for the
/// legend (see [`legend_source`]), read before the import this sheet may be
/// part of.
pub fn draw(site: &Site, opt: &NlcsOptions, info: &SheetInfo, source: Option<&LegendSource>) -> Result<String, String> {
    let t = bridge::target().ok_or("geen tekening actief")?;
    let f = t.unit_factor;
    let (paper, pw, ph) = paper_for(site, opt.scale);
    let k = opt.scale / 1000.0 * f;
    let ma = map_area(pw, ph);
    let rect = site.drawing_rect(f);
    let centre = [(rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0];
    let origin = [centre[0] - (ma.x0 + ma.x1) / 2.0 * k, centre[1] - (ma.y0 + ma.y1) / 2.0 * k];
    let mut s = Sheet { origin, k, out: Vec::new(), status: nlcs::Status::B, discipline: opt.discipline.clone() };

    // Frame: trim line, drawing frame, map window.
    s.rect("TEKENBLAD_KADER_AFSNIJMARKERING", 0.0, 0.0, pw, ph);
    s.rect("TEKENBLAD_KADER", 20.0, 10.0, pw - 10.0, ph - 10.0);
    s.rect("TEKENBLAD_DEELKADER", ma.x0, ma.y0, ma.x1, ma.y1);
    let sx = ma.x1;
    s.poly("TEKENBLAD_DEELKADER", &[(sx, 10.0 + TITLE_H), (pw - 10.0, 10.0 + TITLE_H)], false);

    coordinate_crosses(&mut s, site, opt.scale, f, &ma);
    north_arrow(&mut s, ma.x1 - 18.0, ma.y1 - 26.0);
    scale_bar(&mut s, ma.x0 + 10.0, ma.y0 + 10.0, opt.scale);
    title_block(&mut s, sx, pw - 10.0, info, opt, paper, &site.crs, &site.label);
    // The layers in the map window, after the import this sheet may be
    // part of has placed its elements: short queries of one element each
    // (pages only in a drawing too large for its layer table), unlike the
    // full snapshot behind `source`, which is read before that import.
    let window = [s.at(ma.x0, ma.y0), s.at(ma.x1, ma.y0), s.at(ma.x1, ma.y1), s.at(ma.x0, ma.y1)];
    let drawn = legend_layers(&[window], source);
    let (shown, total) = legend(&mut s, &drawn.layers, sx + 5.0, pw - 15.0, 10.0 + TITLE_H + 5.0, ph - 15.0);

    let label = "NLCS-tekenblad";
    let n = bridge::with_import_undo(label, || {
        let mut entities = Vec::new();
        for (spec, parts) in s.out {
            bridge::ensure_nlcs_layer(&spec);
            entities.extend(parts);
        }
        // In its own layer group, so a sheet is turned off in one go, and
        // an import of its own, which GIS_IMPORT_REMOVE removes (#143). Not
        // locked, as a sheet is edited after it is drawn; existing locks are
        // restored.
        bridge::append_entities(label, Some("Tekenblad"), entities, &[]).map(|handles| handles.len())
    })?;
    let mut msg = if shown < total {
        format!("Tekenblad {paper} liggend, schaal 1:{} — {n} elementen, legenda met {shown} van {total} lagen (de rest past niet in de kolom).", opt.scale)
    } else {
        format!("Tekenblad {paper} liggend, schaal 1:{} — {n} elementen, legenda met {shown} lagen.", opt.scale)
    };
    if let Some(note) = drawn.note {
        msg.push(' ');
        msg.push_str(&note);
    }
    Ok(msg)
}

fn coordinate_crosses(s: &mut Sheet, site: &Site, scale: f64, f: f64, ma: &Area) {
    // Crosses every scale/10 m (50 m at 1:500): about every 100 mm on paper.
    let step = nice(scale / 10.0);
    let arm = 2.5;
    let (origin, k) = (s.origin, s.k);
    let paper = |e: f64, n: f64| -> (f64, f64) {
        let d = site.to_drawing([e, n], f);
        ((d[0] - origin[0]) / k, (d[1] - origin[1]) / k)
    };
    let (lo, hi) = (site.from_drawing(s.at(ma.x0, ma.y0), f), site.from_drawing(s.at(ma.x1, ma.y1), f));
    let mut e = (lo[0] / step).ceil() * step;
    let mut labels_x = Vec::new();
    while e <= hi[0] {
        let mut n = (lo[1] / step).ceil() * step;
        while n <= hi[1] {
            let (x, y) = paper(e, n);
            if x - arm > ma.x0 && x + arm < ma.x1 && y - arm > ma.y0 && y + arm < ma.y1 {
                s.poly("COORDINAATPUNT", &[(x - arm, y), (x + arm, y)], false);
                s.poly("COORDINAATPUNT", &[(x, y - arm), (x, y + arm)], false);
            }
            n += step;
        }
        labels_x.push(e);
        e += step;
    }
    for e in labels_x {
        let (x, _) = paper(e, lo[1]);
        if x > ma.x0 + 8.0 && x < ma.x1 - 8.0 {
            s.text("COORDINAATPUNT", x, ma.y0 + 3.0, &format!("X {e:.0}"), 1.8, false);
        }
    }
    let mut n = (lo[1] / step).ceil() * step;
    while n <= hi[1] {
        let (_, y) = paper(lo[0], n);
        if y > ma.y0 + 6.0 && y < ma.y1 - 6.0 {
            s.text("COORDINAATPUNT", ma.x0 + 2.0, y + 2.0, &format!("Y {n:.0}"), 1.8, true);
        }
        n += step;
    }
}

fn north_arrow(s: &mut Sheet, x: f64, y: f64) {
    // Grid north (RD): straight up.
    // NLCS knows ORIENTATIE only as a symbol (S), outline included.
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
            // A filled cell: a polyline as wide as the bar.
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
    s.text("TEKENBLAD_SCHAALBALK", x, y - 3.0, &format!("schaal 1:{scale}"), 1.8, true);
}

fn fmt_m(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 { format!("{v:.0}") } else { format!("{v}") }
}

#[allow(clippy::too_many_arguments)]
fn title_block(s: &mut Sheet, x0: f64, x1: f64, info: &SheetInfo, opt: &NlcsOptions, paper: &str, crs: &str, place: &str) {
    let y0 = 10.0;
    let rows = [0.0, 14.0, 26.0, 38.0, 54.0, 70.0, TITLE_H];
    for r in &rows[1..rows.len() - 1] {
        s.poly("TEKENBLAD_TITELBLOK", &[(x0, y0 + r), (x1, y0 + r)], false);
    }
    let w = x1 - x0;
    // Cells in the two lower data rows.
    for frac in [0.25, 0.5, 0.75] {
        s.poly("TEKENBLAD_TITELBLOK", &[(x0 + w * frac, y0 + rows[1]), (x0 + w * frac, y0 + rows[3])], false);
    }
    let label = |s: &mut Sheet, x: f64, y: f64, l: &str| s.text("TEKENBLAD_TITELBLOK", x + 2.0, y - 2.6, l, 1.8, true);
    let value = |s: &mut Sheet, x: f64, y: f64, v: &str, mm: f64| s.text("TEKENBLAD_TITELBLOK", x + 2.0, y, v, mm, true);

    // Bottom row: sources.
    let sources = if info.sources.is_empty() { bridge::sources().join(" · ") } else { info.sources.clone() };
    label(s, x0, y0 + rows[1], "bronnen");
    value(s, x0, y0 + 4.5, if sources.is_empty() { "—" } else { &sources }, 1.8);
    // Number / status / CRS / format.
    let cells = [("tekeningnummer", info.number.clone()), ("tekenstatus", opt.status.label().to_string()), ("coördinatenstelsel", crs.to_string()), ("formaat", format!("{paper} liggend"))];
    for (i, (l, v)) in cells.iter().enumerate() {
        let x = x0 + w * 0.25 * i as f64;
        label(s, x, y0 + rows[2], l);
        value(s, x, y0 + rows[1] + 4.0, v, 2.5);
    }
    let cells = [("schaal", format!("1:{}", opt.scale)), ("datum", info.date.clone()), ("getekend", info.drawn_by.clone()), ("discipline", opt.discipline.clone())];
    for (i, (l, v)) in cells.iter().enumerate() {
        let x = x0 + w * 0.25 * i as f64;
        label(s, x, y0 + rows[3], l);
        value(s, x, y0 + rows[2] + 4.0, v, 2.5);
    }
    label(s, x0, y0 + rows[4], "onderwerp");
    value(s, x0, y0 + rows[3] + 6.0, &info.subject, 3.5);
    label(s, x0, y0 + rows[5], "project");
    value(s, x0, y0 + rows[4] + 6.0, if info.project.is_empty() { place } else { &info.project }, 3.5);
    value(s, x0, y0 + rows[5] + 9.5, "OPEN INFRA", 5.0);
    s.text("TEKENBLAD_TITELBLOK", x1 - 2.0 - 40.0, y0 + rows[5] + 9.5, "NLCS 5.02", 2.5, true);
    s.text("TEKENBLAD_TITELBLOK", x0 + 2.0, y0 + rows[5] + 3.5, "OpenAEC Foundation — Open CAD Studio", 1.8, true);
}

/// Row pitches a legend tries, roomiest first (mm). Closer than the last,
/// the 1.8 mm labels and 2.5 mm group headings would touch.
const LEGEND_ROWS: [f64; 4] = [5.0, 4.5, 4.0, 3.5];

/// A place in the legend column: a group heading or a layer (by index).
enum Slot {
    Heading(f64, f64, String),
    Layer(f64, f64, usize),
}

/// The places of the legend's `groups` (one per layer, in order) in two
/// columns between `x0` and `x1`, from `top` down to `y0`, at `row` mm.
/// Stops at the first layer that does not fit.
fn legend_slots(groups: &[&str], row: f64, x0: f64, x1: f64, y0: f64, top: f64) -> Vec<Slot> {
    let col_w = (x1 - x0) / 2.0;
    let (mut col, mut y) = (0, top);
    let mut group = "";
    let mut slots = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let need = if *g != group { 2.0 * row } else { row };
        if y - need < y0 {
            if col == 1 {
                break;
            }
            col = 1;
            y = top;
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

/// `text` cut to `chars` characters, an ellipsis marking the cut.
fn clip(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The row of layer `name` in a legend: its main group, its object (with
/// any hyphens, as in `WATERGANG-WERK`) and the parts that can tell two
/// rows of one object apart (status, discipline, element). All in
/// capitals, whichever parser reads the name: an NLCS++ object in mixed
/// case (`ET_HS_AARDING_Cu VERTIND_25`) is one object with its NLCS
/// reading, so its rows of status B and R are told apart.
fn legend_key(name: &str) -> (String, String, [String; 3]) {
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

/// The labels of legend rows `keys` (see [`legend_key`]): the object, and
/// for rows of one object the parts that differ between them, so each
/// layer has a row of its own that says which it is. Each label as the
/// object and its suffix (`" (B)"`, or empty), for [`fit`].
fn legend_labels(keys: &[(String, String, [String; 3])]) -> Vec<(String, String)> {
    keys.iter()
        .map(|(group, object, parts)| {
            let same: Vec<&[String; 3]> = keys.iter().filter(|k| &k.0 == group && &k.1 == object).map(|k| &k.2).collect();
            let differ: Vec<&str> = (0..3).filter(|i| same.iter().any(|o| o[*i] != parts[*i])).map(|i| parts[i].as_str()).collect();
            let suffix = if differ.is_empty() { String::new() } else { format!(" ({})", differ.join(", ")) };
            (nlcs::humanize(object), suffix)
        })
        .collect()
}

/// Label `(object, suffix)` (see [`legend_labels`]) in `chars` characters:
/// the object shortened, the suffix that tells rows of one object apart
/// kept whole. In a column too narrow for the suffix and a few characters
/// of the object, the label cut as a whole.
fn fit((object, suffix): &(String, String), chars: usize) -> String {
    let room = chars.saturating_sub(suffix.chars().count());
    if room < 4 {
        return clip(&format!("{object}{suffix}"), chars);
    }
    format!("{}{suffix}", clip(object, room))
}

/// Labels `labels` (see [`legend_labels`]) fitted to `chars` characters
/// (see [`fit`]). Rows of one main group (`groups`) that fitting makes
/// alike, such as two catalogue variants of one kerb or of one glare
/// screen, keep the words where their objects differ (see [`distinct`]),
/// with the start of the object before them and the suffix after. Rows of
/// one main group that are still alike after that are numbered, so no two
/// rows of a legend group read the same.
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
    // What is still alike in a main group, also with a row made distinct
    // above, gets a number at its end.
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

/// Object `object` in `room` characters, keeping the words of
/// `object[from..to]`, where it differs from objects alike: the start of
/// the object before them (cut with an ellipsis), the rest after them if
/// it fits, else an ellipsis. Words that do not fit whole are shortened,
/// each to the same number of letters and a full stop (see
/// [`abbreviate`]). `None` when even that does not fit.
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
    // An object that is the start of another differs by ending: its last word.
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
    // At least four characters of the start, and its ellipsis.
    let least = if head.len() <= 4 { head.len() } else { 5 };
    let space = room.checked_sub(least)?;
    let middle: Vec<char> = if words.len() <= space {
        words.to_vec()
    } else {
        // The longest shortening that fits, with an ellipsis after it.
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

/// Words `words` with each word longer than `letters` letters cut to that
/// many and a full stop: `antiverblindingsscherm flexlamellen` to
/// `antiv. flexl.` at 5.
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

/// Legend of the NLCS `drawn` layers (see [`legend_layers`]), grouped by
/// main group, in two columns: one row per layer. A long legend closes its
/// rows up; layers that still do not fit are counted on its last line.
/// Returns the number of layers shown and the number the legend has.
fn legend(s: &mut Sheet, drawn: &[Layer], x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
    let mut rows: Vec<(&Layer, (String, String, [String; 3]))> = drawn.iter().map(|l| (l, legend_key(&l.name))).collect();
    rows.sort_by(|(la, ka), (lb, kb)| (&ka.0, &ka.1, &la.name).cmp(&(&kb.0, &kb.1, &lb.name)));
    rows.dedup_by(|a, b| a.0.name.eq_ignore_ascii_case(&b.0.name));
    let (layers, keys): (Vec<&Layer>, Vec<(String, String, [String; 3])>) = rows.into_iter().unzip();
    let labels = legend_labels(&keys);
    s.text("LEGENDA", x0, y1 - 3.0, "LEGENDA", 3.5, true);
    let groups: Vec<&str> = keys.iter().map(|k| k.0.as_str()).collect();
    let top = y1 - 12.0;
    let total = layers.len();
    let all_at = |row: f64| legend_slots(&groups, row, x0, x1, y0, top).iter().filter(|slot| matches!(slot, Slot::Layer(..))).count() == total;
    let (row, slots) = match LEGEND_ROWS.into_iter().find(|row| all_at(*row)) {
        Some(row) => (row, legend_slots(&groups, row, x0, x1, y0, top)),
        // A row at the foot for the count of what does not fit.
        None => {
            let row = LEGEND_ROWS[LEGEND_ROWS.len() - 1];
            (row, legend_slots(&groups, row, x0, x1, y0 + row, top))
        }
    };
    let col_w = (x1 - x0) / 2.0;
    // 1.8 mm text runs about 1.25 mm a character (as in the title block).
    let (label_chars, heading_chars) = (((col_w - 18.0) / 1.25).max(4.0) as usize, ((col_w - 2.0) / 1.75).max(4.0) as usize);
    let texts = fitted_labels(&labels, &groups, label_chars);
    let mut shown = 0;
    for slot in &slots {
        match slot {
            Slot::Heading(x, y, g) => s.text("LEGENDA", *x, *y, &clip(&format!("{g} — {}", nlcs::group_name(g)), heading_chars), 2.5, true),
            Slot::Layer(x, y, i) => {
                s.sample(layers[*i], *x, *y);
                s.text("LEGENDA", x + 16.0, *y, &texts[*i], 1.8, true);
                shown += 1;
            }
        }
    }
    if shown < total {
        let rest = total - shown;
        let more = crate::lang::tr_format!("… en {} lagen meer", "… and {} more layers", rest);
        s.text("LEGENDA", x0 + col_w, y0 + row / 2.0, &more, 1.8, true);
    }
    (shown, total)
}

/// The parts of an NLCS sheet for a sheet laid out elsewhere (the plan and
/// profile sheets of `civiel::bladen`, in a paper-space layout): the same
/// frame, title block, legend and scale bar as [`draw`], in paper
/// millimetres from `origin` at `k` drawing units per millimetre.
pub struct Parts(Sheet);

impl Parts {
    pub fn new(origin: XY, k: f64, opt: &NlcsOptions) -> Parts {
        Parts(Sheet { origin, k, out: Vec::new(), status: nlcs::Status::B, discipline: opt.discipline.clone() })
    }

    /// Trim line and drawing frame of a `w` × `h` mm sheet: a 20 mm binding
    /// margin on the left, 10 mm elsewhere.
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

    /// Text on an AL layer; `left` aligns left instead of centred.
    pub fn text(&mut self, layer: &str, x: f64, y: f64, value: &str, mm: f64, left: bool) {
        self.0.text(layer, x, y, value, mm, left);
    }

    /// The title block between `x0` and `x1`, 88 mm high from the frame's foot.
    #[allow(clippy::too_many_arguments)]
    pub fn title_block(&mut self, x0: f64, x1: f64, info: &SheetInfo, opt: &NlcsOptions, paper: &str, crs: &str, place: &str) {
        title_block(&mut self.0, x0, x1, info, opt, paper, crs, place);
    }

    /// Height of the title block (mm).
    pub const TITLE_H: f64 = TITLE_H;

    /// Legend of the NLCS `drawn` layers (see [`legend_layers`]): the
    /// number shown and the number it has.
    pub fn legend(&mut self, drawn: &[Layer], x0: f64, x1: f64, y0: f64, y1: f64) -> (usize, usize) {
        legend(&mut self.0, drawn, x0, x1, y0, y1)
    }

    /// A scale bar of about 100 mm from (`x`, `y`), labelled "schaal 1:n".
    pub fn scale_bar(&mut self, x: f64, y: f64, scale: f64) {
        scale_bar(&mut self.0, x, y, scale);
    }

    /// The entities per NLCS layer.
    pub fn finish(self) -> Vec<(LayerSpec, Vec<EntityType>)> {
        self.0.out
    }
}

/// A drawing in a fake host, for the legend's tests here and in
/// `civiel::bladen`.
#[cfg(test)]
pub(crate) mod test_drawing {
    use super::*;
    use ocs_plugin_api::host::codec::Line;
    use ocs_plugin_api::host::{ExtendedDataRecord, PluginRequestSender};
    use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};

    /// Entities answering the host's spatial query as Open CAD Studio
    /// does: layer pattern ignoring case, extents touching `bounds` (of a
    /// block reference: of what its block in `blocks` draws), pages.
    pub(crate) struct Drawing {
        pub entities: Vec<EntityType>,
        pub blocks: HashMap<String, Vec<EntityType>>,
        pub unreadable: bool,
        pub queries: std::sync::Mutex<Vec<serde_json::Value>>,
    }

    impl Drawing {
        /// This drawing with the block definitions of `doc`.
        pub(crate) fn with_blocks(self, doc: &CadDocument) -> Drawing {
            Drawing { blocks: LegendSource::of(doc.clone()).blocks.defs, ..self }
        }

        /// The extents of `e` as Open CAD Studio measures them: `[x0, y0, x1, y1]`.
        fn extents(&self, e: &EntityType) -> [f64; 4] {
            let parts = match e {
                EntityType::Insert(i) => self.blocks.get(&i.block_name.to_uppercase()).map(|def| i.explode(def)),
                _ => None,
            };
            let boxes: Vec<_> = parts.map_or_else(|| vec![e.as_entity().bounding_box()], |p| p.iter().map(|e| e.as_entity().bounding_box()).collect());
            boxes.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, x| [b[0].min(x.min.x), b[1].min(x.min.y), b[2].max(x.max.x), b[3].max(x.max.y)])
        }
    }

    fn matches(name: &str, pattern: &str) -> bool {
        let (n, p) = (name.to_lowercase(), pattern.to_lowercase());
        match p.split_once('*') {
            None => n == p,
            Some(_) => {
                // Only the patterns the plug-in sends: parts joined by '*'.
                let mut rest = n.as_str();
                for (i, part) in p.split('*').enumerate() {
                    match rest.find(part) {
                        Some(at) if i > 0 || at == 0 => rest = &rest[at + part.len()..],
                        _ => return false,
                    }
                }
                true
            }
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
                        .filter(|e| q["layer"].as_str().is_none_or(|p| matches(&e.common().layer, p)))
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
                Q::AddLayer(_) => A::OptHandle(None),
                Q::TableOperation { .. } => A::TableResult(Ok(ocs_plugin_api::host::codec::Handle::NULL)),
                Q::PushInfo(_) => A::Ok,
                other => panic!("unexpected request: {other:?}"),
            })
        }
    }

    /// An element on `layer` with extents `e` (`[x0, y0, x1, y1]`): a line
    /// from corner to corner.
    pub(crate) fn element(layer: &str, e: [f64; 4]) -> EntityType {
        let mut line = EntityType::Line(Line::from_points(Vector3::new(e[0], e[1], 0.0), Vector3::new(e[2], e[3], 0.0)));
        line.common_mut().layer = layer.to_string();
        line
    }

    /// A legend sample as a sheet saved it before the samples moved to the
    /// legend layer: on the layer it explains, marked as sheet.
    pub(crate) fn legacy_sample(layer: &str, e: [f64; 4]) -> EntityType {
        let mut sample = element(layer, e);
        let mut record = ExtendedDataRecord::new(bridge::XDATA_APP);
        record.add_value(XDataValue::String(format!("{}={}", SAMPLE.0, SAMPLE.1)));
        sample.common_mut().extended_data.add_record(record);
        sample
    }

    pub(crate) fn drawing(entities: &[(&str, [f64; 4])]) -> Drawing {
        Drawing { entities: entities.iter().map(|(l, e)| element(l, *e)).collect(), blocks: HashMap::new(), unreadable: false, queries: Default::default() }
    }

    /// Defines block `name` in `doc` with elements `parts`, its base point
    /// at the origin.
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

    /// A reference to block `block` on `layer` at `at`, turned by `rotation` (radians).
    pub(crate) fn symbol(layer: &str, block: &str, at: XY, rotation: f64) -> EntityType {
        let mut i = ocs_plugin_api::host::codec::entities::Insert::new(block, Vector3::new(at[0], at[1], 0.0));
        i.rotation = rotation;
        let mut e = EntityType::Insert(i);
        e.common_mut().layer = layer.to_string();
        e
    }

    /// `f` against `drawing` as the active drawing (tab `tab`: its own
    /// session layers).
    pub(crate) fn in_drawing<R>(tab: u64, drawing: Drawing, f: impl FnOnce() -> R) -> (R, std::sync::Arc<Drawing>) {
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

    /// The legend samples of `layers`, in legend order.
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

    /// Removing a sheet's AL layers removes the whole sheet: its legend
    /// samples stay off the content layers they explain, and still look
    /// like them (#142).
    #[test]
    fn legend_samples_sit_on_the_legend_layer_in_the_style_of_their_layer() {
        let axis = drawn("AM", "AS_WEG", Element::G);
        let symbol = drawn("GR", "SOORTAANDUIDING", Element::S);
        let mut cable = drawn("AM", "AS", Element::G);
        cable.true_color = Some((12, 34, 56));
        // Without the drawing's layer table: the pen the plug-in gives.
        let samples = samples(&[axis.clone(), symbol.clone(), cable.clone()].map(|spec| as_drawn(spec, None)));
        assert_eq!(samples.len(), 3);
        let lw = |spec: &LayerSpec| LineWeight::from_value(spec.lineweight.expect("NLCS lineweight"));
        // Sorted by main group and object: AS, AS_WEG, SOORTAANDUIDING.
        assert_eq!(look(&samples[0]), (Color::Rgb { r: 12, g: 34, b: 56 }, lw(&cable), "AM-AS-SO".to_string()));
        assert_eq!(look(&samples[1]), (Color::Index(axis.color), lw(&axis), "AM-AS-SO".to_string()));
        assert!(matches!(samples[1], EntityType::LwPolyline(_)));
        assert_eq!(samples[1].common().linetype_scale, 0.5, "paper millimetre linetype");
        assert!(matches!(samples[2], EntityType::Circle(_)), "a symbol sample is a marker");
        assert_eq!(look(&samples[2]), (Color::Index(symbol.color), lw(&symbol), "Continuous".to_string()));
    }

    /// A user or a template gave the asphalt layer another pen than NLCS:
    /// the legend shows the pen the layer has in the drawing, and still
    /// sits on the legend layer (#142).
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
        // AM before VH; the axis layer is not in this table: its NLCS pen.
        assert_eq!(look(&samples[0]), (Color::Index(axis.color), LineWeight::from_value(axis.lineweight.unwrap()), "AM-AS-SO".to_string()));
        assert_eq!(look(&samples[1]), (Color::Index(5), LineWeight::Value(35), "DASHED".to_string()));
    }

    /// A sheet mark with spaces around `=`, which the object data of older
    /// drawings may have: still a legend sample, for the NLCS check and a
    /// BGT mutation as before (#142).
    #[test]
    fn a_mark_with_spaces_is_a_legend_sample_too() {
        use ocs_plugin_api::host::{codec::Point, ExtendedDataRecord};
        let mut record = ExtendedDataRecord::new(bridge::XDATA_APP);
        record.add_value(XDataValue::String(" bron = tekenblad ".into()));
        let mut sample = EntityType::Point(Point::default());
        sample.common_mut().extended_data.add_record(record);
        assert!(is_legend_sample(&sample));
    }

    /// An element whose object data names its source twice: the last one
    /// counts, as for the rest of its object data (#142).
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

    /// A layer on the default lineweight ("Standaard" in Layer management):
    /// a sample with that weight would take the 0.18 mm of the legend layer
    /// it sits on. It gets the weight the layer draws with (#142).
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

    /// The map window of the tests, in drawing units.
    const WINDOW: &[Window] = &[[[1000.0, 2000.0], [1100.0, 2000.0], [1100.0, 2080.0], [1000.0, 2080.0]]];

    fn names(legend: &Legend) -> Vec<String> {
        let mut n: Vec<String> = legend.layers.iter().map(|l| l.name.clone()).collect();
        n.sort();
        n
    }

    /// A drawing reopened after a restart of Open CAD Studio: none of its
    /// layers was drawn in this session. The legend lists the NLCS layers
    /// with elements in the map window, with the pens of the drawing; not
    /// the sheet's own layers, not text layers, not a layer outside the
    /// window, not a line that only passes the window's corner.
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
            // Crosses the window's right edge at y 2040.9.
            (&grass.name, [1090.0, 2040.0, 1200.0, 2050.0]),
            // Passes the lower right corner: it reaches y 2000 at x 1145,
            // its extents overlap the window.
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

    /// A drawing too large for its layer table: the layers come from a
    /// spatial query in pages, without the whole drawing, and get the
    /// pen the plug-in gives them.
    #[test]
    fn a_large_drawing_gives_its_layers_from_a_spatial_query() {
        let asphalt = drawn("VH", "GESLOTENVERHARDING_ASFALT", Element::G);
        let grass = drawn("GR", "GRAS", Element::G);
        let mut entities: Vec<(&str, [f64; 4])> = vec![(&grass.name, [1050.0, 2050.0, 1051.0, 2051.0]), ("B-XX-AL-KADER-G", [1000.0, 2000.0, 1100.0, 2080.0])];
        entities.extend(std::iter::repeat_n((asphalt.name.as_str(), [1010.0, 2010.0, 1020.0, 2020.0]), 2500));
        let (legend, host) = in_drawing(9_102, drawing(&entities), || legend_layers(WINDOW, None));
        assert_eq!(names(&legend), vec![grass.name.clone(), asphalt.name.clone()]);
        assert_eq!(legend.layers[0].color, Color::Index(if legend.layers[0].name == asphalt.name { asphalt.color } else { grass.color }));
        let queries = host.queries.lock().unwrap();
        assert!(queries.len() > 1, "in pages: {}", queries.len());
        assert!(queries.iter().all(|q| q["limit"].as_u64().is_some_and(|l| l <= 1000)), "{queries:?}");
        assert!(legend.note.is_none(), "{:?}", legend.note);
    }

    /// A reopened large drawing with a bundled cable layer whose object
    /// the catalogue writes in small letters (`ET_MS_10 kV`): the legend
    /// still finds its NLCS pen under the capitalised name.
    #[test]
    fn a_large_drawing_keeps_a_cable_layer_in_small_letters() {
        let cable = drawn("KL", "ET_MS_10 kV", Element::G);
        let mut entities: Vec<(&str, [f64; 4])> = vec![("B-XX-KL-ET_MS_10 kV-G", [1050.0, 2050.0, 1051.0, 2051.0])];
        entities.extend(std::iter::repeat_n(("0", [1010.0, 2010.0, 1020.0, 2020.0]), 2500));
        let (legend, _) = in_drawing(9_190, drawing(&entities), || legend_layers(WINDOW, None));
        assert_eq!(names(&legend), vec!["B-XX-KL-ET_MS_10 KV-G".to_string()]);
        assert_eq!(legend.layers[0].color, Color::Index(cable.color));
    }

    /// The drawing cannot be read: the legend shows the layers drawn in
    /// this session, as before, and the command says so. Without session
    /// layers the legend is empty, and the command says that too.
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

    /// No NLCS layer in the window: an empty legend, and the command says so.
    #[test]
    fn an_empty_map_window_is_said() {
        let (legend, _) = in_drawing(9_105, drawing(&[("0", [1010.0, 2010.0, 1020.0, 2020.0])]), || legend_layers(WINDOW, Some(&LegendSource::of(CadDocument::new()))));
        assert!(legend.layers.is_empty());
        assert!(legend.note.is_some());
    }

    /// A symbol layer in lower case in the drawing (known bug 152): the
    /// legend takes its pen and keeps the NLCS name, so it is a symbol
    /// layer in group GR.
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

    /// More layers than the legend column holds: the rows close up, and
    /// what still does not fit is counted on the sheet, never dropped
    /// without a word.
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

    /// The texts of a legend of `layers`.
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

    /// A sheet made before the samples moved to the legend layer left them
    /// on the layers they explain. In that drawing reopened, a sample alone
    /// does not put its layer in a new legend, in either lookup; past a
    /// sample, an element of that layer still does.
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

    /// An NLCS++ layer with status R (revision), as its import makes it:
    /// in the legend in both lookups, with the pen of the drawing, else of
    /// this session.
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

    /// Existing and new grass in one window, with different pens, and the
    /// distinct objects WATERGANG and WATERGANG-WERK: a row each, the two
    /// grass rows told apart by their status, and all of them counted.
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
        // `samples` checks that the legend shows and counts all four.
        let colors: Vec<Color> = samples(&layers).iter().map(|e| e.common().color).collect();
        assert_eq!(colors.len(), 4);
        assert_eq!(colors.iter().filter(|c| **c == Color::Index(200)).count(), 1, "{colors:?}");
        let texts = legend_texts(&layers);
        for label in ["Gras (B)", "Gras (N)", "Watergang", "Watergang-werk"] {
            assert!(texts.iter().any(|t| t == label), "{label} in {texts:?}");
        }
    }

    /// A plan window turned 45°: a diamond whose rectangle has four corners
    /// no plan shows.
    const DIAMOND: &[Window] = &[[[1050.0, 2000.0], [1100.0, 2050.0], [1050.0, 2100.0], [1000.0, 2050.0]]];

    /// Survey symbols, block references of an arrow 40 long: one placed
    /// outside the window that points into it, one in a corner of the
    /// rectangle around the window, one inside. The legend places what
    /// each block draws, so it lists the first and the last. Without the
    /// block definitions (a drawing too large to read whole) a symbol
    /// counts by its insertion point.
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
                // Turned half round: from (1120, 2060) to (1080, 2060), into the window.
                symbol(&tree.name, "PIJL", [1120.0, 2060.0], std::f64::consts::PI),
                // From (1060, 2005) to (1100, 2005): below the window's lower right edge.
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

    /// Lines and arcs against the turned window: a line through it and an
    /// arc that bulges into it count; a line and an arc in its corners, and
    /// a closed outline around it, do not; a hatch around it does.
    #[test]
    fn an_element_counts_by_its_geometry_in_a_turned_window() {
        use ocs_plugin_api::host::codec::{Arc, Vector3};
        let w = &DIAMOND[0];
        let shows = |e: EntityType| !legend_layers_of(&e, DIAMOND, None).is_empty();
        let line = |a: XY, b: XY| element("0", [a[0], a[1], b[0], b[1]]);
        assert!(shows(line([990.0, 2060.0], [1110.0, 2060.0])), "a line through the window");
        assert!(!shows(line([1080.0, 2005.0], [1099.0, 2030.0])), "a line in the lower right corner");
        let arc = |c: XY, r: f64, a0: f64, a1: f64| EntityType::Arc(Arc { center: Vector3::new(c[0], c[1], 0.0), radius: r, start_angle: a0, end_angle: a1, ..Arc::default() });
        // Its ends below the window, its top at (1050, 2005) inside.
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

    /// The host searches paper spaces and block definitions too: an
    /// element there, at coordinates inside the window, is no element of
    /// the plan. An element in model space is.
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

    /// The Alliander template has an object in mixed case, in status B and
    /// in revision (R). The NLCS reading of the B layer and the NLCS++
    /// reading of the R layer are one object: two rows, told apart by
    /// their status.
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

    /// Two catalogue variants of one kerb, each an object of its own, cut
    /// to an A3 column alike: each keeps the end where they differ.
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
        // Labels that fit, or rows of other main groups, stay as fitted.
        assert_eq!(fitted_labels(&labels, &groups, 80), [fit(&labels[0], 80), fit(&labels[1], 80)]);
        assert_eq!(fitted_labels(&labels, &["VH", "GR"], 31), [fit(&labels[0], 31), fit(&labels[1], 31)]);
    }

    /// Two glare screens of the catalogue, one on a barrier and one on a
    /// rail, each in status B and N, cut to an A3 column alike: each row
    /// keeps the word that tells barrier from rail, and its status.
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

    /// Two guide-rail objects of the catalogue in one A3 sheet set, one
    /// whose distinguishing words are longer than the column: each row
    /// keeps its own label, with those words shortened where needed.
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

    /// Rows of one main group that no shortening tells apart are numbered.
    #[test]
    fn rows_still_alike_are_numbered() {
        let labels = vec![("Aaaa bbbb cccc dddd eeee ffff gggg".to_string(), String::new()); 3];
        let texts = fitted_labels(&labels, &["GR", "GR", "VH"], 12);
        assert_ne!(texts[0], texts[1], "{texts:?}");
        assert!(texts[0].ends_with(" 1") && texts[1].ends_with(" 2"), "{texts:?}");
        assert!(texts.iter().all(|t| t.chars().count() <= 12), "{texts:?}");
        assert_eq!(texts[2], fit(&labels[2], 12), "a row of another group stays as fitted");
    }

    /// A block placed on layer 0 puts the layers of the members a window
    /// shows in the legend; a copy of its definition at the same place is
    /// no element of the plan, and a block placed outside shows nothing.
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

    /// A label too long for its column keeps the suffix that tells it from
    /// the other rows of its object; the object is shortened.
    #[test]
    fn a_shortened_label_keeps_its_status() {
        let label = ("Kantopsluiting trottoirband 180x200".to_string(), " (B)".to_string());
        assert_eq!(fit(&label, 31), "Kantopsluiting trottoirban… (B)");
        assert_eq!(fit(&label, 31).chars().count(), 31);
        assert_eq!(fit(&label, 60), "Kantopsluiting trottoirband 180x200 (B)");
        assert_eq!(fit(&("Gras".to_string(), String::new()), 31), "Gras");
    }
}
