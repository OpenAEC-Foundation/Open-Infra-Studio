use super::{
    connect,
    geometry::{self, Primitive},
    Item, Placement,
};
use crate::{
    bridge,
    civiel::{api, grading},
    pointing,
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

    pub(crate) fn as_ordered(&self) -> String {
        self.item.as_ordered(&self.placement)
    }

    pub(crate) fn measured(&self, e: &EntityType, f: f64, len: f64, area: f64) -> f64 {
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

fn axis_transforms(expected: EntityType, actual: &[&EntityType], units: f64) -> Vec<Transform> {
    let original: Vec<_> = expected.explode().iter().filter_map(segment).collect();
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
    if original.iter().copied().all(matches)
        || (drawn.len() != original.len() && original.iter().copied().any(matches))
    {
        transforms.push(Transform::identity());
    }
    if drawn.len() < original.len() {
        return transforms;
    }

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

#[derive(Default)]
struct EdgeIndex<'a> {
    primaries: Vec<&'a EntityType>,
    segments: OnceCell<HashSet<(usize, SegmentKey)>>,
}

impl EdgeIndex<'_> {
    fn build(&self, units: f64) -> HashSet<(usize, SegmentKey)> {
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
        let readings = readings();
        for ((main, drawn), &unit) in routes.iter().flat_map(|route| readings.iter().map(move |unit| (route, unit))) {
            let Ok(built) = geometry::build_at(main.item, &main.placement, unit) else {
                continue;
            };
            let mut parts = built.parts.into_iter().enumerate();
            let Some((_, axis)) = parts.next() else {
                continue;
            };
            let transforms = if matches!(axis.geometry, Primitive::Poly { closed: false, .. }) {
                let expected = drawing_entity(axis.geometry, units, unit, "", "");
                axis_transforms(expected, drawn, units)
            } else {
                vec![Transform::identity()]
            };
            for (i, part) in parts {
                if !matches!(part.geometry, Primitive::Poly { .. }) {
                    continue;
                }
                let edge = drawing_entity(part.geometry, units, unit, "", "");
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

fn part(e: &EntityType, d: &BTreeMap<String, String>) -> Option<Part> {
    if matches!(e, EntityType::Line(_)) {
        return None;
    }
    recorded_part(e, d)
}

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
        if *key != format!("infra_p_{n:04}") || text.len() + chunk.len() > 256 * 1024 {
            return None;
        }
        text.push_str(chunk);
    }
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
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
    let mut placement = serde_json::from_value::<Placement>(json).ok()?;
    if placement.instance != *instance || placement.item != item.id || placement.path.len() > super::geometry::MOST_POINTS {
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

type Members<'a> = BTreeMap<usize, (&'a EntityType, Option<Primary>)>;

fn members<'a>(
    doc: &'a CadDocument,
    wanted: impl Fn(&str, &str) -> bool,
) -> HashMap<&'a str, Option<Members<'a>>> {
    let mut objects = HashMap::new();
    for e in doc.model_space_entities() {
        let Some((instance, item)) = placement_key(e) else {
            continue;
        };
        if !wanted(instance, item) {
            continue;
        }
        let Some(part) = part(e, &data(e)) else {
            continue;
        };
        let object = objects.entry(instance).or_insert_with(|| Some(Members::new()));
        if object
            .as_mut()
            .is_some_and(|members| members.insert(part.index, (e, part.primary)).is_some())
        {
            *object = None;
        }
    }
    objects
}

const COORDINATE_UNITS_AS_METRES: f64 = 1.;

fn readings() -> Vec<f64> {
    let mut readings = vec![super::metres_per_unit(), COORDINATE_UNITS_AS_METRES];
    readings.dedup();
    readings
}

fn drawn_as(members: &Members, units: f64, metres_per_unit: f64) -> Option<bool> {
    let previous = members.get(&0)?.1.as_ref()?;
    let (_, expected) = entities_at(previous.item, &previous.placement, units, metres_per_unit).ok()?;
    if members.len() != expected.len() {
        return None;
    }
    let mut all = true;
    for (index, e) in expected.iter().enumerate() {
        all &= unedited(members.get(&index)?.0, e, units);
    }
    Some(all)
}

fn drawn_in_coordinate_units(members: &Members, units: f64) -> bool {
    drawn_as(members, units, super::metres_per_unit()) == Some(false)
        && drawn_as(members, units, COORDINATE_UNITS_AS_METRES) == Some(true)
}

fn from_earlier_version(doc: &CadDocument, units: f64) -> HashSet<String> {
    if super::metres_per_unit() == COORDINATE_UNITS_AS_METRES {
        return HashSet::new();
    }
    members(doc, |_, _| true)
        .into_iter()
        .filter(|(_, object)| object.as_ref().is_some_and(|m| drawn_in_coordinate_units(m, units)))
        .map(|(instance, _)| instance.to_string())
        .collect()
}

struct Network {
    placements: Vec<Placement>,
    earlier: HashSet<String>,
}

fn network(doc: &CadDocument, units: f64) -> Result<Network, String> {
    let earlier = from_earlier_version(doc, units);
    let metres_per_unit = super::metres_per_unit();
    let mut placements = scene(doc)?;
    for p in placements.iter_mut().filter(|p| earlier.contains(&p.instance)) {
        for v in p.path.iter_mut().flatten() {
            *v *= metres_per_unit;
        }
    }
    Ok(Network { placements, earlier })
}

pub fn redrawn_notice(report: &serde_json::Value) -> Option<String> {
    let redrawn: Vec<&str> = report["redrawn"].as_array()?.iter().filter_map(|v| v.as_str()).collect();
    (!redrawn.is_empty()).then(|| {
        format!(
            "{} {}",
            crate::lang::tr(
                "Een eerdere versie tekende deze objecten te klein. Ze zijn opnieuw getekend op ware grootte:",
                "An earlier version drew these objects too small. They have been redrawn at their true size:",
            ),
            redrawn.join(", ")
        )
    })
}

fn drawing_entity(geometry: Primitive, u: f64, metres_per_unit: f64, group: &str, layer: &str) -> EntityType {
    let site = bridge::site();
    let v3 = |v: [f64; 3]| {
        let xy = site
            .as_ref()
            .map(|s| s.to_drawing([v[0] / metres_per_unit, v[1] / metres_per_unit], u))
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
                EntityType::Polyline3D(poly.into())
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
    entities_at(item, p, u, super::metres_per_unit())
}

fn entities_at(
    item: &Item,
    p: &Placement,
    u: f64,
    metres_per_unit: f64,
) -> Result<(Vec<LayerSpec>, Vec<EntityType>), String> {
    if !u.is_finite() || u <= 0. {
        return Err(crate::lang::tr("ongeldige tekeningeenheid", "invalid drawing unit").into());
    }
    let built = geometry::build_at(item, p, metres_per_unit)?;
    let encoded = chunks(&serde_json::to_string(p).map_err(|e| e.to_string())?);
    let status = nlcs::Status::from_code(&p.status).ok_or(crate::lang::tr("onbekende status", "unknown status"))?;
    let mut layers = vec![];
    let mut out = vec![];
    for (part_index, part) in built.parts.into_iter().enumerate() {
        let obj = nlcs::object(part.object_id).ok_or("NLCS-object")?;
        let element = match part.element.as_str() {
            "G" => Element::G,
            "S" => Element::S,
            "A" => Element::A,
            "T" => Element::T,
            _ => return Err(crate::lang::tr("onbekend elementtype", "unknown element type").into()),
        };
        if !nlcs::element_allowed(obj, element.code()) {
            return Err(crate::lang::tr("element niet toegestaan", "element not allowed").into());
        }
        let spec = nlcs::layer(obj, status, &p.discipline, element);
        let mut e = drawing_entity(part.geometry, u, metres_per_unit, &obj.group, &spec.name);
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
    bridge::request(req)
}
fn check_path(doc: &CadDocument, units: f64, p: &Placement, args: &api::Args) -> Result<(), String> {
    if p.path.is_empty() || p.link.is_some() || args.str("PARALLEL").is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "true" | "yes" | "ja" | "1")) {
        return Ok(());
    }
    let site = bridge::site();
    let area = super::find(&p.item)?.kind == "area";
    let mut updates = Vec::new();
    let mut unavailable = Vec::new();
    let mut path = String::new();
    let mut height_changed = false;
    for e in doc.model_space_entities() {
        if object_data::value(e, "infra_item") != Some(p.item.as_str()) {
            continue;
        }
        let Some(old) = primary(e).map(|m| m.placement).filter(|v| v.status == p.status) else { continue };
        let Some(line) = grading::line_of(e) else { continue };
        let mut points: Vec<_> = line.pts.iter().map(|&[x, y, _]| {
            site.as_ref().map_or([x / units, y / units], |s| s.from_drawing([x, y], units))
        }).collect();
        if line.closed && !area {
            points.push(points[0]);
        }
        let local = p.local_path(points.clone());
        if pointing::path_order((&p.path, area), (&local, line.closed), pointing::SAME_POINT_M).is_none() {
            continue;
        }
        path = points.iter().map(|[x, y]| format!("{x},{y}")).collect::<Vec<_>>().join(";");
        let replacement_path = p.values.is_empty().then_some(points);
        if let Err(why) = prepare_update(doc, units, &old.instance, p.values.clone(), replacement_path) {
            unavailable.push(format!("{}: {}", old.instance, why.trim_end_matches('.')));
            continue;
        }
        height_changed |= p.elevation_known && (!old.elevation_known || old.at[2] != p.at[2]);
        let mut update = format!("GIS_INFRA_UPDATE INSTANCE={}", old.instance);
        if p.values.is_empty() {
            update.push_str(&format!(" PATH={path}"));
        }
        for (key, value) in &p.values {
            update.push_str(&format!(" {}={value}", key.to_ascii_uppercase()));
        }
        updates.push(update);
    }
    if updates.is_empty() && unavailable.is_empty() {
        return Ok(());
    }
    let mut message = crate::lang::tr_format!(
        "{} ligt al op dit pad. Niets geplaatst.",
        "{} already follows this path. Nothing placed.", p.item
    );
    if !unavailable.is_empty() {
        message.push_str(&crate::lang::tr_format!(
            "\nNiet bij te werken:\n{}\nMaak een handmatige wijziging of kopie eerst ongedaan, of behoud de tekening zoals die is.",
            "\nCannot update:\n{}\nUndo a manual edit or copy first, or keep the drawing as it is.", unavailable.join("\n")
        ));
    }
    if height_changed {
        message.push_str(&crate::lang::tr_format!(
            "\nBijwerken behoudt de oorspronkelijke hoogte. De opgegeven hoogte van {} m geldt alleen voor een nieuw exemplaar.",
            "\nUpdating keeps the original elevation. The requested elevation of {} m applies only to a new instance.", p.at[2]
        ));
    }
    if !updates.is_empty() {
        message.push_str(&crate::lang::tr_format!(
            "\nWerk één exemplaar bij met:\n{}",
            "\nUpdate one instance with:\n{}", updates.join("\n")
        ));
    }
    let options = args.spelled_without(&["ITEM", "PATH", "ID", "INSTANCE", "PARALLEL"]);
    let path = api::quoted(args.str("PATH").unwrap_or(&path));
    let another = format!("GIS_INFRA_PLACE ITEM={} PATH={path} PARALLEL=ja {options}", p.item);
    Err(message + &crate::lang::tr_format!(
        "\nVoor een extra exemplaar op hetzelfde pad:\n{}",
        "\nFor an additional instance on the same path:\n{}", another.trim_end()
    ))
}

pub fn place(p: Placement, args: &api::Args) -> Result<serde_json::Value, String> {
    let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let doc = bridge::snapshot()?;
    check_path(&doc, t.unit_factor, &p, args)?;
    let mut network = network(&doc, t.unit_factor)?;
    if network.placements.iter().any(|v| v.instance == p.instance) {
        return Err(crate::lang::tr("instantie-ID bestaat al", "instance ID exists already").into());
    }
    network.placements.push(p.clone());
    let solved = connect::resolve_component(&network.placements, &p.instance)?;
    let p = solved
        .iter()
        .find(|v| v.instance == p.instance)
        .ok_or("instantie")?;
    let outdated_parent = p
        .link
        .as_ref()
        .filter(|_| solved.iter().any(|v| network.earlier.contains(&v.instance)));
    if outdated_parent.is_none() {
        check_parent(&doc, p, &solved, t.unit_factor)?;
    }
    let item = super::find(&p.item)?;
    let (layers, es) = entities(item, p, t.unit_factor)?;
    let label = crate::lang::tr("Open Infra: infra-object", "Open Infra: infra object");
    let expected = es.len();
    let (handles, redrawn) = bridge::with_import_undo(label, || {
        let redrawn = match outdated_parent {
            Some(link) => update(&link.instance, BTreeMap::new(), None)?["redrawn"].take(),
            None => serde_json::json!([]),
        };
        for layer in &layers {
            bridge::ensure_nlcs_layer(layer);
        }
        Ok((bridge::add_entities_handles(label, es)?, redrawn))
    })?;
    if handles.len() != expected {
        return Err(crate::lang::tr(
            "host heeft niet alle objectonderdelen bevestigd; controleer Undo",
            "the host did not confirm every part of the object; check Undo",
        ).into());
    }
    let mut report = result(item, p, &handles)?;
    report["redrawn"] = redrawn;
    Ok(report)
}
pub fn result(item: &Item, p: &Placement, handles: &[Handle]) -> Result<serde_json::Value, String> {
    let built = geometry::build(item, p)?;
    Ok(description(p, &built, handles))
}

fn description(p: &Placement, built: &geometry::Built, handles: &[Handle]) -> serde_json::Value {
    let ports: Vec<_> = built.ports.iter().map(|port| geometry::Port { at: super::coordinates(port.at), ..port.clone() }).collect();
    let boundary: Vec<_> = built.boundary.iter().map(|at| super::coordinates(*at)).collect();
    serde_json::json!({
        "instance": p.instance, "item": p.item, "placement": p,
        "ports": ports, "boundary": boundary, "quantity": built.quantity,
        "unit": built.unit, "warnings": built.warnings,
        "handles": handles.iter().map(|h|crate::civiel::api::handle_text(*h)).collect::<Vec<_>>(),
    })
}

fn connection_check(
    doc: &CadDocument,
    units: f64,
) -> impl Fn(&EntityType, &Placement, &mut geometry::Built) + '_ {
    let metres_per_unit = super::metres_per_unit();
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
                    drawing_entity(part.geometry, units, metres_per_unit, &object.group, &e.common().layer);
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
        .ok_or(crate::lang::tr("ontbrekend bovenliggend object", "missing parent object"))?;
    let actual = doc
        .model_space_entities()
        .find(|e| {
            placement_key(e) == Some((parent.instance.as_str(), parent.item.as_str()))
                && primary(e).is_some()
        })
        .ok_or(crate::lang::tr("ontbrekend bovenliggend object", "missing parent object"))?;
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
        return Err(crate::lang::tr("ongeldige tekeningeenheid", "invalid drawing unit").into());
    }
    let mut objects = Vec::new();
    let check = connection_check(doc, units);
    let earlier = from_earlier_version(doc, units);
    for e in doc.model_space_entities() {
        let Some(main) = primary(e) else { continue };
        let p = &main.placement;
        if instance.is_some_and(|id| id != p.instance) {
            continue;
        }
        let mut built = geometry::build(main.item, p)?;
        let (length, area, _) = crate::hoeveelheden::measure(e);
        built.quantity = main.measured(e, units, length, area);
        if earlier.contains(&p.instance) {
            built.ports.clear();
            built.boundary.clear();
            built.warnings.push(crate::lang::tr(
                "Een eerdere versie tekende dit object te klein. GIS_INFRA_UPDATE tekent het opnieuw op ware grootte.",
                "An earlier version drew this object too small. GIS_INFRA_UPDATE redraws it at its true size.",
            ).to_string());
        } else {
            check(e, p, &mut built);
        }
        objects.push(description(p, &built, &[]));
    }
    Ok(objects)
}

fn unedited(actual: &EntityType, expected: &EntityType, units: f64) -> bool {
    if let (EntityType::Hatch(a), EntityType::Hatch(b)) = (actual, expected) {
        if a.normal != b.normal || (a.elevation - b.elevation).abs() > 1e-9 * units {
            return false;
        }
    }
    match (actual, expected) {
        (EntityType::Text(a), EntityType::Text(b)) => {
            a.value == b.value
                && (a.horizontal_alignment, a.vertical_alignment) == (b.horizontal_alignment, b.vertical_alignment)
                && (crate::emit::text_anchor(a) - crate::emit::text_anchor(b)).length() <= units / 1000.
                && a.rotation == b.rotation
                && a.height == b.height
        }
        _ => crate::hoeveelheden::shape_key(expected, units).is_some_and(|key| {
            crate::hoeveelheden::shape_key(actual, units).as_ref() == Some(&key)
        }),
    }
}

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

pub fn update(
    instance: &str,
    values: BTreeMap<String, f64>,
    path: Option<Vec<[f64; 2]>>,
) -> Result<serde_json::Value, String> {
    let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let doc = bridge::snapshot()?;
    let (replacements, report) = prepare_update(&doc, t.unit_factor, instance, values, path)?;
    match request(PluginRequest::UpdateEntitiesTransaction {
        label: crate::lang::tr("Open Infra: verbonden infra bijwerken", "Open Infra: update connected infra").into(),
        entities: replacements,
    })? {
        PluginResponse::EntityTransactionResult(Ok(())) => {}
        r => return Err(crate::lang::tr_format!("update niet bevestigd: {r:?}", "update not confirmed: {r:?}")),
    }
    Ok(report)
}

fn prepare_update(
    doc: &CadDocument,
    units: f64,
    instance: &str,
    values: BTreeMap<String, f64>,
    path: Option<Vec<[f64; 2]>>,
) -> Result<(Vec<EntityType>, serde_json::Value), String> {
    let Network { mut placements, earlier } = network(doc, units)?;
    let target = placements
        .iter_mut()
        .find(|v| v.instance == instance)
        .ok_or(crate::lang::tr("instantie niet gevonden", "instance not found"))?;
    if values.is_empty() && path.is_none() && !earlier.contains(instance) {
        return Err(crate::lang::tr("geen gewijzigde parameters of pad", "no changed parameters or path").into());
    }
    target.values.extend(values);
    if let Some(path) = path {
        if target
            .link
            .as_ref()
            .is_some_and(|l| l.port.starts_with("edge-"))
        {
            return Err(crate::lang::tr("wijzig het bovenliggende vlak; de band volgt de rand", "change the parent area; the kerb follows the edge").into());
        }
        target.path = target.local_path(path);
    }
    let solved = connect::resolve_component(&placements, instance)?;
    let mut affected = HashMap::new();
    for p in &solved {
        if p.instance == instance
            || earlier.contains(&p.instance)
            || p.link
                .as_ref()
                .is_some_and(|l| affected.contains_key(l.instance.as_str()))
        {
            affected.insert(p.instance.as_str(), p.item.as_str());
        }
    }
    let parent_stays = |p: &&Placement| {
        p.link.as_ref().is_some_and(|l| !affected.contains_key(l.instance.as_str()))
    };
    for p in solved.iter().filter(|p| affected.contains_key(p.instance.as_str())).filter(parent_stays) {
        check_parent(doc, p, &solved, units)?;
    }
    let incomplete =
        || crate::lang::tr("aantal onderdelen gewijzigd of object onvolledig; update afgebroken", "the number of parts changed or the object is incomplete; update stopped").to_string();
    let originals = members(doc, |id, item| affected.get(id) == Some(&item));

    let mut replacements = vec![];
    for p in &solved {
        if !affected.contains_key(p.instance.as_str()) {
            continue;
        }
        let item = super::find(&p.item)?;
        let members = originals.get(p.instance.as_str()).and_then(Option::as_ref).ok_or_else(incomplete)?;
        if !earlier.contains(&p.instance)
            && !drawn_as(members, units, super::metres_per_unit()).ok_or_else(incomplete)?
        {
            return Err(format!("{} {}", p.instance, crate::lang::tr(
                "is in de tekening gewijzigd. Automatisch bijwerken is gestopt om uw wijzigingen te bewaren.",
                "has been edited in the drawing. Automatic update stopped to preserve your edits.",
            )));
        }
        let (_, mut es) = entities(item, p, units)?;
        if members.len() != es.len() {
            return Err(incomplete());
        }
        for (index, e) in es.iter_mut().enumerate() {
            let (old, _) = members.get(&index).ok_or_else(incomplete)?;
            preserve_properties(old, e).ok_or_else(incomplete)?;
        }
        replacements.extend(es);
    }
    Ok((
        replacements,
        serde_json::json!({"updated":instance,"redrawn":solved.iter().map(|p|&p.instance).filter(|id|earlier.contains(*id)).collect::<Vec<_>>(),"instances":affected.len(),"objects":solved.iter().filter(|p|affected.contains_key(p.instance.as_str())).collect::<Vec<_>>()}),
    ))
}
