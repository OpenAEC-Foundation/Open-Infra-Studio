use std::collections::HashMap;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::Value;

use super::citygml::{corners, theme_of, CityModel, CityObject, Part, Rings, Whole, Wholes};

#[derive(Deserialize, Default)]
struct Transform {
    scale: [f64; 3],
    translate: [f64; 3],
}

#[derive(Deserialize)]
struct Doc<'a> {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    transform: Option<Transform>,
    #[serde(default)]
    metadata: Option<Value>,
    #[serde(rename = "referenceSystem", default)]
    reference: Value,
    #[serde(default)]
    epsg: Value,
    #[serde(skip)]
    unread_reference: bool,
    #[serde(rename = "CityObjects", borrow)]
    objects: HashMap<String, &'a RawValue>,
    vertices: Vec<[f64; 3]>,
}

fn document(text: &str) -> serde_json::Result<Doc<'_>> {
    #[derive(Deserialize)]
    struct WithoutReference<'a> {
        #[serde(rename = "type")]
        kind: Option<String>,
        transform: Option<Transform>,
        metadata: Option<Value>,
        #[serde(rename = "CityObjects", borrow)]
        objects: HashMap<String, &'a RawValue>,
        vertices: Vec<[f64; 3]>,
    }
    serde_json::from_str(text).or_else(|error| {
        let WithoutReference { kind, transform, metadata, objects, vertices } = serde_json::from_str(text).map_err(|_| error)?;
        Ok(Doc { kind, transform, metadata, objects, vertices, reference: Value::Null, epsg: Value::Null, unread_reference: true })
    })
}

pub(crate) fn crs_of(text: &str) -> Result<super::files::Reference, super::files::Unresolved> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Header {
        metadata: Value,
        #[serde(rename = "referenceSystem")]
        reference: Option<String>,
        epsg: Value,
    }
    let mut reader = serde_json::Deserializer::from_str(text);
    let header = Header::deserialize(&mut reader).map_err(|_| super::files::Unresolved::named(None, None))?;
    system(&header.metadata, header.reference.as_deref(), &header.epsg)
}

fn system(metadata: &Value, reference: Option<&str>, epsg: &Value) -> Result<super::files::Reference, super::files::Unresolved> {
    if let Some(reference) = metadata.get("referenceSystem") {
        super::files::city_reference(reference.as_str().unwrap_or_default())
    } else if let Some(reference) = reference {
        super::files::city_reference(reference)
    } else if let Some(epsg) = metadata.get("epsg").or_else(|| (!epsg.is_null()).then_some(epsg)) {
        let number = epsg.as_str().map(str::to_owned).unwrap_or_else(|| epsg.to_string());
        super::files::city_reference(&format!("EPSG:{number}"))
    } else {
        Ok(Default::default())
    }
}

fn part_of(t: &str) -> Part {
    match t {
        "RoofSurface" => Part::Roof,
        "WallSurface" | "ClosureSurface" => Part::Wall,
        "OuterCeilingSurface" => Part::Ceiling,
        "GroundSurface" | "OuterFloorSurface" => Part::Ground,
        _ => Part::Any,
    }
}

fn lod_rank(g: &Value) -> f64 {
    match &g["lod"] {
        Value::String(s) => s.parse().unwrap_or(0.0),
        v => v.as_f64().unwrap_or(0.0),
    }
}

fn year(a: &Value) -> Option<i64> {
    ["yearOfConstruction", "oorspronkelijkbouwjaar", "bouwjaar", "construction_year"].iter().find_map(|k| match &a[*k] {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.get(..4).and_then(|y| y.parse().ok()),
        _ => None,
    })
}

fn height(a: &Value) -> Option<f64> {
    let bag3d_height = |roof: &str, ground: &str| Some(a[roof].as_f64()? - a[ground].as_f64()?);
    a["measuredHeight"].as_f64().or_else(|| bag3d_height("b3_z_dak_70p", "b3_z_maaiveld")).or_else(|| bag3d_height("b3_h_dak_70p", "b3_h_maaiveld"))
}

fn shapes(o: &Value) -> impl Iterator<Item = &Value> {
    o["geometry"].as_array().into_iter().flatten().filter(|g| matches!(g["type"].as_str(), Some("MultiSurface" | "CompositeSurface" | "Solid" | "MultiSolid" | "CompositeSolid")))
}

