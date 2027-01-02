use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{hatch::PolylineEdge, BoundaryEdge, BoundaryPath, Hatch, Solid, ViewportRenderMode};
use ocs_plugin_api::host::codec::tables::Layer;
use ocs_plugin_api::host::codec::types::{Transform, Transparency};
use ocs_plugin_api::host::codec::{Color, EntityType, LineWeight, Vector2, Vector3};

use super::{legend_name, outline, Blocks, LegendSource, Sheet, Window, DEFAULT_WEIGHT, HEADING, MAX_NESTING, SAMPLE, THE_LEGEND_ITSELF};
use crate::bridge;
use crate::civiel::heights::datum_said_by;
use crate::emit;
use crate::gis::crs::XY;
use crate::nlcs::Element;

const LOOKED_AT_ON_A_LAYER: usize = 60;
const LOOKED_AT_BLOCKS: usize = 500;
const LARGEST_SYMBOL_ON_PAPER: f64 = 4.0;
const WIDTH: f64 = 12.0;
const SMALLEST: f64 = 1.4;
const LEFT: f64 = 1.0;
const ROOM_AROUND_A_BLOCK: f64 = 0.6;
const LARGEST_SCALE_OF_A_BLOCK: f64 = 2.0;

#[derive(Clone)]
enum Picture {
    Line(EntityType),
    Edge(EntityType),
    Fill(Box<Hatch>, Option<EntityType>),
    Symbol(Vec<EntityType>),
    Block(String, [f64; 4]),
}

#[derive(Default)]
pub struct Pictures {
    of: HashMap<String, Picture>,
    bodies: HashMap<String, EntityType>,
    names: HashMap<String, String>,
    only_words: HashSet<String>,
    described: HashSet<String>,
    datums: HashMap<String, BTreeSet<String>>,
    pub(super) typed: HashMap<String, String>,
    drawn_per_mm: f64,
    shaded: bool,
}

pub(super) fn extent(e: &EntityType) -> Option<[f64; 4]> {
    let b = outline(e)?.paths.iter().flatten().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    b.iter().all(|v| v.is_finite() && v.abs() < f64::MAX).then_some(b)
}

fn extent_of(parts: &[EntityType]) -> Option<[f64; 4]> {
    parts.iter().filter_map(extent).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

fn size([x0, y0, x1, y1]: [f64; 4]) -> f64 {
    (x1 - x0).max(y1 - y0)
}

fn is_drawn(e: &EntityType) -> bool {
    use EntityType as E;
    matches!(
        e,
        E::Point(_) | E::Line(_) | E::Circle(_) | E::Arc(_) | E::Ellipse(_) | E::LwPolyline(_) | E::Polyline2D(_) | E::Polyline3D(_) | E::Spline(_) | E::Solid(_) | E::Hatch(_)
    )
}

fn is_body(e: &EntityType) -> bool {
    use EntityType as E;
    matches!(e, E::Mesh(_) | E::PolyfaceMesh(_) | E::PolygonMesh(_) | E::Face3D(_) | E::Solid3D(_))
}

fn seen_from_above<'a>(bodies: impl Iterator<Item = &'a EntityType>) -> Option<&'a EntityType> {
    let foot = |body: &EntityType| body.as_entity().bounding_box().min.z;
    bodies.max_by(|a, b| foot(a).total_cmp(&foot(b)))
}

fn shows_faces(look: ViewportRenderMode) -> bool {
    use ViewportRenderMode as Look;
    matches!(look, Look::FlatShaded | Look::GouraudShaded | Look::FlatShadedWithEdges | Look::GouraudShadedWithEdges)
}

fn is_closed(e: &EntityType) -> bool {
    match e {
        EntityType::LwPolyline(p) => p.is_closed,
        EntityType::Polyline2D(p) => p.flags.is_closed(),
        EntityType::Polyline3D(p) => p.flags.closed,
        _ => false,
    }
}

fn members(e: &EntityType, blocks: &Blocks, depth: usize, out: &mut HashMap<String, Vec<EntityType>>) {
    match e {
        EntityType::Insert(insert) if depth < MAX_NESTING => {
            for part in blocks.defs.get(&insert.block_name.to_uppercase()).into_iter().flat_map(|def| insert.explode(def)) {
                members(&part, blocks, depth + 1, out);
            }
        }
        _ if (is_drawn(e) || is_body(e)) && !e.common().invisible => out.entry(e.common().layer.to_uppercase()).or_default().push(e.clone()),
        _ => {}
    }
}

