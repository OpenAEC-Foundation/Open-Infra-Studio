//! CAD serialization and atomic regeneration of connected object trees.
use super::{
    connect,
    geometry::{self, Primitive},
    Item, Placement,
};
use crate::{
    bridge,
    nlcs::{self, Element, LayerName, LayerSpec},
    object_data,
};
use ocs_plugin_api::host::codec::entities::hatch::PolylineEdge;
use ocs_plugin_api::host::codec::entities::{
    BoundaryEdge, BoundaryPath, Hatch, HatchPattern, HatchPatternLine, HatchPatternType,
};
use ocs_plugin_api::host::codec::types::Transform;
use ocs_plugin_api::host::codec::{
    entities::Polyline3D, CadDocument, Circle, Color, EntityType, Handle, LineWeight, LwPolyline,
    Vector2, Vector3,
};
use ocs_plugin_api::host::XDataValue;
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use std::{
    cell::{LazyCell, OnceCell},
    collections::{BTreeMap, HashMap, HashSet},
    sync::OnceLock,
};

// Keep the existing public library API.
pub use crate::object_data::data;

fn chunks(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut start = 0;
    while start < s.len() {
        let mut end = (start + 220).min(s.len());
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        out.push(s[start..end].to_string());
        start = end;
    }
    out
}
// In v1, parameters change the coordinates, not the order or kind of the
// parts. Derive their signatures once from the bundled catalogue. Never
// generate a hatch or rebuild a network just to read untrusted drawing data.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Poly(bool),
    Circle,
    Text,
    Hatch,
}

struct Signature {
    object_id: u32,
    element: String,
    shape: Shape,
}

fn signature(item: &Item, index: usize) -> Option<&'static Signature> {
    static PARTS: OnceLock<BTreeMap<&str, Vec<Signature>>> = OnceLock::new();
    let catalogue = super::catalog().ok()?;
    let parts = PARTS.get_or_init(|| {
        catalogue
            .iter()
            .filter_map(|item| {
                let built = geometry::build(item, &Placement::default()).ok()?;
                let signatures = built
                    .parts
                    .into_iter()
                    .map(|part| Signature {
                        object_id: part.object_id,
                        element: part.element,
                        shape: match part.geometry {
                            Primitive::Poly { closed, .. } => Shape::Poly(closed),
                            Primitive::Circle { .. } => Shape::Circle,
                            Primitive::Text { .. } => Shape::Text,
                            Primitive::Hatch { .. } => Shape::Hatch,
                        },
                    })
                    .collect();
                Some((item.id.as_str(), signatures))
            })
            .collect()
    });
    parts.get(item.id.as_str())?.get(index)
}

pub(crate) struct Primary {
    pub(crate) role: LayerName,
    quantity: f64,
    pub(crate) item: &'static Item,
    placement: Placement,
}

impl Primary {
    pub(crate) fn unit(&self) -> &'static str {
        &self.item.quantity_unit
    }

    pub(crate) fn measured(&self, e: &EntityType, f: f64, len: f64, area: f64) -> f64 {
        // A native CAD edit can outlive the recorded parameters. Keep
        // the library's measure (plan length even on a sloping pipe).
        let measured = match (self.unit(), e) {
            ("m", EntityType::Polyline3D(poly)) => {
                poly.vertices
                    .windows(2)
                    .map(|w| {
                        let (a, b) = (&w[0].position, &w[1].position);
                        (b.x - a.x).hypot(b.y - a.y)
                    })
                    .sum::<f64>()
                    / f
            }
            ("m", _) => len / f,
            ("m2", _) => area / (f * f),
            _ => self.quantity,
        };
        if (measured - self.quantity).abs() <= 1e-8 {
            self.quantity
        } else {
            measured
        }
    }
}

pub(crate) struct Part {
    index: usize,
    pub(crate) primary: Option<Primary>,
}

/// A part copied from another drawing can share a local instance ID
/// and part number with an entirely different catalogue item.
fn placement_key(e: &EntityType) -> Option<(&str, &str)> {
    Some((
        object_data::value(e, "infra_instance")?,
        object_data::value(e, "infra_item")?,
    ))
}

