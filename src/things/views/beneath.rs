use std::collections::HashSet;

use ocs_plugin_api::host::codec::entities::ExtendedEntityData;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::DrawOrderPlacement;

use super::make_way::{is_drawn_with, is_paper_under_a_table};
use super::View;
use crate::{bridge, identity};

type Rect = [f64; 4];

const EVERYWHERE: Rect = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];

pub fn is_a_fill(e: &EntityType) -> bool {
    is_opaque(e) && identity::view_of(e).is_some_and(|(_, tag)| tag == View::Hatch.code())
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
    match e {
        EntityType::Viewport(_) => return None,
        EntityType::Ray(_) | EntityType::XLine(_) => return Some(EVERYWHERE),
        _ => {}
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
    (!work.is_empty()).then(|| (handles(fills), if ground.is_empty() { DrawOrderPlacement::Back } else { DrawOrderPlacement::Under(handles(work)) }))
}

pub fn lay_fills_beneath(new: &HashSet<Handle>, drawn: &CadDocument) {
    let Some((fills, placement)) = beneath_the_work(new, drawn) else { return };
    if let Err(why) = bridge::set_draw_order(fills, placement) {
        bridge::push_info(&crate::lang::tr_format!("Getekend, maar de vlakken liggen nog boven je eigen werk: {why}. Kies je eigen werk en typ DRAWORDER, Front.", "Drawn, but the fills still lie above your own work: {why}. Select your own work and type DRAWORDER, Front."));
        crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
    }
}

pub fn papers_stay_above_what_came_later() {
    let papers: Vec<EntityType> = crate::beside::sheets().iter().filter_map(|sheet| sheet.parts().ok()).flatten().filter(is_paper_under_a_table).collect();
    if papers.is_empty() {
        return;
    }
    let Some(drawn) = bridge::view_once_free() else { return };
    let covered_later = papers.iter().filter(|paper| {
        let area = covered(paper);
        drawn.model_space_entities().any(|e| e.common().handle > paper.common().handle && !is_drawn_with(e, paper) && covered(e).zip(area).is_some_and(|(there, area)| touch(there, area)))
    });
    let tables: Vec<Handle> = covered_later.flat_map(|paper| drawn.model_space_entities().filter(|e| is_drawn_with(e, paper)).map(|e| e.common().handle)).collect();
    if !tables.is_empty() {
        if let Err(why) = bridge::set_draw_order(tables, DrawOrderPlacement::Front) {
            crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
        }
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
