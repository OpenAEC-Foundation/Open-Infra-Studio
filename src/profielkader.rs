use ocs_plugin_api::host::codec::EntityType;

use crate::nlcs;

pub type Bounds = [f64; 4];

pub fn kind_of_label<'a>(value: impl Fn(&str) -> Option<&'a str>) -> Option<&'a str> {
    value("vingerafdruk").and(value("label"))
}

fn is_part_of_a_profile<'a>(value: impl Fn(&str) -> Option<&'a str>) -> bool {
    value("rol") == Some("profiel") || value("ontwerpprofiel").is_some() || matches!(kind_of_label(value), Some("pvi" | "hellingen"))
}

pub fn is_profile_data(data: &std::collections::BTreeMap<String, String>) -> bool {
    is_part_of_a_profile(|key| data.get(key).map(String::as_str))
}

pub fn is_profile_graphics(e: &EntityType) -> bool {
    is_part_of_a_profile(|key| crate::object_data::value(e, key))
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
