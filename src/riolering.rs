use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::tables::normalize_name;
use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};

use crate::basisdata::{self, NlcsOptions};
use crate::bridge;
use crate::emit;
use crate::gis::gwsw;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature};
use crate::identity::{self, Identities};
use crate::lang::{tr, tr_format as t};
use crate::nlcs::{self, Element, LayerSpec};

fn spec(obj: &nlcs::Object, status: nlcs::Status, opt: &NlcsOptions, el: Element) -> LayerSpec {
    nlcs::layer(obj, status, &opt.discipline, nlcs::element_for(obj, el))
}

fn text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(gwsw::term(Some(v)).trim().to_string()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn qualified(f: &Feature, key: &str) -> Option<String> {
    let id = f.props.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())?;
    if gwsw::absolute(id) {
        return Some(id.to_string());
    }
    let dataset = f.props.get("dataset").and_then(|v| v.as_str()).map(str::trim).filter(|d| gwsw::absolute(d))?;
    Some(gwsw::resolve(dataset, &format!("#{id}")))
}

fn described(collection: &str, f: &Feature, times: &mut HashMap<String, usize>) -> uuid::Uuid {
    let stated = |k: &str| f.props.get(k).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
    let network = Some(stated("stelsel_uri")).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("[{}] {}", stated("dataset"), stated("stelsel")));
    let mm = |p: &XY| p.map(|v| (v * 1000.0).round() as i64);
    let place: Vec<Vec<[i64; 2]>> = f.lines.iter().map(|(line, _)| line.iter().map(mm).collect()).chain([f.points.iter().map(mm).collect()]).collect();
    let description = format!("{:?}", (collection, network, stated("type"), stated("naam"), place));
    let nth = times.entry(description.clone()).or_default();
    *nth += 1;
    identity::derive(uuid::Uuid::nil(), &format!("{description}#{nth}"))
}

fn unstated(layer: &str, f: &Feature) -> gwsw::Unstated {
    gwsw::Unstated::by_gwsw(layer, |k| f.props.get(k).and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_f64().map(|n| n.to_string()))).filter(|v| !v.trim().is_empty()))
}

fn record(layer: &str, f: &Feature) -> ExtendedDataRecord {
    let unstated = unstated(layer, f);
    let system = unstated.system.then(|| (gwsw::SYSTEM_FIELD, gwsw::told(gwsw::SYSTEM_NOT_GIVEN).to_string()));
    let size = unstated.size.then(|| ("afmeting", gwsw::told(gwsw::SIZE_NOT_GIVEN).to_string()));
    let value = |k: &str, v: &serde_json::Value| if matches!(k, "stelsel_uri" | "dataset") { v.as_str().map(str::to_string) } else { text(v) };
    let ends = [("beginpunt_id", "uri_b"), ("eindpunt_id", "uri_e")].into_iter().filter_map(|(k, from)| qualified(f, from).map(|s| (k, identity::from_source(&s).to_string())));
    let rest = f.props.iter().filter(|(k, _)| !matches!(k.as_str(), "uri" | "uri_b" | "uri_e")).filter_map(|(k, v)| value(k, v).map(|s| (k.as_str(), s)));
    bridge::object_data(ends.chain(system).chain(size).chain(rest).take(40))
}

const GULLIES: &str = "aansluitingpunt";
const FROM_THE_MANHOLE_MM: f64 = 2.2;
const SAME_PLACE_METRES: f64 = 0.01;
const INVERTS: [&str; 2] = ["bob_beginpunt_leiding", "bob_eindpunt_leiding"];
const LEVELS: [&str; 3] = [INVERTS[0], INVERTS[1], "maaiveldhoogte"];

fn at_the_same_place(a: &Feature, b: &Feature) -> bool {
    let corners = |f: &Feature| -> Vec<XY> { f.lines.iter().flat_map(|(line, _)| line.iter().copied()).chain(f.points.iter().copied()).collect() };
    let (a, b) = (corners(a), corners(b));
    a.len() == b.len() && a.iter().zip(&b).all(|(p, q)| (p[0] - q[0]).hypot(p[1] - q[1]) <= SAME_PLACE_METRES)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    Nowhere,
    Elsewhere,
    AsImported,
    InItsPlaceWithEdits,
}

fn stated<'a>(f: &'a Feature, key: &str) -> &'a str {
    f.props.get(key).and_then(|v| v.as_str()).unwrap_or_default().trim()
}

fn system_of(f: &Feature) -> Option<&'static str> {
    gwsw::system(&gwsw::term(f.props.get("type")), &gwsw::term(f.props.get("stelseltype")))
}

fn contradict(a: &Feature, b: &Feature) -> bool {
    let [network, other_network] = [a, b].map(|f| stated(f, "stelsel"));
    let level = |f: &Feature, end: &str| f.props.get(end).and_then(|v| v.as_f64());
    let other_level = |end: &str| level(a, end).zip(level(b, end)).is_some_and(|(a, b)| ((a - b) * 100.0).round().abs() > 1.0);
    (network != other_network && !network.is_empty() && !other_network.is_empty())
        || system_of(a).zip(system_of(b)).is_some_and(|(a, b)| a != b)
        || INVERTS.into_iter().any(other_level)
}

