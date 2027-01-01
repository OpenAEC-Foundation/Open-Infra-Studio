use ocs_plugin_api::host::codec::entities::hatch::PolylineEdge;
use ocs_plugin_api::host::codec::entities::{BoundaryEdge, BoundaryPath, Hatch, HatchPattern, HatchPatternLine, HatchPatternType, TextHorizontalAlignment};
use ocs_plugin_api::host::codec::{EntityType, Vector2};
use uuid::Uuid;

use super::{spots, status_word, Looks, Standard, View};
use crate::gis::crs::XY;
use crate::nlcs::LayerSpec;
use crate::sources::draft;
use crate::sources::form::pieces;
use crate::things::body;
use crate::things::kinds::{placeholders, with_unit, Footprint, Kind, Plan, Property, Shape, SymbolShape, DATUM};
use crate::things::units::Unit;
use crate::things::record::{Status, Value};
use crate::identity::Marks;
use crate::things::shape::Ring;
use ocs_plugin_api::host::codec::types::Transparency;
use ocs_plugin_api::host::codec::Handle;

pub enum Placed {
    Point { at: XY, radius: f64 },
    Lines(Vec<Vec<XY>>),
    Areas(Vec<Vec<Vec<XY>>>),
}

pub const LIFT_ABOVE_A_LINE: f64 = 0.8;

pub struct Drawn {
    pub layer: LayerSpec,
    pub entity: EntityType,
}

pub fn text(kind: &Kind, template: &str, value: &dyn Fn(&str) -> Value, language: &str) -> String {
    let unknown = |piece: &str| placeholders(piece).is_ok_and(|fields| fields.iter().any(|(name, _)| matches!(value(name), Value::Unknown(_))));
    let shown: Option<String> = pieces(template).map(|pieces| pieces.into_iter().filter(|(piece, optional)| !(*optional && unknown(piece))).map(|(piece, _)| piece).collect());
    let template = shown.as_deref().unwrap_or(template);
    let mut out = String::new();
    let mut rest = template;
    let (mut asked, mut known) = (0, 0);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else { break };
        let inner = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let (name, unit) = inner.split_once(':').map_or((inner, None), |(name, unit)| (name, Some(unit)));
        let found = value(name);
        if unit == Some(DATUM) {
            out.push_str(&datum_words(&found, language));
            continue;
        }
        let unit = unit.map(Unit::of);
        let told = kind.property(name);
        let in_the_unit = |value: f64| unit.as_ref().zip(told).map_or(value, |(unit, told): (&Unit, &Property)| told.in_unit(unit, value));
        asked += 1;
        let across = |value: f64| super::number(in_the_unit(value), language);
        let opening = kind.sizes_by(name).then(|| kind.bore(value).ok()).flatten().filter(|b| matches!(found, Value::Unknown(_)) || !b.is_round());
        known += usize::from(opening.is_some() || !matches!(found, Value::Table(_) | Value::Unknown(_)));
        let size = |of: &dyn Fn(f64) -> String| opening.as_ref().map(|b| if b.is_round() { of(b.width) } else { format!("{}×{}", of(b.width), of(b.height)) });
        out.push_str(&match found {
            _ if opening.is_some() && unit.is_none() => size(&draft::number).map(|size| with_unit(&size, "m")).unwrap_or_default(),
            _ if opening.is_some() => size(&across).unwrap_or_default(),
            Value::Number(n) if told.is_some_and(|told| unit.is_none() && names_the_unit(rest, told.unit_for_people())) => told.map_or_else(|| across(n), |told| super::number_of(told, n, language)),
            Value::Number(_) | Value::Elevation(_) if unit.is_none() => draft::says(&found, told),
            Value::Number(n) => across(n),
            Value::Elevation(e) => super::level(in_the_unit(e.metres()), language),
            Value::Text(t) => told.map_or_else(|| t.replace('_', " "), |p| p.text_name(&t, language)),
            Value::Unknown(_) if matches!(name, "material" | "diameter") => String::new(),
            Value::Table(_) | Value::Unknown(_) => "?".into(),
        });
    }
    if asked > 0 && known == 0 {
        return String::new();
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn names_the_unit(after: &str, unit: &str) -> bool {
    !unit.is_empty() && after.trim_start().strip_prefix(unit).is_some_and(|further| !further.starts_with(char::is_alphanumeric))
}

fn datum_words(level: &Value, language: &str) -> String {
    match level {
        Value::Elevation(e) => e.datum().map_or_else(|| if language == "nl" { "(peil onbekend)" } else { "(datum unknown)" }.to_string(), |datum| datum.name()),
        _ => String::new(),
    }
}

fn first_known<'a>(kind: &'a Kind, language: &str, value: &dyn Fn(&str) -> Value) -> Option<(String, Option<&'a str>)> {
    let mut labels = kind.plan.iter().filter_map(|p| match p {
        Plan::Label { text: template, rotation } => Some((text(kind, template, value, language), rotation.as_deref())),
        _ => None,
    });
    let first = labels.next()?;
    if first.0.is_empty() { labels.find(|(words, _)| !words.is_empty()).or(Some(first)) } else { Some(first) }
}