type Segment = [Vector3; 2];
type SegmentKey = [[i64; 3]; 2];

fn segment(e: &EntityType) -> Option<Segment> {
    match e {
        EntityType::Line(l) => Some([l.start, l.end]),
        _ => None,
    }
}

fn segment_key(line: Segment, units: f64) -> SegmentKey {
    let mm = |v| crate::hoeveelheden::millimetres(v, units);
    let mut points = line.map(|p| [mm(p.x), mm(p.y), mm(p.z)]);
    points.sort_unstable();
    points
}

/// COPY and EXPLODE can leave several unordered routes with the very same
/// record. Match each complete copy by its geometry. A loop has no unique
/// start, and two copies can even meet at a vertex.
fn axis_transforms(expected: EntityType, actual: &[&EntityType], units: f64) -> Vec<Transform> {
    let original: Vec<_> = expected.explode().iter().filter_map(segment).collect();
    // At map coordinates the difference between two nearby points loses
    // precision. Fit on the longest leg so that, for example, a 5 cm stub
    // cannot magnify that rounding error along a 250 m pipe.
    let length2 = |line: &Segment| (line[1] - line[0]).length_squared();
    let Some(&[a, b]) = original
        .iter()
        .rev()
        .max_by(|a, b| length2(a).total_cmp(&length2(b)))
    else {
        return Vec::new();
    };
    let drawn: Vec<_> = match actual {
        [axis] if !matches!(axis, EntityType::Line(_)) => {
            axis.explode().iter().filter_map(segment).collect()
        }
        lines => lines.iter().filter_map(|line| segment(line)).collect(),
    };
    let keys: HashSet<_> = drawn.iter().map(|&line| segment_key(line, units)).collect();
    let matches = |line: Segment| keys.contains(&segment_key(line, units));
    let mut transforms = Vec::new();
    // A surviving fragment can establish the original location only.
    // Reversal of the axis alone also leaves the original edges in place.
    if original.iter().copied().all(matches)
        || (drawn.len() != original.len() && original.iter().copied().any(matches))
    {
        transforms.push(Transform::identity());
    }
    if drawn.len() < original.len() {
        return transforms;
    }

    // Fit that leg to each possible counterpart. Both orientations
    // are possible: MIRROR and ROTATE can put that leg on the same line.
    let u = b - a;
    let length = u.x.hypot(u.y);
    for [start, end] in drawn {
        let v = end - start;
        let scale = v.x.hypot(v.y) / length;
        if !scale.is_finite() || scale <= 0. {
            continue;
        }
        for sign in [1., -1.] {
            let angle = v.y.atan2(v.x) - (sign * u.y).atan2(u.x);
            let t = Transform::from_translation(-a)
                .then(&Transform::from_scaling(Vector3::new(
                    scale,
                    sign * scale,
                    scale,
                )))
                .then(&Transform::from_rotation(Vector3::UNIT_Z, angle))
                .then(&Transform::from_translation(start));
            // Test the far end first to reject a partial match quickly,
            // even along a long straight run of equal-length segments.
            if !t.is_identity()
                && original
                    .iter()
                    .rev()
                    .all(|line| matches(line.map(|p| t.apply(p))))
            {
                transforms.push(t);
            }
        }
    }
    transforms
}

/// Different routes can share the same local ID and item after a paste
/// or after someone has exploded the original and reused its name.
#[derive(Default)]
struct EdgeIndex<'a> {
    primaries: Vec<&'a EntityType>,
    segments: OnceCell<HashSet<(usize, SegmentKey)>>,
}

