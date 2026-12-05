//! Length profiles, cross sections, design profiles and sewer profiles are
//! views, not objects in the world. Their ground traces, axes, shafts and
//! design lines sit on the layers of the real objects; they mark what they
//! draw (`rol=profiel`, the design line its `ontwerpprofiel` data), and the
//! map export and the quantities leave what is marked out.
//!
//! A drawing made before those marks has its profile graphics unmarked:
//! nothing in the drawing says which of them are plotted. Those in a profile
//! frame (AL-PROFIELBALK) are named for the user to check or to make again.

use ocs_plugin_api::host::codec::EntityType;

use crate::nlcs;

/// Bounds `[x0, y0, x1, y1]`.
pub type Bounds = [f64; 4];

/// [`is_profile_graphics`] on object data already read (`host::data`).
pub fn is_profile_data(data: &std::collections::BTreeMap<String, String>) -> bool {
    data.get("rol").is_some_and(|v| v == "profiel") || data.contains_key("ontwerpprofiel")
}

/// Object data that says the element is drawn in a profile, not in plan:
/// `rol=profiel`, or the design line of a design profile.
pub fn is_profile_graphics(e: &EntityType) -> bool {
    e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some_and(|r| {
        r.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "rol=profiel" || s.starts_with("ontwerpprofiel=")))
    })
}

/// The profile frames among `entities`, measured by `bounds`: closed
/// polylines on AL-PROFIELBALK, or ones that return to their start.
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

    /// Whether `e`, with bounds `b`, may be unmarked profile graphics: not
    /// marked, not on a sheet layer, wholly inside a frame.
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