pub fn label_text(kind: &Kind, language: &str, value: &dyn Fn(&str) -> Value) -> String {
    first_known(kind, language, value).map(|(words, _)| words).unwrap_or_default()
}

fn angle(value: Value) -> Option<f64> {
    match value {
        Value::Number(a) => Some(a),
        _ => None,
    }
}

fn with_status(words: String, status: Status, language: &str) -> String {
    if matches!(status, Status::Disused | Status::Temporary | Status::UnderConstruction) {
        return format!("{words} ({})", status_word(status, language)).trim().to_string();
    }
    words
}

pub fn label_words(kind: &Kind, value: &dyn Fn(&str) -> Value, status: Status, language: &str) -> Option<String> {
    first_known(kind, language, value).map(|(words, _)| with_status(words, status, language))
}

fn label(kind: &Kind, words: &str, turn: Option<f64>, placed: &Placed, layer: &LayerSpec, height: f64) -> Option<EntityType> {
    if words.is_empty() {
        return None;
    }
    let (at, rotation, left) = match placed {
        Placed::Point { at, radius } => match turn {
            Some(a) => (*at, crate::emit::readable(a), false),
            None => ([at[0] + radius + height * 0.5, at[1]], 0.0, true),
        },
        Placed::Lines(lines) => {
            let longest = lines.iter().max_by(|a, b| length(a).total_cmp(&length(b)))?;
            let (mid, a) = crate::emit::label_spot(longest)?;
            let r = crate::emit::readable(a);
            let side = if kind.shape == Shape::Area { a } else { r };
            let lift = height * LIFT_ABOVE_A_LINE;
            ([mid[0] - side.sin() * lift, mid[1] + side.cos() * lift], r, false)
        }
        Placed::Areas(polygons) => (area_anchor(polygons)?, turn.map_or(0.0, crate::emit::readable), false),
    };
    let mut e = crate::emit::text(at, words, height, rotation, &layer.name, None);
    if let (true, EntityType::Text(t)) = (left, &mut e) {
        t.horizontal_alignment = TextHorizontalAlignment::Left;
    }
    Some(e)
}

pub fn spot(e: &EntityType) -> Option<XY> {
    match e {
        EntityType::Text(t) => {
            let p = t.alignment_point.unwrap_or(t.insertion_point);
            Some([p.x, p.y])
        }
        _ => None,
    }
}