impl EdgeIndex<'_> {
    fn build(&self, units: f64) -> HashSet<(usize, SegmentKey)> {
        // EXPLODE copies the full record to every axis segment. Group
        // those fragments before rebuilding a potentially long path.
        // Intact copies can each have their own current position.
        let mut routes: Vec<(Primary, Vec<&EntityType>)> = Vec::new();
        let mut split = HashMap::<_, usize>::new();
        for &e in &self.primaries {
            let record = data(e);
            if matches!(e, EntityType::Line(_)) {
                if let Some(&i) = split.get(&record) {
                    routes[i].1.push(e);
                    continue;
                }
            }
            let Some(main) = recorded_part(e, &record).and_then(|part| part.primary) else {
                continue;
            };
            if matches!(e, EntityType::Line(_)) && main.placement.path.len() > 2 {
                split.insert(record, routes.len());
            }
            routes.push((main, vec![e]));
        }

        let mut segments = HashSet::new();
        for (main, drawn) in routes {
            let Ok(built) = geometry::build(main.item, &main.placement) else {
                continue;
            };
            let mut parts = built.parts.into_iter().enumerate();
            let Some((_, axis)) = parts.next() else {
                continue;
            };
            let transforms = if matches!(axis.geometry, Primitive::Poly { closed: false, .. }) {
                let expected = drawing_entity(axis.geometry, units, "", "");
                axis_transforms(expected, &drawn, units)
            } else {
                vec![Transform::identity()]
            };
            for (i, part) in parts {
                if !matches!(part.geometry, Primitive::Poly { .. }) {
                    continue;
                }
                let edge = drawing_entity(part.geometry, units, "", "");
                for line in edge.explode().iter().filter_map(segment) {
                    for t in &transforms {
                        segments.insert((i, segment_key(line.map(|p| t.apply(p)), units)));
                    }
                }
            }
        }
        segments
    }

    fn contains(&self, index: usize, shape: SegmentKey, units: f64) -> bool {
        self.segments
            .get_or_init(|| self.build(units))
            .contains(&(index, shape))
    }
}

/// A centreline fragment is ordinary geometry. A secondary LINE is a
/// drawing aid only when it matches a segment of that numbered edge.
pub(crate) fn output_parts(
    doc: &CadDocument,
    units: f64,
) -> impl Fn(&EntityType, &BTreeMap<String, String>) -> Option<Part> + '_ {
    let placements = LazyCell::new(move || {
        let mut by_key = HashMap::new();
        for e in doc.model_space_entities() {
            if object_data::value(e, "infra_primary") != Some("1") {
                continue;
            }
            if let Some(key) = placement_key(e) {
                by_key
                    .entry(key)
                    .or_insert_with(EdgeIndex::default)
                    .primaries
                    .push(e);
            }
        }
        by_key
    });
    move |e, d| {
        if !matches!(e, EntityType::Line(_)) {
            return part(e, d);
        }
        if d.get("infra_primary")? != "0" {
            return None;
        }
        let edge = recorded_part(e, d)?;
        let shape = segment_key(segment(e)?, units);
        placements
            .get(&placement_key(e)?)?
            .contains(edge.index, shape, units)
            .then_some(edge)
    }
}

/// Editing and connections require an intact part. A line segment can
/// have the same endpoints as its parent polyline but cannot replace it.
fn part(e: &EntityType, d: &BTreeMap<String, String>) -> Option<Part> {
    if matches!(e, EntityType::Line(_)) {
        return None;
    }
    recorded_part(e, d)
}