fn size_of_the_block(block: &str, source: Option<&LegendSource>) -> [f64; 4] {
    let in_the_drawing = source.and_then(|source| source.blocks.as_ref()?.defs.get(&block.to_uppercase()));
    let as_delivered = if in_the_drawing.is_none() { crate::basisdata::symbol_geometry(block).ok() } else { None };
    let parts = in_the_drawing.or(as_delivered.as_ref()).into_iter().flatten().filter(|e| !matches!(e, EntityType::AttributeDefinition(_)));
    let boxes = parts.map(|e| e.as_entity().bounding_box()).map(|b| [b.min.x, b.min.y, b.max.x, b.max.y]);
    boxes.reduce(bridge::union).unwrap_or([-1.0, -1.0, 1.0, 1.0])
}

fn middle(b: [f64; 4]) -> XY {
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
}

fn largest_around<'a>(one: &'a EntityType, found: &'a [EntityType]) -> &'a EntityType {
    let Some(at) = extent(one).map(middle) else { return one };
    let shares_its_middle = |e: &&EntityType| extent(e).is_some_and(|b| {
        let [x, y] = middle(b);
        (x - at[0]).hypot(y - at[1]) <= size(b) / 20.0
    });
    found.iter().filter(shares_its_middle).max_by(|a, b| extent(a).map_or(0.0, size).total_cmp(&extent(b).map_or(0.0, size))).unwrap_or(one)
}

fn shape_of(symbol: &[EntityType]) -> BTreeSet<Vec<[i64; 2]>> {
    const STEPS: f64 = 20.0;
    const BETWEEN_ROUND_NUMBERS: f64 = 0.37;
    let Some(around) = extent_of(symbol) else { return BTreeSet::new() };
    let ([x, y], size) = (middle(around), size(around).max(1e-6));
    let step = |from_the_middle: f64| (from_the_middle / size * STEPS + BETWEEN_ROUND_NUMBERS).floor() as i64;
    let either_way_round = |path: Vec<[i64; 2]>| {
        let back: Vec<_> = path.iter().rev().copied().collect();
        path.min(back)
    };
    symbol.iter().filter_map(outline).flat_map(|outline| outline.paths).map(|path| either_way_round(path.iter().map(|at| [step(at[0] - x), step(at[1] - y)]).collect())).collect()
}

fn is_crossed(one: &EntityType, found: &[EntityType]) -> bool {
    let along = |e: &EntityType| if let EntityType::Line(line) = e { Some([line.end.x - line.start.x, line.end.y - line.start.y]) } else { None };
    let (Some([x, y]), Some(at)) = (along(one), extent(one).map(middle)) else { return false };
    let reach = x.hypot(y);
    found.iter().any(|other| {
        let (Some([across, up]), Some(there)) = (along(other), extent(other).map(middle)) else { return false };
        let length = across.hypot(up);
        (there[0] - at[0]).hypot(there[1] - at[1]) <= reach / 20.0 && length <= 2.0 * reach && (x * up - y * across).abs() > reach * length / 2.0
    })
}

fn pieces_of(one: &EntityType, found: &[EntityType]) -> Vec<EntityType> {
    let Some(first) = extent(one) else { return vec![one.clone()] };
    let reach = size(first).max(1e-6);
    let beside = |e: &EntityType| {
        extent(e).is_some_and(|b| {
            let away = |low: usize| ((b[low] + b[low + 2]) - (first[low] + first[low + 2])).abs() / 2.0;
            size(b) <= 2.0 * reach && away(0) <= reach / 2.0 && away(1) <= reach / 2.0
        })
    };
    found.iter().filter(|e| beside(e)).cloned().collect()
}

fn most_usual<'a>(found: impl Iterator<Item = &'a EntityType>) -> Option<&'a EntityType> {
    let mut looks: Vec<(String, usize, &EntityType)> = Vec::new();
    for e in found {
        let look = e.common();
        let seen = format!("{:?} {:?} {}", look.color, look.line_weight, look.linetype.to_uppercase());
        match looks.iter_mut().find(|(known, ..)| *known == seen) {
            Some((_, times, _)) => *times += 1,
            None => looks.push((seen, 1, e)),
        }
    }
    let most = looks.iter().map(|(_, times, _)| *times).max()?;
    looks.into_iter().find(|(_, times, _)| *times == most).map(|(.., e)| e)
}

