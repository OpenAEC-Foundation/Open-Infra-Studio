use ocs_plugin_api::host::codec::entities::{AttributeEntity, EntityCommon};
use ocs_plugin_api::host::codec::types::Transform;
use ocs_plugin_api::host::codec::{EntityType, Vector3};
use ocs_plugin_api::host::ExtendedDataRecord;
use serde_json::{json, Map, Value};

use crate::geoexport::P3;
use crate::gis::site::Site;

pub const REST: &str = "rest";

const KIND: &str = "soort";
const CHANGES: &str = "vorm";
const WHOLE: &str = "geheel";
const ATTRIBUTES: &str = "tekstvelden";
const COMMON: &str = "algemeen";
const PROGRAMS: &str = "programmas";
const ANCHOR: &str = "anker";
const REPLACED: &str = "=";
const COMMON_FIELDS: [&str; 3] = ["transparency", "color_name", "invisible"];

#[derive(Clone, Debug)]
pub struct Frame {
    pub site: Site,
    pub unit_factor: f64,
}

impl Frame {
    pub fn marker(site: &Site, unit_factor: f64) -> Value {
        json!({"oorsprong": [site.origin_e, site.origin_n], "absoluut": site.absolute, "schaal": site.drawing_scale, "eenheden_per_meter": unit_factor})
    }

    pub fn read(marker: &Value) -> Option<Frame> {
        let v = &marker["tekening"];
        let unit_factor = v["eenheden_per_meter"].as_f64().filter(|f| *f > 0.0)?;
        let site = Site {
            crs: marker["crs"].as_str()?.to_string(),
            origin_e: v["oorsprong"][0].as_f64()?,
            origin_n: v["oorsprong"][1].as_f64()?,
            absolute: v["absoluut"].as_bool()?,
            drawing_scale: serde_json::from_value(v["schaal"].clone()).ok()?,
            ..Site::default()
        };
        Some(Frame { site, unit_factor })
    }

    pub fn units_per_crs_unit(&self) -> f64 {
        self.unit_factor * self.site.drawing_metres_per_unit()
    }
}

fn without_handles(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(without_handles),
        Value::Object(m) => {
            for (k, v) in m.iter_mut() {
                let key = k.to_ascii_lowercase();
                if key.ends_with("handle") || key.ends_with("handles") || key == "reactors" {
                    match v {
                        Value::Array(a) => a.clear(),
                        Value::Number(_) => *v = json!(0),
                        _ => {}
                    }
                } else if key == "is_associative" {
                    *v = json!(false);
                } else {
                    without_handles(v);
                }
            }
        }
        _ => {}
    }
}

fn parts(e: &EntityType) -> Option<(String, Value)> {
    let mut e = e.clone();
    *e.common_mut() = EntityCommon::default();
    if let EntityType::Insert(i) = &mut e {
        i.attributes.clear();
    }
    let Value::Object(tagged) = serde_json::to_value(&e).ok()? else { return None };
    let (kind, mut body) = tagged.into_iter().next()?;
    without_handles(&mut body);
    Some((kind, body))
}

fn changes(from: &Value, to: &Value, unit_factor: f64) -> Option<Value> {
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * unit_factor.max(1.0) + 8e-15 * a.abs().max(b.abs());
    let nested = |list: Map<String, Value>| (!list.is_empty()).then_some(Value::Object(list));
    match (from, to) {
        (Value::Number(a), Value::Number(b)) if a == b || (a.is_f64() && b.is_f64() && close(a.as_f64()?, b.as_f64()?)) => None,
        (Value::Object(a), Value::Object(b)) if a.len() == b.len() && a.keys().all(|k| b.contains_key(k)) => {
            nested(b.iter().filter_map(|(k, v)| Some((k.clone(), changes(&a[k], v, unit_factor)?))).collect())
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            nested(a.iter().zip(b).enumerate().filter_map(|(i, (a, b))| Some((i.to_string(), changes(a, b, unit_factor)?))).collect())
        }
        _ if from == to => None,
        (_, Value::Object(_)) => Some(json!({REPLACED: to})),
        _ => Some(to.clone()),
    }
}

fn change(value: &mut Value, patch: &Value) {
    let Value::Object(fields) = patch else {
        *value = patch.clone();
        return;
    };
    if let Some(whole) = fields.get(REPLACED) {
        *value = whole.clone();
        return;
    }
    for (k, patch) in fields {
        let place = match value {
            Value::Array(a) => k.parse::<usize>().ok().and_then(|i| a.get_mut(i)),
            Value::Object(m) => m.get_mut(k),
            _ => None,
        };
        if let Some(place) = place {
            change(place, patch);
        }
    }
}

fn empty_attribute() -> Option<Value> {
    let mut v = serde_json::to_value(AttributeEntity::new(String::new(), String::new())).ok()?;
    without_handles(&mut v);
    Some(v)
}