/// A library record must agree with the entity it is attached to. Provider
/// attributes share the same record.
fn recorded_part(e: &EntityType, d: &BTreeMap<String, String>) -> Option<Part> {
    if d.get("infra_version")? != "1" {
        return None;
    }
    let item = super::find(d.get("infra_item")?).ok()?;
    let instance = d.get("infra_instance")?;
    if instance.is_empty()
        || instance.len() > 128
        || !instance
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let index = d.get("infra_part")?.parse::<usize>().ok()?;
    let spec = signature(item, index)?;
    let shape = match e {
        EntityType::Line(_) if matches!(spec.shape, Shape::Poly(_)) => spec.shape,
        EntityType::LwPolyline(p) if p.vertices.len() >= 2 + usize::from(p.is_closed) => {
            Shape::Poly(p.is_closed)
        }
        EntityType::Polyline3D(p) if item.kind == "line" && p.vertices.len() >= 2 => {
            Shape::Poly(p.flags.closed)
        }
        EntityType::Circle(_) => Shape::Circle,
        EntityType::Text(_) => Shape::Text,
        EntityType::Hatch(_) => Shape::Hatch,
        _ => return None,
    };
    if shape != spec.shape {
        return None;
    }
    if index != 0 {
        return (d.get("infra_primary")? == "0").then_some(Part {
            index,
            primary: None,
        });
    }
    if d.get("infra_primary")? != "1" || d.get("infra_unit")? != &item.quantity_unit {
        return None;
    }
    let quantity = d.get("infra_quantity")?.parse::<f64>().ok()?;
    if !quantity.is_finite() || quantity <= 0. || (item.quantity_unit == "st" && quantity != 1.) {
        return None;
    }

    let mut text = String::new();
    for (n, (key, chunk)) in d
        .iter()
        .filter(|(k, _)| k.starts_with("infra_p_"))
        .enumerate()
    {
        // 4096 XY pairs at full JSON precision plus the placement header.
        if *key != format!("infra_p_{n:04}") || text.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        text.push_str(chunk);
    }
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    // Placement defaults serve the creation form. In a drawing a missing
    // status must never silently become new work.
    for key in [
        "at",
        "rotation",
        "scale",
        "values",
        "path",
        "status",
        "discipline",
        "item",
        "instance",
    ] {
        json.get(key)?;
    }
    let mut placement: Placement = serde_json::from_value(json).ok()?;
    if placement.instance != *instance || placement.item != item.id || placement.path.len() > 4096 {
        return None;
    }
    item.validate(&placement).ok()?;
    if !placement.path.is_empty() {
        let path = &placement.path;
        if path.len() < (if item.kind == "area" { 3 } else { 2 })
            || path.windows(2).any(|p| geometry::path_length(p) < 1e-8)
        {
            return None;
        }
    }
    let obj = nlcs::object(spec.object_id)?;
    let mut role = LayerName {
        status: nlcs::Status::from_code(&placement.status)?,
        discipline: placement.discipline.clone(),
        group: obj.group.clone(),
        object: obj.name.clone(),
        element: spec.element.clone(),
    };
    // A drafter can move the same object onto its removal layer. A custom
    // layer or an unrelated NLCS object says nothing about this placement.
    if let Ok(layer) = nlcs::parse_layer(&e.common().layer) {
        if layer.group == role.group && layer.object == role.object && layer.element == role.element
        {
            placement.status = layer.status.code().into();
            placement.discipline = layer.discipline.clone();
            role = layer;
        }
    }
    let primary = Primary {
        role,
        quantity,
        item,
        placement,
    };
    Some(Part {
        index,
        primary: Some(primary),
    })
}

fn primary(e: &EntityType) -> Option<Primary> {
    if object_data::value(e, "infra_primary")? != "1" {
        return None;
    }
    part(e, &data(e))?.primary
}

