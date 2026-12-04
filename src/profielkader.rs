//! Length profiles and cross sections are views, not objects in the world.
//! Their ground traces, axes, shafts and design lines sit on the layers of
//! the real objects, so the map export, the quantities and IFC leave them
//! out: an element whose object data says it is profile graphics
//! (`rol=profiel`, a design or sewer profile), or one wholly inside a view frame (AL-PROFIELBALK). In
//! drawings made before that mark, PVI marks and their labels stand just
//! above a length profile's frame without object data: those count too.

use ocs_plugin_api::host::codec::EntityType;

use crate::nlcs;

/// Bounds `[x0, y0, x1, y1]`.
pub type Bounds = [f64; 4];

/// The view frames of a drawing.
pub struct Views {
    frames: Vec<Bounds>,
}

impl Views {
    /// The frames among `entities`, measured by `bounds` (in the caller's
    /// coordinates). A frame is a closed polyline on AL-PROFIELBALK, or one
    /// that returns to its start.
    pub fn new<'a>(entities: impl Iterator<Item = &'a EntityType>, bounds: impl Fn(&EntityType) -> Option<Bounds>) -> Views {
        let frames = entities
            .filter(|e| matches!(e, EntityType::LwPolyline(l) if l.is_closed || is_ring(l)))
            .filter(|e| nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" && ln.object == "PROFIELBALK"))
            .filter_map(bounds)
            .collect();
        Views { frames }
    }

    /// Whether element `e`, with bounds `b`, belongs to a view.
    pub fn holds(&self, e: &EntityType, b: Option<&Bounds>) -> bool {
        if is_profile_graphics(e) {
            return true;
        }
        let Some(b) = b else { return false };
        let bare = e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_none();
        self.frames.iter().any(|r| {
            let across = b[0] >= r[0] - 1e-6 && b[2] <= r[2] + 1e-6;
            let inside = b[1] >= r[1] - 1e-6 && b[3] <= r[3] + 1e-6;
            // Above the frame by at most a quarter of its height.
            let above = b[1] >= r[1] && b[3] <= r[3] + (r[3] - r[1]) * 0.25;
            across && (inside || (bare && above))
        })
    }
}

/// Object data that says the element is drawn in a profile, not in plan:
/// `rol=profiel`, or the design profile or sewer profile it belongs to.
pub fn is_profile_graphics(e: &EntityType) -> bool {
    e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some_and(|r| {
        r.values.iter().any(|v| {
            matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s == "rol=profiel" || s.starts_with("ontwerpprofiel=") || s.starts_with("rioolprofiel="))
        })
    })
}

fn is_ring(l: &ocs_plugin_api::host::codec::LwPolyline) -> bool {
    let (Some(a), Some(b)) = (l.vertices.first(), l.vertices.last()) else { return false };
    l.vertices.len() >= 4 && (a.location.x - b.location.x).abs() < 1e-9 && (a.location.y - b.location.y).abs() < 1e-9
}
