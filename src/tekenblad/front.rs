use std::collections::HashMap;

use ocs_plugin_api::host::codec::entities::Viewport;
use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::HostSettingValue;

use crate::beside;
use crate::bridge;
use crate::gis::crs::XY;

pub struct Front {
    pub name: String,
    space: Handle,
    windows: Vec<Viewport>,
    layers: HashMap<String, Handle>,
}

pub fn front() -> Option<Front> {
    let Some(HostSettingValue::Text(name)) = bridge::variable("CTAB") else { return None };
    if name.eq_ignore_ascii_case("Model") {
        return None;
    }
    let viewports = bridge::query(serde_json::json!({ "type": "VIEWPORT", "layout": name })).ok()?;
    let space = viewports.first()?.common().owner_handle;
    let window = |e: EntityType| if let EntityType::Viewport(window) = e { Some(*window) } else { None };
    let windows: Vec<Viewport> = viewports.into_iter().filter_map(window).filter(|window| window.id != 1 && window.is_on() && window.height > 0.0 && window.view_height > 0.0).collect();
    let layers = match windows.iter().all(|window| window.frozen_layers.is_empty()) {
        true => HashMap::new(),
        false => bridge::snapshot().ok()?.layers.iter().map(|layer| (layer.name.to_uppercase(), layer.handle)).collect(),
    };
    Some(Front { name, space, windows, layers })
}

impl Front {
    pub fn shows(&self, e: &EntityType) -> bool {
        let Some([w, s, e_, n]) = beside::covered(e) else { return true };
        let layer = self.layers.get(&e.common().layer.to_uppercase());
        let sees = |window: &Viewport| {
            let [west, south, east, north] = corners_on_the_ground(window);
            let from_above = window.view_direction.x == 0.0 && window.view_direction.y == 0.0;
            !layer.is_some_and(|layer| window.frozen_layers.contains(layer)) && (!from_above || w <= east && e_ >= west && s <= north && n >= south)
        };
        e.common().owner_handle == self.space || self.windows.iter().any(sees)
    }
}

pub(super) fn corners_on_the_ground(window: &Viewport) -> [f64; 4] {
    let [x, y] = [window.width / 2.0, window.height / 2.0];
    let at = [[-x, -y], [x, -y], [x, y], [-x, y]].map(|[dx, dy]| ground_under(window, [window.center.x + dx, window.center.y + dy]));
    at.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |[w, s, e, n], [x, y]| [w.min(*x), s.min(*y), e.max(*x), n.max(*y)])
}

pub(super) fn ground_under(window: &Viewport, [x, y]: XY) -> XY {
    let k = window.view_height / window.height;
    let [dx, dy] = [(x - window.center.x) * k + window.view_center.x, (y - window.center.y) * k + window.view_center.y];
    let (sin, cos) = (-window.twist_angle).sin_cos();
    [window.view_target.x + dx * cos - dy * sin, window.view_target.y + dx * sin + dy * cos]
}
