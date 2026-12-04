//! Length profiles, cross sections and sewer profiles are views, not
//! objects in the world. Their ground traces, axes, shafts and design lines
//! sit on the layers of the real objects, so the map export, the quantities
//! and IFC leave them out. An element belongs to a view by evidence:
//! - its object data says so: `rol=profiel`, or the design or sewer profile
//!   it belongs to;
//! - a length profile or cross sections recorded it as theirs (the
//!   dependency graph, `civiel::graaf`);
//! - a design profile drawn before that mark put it there: a PVI mark or
//!   label (`as_profiel::legacy_design_marks`);
//! - it lies wholly inside a view frame (AL-PROFIELBALK).

use std::collections::HashSet;

use ocs_plugin_api::host::codec::{EntityType, Handle};

use crate::nlcs;

/// Bounds `[x0, y0, x1, y1]`.
pub type Bounds = [f64; 4];

/// The views of a drawing.
pub struct Views {
    frames: Vec<Bounds>,
    /// Elements recorded or recognised as drawn in a view.
    owned: HashSet<Handle>,
}

impl Views {
    /// The views among `entities`, frames measured by `bounds` (in the
    /// caller's coordinates). A frame is a closed polyline on
    /// AL-PROFIELBALK, or one that returns to its start. In a command, what
    /// the drawing's dependency graph records counts too.
    pub fn new<'a>(entities: impl Iterator<Item = &'a EntityType>, bounds: impl Fn(&EntityType) -> Option<Bounds>) -> Views {
        let all: Vec<&EntityType> = entities.collect();
        let frames = all
            .iter()
            .filter(|e| matches!(e, EntityType::LwPolyline(l) if l.is_closed || is_ring(l)))
            .filter(|e| nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" && ln.object == "PROFIELBALK"))
            .filter_map(|e| bounds(e))
            .collect();
        let mut owned = crate::civiel::as_profiel::legacy_design_marks(&all);
        owned.extend(crate::civiel::graaf::read().iter().flat_map(|p| &p.gemaakt).filter_map(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from));
        Views { frames, owned }
    }

    /// Whether element `e`, with bounds `b`, belongs to a view.
    pub fn holds(&self, e: &EntityType, b: Option<&Bounds>) -> bool {
        is_profile_graphics(e)
            || self.owned.contains(&e.common().handle)
            || b.is_some_and(|b| self.frames.iter().any(|r| b[0] >= r[0] - 1e-6 && b[1] >= r[1] - 1e-6 && b[2] <= r[2] + 1e-6 && b[3] <= r[3] + 1e-6))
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