pub fn scene(doc: &CadDocument) -> Result<Vec<Placement>, String> {
    Ok(doc
        .model_space_entities()
        .filter_map(primary)
        .map(|p| p.placement)
        .collect())
}
fn drawing_entity(geometry: Primitive, u: f64, group: &str, layer: &str) -> EntityType {
    let site = bridge::site();
    let v3 = |v: [f64; 3]| {
        let xy = site
            .as_ref()
            .map(|s| s.to_drawing([v[0], v[1]], u))
            .unwrap_or([v[0] * u, v[1] * u]);
        Vector3::new(xy[0], xy[1], v[2] * u)
    };
    match geometry {
        Primitive::Hatch {
            boundary,
            patterns,
            origin,
            ..
        } => {
            let mut pattern = HatchPattern::new(format!("A{}-OI_SCHEMATISCH", group));
            pattern.description = "Eigen schematisch materiaalpatroon".into();
            let base = v3(origin);
            for [spacing, angle] in patterns {
                pattern.add_line(HatchPatternLine {
                    angle,
                    base_point: Vector2::new(base.x, base.y),
                    offset: Vector2::new(-angle.sin() * spacing * u, angle.cos() * spacing * u),
                    dash_lengths: vec![],
                });
            }
            let mut hatch = Hatch::with_pattern(pattern);
            hatch.pattern_type = HatchPatternType::UserDefined;
            hatch.elevation = boundary[0][2] * u;
            let mut path = BoundaryPath::external();
            path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(
                boundary
                    .into_iter()
                    .map(|v| {
                        let v = v3(v);
                        Vector2::new(v.x, v.y)
                    })
                    .collect(),
                true,
            )));
            hatch.paths.push(path);
            EntityType::Hatch(Box::new(hatch))
        }
        Primitive::Poly { points, closed } => {
            if points.iter().any(|v| (v[2] - points[0][2]).abs() > 1e-10) {
                let mut poly = Polyline3D::from_points(points.into_iter().map(v3).collect());
                poly.flags.closed = closed;
                EntityType::Polyline3D(poly)
            } else {
                let mut poly = LwPolyline::new();
                poly.elevation = points[0][2] * u;
                for a in points {
                    let v = v3(a);
                    poly.add_point_with_bulge(Vector2::new(v.x, v.y), 0.);
                }
                poly.is_closed = closed;
                EntityType::LwPolyline(poly)
            }
        }
        Primitive::Circle { center, radius } => {
            EntityType::Circle(Circle::from_center_radius(v3(center), radius * u))
        }
        Primitive::Text {
            at,
            value,
            height,
            rotation,
        } => {
            let pos = v3(at);
            let mut e =
                crate::emit::text([pos.x, pos.y], &value, height * u, rotation, layer, None);
            if let EntityType::Text(t) = &mut e {
                t.insertion_point.z = at[2] * u;
            }
            e
        }
    }
}

