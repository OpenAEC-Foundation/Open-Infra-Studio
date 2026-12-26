use ocs_plugin_api::host::codec::EntityType;

use crate::nlcs;

pub type Bounds = [f64; 4];

const MARKS_OF_A_PROFILE: [(&str, &str); 3] = [("rol", "profiel"), ("label", "pvi"), ("label", "hellingen")];

pub fn is_profile_data(data: &std::collections::BTreeMap<String, String>) -> bool {
    MARKS_OF_A_PROFILE.iter().any(|(key, value)| data.get(*key).is_some_and(|v| v == value)) || data.contains_key("ontwerpprofiel")
}

pub fn is_profile_graphics(e: &EntityType) -> bool {
    e.common().extended_data.get_record(crate::bridge::XDATA_APP).is_some_and(|r| {
        r.values.iter().any(|v| matches!(v, ocs_plugin_api::host::XDataValue::String(s) if s.split_once('=').is_some_and(|field| field.0 == "ontwerpprofiel" || MARKS_OF_A_PROFILE.contains(&field))))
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