pub fn placed_of<E: std::borrow::Borrow<EntityType>>(parts: &[(u32, Option<Ring>, E)]) -> Option<Placed> {
    let points = |e: &EntityType| match e {
        EntityType::LwPolyline(p) => Some(p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect::<Vec<XY>>()),
        EntityType::Line(l) => Some(vec![[l.start.x, l.start.y], [l.end.x, l.end.y]]),
        _ => None,
    };
    let (_, ring, first) = parts.first()?;
    match (ring, first.borrow()) {
        (_, EntityType::Circle(c)) => Some(Placed::Point { at: [c.center.x, c.center.y], radius: c.radius }),
        (_, EntityType::Point(p)) => Some(Placed::Point { at: [p.location.x, p.location.y], radius: 0.0 }),
        (None, _) => Some(Placed::Lines(parts.iter().filter_map(|(_, _, e)| points(e.borrow())).collect())),
        (Some(_), _) => {
            let mut polygons: Vec<(u32, Vec<Vec<XY>>)> = parts.iter().filter(|(_, ring, _)| *ring == Some(Ring::Outer)).filter_map(|(part, _, e)| Some((*part, vec![points(e.borrow())?]))).collect();
            for (_, ring, e) in parts {
                if let (Some(Ring::Hole(of)), Some(pts)) = (ring, points(e.borrow())) {
                    if let Some((_, rings)) = polygons.iter_mut().find(|(part, _)| part == of) {
                        rings.push(pts);
                    }
                }
            }
            Some(Placed::Areas(polygons.into_iter().map(|(_, rings)| rings).collect()))
        }
    }
}

fn length(line: &[XY]) -> f64 {
    line.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

fn area(ring: &[XY]) -> f64 {
    let n = ring.len();
    (0..n).map(|i| ring[i][0] * ring[(i + 1) % n][1] - ring[(i + 1) % n][0] * ring[i][1]).sum::<f64>().abs() / 2.0
}

pub(crate) fn hatch(rings: &[Vec<XY>], spacing: f64, layer: &str) -> EntityType {
    let angle = std::f64::consts::FRAC_PI_4;
    let mut pattern = HatchPattern::new("OPEN_INFRA");
    pattern.add_line(HatchPatternLine {
        angle,
        base_point: Vector2::new(rings[0][0][0], rings[0][0][1]),
        offset: Vector2::new(-angle.sin() * spacing, angle.cos() * spacing),
        dash_lengths: vec![],
    });
    let mut h = Hatch::with_pattern(pattern);
    h.pattern_type = HatchPatternType::UserDefined;
    for (i, ring) in rings.iter().enumerate() {
        let mut path = if i == 0 { BoundaryPath::external() } else { BoundaryPath::new() };
        path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(ring.iter().map(|p| Vector2::new(p[0], p[1])).collect(), true)));
        h.paths.push(path);
    }
    let mut e = EntityType::Hatch(Box::new(h));
    e.common_mut().layer = layer.into();
    e
}

const SEEN_THROUGH_FILL: f64 = 0.8;

fn fill(rings: &[Vec<XY>], layer: &str) -> EntityType {
    let mut e = EntityType::Hatch(Box::new(crate::plannen::hatch(rings, false, 1.0)));
    e.common_mut().layer = layer.into();
    e.common_mut().transparency = Transparency::from_percent(SEEN_THROUGH_FILL);
    e
}

const OUTLINE: &str = "outline";
const SYMBOL: &str = "symbol";

pub fn followed(tag: &str) -> bool {
    matches!(tag, "label" | "hatch" | OUTLINE | SYMBOL | body::TAG)
}