fn picture(layer: &str, found: &[EntityType], drawn_per_mm: f64) -> Option<Picture> {
    let layer = layer.to_uppercase();
    if let Some(EntityType::Hatch(hatch)) = most_usual(found.iter().filter(|e| matches!(e, EntityType::Hatch(_)))) {
        return Some(Picture::Fill(hatch.clone(), most_usual(found.iter().filter(|e| is_closed(e) && !matches!(e, EntityType::Hatch(_)))).cloned()));
    }
    let usual = most_usual(found.iter())?;
    if layer.contains("LIJN") {
        return Some(Picture::Line(usual.clone()));
    }
    let on_paper = extent(usual).map_or(0.0, size) / drawn_per_mm;
    let small = on_paper <= LARGEST_SYMBOL_ON_PAPER && !is_closed(usual);
    if layer.ends_with("-S") || small || is_crossed(usual, found) || matches!(usual, EntityType::Circle(_) | EntityType::Point(_)) {
        return Some(Picture::Symbol(pieces_of(largest_around(usual, found), found)));
    }
    let closed = found.iter().filter(|e| is_closed(e)).count() * 2 > found.len();
    Some(if closed { Picture::Edge(usual.clone()) } else { Picture::Line(usual.clone()) })
}

impl Pictures {
    pub(super) fn of(layers: &[Layer], names: HashMap<String, String>, windows: &[Window], source: Option<&LegendSource>, drawn_per_mm: f64) -> Pictures {
        let mut pictures = Pictures { names, drawn_per_mm, shaded: shows_faces(bridge::look_of_the_model()), ..Pictures::default() };
        pictures.described = layers.iter().filter(|layer| super::own_description(layer).is_some()).map(|layer| layer.name.to_uppercase()).collect();
        let area = super::area_of(windows);
        let some = |mut query: serde_json::Value, most: usize| {
            query["bounds"] = serde_json::json!(area);
            query["limit"] = most.into();
            let mut found = bridge::query_page(&query).map(|page| page.entities).unwrap_or_default();
            let is_cut_off = found.len() == most;
            found.retain(|e| !super::legend_layers_of(e, windows, source.and_then(|s| s.blocks.as_ref())).is_empty());
            found.sort_by_key(|e| e.common().handle);
            (found, is_cut_off)
        };
        for (layer, block) in layers.iter().filter_map(|layer| Some((layer, super::symbol_in(&layer.name)?))) {
            pictures.of.insert(layer.name.to_uppercase(), Picture::Block(block.to_owned(), size_of_the_block(block, source)));
        }
        for layer in layers.iter().filter(|layer| super::symbol_in(&layer.name).is_none()) {
            let (mut there, is_cut_off) = some(serde_json::json!({"layer": layer.name}), LOOKED_AT_ON_A_LAYER);
            let not_seen = [("MESH", !there.iter().any(is_body)), ("LWPOLYLINE", !there.iter().any(is_drawn))];
            for (kind, _) in not_seen.into_iter().filter(|(_, not_seen)| is_cut_off && *not_seen) {
                there.extend(some(serde_json::json!({"layer": layer.name, "type": kind}), LOOKED_AT_ON_A_LAYER).0);
            }
            pictures.datums.insert(layer.name.clone(), there.iter().filter_map(datum_said_by).collect());
            if !there.is_empty() && there.iter().all(|e| matches!(e, EntityType::Text(_) | EntityType::MText(_))) {
                pictures.only_words.insert(layer.name.to_uppercase());
            }
            if let Some(body) = seen_from_above(there.iter().filter(|e| is_body(e))) {
                pictures.bodies.insert(layer.name.to_uppercase(), body.clone());
            }
            let found: Vec<EntityType> = there.into_iter().filter(is_drawn).collect();
            if let Some(picture) = picture(&layer.name, &found, drawn_per_mm) {
                pictures.of.insert(layer.name.to_uppercase(), picture);
            }
        }
        let missing = |pictures: &Pictures| layers.iter().any(|layer| !pictures.knows(layer));
        if let Some(blocks) = source.and_then(|source| source.blocks.as_ref()).filter(|_| missing(&pictures)) {
            for insert in some(serde_json::json!({"type": "INSERT"}), LOOKED_AT_BLOCKS).0 {
                let mut parts = HashMap::new();
                members(&insert, blocks, 0, &mut parts);
                for (layer, parts) in parts {
                    let (bodies, lines): (Vec<EntityType>, Vec<EntityType>) = parts.into_iter().partition(is_body);
                    if let Some(body) = seen_from_above(bodies.iter()) {
                        pictures.bodies.entry(layer.clone()).or_insert_with(|| body.clone());
                    }
                    if !lines.is_empty() {
                        pictures.of.entry(layer).or_insert(Picture::Symbol(lines));
                    }
                }
                if !missing(&pictures) {
                    break;
                }
            }
        }
        pictures
    }