pub fn left_by(rebuilt: Option<&EntityType>, e: &EntityType, anchor: Option<P3>, unit_factor: f64) -> Option<Value> {
    let mut rest = Map::new();
    let (kind, body) = parts(e)?;
    let known = rebuilt.and_then(parts).filter(|(k, _)| *k == kind);
    match known {
        Some((_, mut from)) => {
            if matches!(e, EntityType::Point(_)) {
                from["location"] = body["location"].clone();
            }
            if let Some(v) = changes(&from, &body, unit_factor) {
                rest.insert(CHANGES.into(), v);
            }
        }
        None => {
            let mut body = body;
            if let Some(fields) = body.as_object_mut() {
                fields.remove("common");
            }
            rest.insert(WHOLE.into(), body);
        }
    }
    let c = e.common();
    let plain = serde_json::to_value(EntityCommon::default()).ok()?;
    let own = json!({"transparency": c.transparency, "color_name": c.color_name, "invisible": c.invisible});
    let common: Map<String, Value> = COMMON_FIELDS.iter().filter(|k| own[**k] != plain[**k]).map(|k| (k.to_string(), own[*k].clone())).collect();
    if !common.is_empty() {
        rest.insert(COMMON.into(), Value::Object(common));
    }
    let programs: Vec<&ExtendedDataRecord> = c.extended_data.records().iter().filter(|r| r.application_name != crate::bridge::XDATA_APP).collect();
    if !programs.is_empty() {
        let mut v = serde_json::to_value(programs).ok()?;
        without_handles(&mut v);
        rest.insert(PROGRAMS.into(), v);
    }
    if let EntityType::Insert(i) = e {
        if !i.attributes.is_empty() {
            let empty = empty_attribute()?;
            let list: Option<Vec<Value>> = i
                .attributes
                .iter()
                .map(|a| {
                    let mut v = serde_json::to_value(a).ok()?;
                    without_handles(&mut v);
                    Some(changes(&empty, &v, unit_factor).unwrap_or_else(|| json!({})))
                })
                .collect();
            rest.insert(ATTRIBUTES.into(), Value::Array(list?));
        }
    }
    if rest.is_empty() {
        return None;
    }
    rest.insert(KIND.into(), json!(kind));
    if let Some(p) = anchor {
        rest.insert(ANCHOR.into(), json!(p));
    }
    Some(Value::Object(rest))
}

pub fn anchor(rest: &Value) -> Option<P3> {
    let v = &rest[ANCHOR];
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
}

pub fn without_shape(rest: &mut Value, keep_sizes: bool) {
    if anchor(rest).is_some() {
        return;
    }
    let Some(rest) = rest.as_object_mut() else { return };
    rest.remove(WHOLE);
    if let Some(fields) = rest.get_mut(CHANGES).and_then(Value::as_object_mut) {
        let measured_in_another_plane = fields.contains_key("normal");
        let keep_sizes = keep_sizes && !measured_in_another_plane;
        fields.retain(|_, v| !v.is_object() && !v.is_array() && (keep_sizes || !v.is_f64()));
    }
}

pub fn holds_whole_shape(rest: &Value) -> bool {
    rest.get(WHOLE).is_some()
}

pub fn attributes(rest: &Value) -> Vec<AttributeEntity> {
    let Some(empty) = empty_attribute() else { return Vec::new() };
    rest[ATTRIBUTES]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|patch| {
            let mut v = empty.clone();
            change(&mut v, patch);
            serde_json::from_value(v).ok()
        })
        .collect()
}

pub fn shaped(rest: &Value, rebuilt: Option<EntityType>) -> Option<EntityType> {
    let kind = rest[KIND].as_str()?;
    let known = rebuilt.as_ref().and_then(parts).filter(|(k, _)| k == kind);
    let body = match (rest.get(WHOLE), known) {
        (Some(whole), _) => {
            let mut whole = whole.clone();
            whole["common"] = serde_json::to_value(EntityCommon::default()).ok()?;
            Some(whole)
        }
        (None, Some((_, mut body))) => rest.get(CHANGES).map(|patch| {
            change(&mut body, patch);
            body
        }),
        (None, None) => return rebuilt,
    };
    let mut e = match body {
        Some(body) => serde_json::from_value(json!({kind: body})).ok()?,
        None => rebuilt?,
    };
    if let EntityType::Insert(i) = &mut e {
        i.attributes = attributes(rest);
    }
    Some(e)
}

pub fn complete(rest: &Value, e: &mut EntityType) {
    let c = e.common_mut();
    let common = &rest[COMMON];
    if let Ok(v) = serde_json::from_value(common["transparency"].clone()) {
        c.transparency = v;
    }
    if let Some(name) = common["color_name"].as_str() {
        c.color_name = Some(name.to_string());
    }
    c.invisible |= common["invisible"] == true;
    for r in rest[PROGRAMS].as_array().into_iter().flatten() {
        if let Ok(record) = serde_json::from_value(r.clone()) {
            c.extended_data.add_record(record);
        }
    }
}

pub fn placing(from: Vector3, to: Vector3, scale: f64, turn: f64) -> Option<Transform> {
    let still = (scale - 1.0).abs() < 1e-12 && turn.abs() < 1e-12 && (to - from).length() <= 1e-8 * scale.max(1.0) + 8e-15 * from.length();
    (!still).then(|| {
        Transform::from_translation(-from)
            .then(&Transform::from_scale(scale))
            .then(&Transform::from_rotation(Vector3::UNIT_Z, turn))
            .then(&Transform::from_translation(to))
    })
}