fn surfaces_of(id: &str, g: &Value, verts: &[[f64; 3]]) -> Result<Vec<(Part, Rings)>, String> {
    let sem: Vec<Part> = g["semantics"]["surfaces"].as_array().into_iter().flatten().map(|s| part_of(s["type"].as_str().unwrap_or(""))).collect();
    let invalid = || crate::lang::tr_format!("CityJSON: object {id}: ongeldige geometrie of vertexindex", "CityJSON: object {id}: invalid geometry or vertex index");
    fn array(v: &Value) -> Result<&Vec<Value>, String> {
        v.as_array().ok_or_else(|| crate::lang::tr("CityJSON: geometrie-array verwacht", "CityJSON: geometry array expected").into())
    }
    let ring = |r: &Value| -> Result<Vec<[f64; 3]>, String> {
        let points = array(r)?.iter().map(|i| {
            i.as_u64().and_then(|i| usize::try_from(i).ok()).and_then(|i| verts.get(i).copied())
                .filter(|p| p.iter().all(|v| v.is_finite())).ok_or_else(invalid)
        }).collect::<Result<Vec<_>, _>>()?;
        if points.len() < 3 { return Err(invalid()); }
        Ok(corners(points))
    };
    let mut surfaces = Vec::new();
    let mut push = |s: &Value, v: &Value| -> Result<(), String> {
        let rings = array(s)?.iter().map(ring).collect::<Result<Vec<_>, _>>()?;
        let Some(outer) = rings.first() else { return Err(invalid()) };
        if outer.len() < 3 { return Ok(()); }
        let rings: Rings = rings.into_iter().filter(|ring| ring.len() >= 3).collect();
        surfaces.push((v.as_u64().and_then(|i| sem.get(i as usize).copied()).unwrap_or(Part::Any), rings));
        Ok(())
    };
    let b = &g["boundaries"];
    let vals = &g["semantics"]["values"];
    match g["type"].as_str().unwrap_or("") {
        "MultiSurface" | "CompositeSurface" => {
            for (i, s) in array(b)?.iter().enumerate() {
                push(s, &vals[i])?;
            }
        }
        "Solid" => {
            for (h, shell) in array(b)?.iter().enumerate() {
                for (i, s) in array(shell)?.iter().enumerate() {
                    push(s, &vals[h][i])?;
                }
            }
        }
        _ => {
            for (k, solid) in array(b)?.iter().enumerate() {
                for (h, shell) in array(solid)?.iter().enumerate() {
                    for (i, s) in array(shell)?.iter().enumerate() {
                        push(s, &vals[k][h][i])?;
                    }
                }
            }
        }
    }
    Ok(surfaces)
}

fn convert(id: &str, o: &Value, parent: Option<&Value>, verts: &[[f64; 3]]) -> Result<Option<CityObject>, String> {
    let class = o["type"].as_str().unwrap_or("").trim_start_matches('+').to_string();
    let top = shapes(o).map(lod_rank).fold(f64::MIN, f64::max);
    let Some(g) = shapes(o).find(|g| lod_rank(g) == top) else { return Ok(None) };
    let surfaces = surfaces_of(id, g, verts)?;
    if surfaces.is_empty() {
        return Ok(None);
    }
    let own = &o["attributes"];
    let pick = |f: &dyn Fn(&Value) -> Option<i64>| f(own).or_else(|| parent.and_then(|p| f(&p["attributes"])));
    let ident = own["identificatie"].as_str().or_else(|| parent.and_then(|p| p["attributes"]["identificatie"].as_str())).unwrap_or(id).to_string();
    let look = ["function", "class", "usage", "bgt_fysiekvoorkomen", "plus_fysiekvoorkomen"]
        .iter()
        .filter_map(|k| own[*k].as_str())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    Ok(Some(CityObject {
        theme: theme_of(&class),
        year: pick(&year),
        height: height(own).or_else(|| parent.and_then(|p| height(&p["attributes"]))),
        height_unit: None,
        id: ident,
        look,
        class,
        surfaces,
        flat: false,
    }))
}