#[allow(clippy::too_many_arguments)]
pub fn views(kind: &Kind, looks: &Looks, id: Uuid, record: Uuid, status: Status, placed: &Placed, model: Option<&body::Body>, value: &dyn Fn(&str) -> Value) -> Vec<Drawn> {
    let said = |p: &str| Some(value(p));
    let symbol = kind.symbol(value).map(|(shape, size)| (shape, looks.paper(size) / 2.0));
    let around_the_symbol = match (placed, symbol) {
        (Placed::Point { at, radius }, Some((_, half))) => Some(Placed::Point { at: *at, radius: radius.max(half) }),
        _ => None,
    };
    let placed = around_the_symbol.as_ref().unwrap_or(placed);
    let mut out = Vec::new();
    let mut spoken = first_known(kind, looks.language, value);
    for recipe in &kind.plan {
        match recipe {
            Plan::Label { .. } => {
                let Some((words, rotation)) = spoken.take() else { continue };
                let turn = rotation.and_then(|r| angle(value(r)));
                let look = looks.look(&kind.kind, View::Label, status, &said);
                let height = looks.paper(look.paper);
                if let Some(mut e) = label(kind, &with_status(words, status, looks.language), turn, placed, &look.layer, height) {
                    let marks = Marks { at: spot(&e).unwrap_or_default(), of: anchor(placed).unwrap_or_default(), hand: false };
                    e.common_mut().extended_data.add_record(crate::identity::label_view(id, record, &marks));
                    out.push(Drawn { layer: look.layer, entity: e });
                }
            }
            Plan::Outline => {
                let (Placed::Point { at, .. }, Some(footprint)) = (placed, kind.footprint(value)) else { continue };
                let look = looks.look(&kind.kind, View::Shape, status, &said);
                let f = looks.unit_factor;
                let mut e = match footprint {
                    Footprint::Round { diameter } => crate::emit::marker(*at, &look.layer.name, diameter / 2.0 * f, None),
                    rectangle @ Footprint::Rectangle { .. } => crate::emit::polyline(&rectangle.corners(*at, f).unwrap_or_default(), true, false, &look.layer.name, 1.0, None),
                };
                e.common_mut().extended_data.add_record(crate::identity::thing_view(id, OUTLINE, record));
                out.push(Drawn { layer: look.layer, entity: e });
            }
            Plan::Body => out.extend(model.into_iter().flat_map(|model| model.views(kind, looks, id, record, status, placed, value))),
            Plan::Symbol { .. } => {
                let (Placed::Point { at, .. }, Some((shape, half))) = (placed, symbol) else { continue };
                let look = looks.look(&kind.kind, View::Shape, status, &said);
                let mut e = match shape {
                    SymbolShape::Circle => crate::emit::marker(*at, &look.layer.name, half, None),
                    _ => crate::emit::polyline(&shape.corners(*at, half), shape != SymbolShape::Cross, false, &look.layer.name, 1.0, None),
                };
                e.common_mut().extended_data.add_record(crate::identity::thing_view(id, SYMBOL, record));
                out.push(Drawn { layer: look.layer, entity: e });
            }
            Plan::Hatch => {
                let Placed::Areas(polygons) = placed else { continue };
                let look = looks.look(&kind.kind, View::Hatch, status, &said);
                for rings in polygons {
                    let mut e = match looks.standard {
                        Standard::Neutral => fill(rings, &look.layer.name),
                        Standard::Nlcs => hatch(rings, looks.paper(look.paper), &look.layer.name),
                    };
                    e.common_mut().extended_data.add_record(crate::identity::thing_view(id, "hatch", record));
                    out.push(Drawn { layer: look.layer.clone(), entity: e });
                }
            }
        }
    }
    out
}

pub(crate) fn area_anchor(polygons: &[Vec<Vec<XY>>]) -> Option<XY> {
    let exterior = |rings: &Vec<Vec<XY>>| rings.first().map_or(0., |r| area(r));
    crate::plannen::label_point(polygons.iter().max_by(|a, b| exterior(a).total_cmp(&exterior(b)))?)
}

pub fn anchor(placed: &Placed) -> Option<XY> {
    match placed {
        Placed::Point { at, .. } => Some(*at),
        Placed::Lines(lines) => crate::emit::label_spot(lines.iter().max_by(|a, b| length(a).total_cmp(&length(b)))?).map(|(mid, _)| mid),
        Placed::Areas(polygons) => area_anchor(polygons),
    }
}

#[derive(Default)]
pub struct Followed {
    pub update: Vec<EntityType>,
    pub add: Vec<EntityType>,
    pub remove: Vec<Handle>,
    pub layers: Vec<LayerSpec>,
}

impl Followed {
    pub fn is_empty(&self) -> bool {
        self.update.is_empty() && self.add.is_empty() && self.remove.is_empty()
    }

    pub fn keep_layers(&mut self, shown: &[EntityType]) {
        for e in &mut self.update {
            if let Some(before) = shown.iter().find(|v| v.common().handle == e.common().handle) {
                e.common_mut().layer.clone_from(&before.common().layer);
            }
        }
        self.update.retain(|e| !shown.contains(e));
        self.layers.retain(|layer| self.update.iter().chain(&self.add).any(|e| e.common().layer.eq_ignore_ascii_case(&layer.name)));
    }
}

