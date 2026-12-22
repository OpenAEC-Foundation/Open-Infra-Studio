use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value as Json;

use open_infra::datum::Datum;
use open_infra::sources::form::Form;
use open_infra::sources::meaning::{self, Geometry, Outcome, Thing};
use open_infra::things::record::{Elevation, Reason, Value};
use open_infra::things::kinds::Kinds;

fn read(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/forms").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn delivered(form_id: &str, kinds: &Kinds) -> Outcome {
    let form = Form::parse(&read(&format!("{form_id}.json")), kinds).unwrap();
    let features = serde_json::from_str::<Json>(&read(&format!("samples/{form_id}.json"))).unwrap()["features"].as_array().unwrap().clone();
    let layer = form.layers[0].name.clone();
    let outcome = meaning::objects(&form, &layer, kinds, &features).unwrap();
    assert!(outcome.refused.is_empty(), "{form_id}: {:?}", outcome.refused);
    let failures = meaning::check(&form, kinds, form.check.as_ref().unwrap(), &BTreeMap::from([(layer, outcome.clone())]));
    assert!(failures.is_empty(), "{form_id}: {failures:#?}");
    outcome
}

fn one<'a>(outcome: &'a Outcome, id: &str) -> &'a Thing {
    outcome.things.iter().find(|t| t.identifier.as_deref() == Some(id)).unwrap_or_else(|| panic!("{id} missing: {outcome:?}"))
}

fn metres(value: &Value) -> f64 {
    match value {
        Value::Number(value) => *value,
        other => panic!("expected a number, found {other:?}"),
    }
}

#[test]
fn step_one_sources_give_values_known_from_outside() {
    let kinds = Kinds::shipped().unwrap();

    let trees = delivered("lyon-trees", &kinds);
    let tree = one(&trees, "209181");
    assert_eq!(tree.kind, "tree@6");
    assert!((metres(&tree.properties["height"]) - 6.0).abs() < 1e-9);
    assert!((metres(&tree.properties["crown_diameter"]) - 3.0).abs() < 1e-9);
    assert!(matches!(tree.parts.as_slice(), [p] if matches!(p.geometry, Geometry::Point(_))));
    assert!((metres(&tree.properties["trunk_circumference"]) - 0.42).abs() < 1e-9);
    assert_eq!(one(&trees, "103091").properties["trunk_circumference"], Value::Unknown(Reason::OutOfRange), "no standing tree has a circumference of 0");
    let thin = one(&trees, "547546");
    assert!((metres(&thin.properties["height"]) - 15.0).abs() < 1e-9);
    assert_eq!(thin.properties["trunk_circumference"], Value::Unknown(Reason::Conflict), "a circumference of 2 cm cannot carry a tree of 15 m");
    assert!((metres(&one(&trees, "123279").properties["trunk_circumference"]) - 0.05).abs() < 1e-9, "a tapering stem of 5 cm can stand 8 m, so it is drawn as given");
    assert_eq!(one(&trees, "106128").properties["trunk_circumference"], Value::Unknown(Reason::OutOfRange), "a tree planted in 2023 and 3 m high has no girth of 250 cm");
    assert!((metres(&one(&trees, "69028").properties["trunk_circumference"]) - 1.84).abs() < 1e-9, "a plane of 18 m keeps its girth, though its planting date says 2025");
    assert!((metres(&one(&trees, "74943").properties["trunk_circumference"]) - 0.25).abs() < 1e-9, "a tree planted in 2023 with a girth of 25 cm keeps it");

    let buildings = delivered("invented-buildings", &kinds);
    let building = kinds.get("building").unwrap();
    let tall = one(&buildings, "900101");
    assert!((metres(&tall.properties["roof_height"]) - 125.60).abs() < 0.005, "412.06 ft is 125.60 m");
    assert_eq!(tall.properties["ground_level"], Value::Elevation(Elevation::new(53.0 * 0.3048, Some(Datum::known(5703)))));
    let Value::Elevation(roof) = tall.value(building, "roof_level") else { panic!("roof level") };
    assert!((roof.in_datum(Datum::known(5703)).unwrap() - (53.0 + 412.06) * 0.3048).abs() < 1e-9);
    assert_eq!(roof.without_reference(), None);
    let flat = one(&buildings, "900303");
    assert_eq!(flat.properties["roof_height"], Value::Unknown(Reason::Sentinel));
    assert!(matches!(flat.value(building, "roof_level"), Value::Unknown(_)), "a roof of 0 never gives a roof level");
    let rings: Vec<_> = one(&buildings, "900202").parts.iter().map(|p| match &p.geometry {
        Geometry::Ring(points) => (points.len(), p.hole_of),
        other => panic!("{other:?}"),
    }).collect();
    assert_eq!(rings, vec![(11, None), (6, Some(0))], "a building with a courtyard is one outer ring and one hole");

    let sewers = delivered("christchurch-wastewater-pipes", &kinds);
    let plastic = one(&sewers, "66030");
    assert!(matches!(plastic.properties["invert_start"], Value::Elevation(e) if (e.in_datum(Datum::known(7839)).unwrap() - 3.258).abs() < 0.0005));
    assert!((metres(&plastic.properties["diameter"]) - 0.150).abs() < 1e-9);
    assert!(plastic.properties.get("inside_diameter").is_none_or(|v| matches!(v, Value::Unknown(_))), "the bore of a relined pipe is not the old pipe's");
    assert_eq!(plastic.properties["flow"], Value::Term("gravity".into()));
    assert_eq!(one(&sewers, "73098").properties["flow"], Value::Term("pressure".into()), "a rising main is not drawn as a gravity sewer");
    assert_eq!(one(&sewers, "67098").properties["system"], Value::Unknown(Reason::Unmapped), "an overflow may not carry wastewater");
    let chambers = delivered("christchurch-wastewater-manholes", &kinds);
    assert!((metres(&one(&chambers, "13396").properties["depth"]) - 1.399).abs() < 0.0005);
    assert_eq!(one(&chambers, "42911").properties["outline"], Value::Term("rectangular".into()), "a rectangular chamber is not drawn round");

    let pipes = delivered("invented-sewer-pipes", &kinds);
    let both = one(&pipes, "P01036");
    assert_eq!(both.properties["invert_start"], Value::Unknown(Reason::Sentinel));
    assert_eq!(both.properties["invert_end"], Value::Unknown(Reason::Sentinel));
    let upstream = one(&pipes, "P01025");
    assert_eq!(upstream.properties["invert_start"], Value::Unknown(Reason::Sentinel), "-99.900000000000006 is the sentinel -99.9");
    assert_eq!(upstream.properties["invert_end"], Value::Unknown(Reason::Unproven), "the form names no evidence for the inverts' unit or datum");
}