    pub(super) fn name(&self, layer: &str) -> Option<&str> {
        self.in_the_panel(layer).filter(|_| legend_name(layer).is_none())
    }

    pub(super) fn in_the_panel(&self, layer: &str) -> Option<&str> {
        self.names.iter().find(|(name, _)| name.eq_ignore_ascii_case(layer)).map(|(_, name)| name.as_str())
    }

    pub(super) fn typed_name(&self, layer: &Layer) -> Option<&String> {
        let on_the_layer_itself = || self.typed.get(super::drawn_on(&layer.name)).filter(|_| super::symbol_in(&layer.name) == Some(crate::basisdata::POINT_WITHOUT_SYMBOL));
        self.typed.get(&layer.name).or_else(on_the_layer_itself)
    }

    pub(super) fn typed_heading(&self, group: &str) -> Option<&String> {
        self.typed.get(&format!("{HEADING}{group}"))
    }

    pub(super) fn heading(&self, group: &str) -> String {
        let ours = || if group == THE_LEGEND_ITSELF { crate::lang::tr("LEGENDA", "LEGEND").to_owned() } else { crate::words::group_in_words(group) };
        self.typed_heading(group).cloned().unwrap_or_else(ours)
    }

    pub(super) fn heights(&self) -> String {
        self.datums.values().flatten().cloned().collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ")
    }

    pub(super) fn heights_only_of(&mut self, is_shown: impl Fn(&str) -> bool) {
        self.datums.retain(|layer, _| is_shown(layer));
    }

    pub(super) fn is_described(&self, layer: &Layer) -> bool {
        self.described.contains(&layer.name.to_uppercase())
    }

    pub(super) fn is_thinner(&self, one: &Layer, other: &Layer) -> bool {
        let (Some(Picture::Edge(a)), Some(Picture::Edge(b))) = (self.get(one), self.get(other)) else { return false };
        let (thin, thick) = (Pen::of(Some(a), one), Pen::of(Some(b), other));
        thin.weight.value() < thick.weight.value() && Pen { weight: thick.weight, ..thin } == thick
    }

    pub(super) fn are_one_object(&self, one: &Layer, other: &Layer) -> bool {
        let filled = [one, other].map(|layer| matches!(self.get(layer), Some(Picture::Fill(..))));
        filled[0] != filled[1] || self.look_the_same(one, other)
    }

    pub(super) fn are_marks_of_two_sources(&self, one: &Layer, other: &Layer) -> bool {
        let [source, other_source] = [one, other].map(|layer| self.in_the_panel(&layer.name).filter(|_| matches!(self.get(layer), Some(Picture::Symbol(_)))));
        source.is_some() && other_source.is_some() && source != other_source
    }

    pub(super) fn is_only_words(&self, layer: &str) -> bool {
        self.only_words.contains(&layer.to_uppercase())
    }

    fn get(&self, layer: &Layer) -> Option<&Picture> {
        self.of.get(&layer.name.to_uppercase())
    }

    fn body(&self, layer: &Layer) -> Option<&EntityType> {
        self.bodies.get(&layer.name.to_uppercase())
    }

    fn knows(&self, layer: &Layer) -> bool {
        self.get(layer).is_some() || self.has_bodies(layer)
    }

    pub(super) fn has_bodies(&self, layer: &Layer) -> bool {
        self.body(layer).is_some()
    }

    pub(super) fn has_only_bodies(&self, layer: &Layer) -> bool {
        self.has_bodies(layer) && self.get(layer).is_none()
    }