fn near(a: XY, b: XY) -> bool {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-6
}

fn plus(a: XY, b: XY, c: XY) -> XY {
    [a[0] + b[0] - c[0], a[1] + b[1] - c[1]]
}

pub(in crate::things) fn same_label(a: &EntityType, b: &EntityType) -> bool {
    let (EntityType::Text(x), EntityType::Text(y)) = (a, b) else { return false };
    let marks = |e: &EntityType| crate::identity::marks_of(e).map(|m| (m.at, m.of, m.hand));
    spot(a).zip(spot(b)).is_some_and(|(p, q)| near(p, q)) && x.value == y.value && x.common.layer.eq_ignore_ascii_case(&y.common.layer) && (x.rotation - y.rotation).abs() < 1e-9 && (x.height - y.height).abs() < 1e-9 && x.horizontal_alignment == y.horizontal_alignment && marks(a) == marks(b)
}

pub(crate) fn dressed(made: &EntityType, old: &EntityType) -> EntityType {
    let mut n = made.clone();
    let layer = n.common().layer.clone();
    *n.common_mut() = old.common().clone();
    n.common_mut().layer = layer;
    if let (EntityType::Hatch(new), EntityType::Hatch(before)) = (made, old) {
        if new.is_solid != before.is_solid {
            n.common_mut().transparency = made.common().transparency;
        }
    }
    crate::identity::dress_as_view(&mut n, made);
    n
}

pub(crate) fn label_inside(views: &mut [EntityType], id: Uuid, placed: &Placed, border: &crate::things::border::Border) -> Result<(), String> {
    let Placed::Areas(polygons) = placed else { return Ok(()) };
    for label in views {
        let Some(mut marks) = crate::identity::marks_of(label) else { continue };
        if border.holds(&Placed::Point { at: marks.at, radius: 0. })? { continue; }
        if let Some(at) = area_anchor(&border.cut_areas(polygons)?) {
            marks.at = at;
            *label = moved(label, label, at, &marks, id);
        }
    }
    Ok(())
}

fn moved(old: &EntityType, made: &EntityType, to: XY, marks: &Marks, id: Uuid) -> EntityType {
    let mut n = old.clone();
    let record = crate::identity::view_record_of(old).unwrap_or_default();
    if let (EntityType::Text(t), EntityType::Text(m)) = (&mut n, made) {
        let from = spot(old).unwrap_or(to);
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        t.insertion_point.x += dx;
        t.insertion_point.y += dy;
        if let Some(a) = t.alignment_point.as_mut() {
            a.x += dx;
            a.y += dy;
        }
        t.value = m.value.clone();
        t.common.layer = m.common.layer.clone();
    }
    n.common_mut().extended_data.upsert_record(crate::identity::label_view(id, record, marks));
    n
}

pub fn first_corners(placed: &Placed) -> Vec<XY> {
    let Placed::Areas(polygons) = placed else { return Vec::new() };
    polygons.iter().filter_map(|rings| rings.first()?.first().copied()).collect()
}

fn hatch_corner(e: &EntityType) -> Option<XY> {
    let EntityType::Hatch(h) = e else { return None };
    match h.paths.first()?.edges.first()? {
        BoundaryEdge::Polyline(p) => p.vertices.first().map(|v| [v.x, v.y]),
        _ => None,
    }
}

fn middle(view: &EntityType) -> Option<XY> {
    match view {
        EntityType::Circle(c) => Some([c.center.x, c.center.y]),
        EntityType::LwPolyline(p) if !p.vertices.is_empty() => {
            let n = p.vertices.len() as f64;
            Some([p.vertices.iter().map(|v| v.location.x).sum::<f64>() / n, p.vertices.iter().map(|v| v.location.y).sum::<f64>() / n])
        }
        _ => None,
    }
}

pub fn feet(view: &EntityType) -> Vec<XY> {
    match view {
        EntityType::Text(_) => crate::identity::marks_of(view).zip(spot(view)).map(|(m, p)| plus(m.of, p, m.at)).into_iter().collect(),
        EntityType::Mesh(_) => body::feet(view),
        EntityType::Hatch(_) => hatch_corner(view).into_iter().collect(),
        _ => middle(view).into_iter().collect(),
    }
}

