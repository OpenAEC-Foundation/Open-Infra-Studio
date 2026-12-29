use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as Json};

use crate::gis::citygml::{Part, Rings, Whole, Wholes};
use crate::gis::cityjson;
use crate::lang::tr;

pub const CITY_FEATURE: &str = "CityJSONFeature";
pub const BODY: &str = "body";
pub const OF_THE_BODY: &str = "body.";
pub const LOWEST: &str = "body.lowest";
pub const HIGHEST: &str = "body.highest";
pub const CEILING: &str = "body.ceiling";
pub const VOLUME: &str = "body.volume";

pub const MEASURED: [&str; 4] = [LOWEST, HIGHEST, CEILING, VOLUME];

const ROLES: [(Part, &str); 5] = [(Part::Roof, "roof"), (Part::Wall, "wall"), (Part::Ground, "ground"), (Part::Ceiling, "ceiling"), (Part::Any, "other")];
const HARDLY_A_SQUARE_METRE: f64 = 1e-4;
const APART_BY_ROUNDING: f64 = 0.002;

pub fn is_city_xml(head: &str) -> bool {
    head.contains("citygml") && head.contains("CityModel")
}

pub fn is_city_json(head: &str) -> bool {
    head.contains("\"CityJSON\"") || head.contains("\"CityJSONFeature\"")
}

fn plan_area(ring: &[[f64; 3]]) -> f64 {
    let [x, y, _] = ring.first().copied().unwrap_or_default();
    (0..ring.len()).map(|i| (ring[i], ring[(i + 1) % ring.len()])).map(|(a, b)| (a[0] - x) * (b[1] - y) - (b[0] - x) * (a[1] - y)).sum::<f64>() / 2.0
}

fn lies_flat(rings: &&Rings) -> bool {
    rings.first().is_some_and(|outer| plan_area(outer).abs() > HARDLY_A_SQUARE_METRE)
}

fn closed(ring: &[[f64; 3]]) -> Json {
    ring.iter().chain(ring.first()).map(|p| json!(p)).collect()
}

fn of_role(whole: &Whole, role: Part) -> impl Iterator<Item = &Rings> {
    whole.surfaces.iter().filter(move |(part, _)| *part == role).map(|(_, rings)| rings)
}

fn outline(whole: &Whole) -> Json {
    let stated: Vec<&Rings> = whole.footprint.iter().filter(lies_flat).collect();
    let ground = || of_role(whole, Part::Ground).filter(lies_flat).collect::<Vec<_>>();
    let roof = || of_role(whole, Part::Roof).filter(lies_flat).collect::<Vec<_>>();
    let facing_down = || whole.surfaces.iter().map(|(_, rings)| rings).filter(lies_flat).filter(|rings| plan_area(&rings[0]) < 0.0).collect::<Vec<_>>();
    let found = [Some(stated), Some(ground()), Some(roof()), Some(facing_down())].into_iter().flatten().find(|rings| !rings.is_empty());
    found.map_or(Json::Null, |polygons| json!({"type": "MultiPolygon", "coordinates": polygons.iter().map(|rings| rings.iter().map(|r| closed(r)).collect::<Json>()).collect::<Json>()}))
}

