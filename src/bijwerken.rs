use std::collections::{BTreeMap, HashMap, HashSet};

use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType};

use crate::basisdata::{self, Before, BgtKey, NlcsOptions, StreetNames, STREET_NAMES};
use crate::bridge::{self, Imported};
use crate::emit;
use crate::gis::bgt;
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature, Rect};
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

fn entity_points(e: &EntityType) -> Vec<[f64; 2]> {
    match e {
        EntityType::LwPolyline(l) => l.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        EntityType::Circle(c) => vec![[c.center.x, c.center.y]],
        EntityType::Insert(i) => vec![[i.insert_point.x, i.insert_point.y]],
        _ => Vec::new(),
    }
}

pub(crate) fn is_retired(e: &EntityType) -> bool {
    ["OI-BGT-VERVALLEN", "OI-BGT-REMOVED"].iter().any(|layer| e.common().layer.eq_ignore_ascii_case(layer))
}

#[derive(Default)]
struct Drawn {
    pieces: Vec<EntityType>,
    by_hand: bool,
}

impl Drawn {
    fn judge(&mut self, imported: &Imported) {
        let records: Vec<_> = self.pieces.iter().map(|e| imported.as_drawn(e.common().handle)).collect();
        let beside_an_import = records.iter().any(Option::is_some);
        self.by_hand = self.pieces.iter().zip(&records).any(|(e, was)| match was {
            Some(was) => was.reshaped || was.relayered && !is_retired(e),
            None => beside_an_import || imported.made_by_hand(e.common().handle),
        });
        if !self.retired() {
            self.pieces.retain(|e| !is_retired(e));
        }
    }

    fn retired(&self) -> bool {
        self.pieces.iter().all(is_retired)
    }

    fn status(&self) -> Option<crate::nlcs::Status> {
        self.pieces.iter().find_map(|e| crate::nlcs::parse_layer(&e.common().layer).ok()).map(|layer| layer.status)
    }

    fn reaches(&self, area: Rect) -> bool {
        self.pieces.iter().any(|e| bridge::reaches(e, area))
    }