fn preferred_of_each_first<'a, R: Ord>(features: &'a [Feature], ids: &[uuid::Uuid], rank: &dyn Fn(&uuid::Uuid, &Feature) -> R) -> Vec<&'a Feature> {
    let mut of_each: HashMap<uuid::Uuid, Vec<&Feature>> = HashMap::new();
    for (feature, id) in features.iter().zip(ids).rev() {
        of_each.entry(*id).or_default().push(feature);
    }
    for (id, records) in of_each.iter_mut().filter(|(_, records)| records.len() > 1) {
        records.sort_by_cached_key(|feature| rank(id, feature));
    }
    ids.iter().filter_map(|id| of_each.get_mut(id)?.pop()).collect()
}

fn told_again_by_another_dataset<R: Ord>(data: &[(String, Vec<Feature>)], ids: &[Vec<uuid::Uuid>], rank: &dyn Fn(&uuid::Uuid, &Feature) -> R) -> HashSet<uuid::Uuid> {
    let mut named: BTreeMap<(&str, String, &str), Vec<(uuid::Uuid, &Feature)>> = BTreeMap::new();
    for ((collection, features), ids) in data.iter().zip(ids) {
        for (feature, id) in features.iter().zip(ids).filter(|(feature, _)| !stated(feature, "naam").is_empty()) {
            named.entry((collection, gwsw::term(feature.props.get("type")), stated(feature, "naam"))).or_default().push((*id, feature));
        }
    }
    let (mut told, mut again) = (HashSet::new(), HashSet::new());
    for mut alike in named.into_values().filter(|alike| alike.len() > 1) {
        alike.sort_by_cached_key(|(id, feature)| Reverse(rank(id, feature)));
        let mut objects: Vec<(&Feature, Vec<&Feature>)> = Vec::new();
        for (id, feature) in alike {
            let told_before = |(first, others): &&mut (&Feature, Vec<&Feature>)| {
                first.props.get("dataset") != feature.props.get("dataset") && at_the_same_place(first, feature) && !contradict(first, feature) && !others.iter().any(|other| contradict(other, feature))
            };
            if let Some((_, others)) = objects.iter_mut().find(told_before) {
                others.push(feature);
                again.insert(id);
            } else {
                objects.push((feature, Vec::new()));
                told.insert(id);
            }
        }
    }
    again.retain(|id| !told.contains(id));
    again
}

#[derive(Clone, Copy, PartialEq)]
enum Redrawn {
    LongerPipe,
    Symbol,
}

pub(crate) const CUT: &str = "afgeknipt";

fn as_cut(lines: &[&EntityType], data: impl Iterator<Item = String>, unit: f64) -> String {
    let at = |v: f64| (v / unit).round() as i64;
    let mut parts: Vec<String> = lines
        .iter()
        .filter_map(|e| match e {
            EntityType::LwPolyline(p) => Some(
                format!("{} {} {} {} {:.6} {:.6} {:.6}|", at(p.elevation), at(p.thickness), at(p.constant_width), p.is_closed, p.normal.x, p.normal.y, p.normal.z)
                    + &p.vertices.iter().map(|v| format!("{} {} {:.6} {} {}", at(v.location.x), at(v.location.y), v.bulge, at(v.start_width), at(v.end_width))).collect::<Vec<_>>().join(","),
            ),
            _ => None,
        })
        .collect();
    parts.sort();
    let mut data: Vec<String> = data.filter(|d| d.split_once('=').is_none_or(|(k, _)| k != CUT)).collect();
    data.sort();
    parts.extend(data);
    identity::derive(uuid::Uuid::nil(), &parts.join(";")).simple().to_string()
}

fn polylines_of(drawn: &[&EntityType]) -> Option<Vec<Vec<XY>>> {
    drawn
        .iter()
        .map(|e| match e {
            EntityType::LwPolyline(p) if crate::object_data::value(e, "riool").is_none() => Some(p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect()),
            _ => None,
        })
        .collect()
}

fn length(line: &[XY]) -> f64 {
    line.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

fn off(p: XY, a: XY, b: XY) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy).max(1e-18)).clamp(0.0, 1.0);
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

fn straight(line: &[XY], tol: f64) -> bool {
    line.first().zip(line.last()).is_none_or(|(a, b)| line.iter().all(|p| off(*p, *a, *b) <= tol))
}

fn taken_over_straight(drawn: &[&EntityType], source: &[XY], unit: f64) -> bool {
    drawn.iter().any(|e| match e {
        EntityType::LwPolyline(p) => {
            let line: Vec<XY> = p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
            crate::object_data::value(e, "rol").as_deref() == Some("leiding")
                && p.vertices.iter().all(|v| v.bulge == 0.0)
                && straight(&line, 1e-3 * unit)
                && !moved_away(&line, source, unit)
        }
        _ => false,
    })
}

fn moved_away(line: &[XY], source: &[XY], unit: f64) -> bool {
    let (Some((a, b)), Some((p, q))) = (line.first().zip(line.last()), source.first().zip(source.last())) else { return false };
    let apart = |a: &XY, b: &XY| (a[0] - b[0]).hypot(a[1] - b[1]) > unit;
    (apart(a, p) && apart(b, q)) && (apart(a, q) && apart(b, p))
}