fn volume(whole: &Whole) -> Option<f64> {
    let key = |p: [f64; 3]| p.map(|v| (v * 1000.0).round() as i64);
    let origin = *whole.surfaces.first()?.1.first()?.first()?;
    let from_origin = |p: [f64; 3]| [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
    let mut open: BTreeMap<([i64; 3], [i64; 3]), i32> = BTreeMap::new();
    let mut six_times = 0.0;
    for ring in whole.surfaces.iter().flat_map(|(_, rings)| rings) {
        for i in 0..ring.len() {
            let (a, b) = (key(ring[i]), key(ring[(i + 1) % ring.len()]));
            match a.cmp(&b) {
                std::cmp::Ordering::Less => *open.entry((a, b)).or_default() += 1,
                std::cmp::Ordering::Greater => *open.entry((b, a)).or_default() -= 1,
                std::cmp::Ordering::Equal => {}
            }
        }
        let a = from_origin(ring[0]);
        for pair in ring[1..].windows(2) {
            let (b, c) = (from_origin(pair[0]), from_origin(pair[1]));
            six_times += a[0] * (b[1] * c[2] - b[2] * c[1]) + a[1] * (b[2] * c[0] - b[0] * c[2]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
        }
    }
    let shut = open.values().all(|n| *n == 0);
    Some(six_times.abs() / 6.0).filter(|v| shut && *v > 0.0)
}

fn heights<'a>(rings: impl Iterator<Item = &'a Rings>) -> Option<[f64; 2]> {
    rings.flatten().flatten().map(|p| p[2]).filter(|z| z.is_finite()).fold(None, |known: Option<[f64; 2]>, z| {
        let [low, high] = known.unwrap_or([z, z]);
        Some([low.min(z), high.max(z)])
    })
}

fn told_of_surfaces(whole: &Whole) -> BTreeMap<String, BTreeSet<String>> {
    let mut told: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (part, attributes) in &whole.told_of_surfaces {
        let Some((_, role)) = ROLES.iter().find(|(of, _)| of == part) else { continue };
        for (name, value) in attributes.iter().filter(|(name, value)| *name != "type" && (value.is_string() || value.is_boolean())) {
            told.entry(format!("{role}.{name}")).or_default().insert(value.as_str().map_or_else(|| value.to_string(), str::to_owned));
        }
    }
    told
}

fn feature(whole: Whole) -> Json {
    let geometry = outline(&whole);
    let mut properties: Map<String, Json> = whole.attributes.clone();
    properties.extend(told_of_surfaces(&whole).into_iter().map(|(name, values)| (name, json!(values.into_iter().collect::<Vec<_>>().join(", ")))));
    let mut say = |name: &str, value: Option<f64>| {
        if let Some(value) = value {
            properties.insert(name.to_owned(), json!((value * 1e4).round() / 1e4));
        }
    };
    let all = heights(whole.surfaces.iter().map(|(_, rings)| rings));
    say(LOWEST, all.map(|[low, _]| low));
    say(HIGHEST, all.map(|[_, high]| high));
    say(CEILING, heights(of_role(&whole, Part::Ceiling)).map(|[low, _]| low));
    say(VOLUME, volume(&whole));
    let mut feature = json!({"type": "Feature", "id": whole.id, "properties": properties, "geometry": geometry});
    let body: Map<String, Json> = ROLES.iter().filter_map(|(part, role)| {
        let surfaces: Vec<Json> = of_role(&whole, *part).map(|rings| rings.iter().map(|r| closed(r)).collect()).collect();
        (!surfaces.is_empty()).then(|| ((*role).to_owned(), Json::Array(surfaces)))
    }).collect();
    if !body.is_empty() {
        feature[BODY] = Json::Object(body);
    }
    feature
}

fn agree(one: &Json, other: &Json) -> bool {
    match (one, other) {
        (Json::Array(one), Json::Array(other)) => one.len() == other.len() && one.iter().zip(other).all(|(one, other)| agree(one, other)),
        (Json::Object(one), Json::Object(other)) => one.len() == other.len() && one.iter().all(|(name, one)| other.get(name).is_some_and(|other| agree(one, other))),
        _ => one == other || one.as_f64().zip(other.as_f64()).is_some_and(|(one, other)| (one - other).abs() <= APART_BY_ROUNDING),
    }
}

pub fn is_the_same_but_for_rounding(one: &Json, other: &Json) -> bool {
    let supplied = |feature: &Json| feature["properties"].as_object().filter(|all| all.contains_key(LOWEST)).map(|all| all.iter().filter(|(name, _)| !MEASURED.contains(&name.as_str())).map(|(name, value)| (name.clone(), value.clone())).collect::<Map<_, _>>());
    one["id"] == other["id"] && supplied(one).is_some_and(|one| Some(one) == supplied(other)) && agree(&one["geometry"], &other["geometry"]) && agree(&one[BODY], &other[BODY])
}

pub fn crs_of_a_page(page: &Json) -> Option<&str> {
    (page["features"][0]["type"] == CITY_FEATURE).then(|| page["metadata"]["metadata"]["referenceSystem"].as_str().or(page["metadata"]["referenceSystem"].as_str()))?
}

pub fn of_a_page(page: &Json) -> Result<Vec<Json>, String> {
    let wholes = cityjson::wholes_of_a_page(page, &Json::Null)?;
    match wholes.unread {
        0 => Ok(features(wholes)),
        unread => Err(format!("CityJSON: {unread} {}", tr("objecten zijn niet leesbaar", "objects are not readable"))),
    }
}

pub fn features(wholes: Wholes) -> Vec<Json> {
    wholes.objects.into_iter().map(feature).collect()
}