pub fn stands_on(view: &EntityType, placed: &Placed, anchor: Option<XY>) -> bool {
    match view {
        EntityType::Text(_) => feet(view).first().copied().zip(anchor).is_some_and(|(foot, a)| !apart(foot, a)),
        _ => !left_behind(view, placed),
    }
}

pub fn likeness(view: &EntityType) -> String {
    let tag = crate::identity::view_of(view).map(|(_, tag)| tag).unwrap_or_default();
    let corners = match view {
        EntityType::Mesh(mesh) => mesh.vertices.len(),
        EntityType::Hatch(hatch) => hatch.paths.iter().flat_map(|path| &path.edges).map(|edge| if let BoundaryEdge::Polyline(line) = edge { line.vertices.len() } else { 1 }).sum(),
        _ => 0,
    };
    format!("{tag} {} {corners}", body::role_of(view).word())
}

const HARDLY: f64 = 1e-3;

fn apart(a: XY, b: XY) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) > HARDLY
}

pub fn left_behind(view: &EntityType, placed: &Placed) -> bool {
    match view {
        EntityType::Text(_) => crate::identity::marks_of(view).zip(anchor(placed)).is_some_and(|(m, a)| apart(a, m.of)),
        EntityType::Mesh(_) => body::left_behind(view, placed),
        EntityType::Hatch(h) => {
            let Placed::Areas(polygons) = placed else { return true };
            let drawn: Vec<Vec<XY>> = h.paths.iter().map(|p| match p.edges.first() {
                Some(BoundaryEdge::Polyline(line)) => line.vertices.iter().map(|v| [v.x, v.y]).collect(),
                _ => Vec::new(),
            }).collect();
            let same = |a: &Vec<XY>, b: &Vec<XY>| a.len() == b.len() && a.iter().zip(b).all(|(p, q)| !apart(*p, *q));
            !polygons.iter().any(|rings| rings.len() == drawn.len() && rings.iter().zip(&drawn).all(|(a, b)| same(a, b)))
        }
        _ => middle(view).zip(anchor(placed)).is_some_and(|(m, a)| apart(m, a)),
    }
}

pub fn put_by_hand(view: &EntityType, placed: &Placed) -> Option<EntityType> {
    let (thing, _) = crate::identity::view_of(view)?;
    let (marks, at) = crate::identity::marks_of(view).zip(spot(view))?;
    if near(at, marks.at) {
        return None;
    }
    let record = crate::identity::view_record_of(view).unwrap_or_default();
    let mut n = view.clone();
    n.common_mut().extended_data.upsert_record(crate::identity::label_view(thing, record, &Marks { at, of: anchor(placed)?, hand: true }));
    Some(n)
}

pub fn handed_over(view: &EntityType, to: Uuid, placed: &Placed) -> EntityType {
    let mut n = view.clone();
    match (crate::identity::marks_of(view), spot(view), anchor(placed)) {
        (Some(m), Some(p), Some(a)) => {
            let record = crate::identity::view_record_of(view).unwrap_or_default();
            n.common_mut().extended_data.upsert_record(crate::identity::label_view(to, record, &Marks { at: p, of: a, hand: m.hand }));
        }
        _ => crate::identity::renamed(&mut n, to),
    }
    n
}

pub fn follow<E: std::borrow::Borrow<EntityType>>(kind: &Kind, looks: &Looks, id: Uuid, status: Status, value: &dyn Fn(&str) -> Value, shapes: &[(u32, Option<Ring>, E)], shown: &[EntityType], together: &dyn Fn(Handle) -> bool) -> Followed {
    follow_placed(kind, looks, id, status, value, placed_of(shapes).as_ref(), shown, together)
}