fn reaches_further(drawn: &[&EntityType], now: &vector::Drawn, tol: f64) -> bool {
    let Some(before) = polylines_of(drawn) else { return false };
    let on_now = |p: &XY| now.iter().any(|(l, _)| l.windows(2).any(|w| off(*p, w[0], w[1]) <= tol));
    before.iter().flatten().all(on_now) && now.iter().map(|(l, _)| length(l)).sum::<f64>() > before.iter().map(|l| length(l)).sum::<f64>() + tol
}

fn left_as_cut(drawn: &[&EntityType], unit: f64) -> bool {
    if polylines_of(drawn).is_none() || drawn.iter().any(|e| e.common().layer != drawn[0].common().layer) {
        return false;
    }
    drawn.iter().all(|e| crate::object_data::value(e, CUT).is_some_and(|m| m == as_cut(drawn, crate::object_data::fields(e).map(|(k, v)| format!("{k}={v}")), unit)))
}

pub fn import(site: &Site, collections: &[&str], progress: &dyn Fn(String)) -> Result<String, String> {
    let data = gwsw::fetch(site, collections, progress)?;
    let unit = bridge::target().map_or(1.0, |target| target.unit_factor);
    progress(tr("Riolering tekenen…", "Drawing the sewers…").into());
    place(site, &data, |drawn| NlcsOptions::for_map().as_drawn(drawn, crate::discipline::GWSW, unit))
}