fn apply(t: &Option<Transform>, v: &mut [[f64; 3]]) {
    for p in v.iter_mut() {
        for k in 0..3 {
            if let Some(t) = t {
                p[k] = p[k] * t.scale[k] + t.translate[k];
            }
        }
    }
}

struct Member<'a> {
    id: &'a str,
    body: bool,
}

fn families<'a>(doc: &'a Doc<'_>, out: &mut Wholes) -> Vec<Vec<Member<'a>>> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Links {
        #[serde(rename = "type")]
        kind: String,
        parents: Option<Vec<String>>,
        children: Option<Vec<String>>,
    }
    let mut ids: Vec<_> = doc.objects.keys().map(String::as_str).collect();
    ids.sort_unstable();
    let links = crate::parallel::map(&ids, |id| serde_json::from_str::<Links>(doc.objects[*id].get()).unwrap_or_default());
    let mut children = vec![Vec::new(); ids.len()];
    let mut has_parent = vec![false; ids.len()];
    let index: HashMap<_, _> = ids.iter().copied().enumerate().map(|(i, id)| (id, i)).collect();
    let mut connect = |parent: usize, child: usize| {
        if links[parent].kind != "CityObjectGroup" && links[child].kind != "CityObjectGroup" {
            children[parent].push(child);
            has_parent[child] = true;
        }
    };
    for (i, links) in links.iter().enumerate() {
        for &child in links.children.iter().flatten().filter_map(|id| index.get(id.as_str())) {
            connect(i, child);
        }
    }
    for (i, links) in links.iter().enumerate() {
        for &parent in links.parents.iter().flatten().filter_map(|id| index.get(id.as_str())) {
            connect(parent, i);
        }
    }
    let roots = (0..ids.len()).filter(|&i| !has_parent[i]);
    let mut seen = vec![false; ids.len()];
    let mut families = Vec::new();
    for root in roots.chain(0..ids.len()) {
        if seen[root] { continue; }
        let building = matches!(links[root].kind.as_str(), "Building" | "BuildingPart");
        let mut pending = vec![root];
        let mut members = Vec::new();
        while let Some(i) = pending.pop() {
            if std::mem::replace(&mut seen[i], true) { continue; }
            if matches!(links[i].kind.as_str(), "BuildingRoom" | "BuildingFurniture") {
                out.interior(&links[i].kind, ids[i]);
            } else {
                let body = !building || matches!(links[i].kind.as_str(), "Building" | "BuildingPart" | "");
                members.push(Member { id: ids[i], body });
            }
            pending.extend(children[i].iter().rev().copied());
        }
        if !members.is_empty() { families.push(members); }
    }
    families
}

fn read_wholes(doc: &Doc, out: &mut Wholes, unread: &mut Vec<String>) {
    let groups = families(doc, out);
    let results = crate::parallel::map(&groups, |group| {
        let mut failed = Vec::new();
        let mut members = Vec::with_capacity(group.len());
        for member in group {
            match serde_json::from_str::<Value>(doc.objects[member.id].get()) {
                Ok(value) if value.is_object() => members.push((member, value)),
                _ if member.body => return (None, vec![group[0].id.to_owned()]),
                _ => failed.push(member.id.to_owned()),
            }
        }
        let (first, root) = &mut members[0];
        if root["type"] == "CityObjectGroup" && shapes(root).next().is_none() { return (None, failed); }
        let theme = match root["type"].as_str() {
            Some("BuildingInstallation" | "BuildingConstructiveElement")
                if root["parents"].as_array().is_some_and(|parents| !parents.is_empty()) => Some(super::citygml::Theme::Building),
            kind => kind.map(theme_of),
        };
        let mut found = Whole { id: first.id.into(), theme, ..Whole::default() };
        if let Some(Value::Object(attributes)) = root.get_mut("attributes").map(Value::take) {
            found.attributes = attributes;
        }
        let best = |o: &Value| shapes(o).map(lod_rank).fold(0.0, f64::max);
        let root = best(&members[0].1);
        let highest_part = members[1..].iter().filter(|(m, _)| m.body).map(|(_, o)| best(o)).fold(0.0, f64::max);
        for (i, (member, object)) in members.iter().enumerate() {
            let use_surfaces = if i == 0 { root >= highest_part } else { !member.body || highest_part >= root };
            let level = best(object);
            let selected = shapes(object).filter(|g| lod_rank(g) < 1.0 || use_surfaces && lod_rank(g) == level);
            let shapes = selected.map(|g| surfaces_of(member.id, g, &doc.vertices).map(|faces| (g, faces))).collect::<Result<Vec<_>, _>>();
            let Ok(shapes) = shapes else {
                if member.body { return (None, vec![found.id]); }
                failed.push(member.id.into());
                continue;
            };
            for (g, surfaces) in shapes {
                if lod_rank(g) < 1.0 {
                    found.footprint.extend(surfaces.into_iter().map(|(_, rings)| rings));
                } else {
                    found.surfaces.extend(surfaces);
                    let told = g["semantics"]["surfaces"].as_array().into_iter().flatten().filter_map(Value::as_object);
                    found.told_of_surfaces.extend(told.map(|told| (part_of(told.get("type").and_then(Value::as_str).unwrap_or_default()), told.clone())));
                }
            }
        }
        (Some(found), failed)
    });
    for (found, failed) in results {
        out.objects.extend(found);
        out.unread += failed.len();
        unread.extend(failed);
    }
}

