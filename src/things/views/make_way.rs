use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::{DrawOrderPlacement, ExtendedDataRecord, TableOperation, XDataValue};
use uuid::Uuid;

use crate::bridge;
use crate::quantity_table::corner;

const DRAWN_TOGETHER: &str = "OPENINFRA_BESIDE";

pub fn tie_together<'a>(parts: impl IntoIterator<Item = &'a mut EntityType>, name: &str) {
    let mut record = ExtendedDataRecord::new(DRAWN_TOGETHER);
    record.add_value(XDataValue::String(Uuid::new_v4().simple().to_string()));
    record.add_value(XDataValue::String(name.to_owned()));
    parts.into_iter().for_each(|e| e.common_mut().extended_data.upsert_record(record.clone()));
}

pub fn tie_of(e: &EntityType) -> Option<&str> {
    match e.common().extended_data.get_record(DRAWN_TOGETHER)?.values.as_slice() {
        [XDataValue::String(id), XDataValue::String(_)] => Some(id),
        _ => None,
    }
}

pub fn is_paper_under_a_table(e: &EntityType) -> bool {
    matches!(e, EntityType::Wipeout(_)) && tie_of(e).is_some()
}

pub fn is_drawn_with(e: &EntityType, other: &EntityType) -> bool {
    tie_of(e).is_some_and(|tie| Some(tie) == tie_of(other))
}

pub fn hold_as_a_group(drawn: &[EntityType], handles: &[Handle]) -> Result<(), String> {
    let Some(tie) = drawn.iter().find_map(tie_of) else { return Ok(()) };
    let members = drawn.iter().zip(handles).filter(|(e, _)| tie_of(e) == Some(tie)).map(|(_, handle)| *handle).collect();
    bridge::change_table(TableOperation::GroupCreate { name: format!("OI-{tie}"), members }).map(drop)
}

pub fn lie_where_it_lay(new: &[EntityType], former: &[EntityType]) {
    const MOVED: f64 = 1e-3;
    let stands_there = corner(new).zip(corner(former)).is_some_and(|(now, before)| (0..2).all(|i| (now[i] - before[i]).abs() < MOVED));
    let handles = |parts: &[EntityType]| parts.iter().map(|e| e.common().handle).collect::<Vec<_>>();
    if stands_there {
        if let Err(why) = bridge::set_draw_order(handles(new), DrawOrderPlacement::Above(handles(former))) {
            crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
        }
    }
}