pub(crate) fn place(site: &Site, data: &[(String, Vec<Feature>)], options: impl FnOnce(&[&EntityType]) -> NlcsOptions) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief", "no drawing active").to_string())?;
    let f = t.unit_factor;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let mut entities: Vec<EntityType> = Vec::new();
    let mut layers: Vec<LayerSpec> = Vec::new();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let doc = bridge::snapshot().ok();
    let opt = &match &doc {
        Some(doc) => options(&doc.model_space_entities().collect::<Vec<_>>()),
        None => options(&bridge::own_elements()?.iter().collect::<Vec<_>>()),
    };
    let k = opt.scale / 1000.0 * f;
    let known = doc.as_ref().map(|doc| (doc, Identities::read(doc, uuid::Uuid::nil())));
    let held: HashMap<uuid::Uuid, Vec<&EntityType>> =
        known.as_ref().map(|(doc, ids)| ids.holders().into_iter().map(|(id, hs)| (id, hs.into_iter().filter_map(|h| doc.get_entity(h)).collect())).collect()).unwrap_or_default();
    let next_part = |there: &[&EntityType]| known.as_ref().and_then(|(_, ids)| there.iter().map(|e| ids.get(e.common().handle).part).max()).map_or(0, |last| last + 1);
    let mut seen: HashSet<uuid::Uuid> = HashSet::new();
    let mut times = HashMap::new();
    let mut redrawn: Vec<(Redrawn, Vec<(Handle, String)>, std::ops::Range<usize>)> = Vec::new();
    let mut symbols: BTreeSet<&'static str> = BTreeSet::new();
    let imported = bridge::Imported::of("GWSW")?;
    let ids: Vec<Vec<uuid::Uuid>> = data
        .iter()
        .map(|(collection, features)| features.iter().map(|feat| qualified(feat, "uri").as_deref().map(identity::from_source).unwrap_or_else(|| described(collection, feat, &mut times))).collect())
        .collect();
    let is_label = |e: &EntityType| matches!(e, EntityType::Text(_) | EntityType::MText(_));
    let in_its_place = |e: &EntityType| is_label(e) || imported.as_drawn(e.common().handle).is_some_and(|now| !now.reshaped);
    let standing = |id: &uuid::Uuid| match held.get(id) {
        None => Standing::Nowhere,
        Some(there) if there.iter().all(|e| imported.left_as_drawn(e.common().handle)) => Standing::AsImported,
        Some(there) if there.iter().all(|e| in_its_place(e)) => Standing::InItsPlaceWithEdits,
        Some(_) => Standing::Elsewhere,
    };
    let named_by_a_pipe: HashSet<uuid::Uuid> = data.iter().flat_map(|(_, features)| features).flat_map(|f| ["uri_b", "uri_e"].map(|end| qualified(f, end))).flatten().map(|uri| identity::from_source(&uri)).collect();
    let moved_by_you: HashSet<&str> = data.iter().zip(&ids).flat_map(|((_, features), ids)| features.iter().zip(ids)).filter(|(_, id)| standing(id) == Standing::Elsewhere).map(|(feature, _)| stated(feature, "naam")).collect();
    let rank = |id: &uuid::Uuid, feature: &Feature| {
        let (lines, points) = vector::feature_to_drawing(site, feature, &*to_site, f, opt.clip);
        let standing = standing(id);
        let filled_in = feature.props.values().filter(|v| !v.is_null() && v.as_str() != Some("")).count();
        let levels = LEVELS.iter().filter(|level| !moved_by_you.contains(stated(feature, "naam")) && feature.props.get(**level).is_some_and(|v| v.is_number())).count();
        (!(lines.is_empty() && points.is_empty()), standing == Standing::InItsPlaceWithEdits, levels, standing >= Standing::AsImported, named_by_a_pipe.contains(id), standing, qualified(feature, "uri").is_some(), filled_in, Reverse(stated(feature, "dataset").to_string()))
    };
    let again = told_again_by_another_dataset(data, &ids, &rank);
    let (mut told_twice, mut doubles_of_yours) = (0, 0);
    let mut doubles: Vec<Vec<(Handle, String)>> = Vec::new();
    let mut yours = 0;
    let mut standing: Vec<Handle> = Vec::new();
    let (mut skipped, mut called_combined, mut without_status, mut kept_as_drawn, mut straightened) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let ensure = |s: &LayerSpec, layers: &mut Vec<LayerSpec>| {
        if !layers.iter().any(|layer| layer.name == s.name) {
            layers.push(s.clone());
        }
    };
    for ((collection, features), ids) in data.iter().zip(&ids) {
        let mut n = 0;
        for (feat, &id) in preferred_of_each_first(features, ids, &rank).into_iter().zip(ids) {
            let kind = gwsw::term(feat.props.get("type"));
            let network = gwsw::term(feat.props.get("stelseltype"));
            let system = gwsw::system(&kind, &network);
            let in_the_table = if collection == GULLIES { gwsw::system(&network, &kind) } else { system };
            let as_point = feat.lines.is_empty().then(|| nlcs::sewer_point(in_the_table, &kind)).flatten();
            let Some(object) = as_point.as_ref().map(|point| point.object).or_else(|| gwsw::nlcs_object(collection, feat)) else { continue };
            let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
            if lines.is_empty() && points.is_empty() {
                continue;
            }
            let source = qualified(feat, "uri");
            if !seen.insert(id) {
                skipped += 1;
                continue;
            }
            let there: &[&EntityType] = held.get(&id).map(Vec::as_slice).unwrap_or_default();
            let untouched = !there.is_empty() && there.iter().all(|e| imported.left_as_drawn(e.common().handle));
            let as_they_stand = || there.iter().map(|e| (e.common().handle, e.common().layer.clone()));
            let double = again.contains(&id);
            told_twice += usize::from(double);
            if double && (there.is_empty() || untouched) {
                if untouched {
                    doubles.push(as_they_stand().collect());
                }
                continue;
            }
            doubles_of_yours += usize::from(double);
            let drawn: Vec<&EntityType> = there.iter().filter(|e| !is_label(e)).copied().collect();
            let labelled = there.iter().any(|e| is_label(e));
            let stated = feat.props.get("ontwerp").and_then(|v| v.as_str());
            let status = if stated == Some("ja") { nlcs::Status::N } else { opt.status };
            let now = spec(object, status, opt, Element::G);
            let further = !drawn.is_empty() && !lines.is_empty() && reaches_further(&drawn, &lines, 1e-3 * f);
            let outgrows = further && left_as_cut(&drawn, 1e-3 * f);
            let line_layer = drawn.first().filter(|_| outgrows).map_or(now.name.as_str(), |e| e.common().layer.as_str());
            if further && !outgrows {
                kept_as_drawn += 1;
            }
            let old_circle = !points.is_empty() && !drawn.is_empty() && drawn.iter().all(|e| matches!(e, EntityType::Circle(_)));
            let becomes_symbol = old_circle && untouched;
            yours += usize::from(old_circle && !untouched && !double && drawn.iter().all(|e| crate::object_data::value(e, "riool").is_none()));
            let total = |ls: &vector::Drawn| ls.iter().map(|(l, _)| length(l)).sum::<f64>();
            let cut = opt.clip && !lines.is_empty() && total(&vector::feature_to_drawing(site, feat, &*to_site, f, false).0) > total(&lines) + 1e-3 * f;
            let lost_its_bends = !cut && !double && lines.len() == 1 && !straight(&lines[0].0, 1e-3 * f) && taken_over_straight(&drawn, &lines[0].0, f);
            straightened += usize::from(lost_its_bends);
            let line_again = lost_its_bends && !drawn.iter().any(|e| crate::object_data::value(e, "riool").is_none());
            if !drawn.is_empty() && !outgrows && !becomes_symbol && !line_again {
                skipped += 1;
                standing.extend(there.iter().map(|e| e.common().handle));
                called_combined += usize::from(!now.name.contains("-RI-GWA") && drawn.iter().any(|e| e.common().layer.contains("-RI-GWA")));
                continue;
            }
            if stated.is_none() && !outgrows && !becomes_symbol && !line_again {
                without_status += 1;
            }
            let mut d = opt.object_data.then(|| record(&now.name, feat));
            if let Some(d) = d.as_mut().filter(|_| cut) {
                let stored = d.values.iter().filter_map(|v| match v {
                    XDataValue::String(s) => Some(s.clone()),
                    _ => None,
                });
                let shapes = emit::polylines(&lines, line_layer, k, None);
                let mark = as_cut(&shapes.iter().collect::<Vec<_>>(), stored, 1e-3 * f);
                d.values.insert(0, XDataValue::String(format!("{CUT}={mark}")));
            }
            let first = entities.len();
            if !lines.is_empty() {
                if !outgrows {
                    ensure(&now, &mut layers);
                }
                entities.extend(emit::polylines(&lines, line_layer, k, d.as_ref()));
            }
            if !points.is_empty() && !outgrows {
                let s = spec(object, status, opt, Element::S);
                ensure(&s, &mut layers);
                let block = as_point.map(|point| point.block).or_else(|| nlcs::sewer_symbol_of(object));
                let (block, scale) = basisdata::placed_symbol(block, opt, f);
                symbols.insert(block);
                entities.extend(points.iter().map(|&at| emit::symbol(at, block, scale, &s.name, d.as_ref())));
            }
            if opt.labels && collection == "beheerput" && (if becomes_symbol { labelled } else { !labelled }) && !outgrows {
                let sys = system.unwrap_or("OVERIG");
                if let (Some(label), Some(at)) = (feat.props.get("naam").and_then(text), points.first()) {
                    if let Some(ts) = nlcs::object_by_name("RI", &format!("{sys}_PUTNUMMER")).map(|number| nlcs::text_layer(number, status, &opt.discipline, basisdata::text_mm(status))) {
                        ensure(&ts, &mut layers);
                        let mm = basisdata::text_mm(status);
                        let mut number = emit::text([at[0] + FROM_THE_MANHOLE_MM * k, at[1] + FROM_THE_MANHOLE_MM * k], &label, mm * k, 0.0, &ts.name, d.as_ref());
                        if let EntityType::Text(text) = &mut number {
                            text.style = opt.text_style(mm);
                            text.horizontal_alignment = TextHorizontalAlignment::Left;
                            text.vertical_alignment = TextVerticalAlignment::Bottom;
                        }
                        entities.push(number);
                    }
                }
            }
            let first_part = if line_again { next_part(there) } else { 0 };
            for (part, e) in entities[first..].iter_mut().enumerate() {
                e.common_mut().extended_data.add_record(identity::imported(id, first_part + part as u32, source.as_deref()));
            }
            if outgrows {
                redrawn.push((Redrawn::LongerPipe, drawn.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect(), first..entities.len()));
            } else if becomes_symbol {
                redrawn.push((Redrawn::Symbol, as_they_stand().collect(), first..entities.len()));
            }
            n += 1;
        }
        let title = gwsw::COLLECTIONS.iter().find(|(c, _)| c == collection).map(|(_, t)| *t).unwrap_or(collection.as_str());
        counts.push((title.to_string(), n));
    }
    crate::civiel::api::note("al_aanwezig", skipped);
    crate::civiel::api::note("status_onbekend", without_status);
    let kept_note = if kept_as_drawn > 0 {
        t!(
            " {} leidingen lopen in de bron verder dan in de tekening, maar hun getekende lijn is niet wat een eerder inlezen afknipte: die lijn is gehouden.",
            " {} pipes run further in the source than in the drawing, but their drawn line is not what an earlier import cut off: that line is kept.",
            kept_as_drawn
        )
    } else {
        String::new()
    };
    crate::civiel::api::note("niet_aangevuld", kept_as_drawn);
    let straight_note = if straightened > 0 {
        t!(
            " {} leidingen van uw riool lopen recht, terwijl de bron er bochten in tekent: hun lijn uit de bron staat erbij. Voer CIV_SEWER_GWSW uit om de bochten over te nemen.",
            " {} pipes of your sewer run straight, while the source draws bends in them: their line from the source is beside them. Run CIV_SEWER_GWSW to take the bends over.",
            straightened
        )
    } else {
        String::new()
    };
    crate::civiel::api::note("zonder_hun_bochten", straightened);
    let combined_note = if called_combined > 0 {
        t!(
            " {} daarvan liggen op een laag voor gemengd riool, terwijl de bron ze niet gemengd noemt; ze zijn niet verplaatst. Verwijder ze en lees opnieuw in om ze op de juiste laag te krijgen.",
            " {} of them lie on a layer for combined sewers, while the source does not call them combined; they were not moved. Erase them and import again to get them on the right layer.",
            called_combined
        )
    } else {
        String::new()
    };
    crate::civiel::api::note("ten_onrechte_op_gemengd", called_combined);
    let yours_note = if doubles_of_yours > 0 {
        t!(" {} staan er nog dubbel, omdat u een van de twee hebt veranderd.", " {} still stand there twice, because you changed one of the two.", doubles_of_yours)
    } else {
        String::new()
    };
    if entities.is_empty() && doubles.is_empty() && skipped > 0 {
        return Err(t!(
            "alle {} GWSW-objecten staan al in de tekening (dezelfde identiteit): niets toegevoegd. Verwijder ze eerst of maak het eerdere inlezen ongedaan om ze opnieuw in te lezen.{}{}{}{}",
            "all {} GWSW objects are in the drawing already (the same identity): nothing added. Erase them first or undo the earlier import to read them again.{}{}{}{}",
            skipped,
            yours_note,
            combined_note,
            kept_note,
            straight_note
        ));
    }
    if entities.is_empty() && doubles.is_empty() {
        return Err(tr("geen GWSW-riolering in het importgebied (niet elke gemeente publiceert haar stelsel)", "no GWSW sewer data in the import area (not every municipality publishes its network)").into());
    }
    let label = tr("GWSW-riolering", "GWSW sewers");
    let layers_used = entities.iter().map(|e| e.common().layer.as_str()).collect::<HashSet<_>>().len();
    let (written, completed, with_symbol, taken_out, locked_doubles) = bridge::credited(label, ["GWSW (Stichting RIONED / PDOK, CC0)".to_owned()], || {
        for spec in &layers {
            bridge::ensure_nlcs_layer(spec);
        }
        for symbol in &symbols {
            basisdata::ensure_official_symbol(symbol)?;
        }
        basisdata::ensure_label_styles(&entities)?;
        let objects = || redrawn.iter().map(|(_, old, _)| old).chain(&doubles);
        let locked: HashSet<String> = bridge::locked_by_hand(label, &objects().flatten().map(|(_, layer)| layer.clone()).collect::<Vec<_>>())?.into_iter().map(|layer| normalize_name(&layer)).collect();
        let whole = |old: &&Vec<(Handle, String)>| !old.iter().any(|(_, layer)| locked.contains(&normalize_name(layer)));
        let old: Vec<(Handle, String)> = objects().filter(whole).flatten().cloned().collect();
        let removed = bridge::remove_imported(label, &old)?;
        let gone = |old: &[(Handle, String)]| old.iter().all(|(h, _)| removed.contains(h));
        let kept: Vec<&std::ops::Range<usize>> = redrawn.iter().filter(|(_, old, _)| !gone(old)).map(|(_, _, new)| new).collect();
        let replaced = |what: Redrawn| redrawn.iter().filter(|(redrawn, old, _)| *redrawn == what && gone(old)).count();
        let (completed, with_symbol) = (replaced(Redrawn::LongerPipe), replaced(Redrawn::Symbol));
        let entities: Vec<EntityType> = entities.into_iter().enumerate().filter(|(i, _)| !kept.iter().any(|r| r.contains(i))).map(|(_, e)| e).collect();
        let written = bridge::add_imported_entities(label, "GWSW", entities, crate::gis::crs::position("EPSG:28992", &site.crs))?;
        if !written.drawn.is_empty() {
            bridge::note_as_shared(label, "GWSW", standing);
        }
        Ok((written, completed, with_symbol, doubles.iter().flatten().filter(|(h, _)| removed.contains(h)).count(), doubles.iter().filter(|double| !gone(double)).count()))
    })?;
    bridge::show_project_area();
    crate::civiel::api::note("aangevuld", completed);
    let parts: Vec<String> = counts.iter().filter(|(_, n)| *n > 0).map(|(t, n)| format!("{t}: {n}")).collect();
    let mut msg = format!("GWSW — {} — {} {} {} {}.", parts.join(", "), written.in_drawing(), tr("elementen op", "entities on"), layers_used, tr("NLCS-lagen", "NLCS layers"));
    if without_status > 0 {
        msg.push_str(&t!(
            " {} objecten zeggen niet of ze bestaand of ontwerp zijn (GWSW StatusFunctioneren of WijzeVanInwinning): getekend als bestaand.",
            " {} objects do not say whether they are existing or design (GWSW StatusFunctioneren or WijzeVanInwinning): drawn as existing.",
            without_status
        ));
    }
    if completed > 0 {
        msg.push_str(&t!(
            " {} leidingen die eerder aan de rand van het importgebied waren afgeknipt, lopen nu zo ver als het gebied reikt.",
            " {} pipes that were cut off at the edge of the import area before now run as far as the area reaches.",
            completed
        ));
    }
    if with_symbol > 0 {
        msg.push_str(&t!(
            " {} putten en kolken die als cirkel in de tekening stonden, kregen hun NLCS-symbool.",
            " {} manholes and gullies that stood in the drawing as a circle got their NLCS symbol.",
            with_symbol
        ));
    }
    if yours > 0 {
        msg.push_str(&t!(" {} cirkels zijn na het inlezen veranderd; die bleven zo.", " {} circles were changed after the import; those were left as they are.", yours));
    }
    if told_twice > 0 {
        msg.push_str(&t!(
            " {} objecten levert de bron twee keer, uit twee gemeentelijke bestanden; {} daarvan staan één keer in de tekening.",
            " The source delivers {} objects twice, from two municipal datasets; {} of them stand in the drawing once.",
            told_twice,
            told_twice - doubles_of_yours - locked_doubles
        ));
    }
    msg.push_str(&yours_note);
    if locked_doubles > 0 {
        msg.push_str(&t!(" {} staan er nog dubbel, omdat hun laag vergrendeld is.", " {} still stand there twice, because their layer is locked.", locked_doubles));
    }
    if taken_out > 0 {
        msg.push_str(&t!(" {} dubbele elementen zijn uit de tekening gehaald.", " {} doubled entities were taken out of the drawing.", taken_out));
    }
    let found = |what: Redrawn| redrawn.iter().filter(|(redrawn, _, _)| *redrawn == what).count();
    let (locked, still_circles) = (found(Redrawn::LongerPipe) - completed, found(Redrawn::Symbol) - with_symbol);
    if still_circles > 0 {
        msg.push_str(&t!(
            " {} putten en kolken liggen op een vergrendelde laag en bleven een cirkel.",
            " {} manholes and gullies lie on a locked layer and stayed a circle.",
            still_circles
        ));
    }
    if locked > 0 {
        msg.push_str(&t!(
            " {} afgeknipte leidingen liggen op een vergrendelde laag en zijn niet aangevuld.",
            " {} cut-off pipes lie on a locked layer and were not completed.",
            locked
        ));
    }
    msg.push_str(&kept_note);
    msg.push_str(&straight_note);
    if skipped > 0 {
        msg.push_str(&t!(" {} objecten stonden al in de tekening en zijn overgeslagen.", " {} objects were in the drawing already and were skipped.", skipped));
        msg.push_str(&combined_note);
    }
    Ok(written.tell(msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::replacement_test_host::Drawing;
    use ocs_plugin_api::host::codec::CadDocument;
    use std::sync::Arc;

    fn place(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Result<String, String> {
        super::place(site, data, |_| opt.clone())
    }

    fn gully(x: f64, dataset: &str, version: &str, ground: Option<f64>) -> Feature {
        let mut f = Feature { points: vec![[x, 425_000.0]], ..Default::default() };
        for (k, v) in [("type", format!("http://data.gwsw.nl/{version}/totaal/Straatkolk")), ("naam", "K1".into()), ("dataset", format!("https://apps.gwsw.nl/item_config?dataset={dataset}"))] {
            f.props.insert(k.into(), v.into());
        }
        f.props.insert("maaiveldhoogte".into(), ground.into());
        f
    }

    fn delivered(gullies: Vec<Feature>) -> [(String, Vec<Feature>); 1] {
        [("aansluitingpunt".to_string(), gullies)]
    }

    fn symbols_in(host: &Drawing) -> Vec<(f64, String, String)> {
        let doc = host.doc.lock().unwrap();
        doc.model_space_entities().filter_map(|e| match e { EntityType::Insert(i) => Some((i.insert_point.x, i.block_name.clone(), i.common.layer.clone())), _ => None }).collect()
    }

    fn with_a_drawing(tab_id: u64, test: impl FnOnce(&Drawing, &Site)) {
        crate::settings::with_test_file(|| {
            let host = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: host.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let site = Site { origin_e: 105_000.0, origin_n: 425_000.0, width: 40.0, height: 40.0, ..Site::default() };
            bridge::with_command_context(target, None, None, || test(&host, &site));
        });
    }

    #[test]
    fn a_gully_that_two_datasets_deliver_is_drawn_once_with_its_symbol() {
        with_a_drawing(143_305, |host, site| {
            let gullies = vec![gully(105_000.0, "Barneveld", "1.6", None), gully(105_000.005, "Utrecht", "1.5", Some(2.26)), gully(105_010.0, "Utrecht", "1.5", None)];
            place(site, &delivered(gullies), &NlcsOptions::default()).unwrap();
            assert_eq!(symbols_in(host), [105_000.005, 105_010.0].map(|x| (x, "B-SRI-KOLK_STRAAT-SO".to_string(), "B-WE-RI-HWA_KOLK_STRAATKOLK-S".to_string())));
        });
    }

    #[test]
    fn a_gully_that_stands_elsewhere_does_not_take_away_the_one_in_its_place() {
        with_a_drawing(143_306, |host, site| {
            let (moved, in_place) = (gully(105_000.0, "Barneveld", "1.6", None), gully(105_000.005, "Utrecht", "1.5", None));
            place(site, &delivered(vec![moved.clone()]), &NlcsOptions::default()).unwrap();
            {
                let mut doc = host.doc.lock().unwrap();
                let handle = doc.model_space_entities().next().unwrap().common().handle;
                let Some(EntityType::Insert(symbol)) = doc.get_entity_mut(handle) else { panic!("the gully is a symbol") };
                symbol.insert_point.x += 20.0;
            }
            place(site, &delivered(vec![in_place.clone()]), &NlcsOptions::default()).unwrap();
            let _ = place(site, &delivered(vec![moved, in_place]), &NlcsOptions::default());
            assert_eq!(symbols_in(host).iter().map(|(x, _, _)| *x).collect::<Vec<_>>(), [105_020.0, 105_000.005]);
        });
    }

    #[test]
    fn two_datasets_that_agree_leave_one_gully_and_two_systems_leave_two() {
        let from = |dataset: &str, key: &str, value: &str| {
            let mut gully = gully(105_000.0, dataset, "1.5", None);
            gully.props.insert(key.into(), value.into());
            gully
        };
        let [waste, storm] = ["Vuilwaterstelsel", "Hemelwaterstelsel"].map(|system| format!("http://data.gwsw.nl/1.5/totaal/{system}"));
        let uri = "https://data.example.nl/id/kolk/1";
        for (gullies, left) in [
            ([from("Barneveld", "uri", uri), from("Utrecht", "uri", uri)], 1),
            ([from("Barneveld", "stelseltype", &waste), from("Utrecht", "stelseltype", &storm)], 2),
            ([from("Barneveld", "stelseltype", &waste), from("Utrecht", "stelseltype", "")], 1),
        ] {
            with_a_drawing(143_308, |host, site| {
                place(site, &delivered(gullies.to_vec()), &NlcsOptions::default()).unwrap();
                assert_eq!(symbols_in(host).len(), left);
            });
        }
    }

    #[test]
    fn of_two_copies_of_a_pipe_the_one_with_levels_stays_unless_the_other_was_edited() {
        let pipe = |dataset: &str, levels: Option<[f64; 2]>| {
            let mut pipe = gully(105_000.0, dataset, "1.5", None);
            pipe.lines = vec![(vec![[105_000.0, 425_000.0], [105_010.0, 425_000.0]], false)];
            pipe.points.clear();
            pipe.props.insert("type".into(), "http://data.gwsw.nl/1.5/totaal/GemengdRiool".into());
            for (end, level) in INVERTS.into_iter().zip(levels.into_iter().flatten()) {
                pipe.props.insert(end.into(), level.into());
            }
            pipe
        };
        let of = |pipes: &[&Feature]| [("beheerleiding".to_string(), pipes.iter().map(|&pipe| pipe.clone()).collect::<Vec<_>>())];
        let (bare, measured) = (pipe("A", None), pipe("B", Some([2.0, 1.9])));
        for (edited, left) in [(false, Some("2.0".to_string())), (true, None)] {
            with_a_drawing(143_309, |host, site| {
                let drawn = || host.doc.lock().unwrap().model_space_entities().map(|e| (e.common().handle, crate::object_data::value(e, INVERTS[0]).map(str::to_string))).collect::<Vec<_>>();
                place(site, &of(&[&bare]), &NlcsOptions::default()).unwrap();
                if edited {
                    for e in host.doc.lock().unwrap().entities_mut() {
                        e.common_mut().color = ocs_plugin_api::host::codec::Color::from_index(3);
                    }
                }
                let _ = place(site, &of(&[&bare, &measured]), &NlcsOptions::default());
                let once = drawn();
                assert_eq!(once.iter().map(|(_, level)| level.clone()).collect::<Vec<_>>(), [left]);
                let _ = place(site, &of(&[&bare, &measured]), &NlcsOptions::default());
                assert_eq!(drawn(), once);
            });
        }
    }

    #[test]
    fn a_manhole_with_levels_has_its_shaft_in_ifc() {
        with_a_drawing(143_307, |host, site| {
            let mut manhole = gully(105_000.0, "Utrecht", "1.5", Some(2.0));
            manhole.props.insert("type".into(), "http://data.gwsw.nl/1.5/totaal/Inspectieput".into());
            manhole.props.insert("hoogte_put".into(), 1500.into());
            manhole.props.insert("breedte_put".into(), 800.into());
            place(site, &[("beheerput".to_string(), vec![manhole])], &NlcsOptions::default()).unwrap();
            let doc = host.doc.lock().unwrap().clone();
            let source = crate::ifc::Source { doc: &doc, f: 1.0, site: Some(site), name: "riool.dwg".into(), drawing: None };
            let written = String::from_utf8(crate::ifc::export(&source, &Default::default(), Vec::new(), &mut Default::default()).unwrap()).unwrap();
            assert!(written.contains("IFCCIRCLEPROFILEDEF(.AREA.,$,$,0.4)"), "{written}");
            assert!(written.lines().any(|line| line.contains("IFCEXTRUDEDAREASOLID") && line.ends_with(",1.5);")), "{written}");
        });
    }

    #[test]
    fn a_larger_area_completes_a_cut_pipe_on_the_layer_it_was_drawn_on() {
        crate::settings::with_test_file(|| {
            let host = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = bridge::Target { sender: host.clone(), tab_id: 143_301, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let area = |metres| Site { origin_e: 105_000.0, origin_n: 425_000.0, width: metres, height: metres, ..Site::default() };
            let pipe = |kind: &str| {
                let mut f = Feature { lines: vec![(vec![[105_000.0, 425_000.0], [105_030.0, 425_000.0]], Default::default())], ..Default::default() };
                for (k, v) in [("type", kind), ("naam", "K1-K2"), ("uri", "http://example.org/k1-k2")] {
                    f.props.insert(k.into(), v.into());
                }
                [("beheerleiding".to_string(), vec![f])]
            };
            let drawn = || -> Vec<(String, f64)> {
                let doc = host.doc.lock().unwrap();
                doc.model_space_entities()
                    .filter_map(|e| match e {
                        EntityType::LwPolyline(p) => Some((p.common.layer.clone(), p.vertices.last().unwrap().location.x)),
                        _ => None,
                    })
                    .collect()
            };
            bridge::with_command_context(target, None, None, || {
                place(&area(20.0), &pipe("GemengdRiool"), &NlcsOptions::default()).unwrap();
                let combined = "B-WE-RI-GWA_RIOOLLEIDING-G".to_string();
                assert_eq!(drawn(), [(combined.clone(), 105_010.0)]);
                place(&area(40.0), &pipe("DIT_riool"), &NlcsOptions::default()).unwrap();
                assert_eq!(drawn(), [(combined.clone(), 105_020.0)]);
                {
                    let mut doc = host.doc.lock().unwrap();
                    let handle = doc.model_space_entities().next().unwrap().common().handle;
                    let Some(EntityType::LwPolyline(p)) = doc.get_entity_mut(handle) else { panic!("the pipe is a polyline") };
                    p.vertices[0].location.x += 1.0;
                }
                assert!(place(&area(100.0), &pipe("DIT_riool"), &NlcsOptions::default()).is_err());
                assert_eq!(drawn(), [(combined, 105_020.0)]);
            });
        });
    }
}