fn read_feature(text: &str, transform: &Option<Transform>, out: &mut Wholes, unread: &mut Vec<String>) {
    match document(text) {
        Ok(mut doc) => {
            apply(transform, &mut doc.vertices);
            read_wholes(&doc, out, unread);
        }
        Err(_) => out.unread += 1,
    }
}

pub fn wholes_of_a_page(page: &Value, header: &Value) -> Result<Wholes, String> {
    let mut out = Wholes::default();
    let placed = [&page["metadata"], page, &header["metadata"], header].into_iter().map(|at| &at["transform"]).find(|t| t.is_object());
    let transform: Option<Transform> = placed.map(|t| serde_json::from_value(t.clone())).transpose().map_err(|e| format!("CityJSON: {e}"))?;
    for feature in page["features"].as_array().into_iter().flatten() {
        read_feature(&feature.to_string(), &transform, &mut out, &mut Vec::new());
    }
    Ok(out)
}

pub fn wholes(text: &str) -> Result<Wholes, String> {
    file(text, &mut Vec::new()).map(|(model, _)| model)
}

type Reference = Result<super::files::Reference, super::files::Unresolved>;

pub(crate) fn file(text: &str, unread: &mut Vec<String>) -> Result<(Wholes, Reference), String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next();
    let header: Option<Value> = first.filter(|_| lines.clone().next().is_some()).and_then(|line| serde_json::from_str(line).ok());
    if let Some(header) = header.filter(|h| h["type"] == "CityJSON") {
        let placed = [&header["metadata"], &header].into_iter().map(|at| &at["transform"]).find(|t| t.is_object());
        let transform = placed.map(|t| serde_json::from_value(t.clone())).transpose().map_err(|e| format!("CityJSON: {e}"))?;
        let mut model = Wholes::default();
        for line in lines { read_feature(line, &transform, &mut model, unread); }
        return Ok((model, crs_of(text)));
    }
    let mut doc = document(text).map_err(|e| format!("CityJSON: {e}"))?;
    let transform = doc.transform.take();
    apply(&transform, &mut doc.vertices);
    let mut out = Wholes::default();
    read_wholes(&doc, &mut out, unread);
    let reference = match &doc.reference {
        Value::String(_) | Value::Null if !doc.unread_reference => system(doc.metadata.as_ref().unwrap_or(&Value::Null), doc.reference.as_str(), &doc.epsg),
        _ => Err(super::files::Unresolved::named(None, None)),
    };
    Ok((out, reference))
}

