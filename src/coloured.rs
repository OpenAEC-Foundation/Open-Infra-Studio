use ocs_plugin_api::host::codec::{Color, EntityType};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};

pub const APP: &str = "OPENINFRA-COLOUR";

fn written(colour: Color) -> String {
    match colour {
        Color::ByLayer => "layer".into(),
        Color::ByBlock => "block".into(),
        Color::None => "none".into(),
        Color::Index(index) => index.to_string(),
        Color::Rgb { r, g, b } => format!("{r} {g} {b}"),
    }
}

fn read(told: &str) -> Option<Color> {
    Some(match told {
        "layer" => Color::ByLayer,
        "block" => Color::ByBlock,
        "none" => Color::None,
        _ => match told.split(' ').map(|part| part.parse().ok()).collect::<Option<Vec<u8>>>()?.as_slice() {
            [index] => Color::Index(*index),
            [r, g, b] => Color::Rgb { r: *r, g: *g, b: *b },
            _ => return None,
        },
    })
}

fn field(record: &ExtendedDataRecord, key: &str) -> Option<Color> {
    record.values.iter().find_map(|value| match value {
        XDataValue::String(pair) => pair.split_once('=').filter(|(k, _)| *k == key).and_then(|(_, told)| read(told)),
        _ => None,
    })
}

fn covered(e: &EntityType) -> Option<Color> {
    let record = e.common().extended_data.get_record(APP)?;
    (field(record, "shown")? == e.common().color).then(|| field(record, "own"))?
}

pub fn own(e: &EntityType) -> Color {
    covered(e).unwrap_or(e.common().color)
}

pub fn is_covered(e: &EntityType) -> bool {
    e.common().extended_data.get_record(APP).is_some_and(|record| field(record, "own").is_some())
}

pub fn shown(e: &EntityType) -> Option<Color> {
    covered(e).map(|_| e.common().color)
}

pub fn is_a_swatch(e: &EntityType) -> bool {
    e.common().extended_data.get_record(APP).is_some_and(|record| field(record, "swatch").is_some())
}

pub fn make_a_swatch(e: &mut EntityType, colour: Color) {
    let mut record = ExtendedDataRecord::new(APP);
    record.add_value(XDataValue::String(format!("swatch={}", written(colour))));
    let common = e.common_mut();
    common.color = colour;
    common.extended_data.upsert_record(record);
}

pub fn cover(e: &mut EntityType, shown: Color) {
    let own = own(e);
    let mut record = ExtendedDataRecord::new(APP);
    record.add_value(XDataValue::String(format!("own={}", written(own))));
    record.add_value(XDataValue::String(format!("shown={}", written(shown))));
    let common = e.common_mut();
    common.color = shown;
    common.extended_data.upsert_record(record);
}

pub fn uncover(e: &mut EntityType) {
    let own = own(e);
    let common = e.common_mut();
    common.color = own;
    common.extended_data.remove_record(APP);
}

pub fn give(e: &mut EntityType, own: Color) {
    match covered(e) {
        Some(_) => {
            let shown = e.common().color;
            e.common_mut().color = own;
            cover(e, shown);
        }
        None => e.common_mut().color = own,
    }
}
