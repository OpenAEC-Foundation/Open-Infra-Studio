use ocs_plugin_api::host::codec::{Color, EntityType, LineWeight};

use crate::nlcs;

pub const LEVELS_APART_MM: f64 = 4.5;
const NUMBER_BESIDE_LINE_MM: f64 = 1.9;
const LEVEL_OFF_FRAME_MM: f64 = 1.4;
const GRID_COLOR: u8 = 8;
const GRID_WEIGHT: i16 = 13;
const GROUND_WEIGHT: i16 = 35;
const DESIGN_WEIGHT: i16 = 50;

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub sewer: Option<String>,
    pub scale: f64,
    pub exaggeration: f64,
    pub frame: Bounds,
    pub around: Bounds,
    pub head: f64,
}

impl View {
    pub fn fields(scale: f64, around: Bounds) -> [(&'static str, String); 2] {
        [("schaal", scale.to_string()), ("rondom", around.map(|v| format!("{v:.4}")).join(" "))]
    }

    pub fn head(width: f64) -> (&'static str, String) {
        ("kop", format!("{width:.4}"))
    }

    pub fn of(e: &EntityType) -> Option<View> {
        let EntityType::LwPolyline(p) = e else { return None };
        let around: Vec<f64> = crate::object_data::value(e, "rondom")?.split(' ').filter_map(|v| v.parse().ok()).collect();
        let frame = p.vertices.iter().map(|v| [v.location.x, v.location.y]).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, q| [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[0]), b[3].max(q[1])]);
        Some(View {
            sewer: crate::object_data::value(e, "rioolprofiel").map(str::to_string),
            exaggeration: crate::object_data::value(e, "overhoging").and_then(|v| v.parse().ok()).filter(|v| *v > 0.0).unwrap_or(1.0),
            scale: crate::object_data::value(e, "schaal")?.parse().ok().filter(|s| *s > 0.0)?,
            frame,
            around: around.try_into().ok()?,
            head: crate::object_data::value(e, "kop").and_then(|v| v.parse().ok()).unwrap_or(0.0),
        })
    }

    pub fn area(&self) -> Bounds {
        let (f, a) = (self.frame, self.around);
        [f[0] - a[0], f[1] - a[1], f[2] + a[2], f[3] + a[3]]
    }
}

pub fn number_beside(line: f64, k: f64) -> f64 {
    line - NUMBER_BESIDE_LINE_MM * k
}

pub fn level_label(y: f64, bottom: f64, top: f64, k: f64) -> f64 {
    if y <= bottom + 0.01 * k {
        y + LEVEL_OFF_FRAME_MM * k
    } else if y >= top - 0.01 * k {
        y - LEVEL_OFF_FRAME_MM * k
    } else {
        y
    }
}

fn weighed(e: EntityType, weight: i16) -> EntityType {
    let mut e = e;
    e.common_mut().line_weight = LineWeight::from_value(weight);
    e
}

pub fn grid(lines: impl IntoIterator<Item = EntityType>) -> impl Iterator<Item = EntityType> {
    lines.into_iter().map(|e| {
        let mut e = weighed(e, GRID_WEIGHT);
        e.common_mut().color = Color::Index(GRID_COLOR);
        e
    })
}

pub fn ground(lines: impl IntoIterator<Item = EntityType>) -> impl Iterator<Item = EntityType> {
    lines.into_iter().map(|e| weighed(e, GROUND_WEIGHT))
}

pub fn design(lines: impl IntoIterator<Item = EntityType>) -> impl Iterator<Item = EntityType> {
    lines.into_iter().map(|e| weighed(e, DESIGN_WEIGHT))
}

pub fn has_profile_pen(object: &str, e: &EntityType) -> bool {
    let c = e.common();
    let LineWeight::Value(weight) = c.line_weight else { return false };
    match object {
        "PROFIELBALK" => c.color == Color::Index(GRID_COLOR) && weight == GRID_WEIGHT,
        "MAAIVELD" => c.color == Color::ByLayer && weight == GROUND_WEIGHT,
        "HOOGTE_AFWERKHOOGTE" | "AS" => c.color == Color::ByLayer && weight == DESIGN_WEIGHT,
        _ => false,
    }
}

pub type Bounds = [f64; 4];

pub fn is_profile_data(data: &std::collections::BTreeMap<String, String>) -> bool {
    data.get("rol").is_some_and(|v| v == "profiel") || data.contains_key("ontwerpprofiel") || data.contains_key("bladen")
}

pub fn is_profile_graphics(e: &EntityType) -> bool {
    e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some_and(|r| {
        r.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "rol=profiel" || s.starts_with("ontwerpprofiel=") || s.starts_with("bladen=")))
    })
}

pub struct Frames(Vec<Bounds>);

impl Frames {
    pub fn new<'a>(entities: impl Iterator<Item = &'a EntityType>, bounds: impl Fn(&EntityType) -> Option<Bounds>) -> Frames {
        Frames(
            entities
                .filter(|e| matches!(e, EntityType::LwPolyline(l) if l.is_closed || is_ring(l)))
                .filter(|e| nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" && ln.object == "PROFIELBALK"))
                .filter_map(bounds)
                .collect(),
        )
    }

    pub fn unmarked_in_frame(&self, e: &EntityType, b: &Bounds) -> bool {
        !is_profile_graphics(e)
            && !nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" || ln.discipline == "AL")
            && self.0.iter().any(|r| b[0] >= r[0] - 1e-6 && b[1] >= r[1] - 1e-6 && b[2] <= r[2] + 1e-6 && b[3] <= r[3] + 1e-6)
    }
}

fn is_ring(l: &ocs_plugin_api::host::codec::LwPolyline) -> bool {
    let (Some(a), Some(b)) = (l.vertices.first(), l.vertices.last()) else { return false };
    l.vertices.len() >= 4 && (a.location.x - b.location.x).abs() < 1e-9 && (a.location.y - b.location.y).abs() < 1e-9
}
