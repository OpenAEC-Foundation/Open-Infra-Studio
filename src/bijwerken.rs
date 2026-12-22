use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};

use crate::basisdata::{self, BgtKey, NlcsOptions};
use crate::bridge;
use crate::gis::bgt;
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature};
use crate::lang::tr;

pub fn vanished_layer() -> &'static str {
    tr("OI-BGT-VERVALLEN", "OI-BGT-REMOVED")
}

fn object_data(e: &EntityType) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(r) = e.common().extended_data.get_record(bridge::XDATA_APP) {
        for v in &r.values {
            if let ocs_plugin_api::host::XDataValue::String(s) = v {
                if let Some((k, val)) = s.split_once('=') {
                    out.insert(k.to_string(), val.to_string());
                }
            }
        }
    }
    out
}

fn fingerprint(points: impl IntoIterator<Item = [f64; 2]>, f: f64) -> Vec<(i64, i64)> {
    let mut v: Vec<(i64, i64)> = points.into_iter().map(|p| ((p[0] / f * 1000.0).round() as i64, (p[1] / f * 1000.0).round() as i64)).collect();
    v.sort_unstable();
    v
}

fn reaches(e: &EntityType, area: vector::Rect) -> bool {
    match e {
        EntityType::LwPolyline(l) => {
            let pts: Vec<[f64; 2]> = l.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
            if l.is_closed { !vector::clip_ring(&pts, area).is_empty() } else { !vector::clip_line(&pts, area).is_empty() }
        }
        EntityType::Circle(c) => vector::inside([c.center.x, c.center.y], area),
        EntityType::Text(t) => {
            let at = t.alignment_point.unwrap_or(t.insertion_point);
            vector::inside([at.x, at.y], area)
        }
        _ => false,
    }
}

fn entity_points(e: &EntityType) -> Vec<[f64; 2]> {
    match e {
        EntityType::LwPolyline(l) => l.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        EntityType::Circle(c) => vec![[c.center.x, c.center.y]],
        _ => Vec::new(),
    }
}

#[derive(Default)]
struct Drawn {
    handles: Vec<Handle>,
    points: Vec<[f64; 2]>,
    texts: Vec<String>,
}

pub fn bgt_update(site: &Site, opt: &NlcsOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief", "no drawing active").to_string())?;
    let f = t.unit_factor;
    progress(tr("Tekening lezen…", "Reading the drawing…").into());
    let doc = bridge::snapshot()?;
    update_drawing(site, opt, f, &doc, |cols| bgt::fetch(site, cols, progress), progress)
}