#[test]
fn values_at_a_line_end_wait_for_the_form_to_prove_where_the_line_starts() {
    let kinds = Kinds::shipped().unwrap();
    let text = read("invented-sewer-pipes.json");
    let features = serde_json::from_str::<Json>(&read("samples/invented-sewer-pipes.json")).unwrap()["features"].as_array().unwrap().clone();
    let place = |form: &Form| meaning::objects(form, &form.layers[0].name, &kinds, &features).unwrap();
    let mut unsaid: Json = serde_json::from_str(&text).unwrap();
    unsaid["meaning"].as_object_mut().unwrap().remove("start");
    unsaid["meaning"]["evidence"].as_object_mut().unwrap().remove("start");
    let waiting = place(&Form::parse(&unsaid.to_string(), &kinds).unwrap());
    assert!(waiting.unproven.iter().any(|u| u == "start"), "{:?}", waiting.unproven);

    let drawn = place(&Form::parse(&text, &kinds).unwrap());
    let pipe = one(&drawn, "P01025");
    assert!(!drawn.unproven.iter().any(|u| u == "start"), "{:?}", drawn.unproven);

    let mut said: Json = serde_json::from_str(&text).unwrap();
    said["meaning"]["start"] = Json::from("last_vertex");
    said["meaning"]["evidence"]["start"] = serde_json::json!({"says": "Sewer Gravity Pipe", "at": "layer"});
    let turned = place(&Form::parse(&said.to_string(), &kinds).unwrap());
    let reversed = one(&turned, "P01025");
    let ends = |t: &Thing| match t.parts.as_slice() {
        [p] => match &p.geometry {
            Geometry::Line(v) => (v[0], v[v.len() - 1]),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    assert_eq!(ends(reversed), (ends(pipe).1, ends(pipe).0), "last_vertex makes the drawn end the start");
    assert!(!turned.unproven.iter().any(|u| u == "start"), "{:?}", turned.unproven);
}

#[test]
fn a_standard_egg_shaped_sewer_has_the_area_of_the_design_tables() {
    let kinds = Kinds::shipped().unwrap();
    let kind = kinds.get("sewer_pipe@3").unwrap();
    let supplied = |name: &str| match name {
        "pipe_shape" => Value::Term("egg".into()),
        "width" => Value::Number(0.6),
        "height" => Value::Number(0.9),
        _ => Value::Unknown(Reason::Absent),
    };
    let outline = kind.bore(&supplied).unwrap().outline();
    let area: f64 = outline.iter().zip(outline.iter().cycle().skip(1)).map(|(p, q)| (p[0] * q[1] - q[0] * p[1]) / 2.0).sum();
    let in_the_tables = 4.594 * 0.3 * 0.3;
    assert!((area / in_the_tables - 1.0).abs() < 0.005, "{area} m2, {in_the_tables} m2 in the tables");
}