    pub(super) fn look_of(&self, layers: &[&Layer]) -> BTreeSet<String> {
        let mut look = BTreeSet::new();
        for layer in layers {
            let mut seen = |kind: &str, like: &[Option<&EntityType>]| look.insert(format!("{kind} {:?}", like.iter().map(|like| Pen::of(*like, layer)).collect::<Vec<_>>()));
            match self.get(layer) {
                None => seen("nothing", &[None]),
                Some(Picture::Line(like)) => seen("line", &[Some(like)]),
                Some(Picture::Edge(like)) => seen("edge", &[Some(like)]),
                Some(Picture::Symbol(parts)) => seen(&format!("symbol {:?}", shape_of(parts)), &parts.iter().map(Some).collect::<Vec<_>>()),
                Some(Picture::Block(block, _)) => seen(&format!("block {block}"), &[None]),
                Some(Picture::Fill(hatch, edge)) => {
                    if let Some(edge) = edge {
                        seen("edge", &[Some(edge)]);
                    }
                    let lines: Vec<String> = hatch.pattern.lines.iter().map(|line| format!("{:.3} {:.3} {:.3}", line.angle, line.offset.x, line.offset.y)).collect();
                    seen(&format!("fill {} {lines:?}", hatch.pattern.name), &[Some(&EntityType::Hatch(hatch.clone()))])
                }
            };
        }
        look
    }