fn read_objects(doc: &Doc, model: &mut CityModel, line: Option<usize>, keep: &dyn Fn(&CityObject) -> bool, progress: &dyn Fn(String)) {
    let at = line.map(|n| crate::lang::tr_format!("regel {n}: ", "line {n}: ")).unwrap_or_default();
    for (n, (id, raw)) in doc.objects.iter().enumerate() {
        if n % 5000 == 0 && n > 0 { progress(crate::lang::tr_format!("CityJSON: {n} van {} objecten…", "CityJSON: {n} of {} objects…", doc.objects.len())); }
        let parsed = (|| -> Result<Option<CityObject>, String> {
            let o: Value = serde_json::from_str(raw.get()).map_err(|e| crate::lang::tr_format!("onleesbaar object: {e}", "unreadable object: {e}"))?;
            if o["children"].as_array().is_some_and(|c| !c.is_empty()) { return Ok(None); }
            let parent: Option<Value> = o["parents"].get(0).and_then(Value::as_str).and_then(|p| doc.objects.get(p)).and_then(|r| serde_json::from_str(r.get()).ok());
            convert(id, &o, parent.as_ref(), &doc.vertices)
        })();
        match parsed {
            Ok(Some(obj)) => {
                model.seen += 1;
                if keep(&obj) { model.objects.push(obj); }
            }
            Ok(None) => {}
            Err(error) => model.warnings.push(crate::lang::tr_format!("CityJSON: {at}object {id} overgeslagen: {error}", "CityJSON: {at}object {id} skipped: {error}")),
        }
    }
}

pub fn parse_with(text: &str, keep: &dyn Fn(&CityObject) -> bool, progress: &dyn Fn(String)) -> Result<CityModel, String> {
    let crs = crs_of(text).map_err(|said| super::files::unread_warning("CityJSON", &said))?;
    parse_in(text, crs, keep, progress)
}