    fn with(&self, area: Rect) -> Rect {
        self.pieces.iter().filter_map(bridge::extent).fold(area, |a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    }

    fn texts(&self) -> Vec<&str> {
        self.pieces.iter().filter_map(|e| match e { EntityType::Text(t) => Some(t.value.as_str()), _ => None }).collect()
    }

    fn shows(&self, (lines, points): &(vector::Drawn, Vec<[f64; 2]>), f: f64) -> bool {
        let fresh = fingerprint(lines.iter().flat_map(|(l, _)| l.iter().copied()).chain(points.iter().copied()), f);
        fresh == fingerprint(self.pieces.iter().flat_map(entity_points), f)
    }

    fn shows_within(&self, area: Rect, (lines, points): &(vector::Drawn, Vec<[f64; 2]>), f: f64) -> bool {
        let mut rest: Vec<(&EntityType, Vec<(i64, i64)>)> = self.pieces.iter().map(|e| (e, fingerprint(entity_points(e), f))).collect();
        let fresh = lines.iter().map(|(l, _)| fingerprint(l.iter().copied(), f)).chain(points.iter().map(|p| fingerprint([*p], f)));
        fresh.into_iter().all(|piece| rest.iter().position(|(_, old)| *old == piece).map(|at| rest.swap_remove(at)).is_some())
            && rest.iter().all(|(e, _)| bridge::extent(e).is_some_and(|b| !vector::inside([b[0], b[1]], area) || !vector::inside([b[2], b[3]], area)))
    }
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
    for e in doc.entities() {
        let d = object_data(e);
        if d.get("bron").map(String::as_str) != Some("BGT") {
            continue;
        }
        let Some(id) = d.get("lokaal_id") else { continue };
        let collection = d.get("objecttype").cloned().unwrap_or_default();
        drawn.entry((collection, id.clone())).or_default().pieces.push(e.clone());
    }
    if drawn.is_empty() {
        return Err(tr("geen BGT in de tekening om bij te werken: importeer eerst de BGT", "no BGT in the drawing to update: import the BGT first").into());
    }
    let imported = Imported::of(basisdata::BGT_GROUP)?;
    drawn.values_mut().for_each(|d| d.judge(&imported));
    let existing = drawn.values().filter(|d| !d.by_hand && !d.retired()).flat_map(|d| &d.pieces);
    let scale = basisdata::bgt_scale(existing, f).unwrap_or(opt.scale);
    let discipline = crate::discipline::Disciplines::of(doc.entities()).of_source(basisdata::BGT_GROUP).to_owned();
    let opt = &NlcsOptions { scale, discipline, ..opt.clone() };
    let collections: HashSet<String> = drawn.keys().map(|(collection, _)| collection.clone()).filter(|c| !c.is_empty()).collect();
    let cols: Vec<&str> = collections.iter().map(String::as_str).collect();
    let fresh = fetch(&cols)?;
    progress(tr("Vergelijken…", "Comparing…").into());
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let area = site.drawing_rect(f);
    let mut seen: HashSet<BgtKey> = HashSet::new();
    let mut left_the_area = 0;
    let mut redraw: Vec<(String, Vec<Feature>)> = Vec::new();
    let mut before: HashMap<BgtKey, Before> = HashMap::new();
    let mut replacements: BTreeMap<BgtKey, &Drawn> = BTreeMap::new();
    let mut old_circles = false;
    let (mut added, mut same, mut yours, mut outdated) = (0, 0, 0, 0);
    for (collection, features) in &fresh {
        let mut labels: HashMap<&str, usize> = HashMap::new();
        for id in features.iter().filter(|_| bgt::is_label(collection)).filter_map(|feat| feat.props.get("lokaal_id")?.as_str()) {
            *labels.entry(id).or_default() += 1;
        }
        let mut todo = Vec::new();
        for feat in features {
            let Some(id) = feat.props.get("lokaal_id").and_then(|v| v.as_str()) else { continue };
            let key = (collection.clone(), id.to_owned());
            let old = drawn.get(&key);
            let around = old.map_or(area, |d| d.with(area));
            let within_area = |area: Rect| vector::feature_within(site, feat, &*to_site, f, opt.clip.then_some(area));
            let shape = within_area(around);
            if shape.0.is_empty() && shape.1.is_empty() {
                if old.is_some_and(|d| !d.retired() && d.reaches(area)) {
                    left_the_area += usize::from(old.is_some_and(|d| !d.by_hand));
                } else {
                    seen.insert(key);
                }
                continue;
            }
            seen.insert(key.clone());
            let Some(d) = old else {
                added += 1;
                todo.push(feat.clone());
                continue;
            };
            before.insert(key.clone(), Before { area: around, status: d.status().unwrap_or(opt.status) });
            let symbol = |props: &serde_json::Map<_, _>| {
                let id = crate::nlcs::bgt_lookup(collection, props).and_then(|(_, symbol)| symbol);
                basisdata::bgt_symbol(id, opt, f)
            };
            let object = crate::nlcs::bgt_lookup(collection, &feat.props).map(|(object, _)| object).or_else(|| crate::nlcs::bgt_default(collection));
            let another_object = |e: &EntityType| crate::object_data::value(e, "nlcs").zip(object).is_some_and(|(saved, now)| saved != now.to_string());
            let unchanged = || {
                if d.pieces.iter().any(another_object) {
                    return false;
                }
                let different_symbol = |e: &EntityType| match e {
                    EntityType::Insert(i) => i.block_name != symbol(&feat.props).0,
                    EntityType::Circle(_) => {
                        let saved = object_data(e).into_iter().map(|(key, value)| (key, value.into())).collect();
                        symbol(&saved).0 != symbol(&feat.props).0
                    }
                    _ => false,
                };
                if d.pieces.iter().any(different_symbol) {
                    return false;
                }
                d.shows(&shape, f)
                    || d.shows(&vector::feature_within_by_ring(site, feat, &*to_site, f, opt.clip.then_some(around)), f)
                    || opt.clip && d.shows_within(area, &within_area(area), f)
            };
            let label_erased = || d.texts().len() < labels[id] && bgt::label(collection, feat).is_some_and(|(text, _)| !d.texts().contains(&text.as_str()));
            if d.by_hand && (d.retired() || !bgt::is_label(collection)) {
                yours += 1;
                let (block, scale) = symbol(&feat.props);
                let as_drawn: HashSet<u64> = [&shape, &within_area(area)].into_iter()
                    .flat_map(|(lines, points)| emit::polylines(lines, "", 1.0, None).into_iter()
                        .chain(emit::markers(points, "", opt.paper(basisdata::LEGACY_MARKER_MM, f), None))
                        .chain(points.iter().map(|&p| emit::symbol(p, block, scale, "", None))))
                    .map(|e| bridge::geometry_print(&e)).collect();
                let was: HashSet<u64> = d.pieces.iter().filter_map(|e| imported.as_drawn(e.common().handle)).map(|was| was.print).collect();
                outdated += usize::from(!was.is_subset(&as_drawn));
            } else if bgt::is_label(collection) && !d.retired() {
                if label_erased() {
                    added += 1;
                    todo.push(feat.clone());
                } else {
                    same += 1;
                }
            } else if !d.retired() && unchanged() {
                old_circles |= d.pieces.iter().any(|e| matches!(e, EntityType::Circle(_)));
                same += 1;
            } else {
                replacements.insert(key, d);
                todo.push(feat.clone());
            }
        }
        if !todo.is_empty() {
            redraw.push((collection.clone(), todo));
        }
    }
    let absent = drawn.iter().filter(|(key, d)| !seen.contains(*key) && collections.contains(&key.0) && !d.retired() && d.reaches(area));
    let (kept, vanished): (Vec<&Drawn>, Vec<&Drawn>) = absent.map(|(_, d)| d).partition(|d| d.by_hand);
    yours += kept.len();
    outdated += kept.len();
    let mut names = StreetNames::none_yet(opt, f);
    let staying = drawn.iter().filter(|((collection, _), d)| collection == STREET_NAMES && !d.retired() && !vanished.iter().any(|gone| std::ptr::eq(*gone, *d)));
    for text in staying.flat_map(|(_, d)| &d.pieces).filter_map(|e| match e { EntityType::Text(t) => Some(t), _ => None }) {
        let at = emit::text_anchor(text);
        names.stands(&text.value, [at.x, at.y]);
    }
    for (collection, todo) in redraw.iter_mut().filter(|(collection, _)| collection == STREET_NAMES) {
        todo.retain(|feat| {
            let Some((name, _)) = bgt::label(collection, feat) else { return true };
            let key = feat.props.get("lokaal_id").and_then(|v| v.as_str()).map(|id| (collection.clone(), id.to_owned()));
            let around = key.as_ref().and_then(|key| before.get(key)).map_or(area, |before| before.area);
            let (_, places) = vector::feature_within(site, feat, &*to_site, f, opt.clip.then_some(around));
            let room = places.into_iter().any(|at| names.finds_room(&name, at));
            if !room && key.and_then(|key| replacements.remove(&key)).is_none() {
                added -= 1;
            }
            room
        });
    }
    redraw.retain(|(_, todo)| !todo.is_empty());
    let (changed, placed) = bridge::with_import_undo(tr("BGT bijwerken", "Update BGT"), || {
        let mut changed = 0;
        let placed = if redraw.is_empty() {
            String::new()
        } else {
            basisdata::bgt_place_with(site, &redraw, opt, &before, |layers, confirmed| {
                let originals: Vec<_> = replacements.iter()
                    .filter(|(key, _)| confirmed.contains(*key))
                    .flat_map(|(_, d)| {
                        changed += 1;
                        d.pieces.iter().map(|e| (e.common().handle, e.common().layer.clone()))
                    }).collect();
                layers.remove_originals(&originals)
            })?
        };
        if !vanished.is_empty() {
            bridge::ensure_layer(vanished_layer(), Color::from_index(1));
            let retiring = || vanished.iter().flat_map(|d| &d.pieces);
            let moved: Vec<EntityType> = retiring()
                .cloned()
                .map(|mut e| {
                    e.common_mut().layer = vanished_layer().to_string();
                    e
                })
                .collect();
            let label = tr("BGT bijwerken: vervallen objecten", "BGT update: removed objects");
            bridge::with_import_layers(label, Some(basisdata::BGT_GROUP), |layers| {
                layers.unlock(retiring().map(|e| e.common().layer.clone())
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
        "{}: {added} {}, {changed} {}, {} {} ({}), {same} {}.",
        tr("BGT bijgewerkt", "BGT updated"),
        tr("nieuw", "new"),
        tr("gewijzigd", "changed"),
        vanished.len(),
        tr("vervallen", "removed"),
        vanished_layer(),
        tr("ongewijzigd", "unchanged")
    );
    if old_circles {
        msg.push_str(tr(" Ongewijzigde BGT-punten houden hun cirkels totdat u ze opnieuw importeert.", " Unchanged BGT points keep their circles until you import them again."));
    }
    if left_the_area > 0 {
        msg.push_str(&format!(" {left_the_area} {}", tr(
            "van de vervallen objecten bestaan nog in de BGT, maar niet meer binnen het importgebied.",
            "of the removed objects still exist in the BGT, but no longer inside the import area.",
        )));
    }
    if yours > 0 {
        msg.push_str(&format!(" {}: {yours}.", tr("Door u veranderd en zo gebleven", "Changed by you and left as it is")));
    }
    if outdated > 0 {
        msg.push_str(&format!(" {}: {outdated}. {}",
            tr("Daarvan nu anders in de BGT, of er in dit gebied niet meer in", "Of those, now different in the BGT or no longer in it here"),
            tr("Wis zo'n object en werk opnieuw bij om de BGT te volgen.", "Erase such an object and update again to follow the BGT."),
        ));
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
    use crate::{bridge::replacement_test_host::Drawing, nlcs};
    use ocs_plugin_api::host::codec::Handle;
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
    fn an_update_keeps_the_status_an_object_was_drawn_with() {
        crate::settings::with_test_file(|| {
            let site = Site::default();
            let design = NlcsOptions { status: nlcs::Status::N, clip: false, ..NlcsOptions::default() };
            let street = |width: f64| {
                let mut road = Feature::default();
                road.props.insert("lokaal_id".into(), "road".into());
                road.push_area([vec![[site.origin_e, site.origin_n], [site.origin_e + width, site.origin_n], [site.origin_e + width, site.origin_n + 5.0]]].into_iter());
                vec![("wegdeel".to_string(), vec![road])]
            };
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 143_204, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let layers = || drawing.doc.lock().unwrap().model_space_entities().map(|e| e.common().layer.clone()).collect::<Vec<_>>();
            bridge::with_command_context(target, None, None, || {
                basisdata::bgt_place(&site, &street(10.0), &design).unwrap();
                let before = layers();
                let doc = drawing.doc.lock().unwrap().clone();
                update_drawing(&site, &NlcsOptions { clip: false, ..NlcsOptions::default() }, 1.0, &doc, |_| Ok(street(20.0)), &|_| {}).unwrap();
                assert!(before[0].starts_with("N-"), "{before:?}");
                assert_eq!(layers(), before);
            });
        });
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
    fn an_update_leaves_the_next_street_and_the_users_own_changes_alone() {
        crate::settings::with_test_file(|| {
            let street = |x: f64| Site { origin_e: x + 50.0, origin_n: 50.0, width: 100.0, height: 100.0, absolute: true, ..Site::default() };
            let building = |id: &str, x: f64| {
                let mut feature = Feature::default();
                feature.props.insert("lokaal_id".into(), id.into());
                feature.push_area([vec![[x, 40.0], [x + 10.0, 40.0], [x + 10.0, 50.0], [x, 50.0]]].into_iter());
                feature
            };
            let opt = NlcsOptions::default();
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: drawing.clone(), tab_id: 143_203, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let drawn = || {
                let doc = drawing.doc.lock().unwrap();
                let mut drawn: Vec<(String, bool, i64)> = doc.model_space_entities()
                    .map(|e| (object_data(e)["lokaal_id"].clone(), is_retired(e), bridge::extent(e).unwrap()[0].round() as i64))
                    .collect();
                drawn.sort();
                drawn
            };
            let update = |site: &Site, now: Vec<Feature>| {
                let doc = drawing.doc.lock().unwrap().clone();
                update_drawing(site, &opt, 1.0, &doc, |_| Ok(vec![("pand".into(), now)]), &|_| {}).unwrap();
                drawn()
            };
            bridge::with_command_context(target, None, None, || {
                let (first, second) = (street(0.0), street(80.0));
                let all = [("here", 20.0), ("edge", 75.0), ("gone", 85.0)];
                basisdata::bgt_place(&first, &[("pand".into(), all.map(|(id, x)| building(id, x)).to_vec())], &opt).unwrap();
                let after = [("edge", false, 75), ("gone", true, 85), ("here", false, 20)].map(|(id, gone, x)| (id.to_owned(), gone, x));
                assert_eq!(update(&second, vec![building("edge", 75.0)]), after);
                {
                    let mut doc = drawing.doc.lock().unwrap();
                    let here = doc.model_space_entities().find(|e| object_data(e)["lokaal_id"] == "here").unwrap().common().handle;
                    let Some(EntityType::LwPolyline(line)) = doc.get_entity_mut(here) else { panic!() };
                    line.vertices.iter_mut().for_each(|v| v.location.x += 5.0);
                }
                let by_hand = [("edge", false, 75), ("gone", false, 85), ("here", false, 25)].map(|(id, gone, x)| (id.to_owned(), gone, x));
                assert_eq!(update(&first, all.map(|(id, x)| building(id, x)).to_vec()), by_hand);
                assert_eq!(update(&first, all[1..].iter().map(|(id, x)| building(id, *x)).collect()), by_hand);
            });
        });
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