#[allow(clippy::too_many_arguments)]
pub fn follow_placed(kind: &Kind, looks: &Looks, id: Uuid, status: Status, value: &dyn Fn(&str) -> Value, placed: Option<&Placed>, shown: &[EntityType], together: &dyn Fn(Handle) -> bool) -> Followed {
    let mut out = Followed::default();
    let Some(record) = shown.iter().find_map(crate::identity::view_record_of) else { return out };
    let Some(placed) = placed else {
        out.remove = shown.iter().map(|v| v.common().handle).collect();
        return out;
    };
    let fresh = views(kind, looks, id, record, status, placed, None, value);
    let a = anchor(placed).unwrap_or_default();
    let (labels, hatches): (Vec<Drawn>, Vec<Drawn>) = fresh.into_iter().partition(|d| matches!(d.entity, EntityType::Text(_)));
    let mut hatches = hatches.into_iter();
    for v in shown {
        let Some((_, tag)) = crate::identity::view_of(v) else { continue };
        let (n, layer) = match tag.as_str() {
            "label" => {
                let Some(first) = labels.first() else {
                    let mut n = v.clone();
                    if let EntityType::Text(t) = &mut n {
                        t.value.clear();
                    }
                    if n != *v {
                        out.update.push(n);
                    }
                    continue;
                };
                let marks = crate::identity::marks_of(v);
                let stays_in_line = marks.as_ref().zip(spot(v)).is_some_and(|(m, p)| !m.hand && (near(a, m.of) || !near(p, m.at)));
                let lines = if stays_in_line { spots::lines_below(v, &first.entity) } else { 0 };
                let made = Drawn { layer: first.layer.clone(), entity: spots::lowered(&first.entity, lines) };
                let rule = spot(&made.entity).unwrap_or(a);
                let n = match (marks, spot(v)) {
                    (Some(m), Some(p)) if matches!(placed, Placed::Areas(_)) && !m.hand && near(a, m.of) && near(p, m.at) && !near(m.at, m.of) => {
                        dressed(&moved(&made.entity, &made.entity, m.at, &m, id), v)
                    }
                    (Some(m), Some(p)) => {
                        let (to, by_rule) = if near(p, m.at) {
                            if m.hand { (plus(a, m.at, m.of), false) } else { (rule, true) }
                        } else if together(v.common().handle) || near(plus(p, m.of, a), m.at) {
                            (p, false)
                        } else {
                            (plus(a, p, m.of), false)
                        };
                        if by_rule || near(to, rule) {
                            dressed(&made.entity, v)
                        } else {
                            moved(v, &made.entity, to, &Marks { at: to, of: a, hand: true }, id)
                        }
                    }
                    _ => {
                        let mut n = v.clone();
                        if let (EntityType::Text(t), EntityType::Text(m)) = (&mut n, &made.entity) {
                            t.value = m.value.clone();
                            t.common.layer = m.common.layer.clone();
                        }
                        n
                    }
                };
                if same_label(&n, v) {
                    continue;
                }
                (n, made.layer.clone())
            }
            body::TAG => {
                let look = looks.look(&kind.kind, View::Body(body::role_of(v)), status, &|p| Some(value(p)));
                let mut n = match body::follow(v, placed) {
                    body::Follow::Stays => v.clone(),
                    body::Follow::Moves(n) => *n,
                    body::Follow::NoLongerFits => {
                        out.remove.push(v.common().handle);
                        continue;
                    }
                };
                n.common_mut().layer.clone_from(&look.layer.name);
                if n == *v {
                    continue;
                }
                (n, look.layer)
            }
            "hatch" | OUTLINE | SYMBOL => {
                let Some(made) = hatches.next() else {
                    out.remove.push(v.common().handle);
                    continue;
                };
                if crate::bridge::geometry_print(&made.entity) == crate::bridge::geometry_print(v) && made.entity.common().layer.eq_ignore_ascii_case(&v.common().layer) {
                    continue;
                }
                (dressed(&made.entity, v), made.layer)
            }
            _ => continue,
        };
        if !n.common().layer.eq_ignore_ascii_case(&v.common().layer) {
            out.layers.push(layer);
        }
        out.update.push(n);
    }
    for h in hatches {
        out.layers.push(h.layer);
        out.add.push(h.entity);
    }
    out
}