pub(super) fn parse_in(text: &str, reference: super::files::Reference, keep: &dyn Fn(&CityObject) -> bool, progress: &dyn Fn(String)) -> Result<CityModel, String> {
    let mut model = CityModel { crs: reference.code, height_system: reference.height, ..Default::default() };
    let mut lines = text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty());
    let (header_line, first) = lines.next().ok_or(crate::lang::tr("CityJSON: leeg bestand", "CityJSON: empty file"))?;
    let header = lines.clone().next().and_then(|_| serde_json::from_str::<Value>(first).ok());
    if let Some(header) = header.filter(|h| h["type"] == "CityJSON") {
        let t: Option<Transform> = serde_json::from_value(header["transform"].clone()).map_err(|e| crate::lang::tr_format!("CityJSON: regel {}: transformatie: {e}", "CityJSON: line {}: transform: {e}", header_line + 1))?;
        for (n, (line_index, line)) in lines.enumerate() {
            let line_number = line_index + 1;
            if n % 5000 == 0 && n > 0 {
                progress(crate::lang::tr_format!("CityJSON: {n} objecten gelezen…", "CityJSON: {n} objects read…"));
            }
            let mut f = match document(line) {
                Ok(doc) => doc,
                Err(error) => { model.warnings.push(crate::lang::tr_format!("CityJSON: regel {line_number} overgeslagen: {error}", "CityJSON: line {line_number} skipped: {error}")); continue; }
            };
            if f.kind.as_deref() != Some("CityJSONFeature") {
                model.warnings.push(crate::lang::tr_format!("CityJSON: regel {line_number} overgeslagen: CityJSONFeature verwacht", "CityJSON: line {line_number} skipped: CityJSONFeature expected"));
                continue;
            }
            apply(&t, &mut f.vertices);
            read_objects(&f, &mut model, Some(line_number), keep, progress);
        }
    } else {
        progress(crate::lang::tr("CityJSON ontleden…", "Reading the CityJSON…").into());
        let t0 = std::time::Instant::now();
        let mut doc = document(text).map_err(|e| format!("CityJSON: {e}"))?;
        if std::env::var_os("CITY_TIMING").is_some() {
            eprintln!("doc {:.2} s", t0.elapsed().as_secs_f64());
        }
        let t = match doc.transform.take() {
            Some(t) => Some(t),
            None => serde_json::from_value(doc.metadata.as_ref().map(|m| m["transform"].clone()).unwrap_or(Value::Null)).map_err(|e| crate::lang::tr_format!("CityJSON: transformatie: {e}", "CityJSON: transform: {e}"))?,
        };
        apply(&t, &mut doc.vertices);
        read_objects(&doc, &mut model, None, keep, progress);
    }
    if model.seen == 0 {
        let mut e = crate::lang::tr("CityJSON: geen stadsobjecten met geometrie gevonden", "CityJSON: no city objects with geometry found").to_string();
        for w in &model.warnings {
            e.push(' ');
            e.push_str(w);
        }
        return Err(e);
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gis::citygml::Theme;

    const BUILDING: &str = include_str!("../../tests/fixtures/cityjson/building.city.json");
    const SEQUENCE: &str = include_str!("../../tests/fixtures/cityjson/building.city.jsonl");

    #[test]
    fn a_building_shows_the_installation_on_its_part() {
        use crate::sources::city;
        use crate::things::{body, kinds::Kinds, record::{Reason, Status, Value as Property}, views::{Looks, plan::Placed}};
        use uuid::Uuid;

        let text = r#"{"type":"CityJSON","CityObjects":{
            "district":{"type":"CityObjectGroup","children":["house","annex"]},
            "annex":{"type":"Building","geometry":[{"type":"MultiSurface","lod":"2","boundaries":[[[8,9,10]]]}]},
            "house":{"type":"Building","children":["wing"]},
            "wing":{"type":"BuildingPart","parents":["house"],"children":["stack"],
                "geometry":[{"type":"MultiSurface","lod":"2","boundaries":[[[0,1,2,3]]]}]},
            "stack":{"type":"BuildingInstallation","parents":["wing"],
                "geometry":[{"type":"MultiSurface","lod":"2","boundaries":[[[4,5,6,7]]]}]}
        },"vertices":[[0,0,7],[10,0,7],[10,8,7],[0,8,7],[2,2,10],[4,2,10],[4,4,10],[2,4,10],[20,0,4],[25,0,4],[20,5,4]]}"#;
        let features = city::features(wholes(text).unwrap(), city::Axes { crs: Some("EPSG:28992"), north_first: false });
        assert_eq!(features.len(), 2);
        assert_eq!(features[0]["id"], "annex");
        assert_eq!(features[1]["id"], "house");
        let body = body::Body::read(&features[1][city::BODY], 1.0, None).unwrap();
        let outline = Placed::Areas(vec![vec![vec![[0., 0.], [10., 0.], [10., 8.], [0., 8.]]]]);
        let kinds = Kinds::shipped().unwrap();
        let looks = Looks::new(crate::localisation::Region::Netherlands, 500., 1.);
        let drawn = body.views(kinds.get("building@3").unwrap(), &looks, Uuid::new_v4(), Uuid::new_v4(), Status::Existing, &outline, &|_| Property::Unknown(Reason::Absent));
        let triangles = drawn.iter().flat_map(|d| body::triangles(&d.entity)).collect::<Vec<_>>();
        assert_eq!(triangles.len(), 4);
        for height in [7., 10.] {
            assert_eq!(triangles.iter().filter(|face| face.iter().all(|p| p[2] == height)).count(), 2);
        }
    }

    #[test]
    fn fixture_and_file_route_preserve_crs_transform_and_filter() {
        for text in [BUILDING, SEQUENCE] {
            let model = parse_with(text, &|_| true, &|_| {}).unwrap();
            assert_eq!(model.crs.as_deref(), Some("EPSG:2056"));
            assert_eq!((model.seen, model.objects.len()), (1, 1));
            assert_eq!(model.objects[0].surfaces[0].1[0][2], [2600010.0, 1200010.0, 5.0]);
            let filtered = parse_with(text, &|_| false, &|_| {}).unwrap();
            assert_eq!((filtered.seen, filtered.objects.len()), (1, 0));
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cityjson/building.city.jsonl");
        let model = super::super::citygml::read_file(&path, &|crs| {
            assert_eq!(crs, Ok(Some("EPSG:2056")));
            Ok(Box::new(|_| true))
        }, &|_| {}).unwrap();
        assert_eq!(model.objects.len(), 1);
    }

    #[test]
    fn sequence_reports_broken_lines_and_keeps_valid_features() {
        for line in ["{", "not-json", "null", r#"{"type":"Other"}"#] {
            let data = parse_with(&format!("{SEQUENCE}{line}\n"), &|_| true, &|_| {}).unwrap();
            assert_eq!((data.seen, data.objects.len()), (1, 1));
            assert_eq!(data.warnings.len(), 1);
            assert!(data.warnings[0].contains(crate::lang::tr("regel 3", "line 3")), "{}", data.warnings[0]);
        }
    }

    #[test]
    fn sequence_rejects_missing_or_invalid_vertex_arrays() {
        let rows: Vec<Value> = SEQUENCE.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let valid = parse_with(SEQUENCE, &|_| true, &|_| {}).unwrap();
        assert_eq!((valid.seen, valid.objects.len()), (1, 1));
        for vertices in [None, Some("null"), Some("[]"), Some("[[0,0]]"), Some("[[0,0,0],[1,0,0],[1,1,0],[0,1,\"bad\"]]")] {
            let mut bad = rows[1].clone();
            bad["id"] = Value::String("broken".into());
            let objects = bad["CityObjects"].as_object_mut().unwrap();
            let object = objects.remove("building").unwrap();
            objects.insert("broken".into(), object);
            match vertices {
                Some(vertices) => bad["vertices"] = serde_json::from_str(vertices).unwrap(),
                None => { bad.as_object_mut().unwrap().remove("vertices"); }
            }
            let text = format!("{}\n{}\n{bad}\n", rows[0], rows[1]);
            let data = parse_with(&text, &|_| true, &|_| {}).unwrap();
            assert_eq!((data.seen, data.objects.len()), (1, 1), "{vertices:?}");
            assert_eq!(data.warnings.len(), 1);
            assert!(data.warnings[0].contains(crate::lang::tr("regel 3", "line 3")));
        }
    }

    #[test]
    fn null_optional_attributes_and_semantic_values_preserve_geometry() {
        let unknown = |doc: &mut Value| {
            let object = &mut doc["CityObjects"]["building"];
            object["attributes"] = serde_json::json!({"measuredHeight": null, "yearOfConstruction": null});
            object["geometry"][0]["semantics"] = serde_json::json!({"surfaces": [{"type":"RoofSurface"}], "values": [null]});
        };
        let mut doc: Value = serde_json::from_str(BUILDING).unwrap();
        unknown(&mut doc);
        let mut rows: Vec<Value> = SEQUENCE.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        unknown(&mut rows[1]);
        for text in [doc.to_string(), rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")] {
            let model = parse_with(&text, &|_| true, &|_| {}).unwrap();
            assert_eq!((model.seen, model.objects.len()), (1, 1));
            let object = &model.objects[0];
            assert_eq!((object.height, object.year), (None, None));
            assert_eq!(object.surfaces[0].0, Part::Any);
            assert_eq!(object.surfaces[0].1[0][2], [2600010.0, 1200010.0, 5.0]);
        }
    }

    #[test]
    fn rejects_invalid_transforms_and_overflow_in_documents_and_sequences() {
        for text in [BUILDING, SEQUENCE] {
            for scale in ["null", "[1,1]", "[1,1,\"bad\"]", "[1e308,1,1]"] {
                let bad = if text == BUILDING {
                    let mut doc: Value = serde_json::from_str(text).unwrap();
                    doc["transform"]["scale"] = serde_json::from_str(scale).unwrap();
                    doc.to_string()
                } else {
                    let mut rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
                    rows[0]["transform"]["scale"] = serde_json::from_str(scale).unwrap();
                    rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
                };
                assert!(parse_with(&bad, &|_| true, &|_| {}).is_err(), "{scale}");
            }
        }
    }

    #[test]
    fn empty_missing_and_truncated_input_return_errors() {
        for text in ["", "  \n", "{}", r#"{"type":"CityJSON","CityObjects":{},"vertices":[]}"#, "{\"vertices\":"] {
            assert!(parse_with(text, &|_| true, &|_| {}).unwrap_err().starts_with("CityJSON:"));
        }
        let large = BUILDING.replace("1000", "1e100");
        let model = parse_with(&large, &|_| true, &|_| {}).unwrap();
        assert!(model.objects[0].surfaces[0].1[0].iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn rejects_invalid_indices_without_shortening_or_replacing_rings() {
        for boundaries in ["[[[0,1,2,999]]]", "[[[0,1,2,-1]]]", "[[[0,1,2,18446744073709551615]]]", "[[[0,1,2,\"bad\"]]]", "[[[0,1]]]", "[[[999,998,997],[0,1,2]]]"] {
            for text in [BUILDING, SEQUENCE] {
                let bad = if text == BUILDING {
                    let mut doc: Value = serde_json::from_str(text).unwrap();
                    doc["CityObjects"]["building"]["geometry"][0]["boundaries"] = serde_json::from_str(boundaries).unwrap();
                    doc.to_string()
                } else {
                    let mut rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
                    rows[1]["CityObjects"]["building"]["geometry"][0]["boundaries"] = serde_json::from_str(boundaries).unwrap();
                    rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
                };
                assert!(parse_with(&bad, &|_| true, &|_| {}).is_err(), "{boundaries}");
            }
        }
    }

    #[test]
    fn sequence_error_reports_physical_line_including_blank_lines() {
        let bad = format!("\n{SEQUENCE}\n{{");
        let data = parse_with(&bad, &|_| true, &|_| {}).unwrap();
        assert_eq!(data.objects.len(), 1);
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains(crate::lang::tr("regel 5", "line 5")));
    }

    #[test]
    fn a_bad_cityjson_object_does_not_discard_the_valid_building() {
        let mut doc: Value = serde_json::from_str(BUILDING).unwrap();
        let mut bad = doc["CityObjects"]["building"].clone();
        bad["geometry"][0]["boundaries"] = serde_json::json!([[[0, 1, 2, 999]]]);
        doc["CityObjects"]["broken"] = bad;
        let data = parse_with(&doc.to_string(), &|_| true, &|_| {}).unwrap();
        assert_eq!((data.seen, data.objects.len()), (1, 1));
        assert_eq!(data.warnings.len(), 1);
        assert!(data.warnings[0].contains("broken"));
    }

    #[test]
    fn building_with_part_and_semantics() {
        let doc = r#"{"type":"CityJSON","version":"2.0","transform":{"scale":[0.001,0.001,0.001],"translate":[100000,400000,0]},
          "metadata":{"referenceSystem":"https://www.opengis.net/def/crs/EPSG/0/7415"},
          "CityObjects":{
            "b":{"type":"Building","attributes":{"oorspronkelijkbouwjaar":1925,"identificatie":"NL.IMBAG.Pand.1"},"children":["b-0"]},
            "b-0":{"type":"BuildingPart","parents":["b"],"geometry":[
               {"type":"Solid","lod":"1.2","boundaries":[[[[0,1,2,3]]]]},
               {"type":"Solid","lod":"2.2","boundaries":[[[[0,1,2,3]],[[4,5,6,7]]]],
                "semantics":{"surfaces":[{"type":"GroundSurface"},{"type":"RoofSurface"}],"values":[[0,1]]}}]}},
          "vertices":[[0,0,0],[10000,0,0],[10000,10000,0],[0,10000,0],[0,0,6000],[10000,0,6000],[10000,10000,9000],[0,10000,9000]]}"#;
        let m = parse_with(doc, &|_| true, &|_| {}).unwrap();
        assert_eq!(m.crs.as_deref(), Some("EPSG:28992"));
        assert_eq!(m.objects.len(), 1);
        let b = &m.objects[0];
        assert_eq!((b.theme, b.year, b.id.as_str()), (Theme::Building, Some(1925), "NL.IMBAG.Pand.1"));
        assert_eq!(b.surfaces.len(), 2, "LoD 2.2 only");
        assert_eq!(b.surfaces[1].0, Part::Roof);
        assert_eq!(b.surfaces[1].1[0][2], [100010.0, 400010.0, 9.0]);
    }

    #[test]
    fn cityjson_seq() {
        let text = "{\"type\":\"CityJSON\",\"version\":\"2.0\",\"transform\":{\"scale\":[1,1,1],\"translate\":[0,0,0]},\"metadata\":{\"referenceSystem\":\"https://www.opengis.net/def/crs/EPSG/0/2056\"},\"CityObjects\":{},\"vertices\":[]}\n\
{\"type\":\"CityJSONFeature\",\"id\":\"r\",\"CityObjects\":{\"r\":{\"type\":\"Road\",\"geometry\":[{\"type\":\"MultiSurface\",\"lod\":1,\"boundaries\":[[[0,1,2]]]}]}},\"vertices\":[[0,0,0],[5,0,0],[5,5,0]]}\n";
        let m = parse_with(text, &|_| true, &|_| {}).unwrap();
        assert_eq!(m.crs.as_deref(), Some("EPSG:2056"));
        assert_eq!((m.objects[0].theme, m.seen), (Theme::Transport, 1));
    }
}