pub fn entities(
    item: &Item,
    p: &Placement,
    u: f64,
) -> Result<(Vec<LayerSpec>, Vec<EntityType>), String> {
    if !u.is_finite() || u <= 0. {
        return Err("ongeldige tekeningeenheid".into());
    }
    let built = geometry::build(item, p)?;
    let encoded = chunks(&serde_json::to_string(p).map_err(|e| e.to_string())?);
    let status = nlcs::Status::from_code(&p.status).ok_or("status")?;
    let mut layers = vec![];
    let mut out = vec![];
    for (part_index, part) in built.parts.into_iter().enumerate() {
        let obj = nlcs::object(part.object_id).ok_or("NLCS-object")?;
        let element = match part.element.as_str() {
            "G" => Element::G,
            "S" => Element::S,
            "A" => Element::A,
            "T" => Element::T,
            _ => return Err("elementtype".into()),
        };
        if !nlcs::element_allowed(obj, element.code()) {
            return Err("element niet toegestaan".into());
        }
        let spec = nlcs::layer(obj, status, &p.discipline, element);
        let mut e = drawing_entity(part.geometry, u, &obj.group, &spec.name);
        let mut pairs = vec![
            ("infra_part".to_string(), part_index.to_string()),
            ("infra_instance".to_string(), p.instance.clone()),
            ("infra_item".into(), item.id.clone()),
            (
                "infra_primary".into(),
                if part.primary { "1" } else { "0" }.into(),
            ),
            ("infra_version".into(), "1".into()),
        ];
        if part.primary {
            pairs.push(("infra_quantity".into(), built.quantity.to_string()));
            pairs.push(("infra_unit".into(), built.unit.clone()));
            for (k, s) in encoded.iter().enumerate() {
                pairs.push((format!("infra_p_{k:04}"), s.clone()));
            }
        }
        let record = bridge::object_data(pairs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let c = e.common_mut();
        c.layer = spec.name.clone();
        c.color = Color::ByLayer;
        c.line_weight = LineWeight::ByLayer;
        c.linetype_scale = p.scale / 1000. * u;
        c.extended_data.add_record(record);
        layers.push(spec);
        out.push(e);
    }
    Ok((layers, out))
}
fn request(req: PluginRequest) -> Result<PluginResponse, String> {
    let t = bridge::target().ok_or("geen tekening actief")?;
    match t.sender.request(req).map_err(|e| e.to_string())? {
        PluginResponse::Error(e) => Err(e),
        r => Ok(r),
    }
}
pub fn place(p: Placement) -> Result<serde_json::Value, String> {
    let t = bridge::target().ok_or("geen tekening actief")?;
    let doc = bridge::snapshot()?;
    let mut network = scene(&doc)?;
    if network.iter().any(|v| v.instance == p.instance) {
        return Err("instantie-ID bestaat al".into());
    }
    network.push(p.clone());
    let solved = connect::resolve_component(&network, &p.instance)?;
    let p = solved
        .iter()
        .find(|v| v.instance == p.instance)
        .ok_or("instantie")?;
    check_parent(&doc, p, &solved, t.unit_factor)?;
    let item = super::find(&p.item)?;
    let (layers, mut es) = entities(item, p, t.unit_factor)?;
    for layer in &layers {
        bridge::ensure_nlcs_layer(layer);
    }
    let stamped = crate::identity::stamp_new(&mut es);
    // One batch avoids partially placed objects across multiple AddEntities requests.
    request(PluginRequest::PushUndo {
        label: "Open Infra: infra-object".into(),
    })?;
    let expected = es.len();
    let handles = match request(PluginRequest::AddEntities(es))? {
        PluginResponse::Handles(h) if h.len() == expected => h,
        _ => return Err("host heeft niet alle objectonderdelen bevestigd; controleer Undo".into()),
    };
    if let Some((i, record)) = stamped {
        crate::identity::register(handles[i], record);
    }
    let _ = request(PluginRequest::SetDirty);
    let _ = request(PluginRequest::BumpGeometry);
    result(item, p, &handles)
}
pub fn result(item: &Item, p: &Placement, handles: &[Handle]) -> Result<serde_json::Value, String> {
    let built = geometry::build(item, p)?;
    Ok(description(p, &built, handles))
}

fn description(p: &Placement, built: &geometry::Built, handles: &[Handle]) -> serde_json::Value {
    serde_json::json!({
        "instance": p.instance, "item": p.item, "placement": p,
        "ports": built.ports, "boundary": built.boundary, "quantity": built.quantity,
        "unit": built.unit, "warnings": built.warnings,
        "handles": handles.iter().map(|h|crate::civiel::api::handle_text(*h)).collect::<Vec<_>>(),
    })
}

/// Inspect and connect use the same set of usable ports. Only index
/// secondary parts if a connector depends on one, once per snapshot.
fn connection_check(
    doc: &CadDocument,
    units: f64,
) -> impl Fn(&EntityType, &Placement, &mut geometry::Built) + '_ {
    let secondary = LazyCell::new(|| {
        let mut parts = HashMap::new();
        for e in doc.model_space_entities() {
            if object_data::value(e, "infra_primary") != Some("0") {
                continue;
            }
            let Some(key) = placement_key(e) else {
                continue;
            };
            let Some(part) = part(e, &data(e)) else {
                continue;
            };
            // A duplicated branch has no unambiguous endpoint.
            parts
                .entry((key, part.index))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(e));
        }
        parts
    });
    move |main, p, built| {
        let mut changed = false;
        for (index, part) in std::mem::take(&mut built.parts).into_iter().enumerate() {
            let actual = if index == 0 {
                Some(main)
            } else if built.ports.iter().any(|port| port.part_index == index) {
                secondary
                    .get(&((p.instance.as_str(), p.item.as_str()), index))
                    .copied()
                    .flatten()
            } else {
                continue;
            };
            if let (Some(e), Some(object)) = (actual, nlcs::object(part.object_id)) {
                let expected =
                    drawing_entity(part.geometry, units, &object.group, &e.common().layer);
                if unedited(e, &expected, units) {
                    continue;
                }
            }
            changed = true;
            if index == 0 {
                built.ports.clear();
                built.boundary.clear();
                break;
            }
            built.ports.retain(|port| port.part_index != index);
        }
        if changed {
            built.warnings.push(crate::lang::tr(
                "De tekening wijkt af van de opgeslagen parameters. De betrokken aansluitpunten en vlakranden zijn niet beschikbaar.",
                "The drawing differs from the saved parameters. The affected connectors and boundary are unavailable.",
            ).to_string());
        }
    }
}

