use std::collections::HashSet;

use ocs_plugin_api::host::codec::entities::ExtendedEntityData;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::DrawOrderPlacement;

use super::View;
use crate::{bridge, identity};

type Rect = [f64; 4];

pub fn is_a_fill(e: &EntityType) -> bool {
    matches!(e, EntityType::Hatch(_)) && identity::view_of(e).is_some_and(|(_, tag)| tag == View::Hatch.code())
}

pub fn is_opaque(e: &EntityType) -> bool {
    matches!(e, EntityType::Hatch(hatch) if hatch.is_solid)
}

fn is_imported(e: &EntityType) -> bool {
    crate::object_data::fields(e).next().is_some() || identity::stored_id(e).is_some()
}

fn is_ground(e: &EntityType) -> bool {
    match e {
        EntityType::RasterImage(_) | EntityType::Mesh(_) | EntityType::PolyfaceMesh(_) => true,
        EntityType::Extended(extended) => matches!(extended.data, ExtendedEntityData::PointCloudEx(_)),
        _ => is_a_fill(e) || is_opaque(e) && is_imported(e),
    }
}

fn covered(e: &EntityType) -> Option<Rect> {
    if matches!(e, EntityType::Viewport(_) | EntityType::Ray(_) | EntityType::XLine(_)) {
        return None;
    }
    let bounds = e.as_entity().bounding_box();
    let rect = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
    rect.iter().all(|v| v.is_finite()).then_some(rect)
}

fn around(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn touch(a: Rect, b: Rect) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

fn beneath_the_work(new: &HashSet<Handle>, drawn: &CadDocument) -> Option<(Vec<Handle>, DrawOrderPlacement)> {
    let fills: Vec<&EntityType> = drawn.entities().filter(|e| new.contains(&e.common().handle) && (is_a_fill(e) || is_opaque(e))).collect();
    let space = fills.first()?.common().owner_handle;
    let area = fills.iter().filter_map(|e| covered(e)).reduce(around)?;
    let standing = drawn.entities().filter(|e| !new.contains(&e.common().handle) && e.common().owner_handle == space && covered(e).is_some_and(|there| touch(there, area)));
    let (ground, work): (Vec<_>, Vec<_>) = standing.partition(|e| is_ground(e));
    let handles = |all: Vec<&EntityType>| all.iter().map(|e| e.common().handle).collect::<Vec<_>>();
    let placement = if ground.is_empty() { DrawOrderPlacement::Back } else { DrawOrderPlacement::Above(handles(ground)) };
    (!work.is_empty()).then(|| (handles(fills), placement))
}

pub fn lay_fills_beneath(new: &HashSet<Handle>, drawn: &CadDocument) {
    let Some((fills, placement)) = beneath_the_work(new, drawn) else { return };
    if let Err(why) = bridge::set_draw_order(fills, placement) {
        crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
    }
}

pub fn lay_written_fills_beneath<'a>(written: impl Iterator<Item = (&'a EntityType, Handle)>) {
    let fills: HashSet<Handle> = written.filter(|(e, _)| is_a_fill(e)).map(|(_, handle)| handle).collect();
    if fills.is_empty() {
        return;
    }
    if let Some(drawn) = bridge::view_once_free() {
        lay_fills_beneath(&fills, &drawn);
    }
}
