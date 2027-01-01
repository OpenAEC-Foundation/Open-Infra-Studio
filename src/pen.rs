use ocs_plugin_api::host::codec::entities::EntityCommon;
use ocs_plugin_api::host::codec::{Color, Transparency};

pub(crate) struct Written {
    pub(crate) colour: String,
    pub(crate) weight: i16,
    pub(crate) transparency: String,
}

pub(crate) fn written(common: &EntityCommon) -> Written {
    Written {
        colour: match common.color {
            Color::ByLayer => "layer".into(),
            Color::ByBlock => "block".into(),
            Color::None => "none".into(),
            Color::Index(index) => index.to_string(),
            Color::Rgb { r, g, b } => format!("{r} {g} {b}"),
        },
        weight: common.line_weight.value(),
        transparency: match common.transparency {
            Transparency::ByLayer => "layer".into(),
            Transparency::ByBlock => "block".into(),
            Transparency::Explicit(amount) => amount.to_string(),
        },
    }
}