/// A new connection must not snap back to a position from before a CAD edit.
fn check_parent(
    doc: &CadDocument,
    p: &Placement,
    network: &[Placement],
    units: f64,
) -> Result<(), String> {
    let Some(link) = &p.link else { return Ok(()) };
    let parent = network
        .iter()
        .find(|p| p.instance == link.instance)
        .ok_or("ontbrekend bovenliggend object")?;
    let actual = doc
        .model_space_entities()
        .find(|e| {
            placement_key(e) == Some((parent.instance.as_str(), parent.item.as_str()))
                && primary(e).is_some()
        })
        .ok_or("ontbrekend bovenliggend object")?;
    let mut built = geometry::build(super::find(&parent.item)?, parent)?;
    connection_check(doc, units)(actual, parent, &mut built);
    let available = if link.port.starts_with("edge-") {
        !built.boundary.is_empty()
    } else {
        built.ports.iter().any(|port| port.id == link.port)
    };
    if !available {
        return Err(format!(
            "{} {}",
            parent.instance,
            crate::lang::tr(
                "is in de tekening gewijzigd. Controleer het aansluitpunt voordat u verdergaat.",
                "has been edited in the drawing. Check its connection point before continuing.",
            )
        ));
    }
    Ok(())
}

pub fn inspect(
    doc: &CadDocument,
    instance: Option<&str>,
    units: f64,
) -> Result<Vec<serde_json::Value>, String> {
    if !units.is_finite() || units <= 0. {
        return Err("ongeldige tekeningeenheid".into());
    }
    let mut objects = Vec::new();
    let check = connection_check(doc, units);
    for e in doc.model_space_entities() {
        let Some(main) = primary(e) else { continue };
        let p = &main.placement;
        if instance.is_some_and(|id| id != p.instance) {
            continue;
        }
        let mut built = geometry::build(main.item, p)?;
        let (length, area, _) = crate::hoeveelheden::measure(e);
        built.quantity = main.measured(e, units, length, area);
        check(e, p, &mut built);
        objects.push(description(p, &built, &[]));
    }
    Ok(objects)
}

// Native CAD tools can move an object without changing its placement. Compare
// the actual drawing with the previous placement before replacing any part.
fn unedited(actual: &EntityType, expected: &EntityType, units: f64) -> bool {
    // The quantity key only compares a hatch's 2D loops. Regeneration
    // would replace its plane as well, even after a purely vertical move.
    if let (EntityType::Hatch(a), EntityType::Hatch(b)) = (actual, expected) {
        if a.normal != b.normal || (a.elevation - b.elevation).abs() > 1e-9 * units {
            return false;
        }
    }
    match (actual, expected) {
        (EntityType::Text(a), EntityType::Text(b)) => {
            a.value == b.value
                && a.insertion_point == b.insertion_point
                && a.rotation == b.rotation
                && a.height == b.height
        }
        _ => crate::hoeveelheden::shape_key(expected, units).is_some_and(|key| {
            crate::hoeveelheden::shape_key(actual, units).as_ref() == Some(&key)
        }),
    }
}

/// A parameter edit replaces the geometry and the library's own fields.
/// Keep drawing properties, other applications' records and any extra
/// attributes attached to this part, including those added by a surveyor.
fn preserve_properties(old: &EntityType, replacement: &mut EntityType) -> Option<()> {
    let c = replacement.common_mut();
    let mut generated = c.extended_data.remove_record(bridge::XDATA_APP)?;
    c.clone_from(old.common());
    let data = &mut c.extended_data;
    let previous = data.remove_record(bridge::XDATA_APP)?;
    generated
        .values
        .extend(previous.values.into_iter().filter(|v| {
            let XDataValue::String(value) = v else {
                return true;
            };
            let Some((key, _)) = value.split_once('=') else {
                return true;
            };
            !matches!(
                key,
                "infra_part"
                    | "infra_instance"
                    | "infra_item"
                    | "infra_primary"
                    | "infra_version"
                    | "infra_quantity"
                    | "infra_unit"
            ) && !key.starts_with("infra_p_")
        }));
    data.add_record(generated);
    Some(())
}

