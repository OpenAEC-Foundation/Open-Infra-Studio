//! Length profiles and cross sections are views in their own frame
//! (AL-PROFIELBALK), not objects in the world. Their ground traces, axes
//! and design lines sit on the layers of the real objects, so whatever lies
//! in a view stays out of the map export, the quantities and IFC.

use ocs_plugin_api::host::codec::EntityType;

use crate::nlcs;

/// Bounds `[x0, y0, x1, y1]`.
pub type Bounds = [f64; 4];

/// The view frames of a drawing.
pub struct Views {
    frames: Vec<Bounds>,
    /// The project area, in the same coordinates as the frames.
    project: Option<Bounds>,
}

impl Views {
    /// The frames among `entities`, measured by `bounds` (in the caller's
    /// coordinates). A frame is a closed polyline on AL-PROFIELBALK, or one
    /// that returns to its start.
    pub fn new<'a>(entities: impl Iterator<Item = &'a EntityType>, bounds: impl Fn(&EntityType) -> Option<Bounds>, project: Option<Bounds>) -> Views {
        let frames = entities
            .filter(|e| matches!(e, EntityType::LwPolyline(l) if l.is_closed || is_ring(l)))
            .filter(|e| nlcs::parse_layer(&e.common().layer).is_ok_and(|ln| ln.group == "AL" && ln.object == "PROFIELBALK"))
            .filter_map(bounds)
            .collect();
        Views { frames, project }
    }

    /// Whether an element with bounds `b` belongs to a view: wholly inside a
    /// frame, or (no mesh) wholly outside the project area and near a frame,
    /// as a design line above the ground's height range or a PVI tick.
    /// Views lie beside the project area and hold no meshes.
    pub fn holds(&self, b: &Bounds, mesh: bool) -> bool {
        let within = self.frames.iter().any(|r| b[0] >= r[0] - 1e-6 && b[1] >= r[1] - 1e-6 && b[2] <= r[2] + 1e-6 && b[3] <= r[3] + 1e-6);
        let beside = |a: &Bounds| b[2] < a[0] || b[0] > a[2] || b[3] < a[1] || b[1] > a[3];
        let near = || {
            let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
            self.frames.iter().any(|r| {
                let (mx, my) = ((r[2] - r[0]) * 0.25, (r[3] - r[1]) * 0.25);
                c[0] >= r[0] - mx && c[0] <= r[2] + mx && c[1] >= r[1] - my && c[1] <= r[3] + my
            })
        };
        within || (!mesh && self.project.as_ref().is_some_and(beside) && near())
    }
}

fn is_ring(l: &ocs_plugin_api::host::codec::LwPolyline) -> bool {
    let (Some(a), Some(b)) = (l.vertices.first(), l.vertices.last()) else { return false };
    l.vertices.len() >= 4 && (a.location.x - b.location.x).abs() < 1e-9 && (a.location.y - b.location.y).abs() < 1e-9
}