fn update_drawing(
    site: &Site,
    opt: &NlcsOptions,
    f: f64,
    doc: &CadDocument,
    fetch: impl FnOnce(&[&str]) -> Result<Vec<(String, Vec<Feature>)>, String>,
    progress: &dyn Fn(String),
) -> Result<String, String> {
    let mut drawn: BTreeMap<BgtKey, Drawn> = BTreeMap::new();
    let mut entities: HashMap<Handle, EntityType> = HashMap::new();
    for e in doc.entities() {
        let d = object_data(e);
        if d.get("bron").map(String::as_str) != Some("BGT") {
            continue;
        }
        let Some(id) = d.get("lokaal_id") else { continue };
        let collection = d.get("objecttype").cloned().unwrap_or_default();
        let slot = drawn.entry((collection, id.clone())).or_default();
        slot.handles.push(e.common().handle);
        slot.points.extend(entity_points(e));
        if let EntityType::Text(text) = e {
            slot.texts.push(text.value.clone());
        }
        entities.insert(e.common().handle, e.clone());
    }
    if drawn.is_empty() {
        return Err(tr("geen BGT in de tekening om bij te werken: importeer eerst de BGT", "no BGT in the drawing to update: import the BGT first").into());
    }
    let collections: Vec<String> = drawn.keys().map(|(collection, _)| collection.clone()).filter(|c| !c.is_empty()).collect::<HashSet<_>>().into_iter().collect();
    let cols: Vec<&str> = collections.iter().map(String::as_str).collect();
    let fresh = fetch(&cols)?;
    progress(tr("Vergelijken…", "Comparing…").into());
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let area = site.drawing_rect(f);
    let mut seen: HashSet<BgtKey> = HashSet::new();
    let mut left_the_area = 0;
    let mut redraw: Vec<(String, Vec<Feature>)> = Vec::new();
    let mut replacements = BTreeMap::new();
    let (mut added, mut same) = (0, 0);
    for (collection, features) in &fresh {
        let mut labels: HashMap<&str, usize> = HashMap::new();
        for id in features.iter().filter(|_| bgt::is_label(collection)).filter_map(|feat| feat.props.get("lokaal_id")?.as_str()) {
            *labels.entry(id).or_default() += 1;
        }
        let mut todo = Vec::new();
        for feat in features {
            let Some(id) = feat.props.get("lokaal_id").and_then(|v| v.as_str()) else { continue };
            let key = (collection.clone(), id.to_owned());
            let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
            if lines.is_empty() && points.is_empty() {
                if drawn.get(&key).is_some_and(|d| d.handles.iter().any(|h| reaches(&entities[h], area))) {
                    left_the_area += 1;
                } else {
                    seen.insert(key);
                }
                continue;
            }
            seen.insert(key.clone());
            match drawn.get(&key) {
                None => {
                    added += 1;
                    todo.push(feat.clone());
                }
                Some(d) => {
                    let old_fp = fingerprint(d.points.iter().copied(), f);
                    let fp = |lines: &[(Vec<[f64; 2]>, bool)]| fingerprint(lines.iter().flat_map(|(l, _)| l.iter().copied()).chain(points.iter().copied()), f);
                    let unchanged = || fp(&lines) == old_fp || fp(&vector::feature_to_drawing_by_ring(site, feat, &*to_site, f, opt.clip).0) == old_fp;
                    let label_erased = || d.texts.len() < labels[id] && bgt::label(collection, feat).is_some_and(|(text, _)| !d.texts.contains(&text));
                    if bgt::is_label(collection) && label_erased() {
                        added += 1;
                        todo.push(feat.clone());
                    } else if bgt::is_label(collection) || unchanged() {
                        same += 1;
                    } else {
                        replacements.insert(key, &d.handles);
                        todo.push(feat.clone());
                    }
                }
            }
        }
        if !todo.is_empty() {
            redraw.push((collection.clone(), todo));
        }
    }
    let vanished: Vec<Handle> = drawn.iter().filter(|(key, _)| !seen.contains(*key) && collections.contains(&key.0)).flat_map(|(_, d)| d.handles.iter().copied()).collect();
    let n_vanished = drawn.keys().filter(|key| !seen.contains(*key) && collections.contains(&key.0)).count();
    let (changed, placed) = bridge::with_import_undo(tr("BGT bijwerken", "Update BGT"), || {
        let mut changed = 0;
        let placed = if redraw.is_empty() {
            String::new()
        } else {
            basisdata::bgt_place_with(site, &redraw, opt, |layers, confirmed| {
                let originals: Vec<_> = replacements.iter()
                    .filter(|(key, _)| confirmed.contains(*key))
                    .flat_map(|(_, handles)| {
                        changed += 1;
                        handles.iter().map(|h| (*h, entities[h].common().layer.clone()))
                    }).collect();
                layers.remove_originals(&originals)
            })?
        };
        if !vanished.is_empty() {
            bridge::ensure_layer(vanished_layer(), Color::from_index(1));
            let moved: Vec<EntityType> = vanished
                .iter()
                .filter_map(|h| entities.get(h).cloned())
                .map(|mut e| {
                    e.common_mut().layer = vanished_layer().to_string();
                    e
                })
                .collect();
            let label = tr("BGT bijwerken: vervallen objecten", "BGT update: removed objects");
            bridge::with_import_layers(label, Some("BGT"), |layers| {
                layers.unlock(vanished.iter().map(|h| entities[h].common().layer.clone())
                    .chain(std::iter::once(vanished_layer().to_owned())))?;
                let proof = moved.first().map(|e| e.common().handle);
                if bridge::update_entities(label, moved)? > 0 {
                    if let Some(handle) = proof {
                        layers.moved(vanished_layer(), handle);
                    }
                }
                Ok(())
            })?;
        }
        Ok((changed, placed))
    })?;
    let mut msg = format!(
        "{}: {added} {}, {changed} {}, {n_vanished} {} ({}), {same} {}.",
        tr("BGT bijgewerkt", "BGT updated"),
        tr("nieuw", "new"),
        tr("gewijzigd", "changed"),
        tr("vervallen", "removed"),
        vanished_layer(),
        tr("ongewijzigd", "unchanged")
    );
    if left_the_area > 0 {
        msg.push_str(&format!(" {left_the_area} {}", tr(
            "van de vervallen objecten bestaan nog in de BGT, maar niet meer binnen het importgebied.",
            "of the removed objects still exist in the BGT, but no longer inside the import area.",
        )));
    }
    if !placed.is_empty() {
        msg.push(' ');
        msg.push_str(&placed);
    }
    let kept = replacements.len() - changed;
    if kept != 0 {
        msg.push_str(&format!(" {kept} {}", tr(
            "oorspronkelijke objecten behouden omdat geen vervanging kon worden getekend.",
            "original entities kept because no replacement could be drawn.",
        )));
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::replacement_test_host::Drawing, emit, nlcs};
    use std::sync::Arc;

    #[test]
    fn replacement_bgt_preserves_refused_and_unmapped_originals() {
        for reject_batch in [true, false] {
            let site = Site::default();
            let opt = NlcsOptions { object_data: false, clip: false, ..NlcsOptions::default() };
            let layer = nlcs::layer(nlcs::object(nlcs::bgt_default("wegdeel").unwrap()).unwrap(),
                opt.status, &opt.discipline, nlcs::Element::G).name;
            let mut doc = CadDocument::new();
            let mut entry = ocs_plugin_api::host::codec::tables::Layer::new(&layer);
            entry.flags.locked = true;
            doc.layers.add(entry).unwrap();
            let coords = [[site.origin_e, site.origin_n], [site.origin_e + 20.0, site.origin_n]];
            let mut data = Vec::new();
            let mut originals = Vec::new();
            for (id, collection) in [("road", "wegdeel"), ("unknown", "unknown-feature")] {
                let record = bridge::object_data([("bron", "BGT".into()), ("objecttype", collection.into()), ("lokaal_id", id.into())]);
                let original = emit::polylines(&[(coords.to_vec(), false)], &layer, 1.0, Some(&record)).pop().unwrap();
                originals.push(doc.add_entity(original).unwrap());
                let mut props = serde_json::Map::new();
                props.insert("lokaal_id".into(), id.into());
                let mut moved = coords;
                moved[1][1] += 1.0;
                data.push((collection.into(), vec![Feature { lines: vec![(moved.to_vec(), false)], props, ..Feature::default() }]));
            }
            let drawing = Arc::new(Drawing::new(doc.clone(), reject_batch));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 13620 + u64::from(reject_batch), unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let result = bridge::with_command_context(target, None, None, || {
                update_drawing(&site, &opt, 1.0, &doc, |_| Ok(data), &|_| {})
            });
            let doc = drawing.doc.lock().unwrap();
            assert_eq!(doc.model_space_entities().count(), 2);
            assert!(doc.layers.get(&layer).unwrap().is_locked());
            assert!(doc.get_entity(originals[1]).is_some(), "unmapped feature must keep its original");
            assert_eq!(doc.get_entity(originals[0]).is_some(), reject_batch);
            assert_eq!(result.is_err(), reject_batch, "{result:?}");
        }
    }

    #[test]
    fn retired_objects_stay_in_layer_group_bgt() {
        crate::settings::with_test_file(|| {
            let site = Site::default();
            let opt = NlcsOptions { clip: false, ..NlcsOptions::default() };
            let layer = nlcs::layer(nlcs::object(nlcs::bgt_default("wegdeel").unwrap()).unwrap(), opt.status, &opt.discipline, nlcs::Element::G).name;
            let mut doc = CadDocument::new();
            doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(&layer)).unwrap();
            let record = bridge::object_data([("bron", "BGT".into()), ("objecttype", "wegdeel".into()), ("lokaal_id", "gone".into())]);
            let coords = vec![[site.origin_e, site.origin_n], [site.origin_e + 20.0, site.origin_n]];
            let original = doc.add_entity(emit::polylines(&[(coords, false)], &layer, 1.0, Some(&record)).pop().unwrap()).unwrap();
            let drawing = Arc::new(Drawing::new(doc.clone(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 143_201, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                update_drawing(&site, &opt, 1.0, &doc, |_| Ok(vec![("wegdeel".into(), Vec::new())]), &|_| {})
            })
            .unwrap();
            assert_eq!(drawing.doc.lock().unwrap().get_entity(original).unwrap().common().layer, vanished_layer());
            assert_eq!(drawing.groups.lock().unwrap().clone(), [("BGT".to_string(), vec![vanished_layer().to_string()])]);
        });
    }

    #[test]
    fn a_house_number_outlives_its_redrawn_building_and_returns_when_erased() {
        crate::settings::with_test_file(|| {
            let site = Site::default();
            let opt = NlcsOptions { clip: false, ..NlcsOptions::default() };
            let (e, n) = (site.origin_e, site.origin_n);
            let feature = |id: &str, tekst: Option<&str>| {
                let mut feature = Feature::default();
                feature.props.insert("lokaal_id".into(), id.into());
                match tekst {
                    Some(tekst) => {
                        feature.props.insert("tekst".into(), tekst.into());
                        feature.points.push([e + 5.0, n + 5.0]);
                    }
                    None => feature.push_area([vec![[e, n], [e + 10.0, n], [e + 10.0, n + 10.0], [e, n + 10.0]]].into_iter()),
                }
                feature
            };
            let data = || vec![
                ("pand".to_string(), vec![feature("a", None), feature("b", None)]),
                ("pand_nummeraanduiding".to_string(), vec![feature("a", Some("12")), feature("a", Some("14")), feature("b", Some("16"))]),
            ];
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 143_202, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let numbers = || {
                let doc = drawing.doc.lock().unwrap();
                let mut numbers: Vec<String> = doc.model_space_entities().filter_map(|e| match e { EntityType::Text(t) => Some(t.value.clone()), _ => None }).collect();
                numbers.sort();
                (numbers, doc.model_space_entities().count())
            };
            bridge::with_command_context(target, None, None, || {
                basisdata::bgt_place(&site, &data(), &opt).unwrap();
                assert_eq!(numbers().1, 5);
                {
                    let mut doc = drawing.doc.lock().unwrap();
                    let erased: Vec<Handle> = doc.model_space_entities()
                        .filter(|e| {
                            let d = object_data(e);
                            let of = |id: &str| d.get("lokaal_id").is_some_and(|v| v == id);
                            match e {
                                EntityType::Text(t) => t.value == "14" || t.value == "16",
                                _ => of("a"),
                            }
                        })
                        .map(|e| e.common().handle)
                        .collect();
                    assert_eq!(erased.len(), 3);
                    for handle in erased {
                        doc.remove_entity(handle);
                    }
                }
                let doc = drawing.doc.lock().unwrap().clone();
                update_drawing(&site, &opt, 1.0, &doc, |_| Ok(data()), &|_| {}).unwrap();
            });
            assert_eq!(numbers(), (["12", "14", "16"].map(String::from).to_vec(), 5));
        });
    }

    #[test]
    fn an_unchanged_polygon_clipped_by_an_older_version_keeps_its_edits() {
        let (e, n) = (100_000.0, 400_000.0);
        let site = Site { origin_e: e + 5.0, origin_n: n + 5.0, width: 10.0, height: 10.0, absolute: true, ..Site::default() };
        let opt = NlcsOptions { object_data: false, clip: true, ..NlcsOptions::default() };
        let layer = nlcs::layer(nlcs::object(nlcs::bgt_default("wegdeel").unwrap()).unwrap(), opt.status, &opt.discipline, nlcs::Element::G).name;
        let square = |x0: f64, y0: f64, x1: f64, y1: f64| vec![[e + x0, n + y0], [e + x1, n + y0], [e + x1, n + y1], [e + x0, n + y1]];
        let rings = [square(-5.0, -5.0, 15.0, 15.0), square(-2.0, -2.0, 4.0, 4.0)];
        let mut doc = CadDocument::new();
        let record = bridge::object_data([("bron", "BGT".into()), ("objecttype", "wegdeel".into()), ("lokaal_id", "plein".into())]);
        let drawn: Vec<(Vec<[f64; 2]>, bool)> = rings.iter().map(|r| (vector::clip_ring(r, site.drawing_rect(1.0)), true)).collect();
        let mut originals = Vec::new();
        for (i, mut ent) in emit::polylines(&drawn, &layer, 1.0, Some(&record)).into_iter().enumerate() {
            if i == 1 {
                ent.common_mut().color = Color::from_index(3);
            }
            originals.push(doc.add_entity(ent).unwrap());
        }
        let mut props = serde_json::Map::new();
        props.insert("lokaal_id".into(), "plein".into());
        let mut feat = Feature { props, ..Feature::default() };
        feat.push_area(rings.iter().cloned());
        let (now, _) = vector::feature_to_drawing(&site, &feat, &|p: [f64; 2]| Some(p), 1.0, true);
        assert!(now.iter().flat_map(|(l, _)| l).all(|p| *p != [e, n]), "{now:?}");
        let data = vec![("wegdeel".to_string(), vec![feat])];
        let drawing = Arc::new(Drawing::new(doc.clone(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 13630, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let result = bridge::with_command_context(target, None, None, || update_drawing(&site, &opt, 1.0, &doc, |_| Ok(data), &|_| {}));
        assert!(result.is_ok(), "{result:?}");
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().count(), 2);
        for h in &originals {
            assert!(doc.get_entity(*h).is_some(), "unchanged object must keep its original");
        }
        assert_eq!(doc.get_entity(originals[1]).unwrap().common().color, Color::from_index(3));
    }

    #[test]
    fn fingerprints_ignore_order_and_sub_millimetre_noise() {
        let a = fingerprint([[1.0, 2.0], [3.0, 4.0]], 1.0);
        let b = fingerprint([[3.0001, 4.0], [1.0, 2.0002]], 1.0);
        assert_eq!(a, b);
        assert_ne!(a, fingerprint([[1.0, 2.0], [3.0, 4.01]], 1.0));
        assert_eq!(fingerprint([[1000.0, 2000.0]], 1000.0), fingerprint([[1.0, 2.0]], 1.0));
    }
}