    pub(super) fn look_the_same(&self, one: &Layer, other: &Layer) -> bool {
        let parts = |layer: &Layer| match self.get(layer) {
            None => (0, vec![Pen::of(None, layer)]),
            Some(Picture::Line(like)) => (1, vec![Pen::of(Some(like), layer)]),
            Some(Picture::Edge(like)) => (2, vec![Pen::of(Some(like), layer)]),
            Some(Picture::Symbol(parts)) => (3, parts.iter().map(|part| Pen::of(Some(part), layer)).collect()),
            Some(Picture::Fill(..)) => (4, Vec::new()),
            Some(Picture::Block(..)) => (5, vec![Pen::of(None, layer)]),
        };
        match (self.get(one), self.get(other)) {
            (Some(Picture::Block(a, _)), Some(Picture::Block(b, _))) if a != b => false,
            (Some(Picture::Symbol(a)), Some(Picture::Symbol(b))) if shape_of(a) != shape_of(b) => false,
            (Some(Picture::Fill(a, _)), Some(Picture::Fill(b, _))) => a.pattern.name == b.pattern.name && Pen::of(Some(&EntityType::Hatch(a.clone())), one) == Pen::of(Some(&EntityType::Hatch(b.clone())), other),
            _ => parts(one) == parts(other),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Pen {
    shape: Option<&'static str>,
    color: Color,
    weight: LineWeight,
    linetype: String,
    transparency: Transparency,
}

fn as_on_the_map(own: Transparency, layer: &Layer) -> Transparency {
    let is_its_own = |transparency: &Transparency| !matches!(transparency, Transparency::ByLayer | Transparency::ByBlock);
    [own, layer.transparency].into_iter().find(is_its_own).unwrap_or(Transparency::OPAQUE)
}

impl Pen {
    fn of(e: Option<&EntityType>, layer: &Layer) -> Pen {
        let own = e.map(EntityType::common);
        Pen {
            shape: e.filter(|e| matches!(e, EntityType::Circle(_) | EntityType::Hatch(_) | EntityType::Solid(_) | EntityType::Point(_))).map(|e| e.as_entity().entity_type()),
            color: own.map(|own| own.color).filter(|color| !matches!(color, Color::ByLayer | Color::ByBlock)).unwrap_or(layer.color),
            weight: match own.map(|own| own.line_weight).filter(|weight| !matches!(weight, LineWeight::ByLayer | LineWeight::ByBlock | LineWeight::Default)).unwrap_or(layer.line_weight) {
                LineWeight::ByLayer | LineWeight::ByBlock | LineWeight::Default => DEFAULT_WEIGHT,
                weight => weight,
            },
            linetype: own.filter(|own| own.has_linetype() && !own.linetype.eq_ignore_ascii_case("ByBlock")).map_or_else(|| layer.line_type.clone(), |own| own.linetype.clone()).to_uppercase(),
            transparency: as_on_the_map(own.map_or(Transparency::ByLayer, |own| own.transparency), layer),
        }
    }
}

fn scale_that_shows(linetype: &str) -> f64 {
    let Some(pattern) = crate::nlcs::linetype_pattern(linetype) else { return 1.0 };
    let whole: f64 = pattern.iter().map(|part| part.abs()).sum::<f64>() + pattern.first().map_or(0.0, |first| first.abs());
    if whole > 0.0 { (WIDTH / whole).min(1.0) } else { 1.0 }
}

fn plain_copy(e: &EntityType) -> Vec<EntityType> {
    let look = e.common();
    let mut copies = match e {
        EntityType::Polyline2D(_) | EntityType::Polyline3D(_) => {
            let paths: Vec<(Vec<XY>, bool)> = outline(e).into_iter().flat_map(|o| o.paths).map(|path| (path, false)).collect();
            emit::polylines(&paths, "", 1.0, None)
        }
        _ => vec![e.clone()],
    };
    for copy in &mut copies {
        let (color, line_weight, linetype, transparency) = (look.color, look.line_weight, look.linetype.clone(), look.transparency);
        let common = copy.common_mut();
        *common = Default::default();
        common.color = color;
        common.line_weight = line_weight;
        common.linetype = linetype;
        common.transparency = transparency;
    }
    copies
}

const LINES_IN_A_SAMPLE: f64 = 3.0;

fn filled(hatch: &Hatch, corners: [XY; 4], scale: f64) -> EntityType {
    let corner = Vector2::new(corners[0][0], corners[0][1]);
    let high = (corners[3][0] - corners[0][0]).hypot(corners[3][1] - corners[0][1]);
    let apart = hatch.pattern.lines.iter().map(|line| line.offset.x.hypot(line.offset.y) * scale).fold(0.0, f64::max);
    let scale = if apart > high / LINES_IN_A_SAMPLE { scale * high / LINES_IN_A_SAMPLE / apart } else { scale };
    let mut fill = hatch.clone();
    fill.is_associative = false;
    fill.normal = Vector3::new(0.0, 0.0, 1.0);
    fill.elevation = 0.0;
    fill.seed_points = Vec::new();
    fill.pattern_scale *= scale;
    for line in &mut fill.pattern.lines {
        line.base_point = corner;
    }
    fill.pattern.update(corner, 0.0, scale);
    let mut edge = BoundaryPath::external();
    edge.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(corners.iter().map(|p| Vector2::new(p[0], p[1])).collect(), true)));
    fill.paths = vec![edge];
    EntityType::Hatch(Box::new(fill))
}

impl Sheet {
    pub(super) fn sample(&mut self, of: &[&Layer], as_bodies: bool, pictures: &Pictures, x: f64, y: f64, row: f64) {
        let spec = self.spec("LEGENDA", Element::G);
        let half = row * 0.36;
        let corners = [(x + LEFT, y - half), (x + LEFT + WIDTH, y - half), (x + LEFT + WIDTH, y + half), (x + LEFT, y + half)].map(|(x, y)| self.at(x, y));
        let centre = self.at(x + LEFT + WIDTH / 2.0, y);
        let known: Vec<(&Layer, &Picture)> = of.iter().filter(|_| !as_bodies).filter_map(|layer| Some((*layer, pictures.get(layer)?))).collect();
        let mut out: Vec<(EntityType, &Layer)> = Vec::new();
        for (layer, picture) in &known {
            if let Picture::Fill(hatch, _) = picture {
                let mut fill = plain_copy(&EntityType::Hatch(hatch.clone()));
                if let Some(EntityType::Hatch(plain)) = fill.pop() {
                    out.push((filled(&plain, corners, self.k / pictures.drawn_per_mm), layer));
                }
            }
        }
        let bodies: Vec<(&EntityType, &Layer)> = of.iter().filter(|_| as_bodies).filter_map(|layer| Some((pictures.body(layer)?, *layer))).collect();
        let on_top = seen_from_above(bodies.iter().map(|(body, _)| *body));
        for (look, layer) in bodies.iter().filter(|(body, _)| on_top.is_some_and(|on_top| std::ptr::eq(on_top, *body))).map(|(body, layer)| (body.common(), *layer)) {
            let mut edge = emit::polyline(&corners, true, true, &spec.name, self.k, None);
            edge.common_mut().line_weight = look.line_weight;
            if pictures.shaded {
                let [a, b, c, d] = corners.map(|p| Vector3::new(p[0], p[1], 0.0));
                let mut face = EntityType::Solid(Solid::new(a, b, d, c).into());
                face.common_mut().color = look.color;
                face.common_mut().transparency = look.transparency;
                out.push((face, layer));
            } else {
                edge.common_mut().color = look.color;
            }
            out.push((edge, layer));
        }
        let is_filled = !out.is_empty();
        let edges = |picture: &'_ Picture| matches!(picture, Picture::Edge(_) | Picture::Fill(_, Some(_)));
        let edge = known.iter().find(|(_, picture)| edges(picture)).or_else(|| known.iter().find(|(_, picture)| matches!(picture, Picture::Line(_))));
        if let Some((layer, picture @ (Picture::Edge(like) | Picture::Line(like) | Picture::Fill(_, Some(like))))) = edge {
            let closed = is_filled || matches!(picture, Picture::Edge(_));
            let path = if closed { corners.to_vec() } else { vec![self.at(x + LEFT, y), self.at(x + LEFT + WIDTH, y)] };
            let mut line = emit::polyline(&path, closed, true, &spec.name, self.k, None);
            line.common_mut().color = like.common().color;
            line.common_mut().transparency = like.common().transparency;
            line.common_mut().linetype = like.common().linetype.clone();
            out.push((line, layer));
        }
        for (layer, picture) in &known {
            let Picture::Symbol(parts) = picture else { continue };
            let parts: Vec<EntityType> = parts.iter().flat_map(plain_copy).collect();
            let Some(b) = extent_of(&parts) else { continue };
            let on_paper = size(b) / pictures.drawn_per_mm;
            let shown = on_paper.clamp(SMALLEST, row * 0.8);
            let scale = if on_paper > 0.0 { shown / on_paper * self.k / pictures.drawn_per_mm } else { 1.0 };
            let to_centre = Transform::from_translation(Vector3::new(-(b[0] + b[2]) / 2.0, -(b[1] + b[3]) / 2.0, 0.0))
                .then(&Transform::from_scaling(Vector3::new(scale, scale, scale)))
                .then(&Transform::from_translation(Vector3::new(centre[0], centre[1], 0.0)));
            for mut part in parts {
                part.as_entity_mut().apply_transform(&to_centre);
                out.push((part, layer));
            }
        }
        for (layer, picture) in &known {
            let Picture::Block(block, [x0, y0, x1, y1]) = picture else { continue };
            let scale = (WIDTH / (x1 - x0)).min((row - ROOM_AROUND_A_BLOCK) / (y1 - y0)).min(LARGEST_SCALE_OF_A_BLOCK) * self.k;
            let at = [centre[0] - scale * (x0 + x1) / 2.0, centre[1] - scale * (y0 + y1) / 2.0];
            out.push((emit::symbol(at, block, scale, &spec.name, None), layer));
        }
        if let (true, Some(layer)) = (out.is_empty(), of.iter().find(|layer| !layer.name.ends_with("-S")).or(of.first())) {
            let plain = if layer.name.ends_with("-S") {
                emit::marker(centre, &spec.name, 0.8 * self.k, None)
            } else {
                emit::polyline(&[self.at(x + LEFT, y), self.at(x + LEFT + WIDTH, y)], false, true, &spec.name, self.k, None)
            };
            out.push((plain, layer));
        }
        let mark = bridge::object_data([(SAMPLE.0, SAMPLE.1.to_string())]);
        let drawn = out.into_iter().map(|(mut e, of)| {
            let c = e.common_mut();
            c.layer = spec.name.clone();
            if matches!(c.color, Color::ByLayer | Color::ByBlock) {
                c.color = of.color;
            }
            if matches!(c.line_weight, LineWeight::ByLayer | LineWeight::ByBlock | LineWeight::Default) {
                c.line_weight = match of.line_weight {
                    LineWeight::ByLayer | LineWeight::ByBlock | LineWeight::Default => DEFAULT_WEIGHT,
                    weight => weight,
                };
            }
            if !c.has_linetype() || c.linetype.eq_ignore_ascii_case("ByBlock") {
                c.linetype = of.line_type.clone();
            }
            c.transparency = as_on_the_map(c.transparency, of);
            c.linetype_scale = self.k * scale_that_shows(&c.linetype);
            c.extended_data.add_record(mark.clone());
            e
        });
        let drawn = drawn.collect();
        self.put(spec.clone(), drawn);
    }
}