/// Check the entire connected set before sending one replacement request.
pub fn update(
    instance: &str,
    values: BTreeMap<String, f64>,
    path: Option<Vec<[f64; 2]>>,
) -> Result<serde_json::Value, String> {
    let t = bridge::target().ok_or("geen tekening actief")?;
    let doc = bridge::snapshot()?;
    let mut network = scene(&doc)?;
    let target = network
        .iter_mut()
        .find(|v| v.instance == instance)
        .ok_or("instantie niet gevonden")?;
    target.values.extend(values);
    if let Some(path) = path {
        if target
            .link
            .as_ref()
            .is_some_and(|l| l.port.starts_with("edge-"))
        {
            return Err("wijzig het bovenliggende vlak; de band volgt de rand".into());
        }
        let (s, c) = target.rotation.sin_cos();
        target.path = path
            .into_iter()
            .map(|v| {
                let (x, y) = (v[0] - target.at[0], v[1] - target.at[1]);
                [c * x + s * y, -s * x + c * y]
            })
            .collect();
    }
    let solved = connect::resolve_component(&network, instance)?;
    if let Some(target) = solved.iter().find(|p| p.instance == instance) {
        check_parent(&doc, target, &solved, t.unit_factor)?;
    }
    // The solver emits parents before children. Restrict each affected
    // instance to its own catalogue item before checking for duplicates.
    let mut affected = HashMap::new();
    for p in &solved {
        if p.instance == instance
            || p.link
                .as_ref()
                .is_some_and(|l| affected.contains_key(l.instance.as_str()))
        {
            affected.insert(p.instance.as_str(), p.item.as_str());
        }
    }
    // Keep the original part numbers and reject ambiguous sets. A provider
    // field named infra_instance must never make a feature writable here.
    let incomplete =
        || "onderdelenaantal gewijzigd of object onvolledig; update afgebroken".to_string();
    let mut originals = BTreeMap::new();
    for e in doc.model_space_entities() {
        let Some((id, item)) = placement_key(e) else {
            continue;
        };
        if affected.get(id) != Some(&item) {
            continue;
        }
        let Some(part) = part(e, &data(e)) else {
            continue;
        };
        let members = originals.entry(id).or_insert_with(BTreeMap::new);
        if members.insert(part.index, (e, part.primary)).is_some() {
            return Err(incomplete());
        }
    }

    let mut replacements = vec![];
    for p in &solved {
        if !affected.contains_key(p.instance.as_str()) {
            continue;
        }
        let item = super::find(&p.item)?;
        let members = originals.get(p.instance.as_str()).ok_or_else(incomplete)?;
        let previous = members
            .get(&0)
            .and_then(|(_, primary)| primary.as_ref())
            .ok_or_else(incomplete)?;
        let (_, expected) = entities(item, &previous.placement, t.unit_factor)?;
        let (_, mut es) = entities(item, p, t.unit_factor)?;
        if members.len() != es.len() || expected.len() != es.len() {
            return Err(incomplete());
        }
        for (index, e) in es.iter_mut().enumerate() {
            let (old, _) = members.get(&index).ok_or_else(incomplete)?;
            if !unedited(old, &expected[index], t.unit_factor) {
                return Err(format!("{} {}", p.instance, crate::lang::tr(
                    "is in de tekening gewijzigd. Automatisch bijwerken is gestopt om uw wijzigingen te bewaren.",
                    "has been edited in the drawing. Automatic update stopped to preserve your edits.",
                )));
            }
            preserve_properties(old, e).ok_or_else(incomplete)?;
        }
        replacements.extend(es);
    }
    match request(PluginRequest::UpdateEntitiesTransaction {
        label: "Open Infra: verbonden infra bijwerken".into(),
        entities: replacements,
    })? {
        PluginResponse::EntityTransactionResult(Ok(())) => {}
        r => return Err(format!("update niet bevestigd: {r:?}")),
    }
    let _ = request(PluginRequest::BumpGeometry);
    Ok(
        serde_json::json!({"updated":instance,"instances":affected.len(),"objects":solved.iter().filter(|p|affected.contains_key(p.instance.as_str())).collect::<Vec<_>>()}),
    )
}
