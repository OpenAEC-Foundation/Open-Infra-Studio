use std::collections::{HashMap, HashSet};

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::host::{ExtendedDataRecord, XDataValue};

use crate::basisdata::NlcsOptions;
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

pub fn import(site: &Site, collections: &[&str], opt: &NlcsOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let data = gwsw::fetch(site, collections, progress)?;
    progress(tr("Riolering tekenen…", "Drawing the sewers…").into());
    place(site, &data, opt)
}

pub fn place(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief", "no drawing active").to_string())?;
    let f = t.unit_factor;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let k = opt.scale / 1000.0 * f;
    let mut entities: Vec<EntityType> = Vec::new();
    let mut layers: Vec<LayerSpec> = Vec::new();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let doc = bridge::snapshot().ok();
    let held: HashMap<uuid::Uuid, Vec<&EntityType>> = doc
        .as_ref()
        .map(|doc| Identities::read(doc, uuid::Uuid::nil()).holders().into_iter().map(|(id, hs)| (id, hs.into_iter().filter_map(|h| doc.get_entity(h)).collect())).collect())
        .unwrap_or_default();
    let mut seen: HashSet<uuid::Uuid> = HashSet::new();
    let mut times = HashMap::new();
    let mut outgrown: Vec<(Vec<(Handle, String)>, std::ops::Range<usize>)> = Vec::new();
    let (mut skipped, mut called_combined, mut called_round, mut without_status, mut kept_as_drawn) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let ensure = |s: &LayerSpec, layers: &mut Vec<LayerSpec>| {
        if !layers.iter().any(|layer| layer.name == s.name) {
            layers.push(s.clone());
        }
    };
    for (collection, features) in data {
        let mut n = 0;
        for feat in features {
            let Some(object) = gwsw::nlcs_object(collection, feat) else { continue };
            let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
            if lines.is_empty() && points.is_empty() {
                continue;
            }
            let source = qualified(feat, "uri");
            let id = source.as_deref().map(identity::from_source).unwrap_or_else(|| described(collection, feat, &mut times));
            if !seen.insert(id) {
                skipped += 1;
                continue;
            }
            let there: &[&EntityType] = held.get(&id).map(Vec::as_slice).unwrap_or_default();
            let label = |e: &&EntityType| matches!(e, EntityType::Text(_) | EntityType::MText(_));
            let drawn: Vec<&EntityType> = there.iter().filter(|e| !label(e)).copied().collect();
            let labelled = there.iter().any(label);
            let stated = feat.props.get("ontwerp").and_then(|v| v.as_str());
            let status = if stated == Some("ja") { nlcs::Status::N } else { opt.status };
            let now = spec(object, status, opt, Element::G);
            let further = !drawn.is_empty() && !lines.is_empty() && reaches_further(&drawn, &lines, 1e-3 * f);
            let outgrows = further && left_as_cut(&drawn, 1e-3 * f);
            let line_layer = drawn.first().filter(|_| outgrows).map_or(now.name.as_str(), |e| e.common().layer.as_str());
            if further && !outgrows {
                kept_as_drawn += 1;
            }
            called_round += usize::from(polylines_of(&drawn).is_some() && drawn.iter().any(|e| gwsw::is_wrongly_called_round(feat, &e.common().layer)));
            if !drawn.is_empty() && !outgrows {
                skipped += 1;
                called_combined += usize::from(!now.name.contains("-RI-GWA") && drawn.iter().any(|e| e.common().layer.contains("-RI-GWA")));
                continue;
            }
            if stated.is_none() && !outgrows {
                without_status += 1;
            }
            let total = |ls: &vector::Drawn| ls.iter().map(|(l, _)| length(l)).sum::<f64>();
            let cut = opt.clip && !lines.is_empty() && total(&vector::feature_to_drawing(site, feat, &*to_site, f, false).0) > total(&lines) + 1e-3 * f;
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
                entities.extend(emit::markers(&points, &s.name, 0.6 * k, d.as_ref()));
            }
            if opt.labels && collection == "beheerput" && !labelled && !outgrows {
                let sys = gwsw::family(&gwsw::term(feat.props.get("type")), &gwsw::term(feat.props.get("stelseltype")));
                if let (Some(label), Some(at)) = (feat.props.get("naam").and_then(text), points.first()) {
                    if let Some(ts) = nlcs::object_by_name("RI", &format!("{sys}_PUTNUMMER")).map(|number| spec(number, status, opt, Element::T)) {
                        ensure(&ts, &mut layers);
                        entities.push(emit::text([at[0] + 1.2 * k, at[1] + 1.2 * k], &label, 1.8 * k, 0.0, &ts.name, d.as_ref()));
                    }
                }
            }
            let longest = lines.iter().map(|(line, _)| line).max_by(|a, b| length(a).total_cmp(&length(b)));
            if let (true, false, Some(line), Some(size)) = (opt.labels && collection == "beheerleiding", labelled, longest, gwsw::size(feat)) {
                let readable = length(line) > 12.0 * k || !gwsw::is_round(feat);
                if let Some((at, angle)) = emit::label_spot(line).filter(|_| readable) {
                    let ts = spec(object, status, opt, Element::T);
                    let height = 1.8 * k;
                    let turn = emit::readable(angle);
                    let above = [at[0] - turn.sin() * 0.9 * height, at[1] + turn.cos() * 0.9 * height];
                    let words = [Some(size), gwsw::material_word(feat).map(str::to_owned)].into_iter().flatten().collect::<Vec<_>>().join(" ");
                    ensure(&ts, &mut layers);
                    entities.push(emit::text(above, &words, height, turn, &ts.name, d.as_ref()));
                }
            }
            for (part, e) in entities[first..].iter_mut().enumerate() {
                e.common_mut().extended_data.add_record(identity::imported(id, part as u32, source.as_deref()));
            }
            if outgrows {
                outgrown.push((drawn.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect(), first..entities.len()));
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
    let round_note = if called_round > 0 {
        t!(
            " {} leidingen liggen op de laag van een ronde buis, terwijl de bron een andere vorm noemt; ze zijn niet verplaatst en tellen in de hoeveelheden als rond. Verwijder ze en lees opnieuw in om ze op de juiste laag te krijgen.",
            " {} pipes lie on the layer of a round pipe, while the source gives another shape; they were not moved and count as round in the quantities. Erase them and import again to get them on the right layer.",
            called_round
        )
    } else {
        String::new()
    };
    crate::civiel::api::note("ten_onrechte_op_rond", called_round);
    if entities.is_empty() && skipped > 0 {
        return Err(t!(
            "alle {} GWSW-objecten staan al in de tekening (dezelfde identiteit): niets toegevoegd. Verwijder ze eerst of maak het eerdere inlezen ongedaan om ze opnieuw in te lezen.{}{}{}",
            "all {} GWSW objects are in the drawing already (the same identity): nothing added. Erase them first or undo the earlier import to read them again.{}{}{}",
            skipped,
            combined_note,
            round_note,
            kept_note
        ));
    }
    if entities.is_empty() {
        return Err(tr("geen GWSW-riolering in het importgebied (niet elke gemeente publiceert haar stelsel)", "no GWSW sewer data in the import area (not every municipality publishes its network)").into());
    }
    let label = tr("GWSW-riolering", "GWSW sewers");
    let layers_used = entities.iter().map(|e| e.common().layer.as_str()).collect::<HashSet<_>>().len();
    let (handles, completed) = bridge::credited(label, ["GWSW (Stichting RIONED / PDOK, CC0)".to_owned()], || {
        for spec in &layers {
            bridge::ensure_nlcs_layer(spec);
        }
        let old: Vec<(Handle, String)> = outgrown.iter().flat_map(|(old, _)| old.iter().cloned()).collect();
        let removed: HashSet<Handle> = if old.is_empty() { HashSet::new() } else { bridge::remove_drawn(label, &old)?.into_iter().collect() };
        let kept: Vec<&std::ops::Range<usize>> = outgrown.iter().filter(|(old, _)| !old.iter().all(|(h, _)| removed.contains(h))).map(|(_, new)| new).collect();
        let completed = outgrown.len() - kept.len();
        let entities: Vec<EntityType> = entities.into_iter().enumerate().filter(|(i, _)| !kept.iter().any(|r| r.contains(i))).map(|(_, e)| e).collect();
        Ok((bridge::add_imported_entities(label, "GWSW", entities)?, completed))
    })?;
    bridge::zoom_extents();
    crate::civiel::api::note("aangevuld", completed);
    let parts: Vec<String> = counts.iter().filter(|(_, n)| *n > 0).map(|(t, n)| format!("{t}: {n}")).collect();
    let mut msg = format!("GWSW — {} — {} {} {} {}.", parts.join(", "), handles.len(), tr("elementen op", "entities on"), layers_used, tr("NLCS-lagen", "NLCS layers"));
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
    if outgrown.len() > completed {
        msg.push_str(&t!(
            " {} afgeknipte leidingen liggen op een vergrendelde laag en zijn niet aangevuld.",
            " {} cut-off pipes lie on a locked layer and were not completed.",
            outgrown.len() - completed
        ));
    }
    msg.push_str(&round_note);
    msg.push_str(&kept_note);
    if skipped > 0 {
        msg.push_str(&t!(" {} objecten stonden al in de tekening en zijn overgeslagen.", " {} objects were in the drawing already and were skipped.", skipped));
        msg.push_str(&combined_note);
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::replacement_test_host::Drawing;
    use ocs_plugin_api::host::codec::CadDocument;
    use std::sync::Arc;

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
                let combined = "B-XX-RI-GWA_RIOOLLEIDING-G".to_string();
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
