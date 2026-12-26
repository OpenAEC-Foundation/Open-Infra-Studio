use std::collections::HashSet;

use ocs_plugin_api::dialog::TextStyle;
use ocs_plugin_api::host::HostApi;
use uuid::Uuid;

use super::review::Review;
use super::{chosen, redraw, spawn, Apply, Panel, PANEL};
use crate::bridge;
use crate::civiel::api::Args;
use crate::lang::tr;
use crate::things::kinds::with_unit;
use crate::things::record::Layer;
use crate::things::{change, reconcile, update, views};

fn in_drawing<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let target = bridge::target().ok_or_else(|| tr("Er is geen tekening open.", "No drawing is open.").to_string())?;
    bridge::with_command_context(target, bridge::site(), None, || bridge::keeping_reads(f))
}

fn told(panel: &mut Panel, outcome: Result<String, String>) {
    panel.message = Some(match outcome {
        Ok(says) => (TextStyle::Success, says),
        Err(e) => (TextStyle::Danger, e),
    });
}

pub fn show(ids: Vec<Uuid>) {
    std::thread::spawn(move || {
        let shown = in_drawing(|| {
            let doc = bridge::view().ok_or_else(|| tr("De tekening is nu niet te lezen.", "The drawing cannot be read right now.").to_string())?;
            let wanted: HashSet<Uuid> = ids.into_iter().collect();
            let handles: Vec<_> = reconcile::index(&doc).into_iter().filter(|(id, _)| wanted.contains(id)).flat_map(|(_, hs)| hs).collect();
            if handles.is_empty() {
                return Err(tr("Dat staat niet meer in de tekening.", "That is no longer in the drawing.").to_string());
            }
            let mut bbox: Option<[f64; 4]> = None;
            for h in &handles {
                let Some(e) = doc.get_entity(*h) else { continue };
                let b = e.as_entity().bounding_box();
                if ![b.min.x, b.min.y, b.max.x, b.max.y].iter().all(|v| v.is_finite()) {
                    continue;
                }
                bbox = Some(match bbox {
                    Some([a, c, d, f]) => [a.min(b.min.x), c.min(b.min.y), d.max(b.max.x), f.max(b.max.y)],
                    None => [b.min.x, b.min.y, b.max.x, b.max.y],
                });
            }
            bridge::select(&handles)?;
            if let Some([x0, y0, x1, y1]) = bbox {
                let margin = ((x1 - x0).max(y1 - y0) * 0.5).max(10.0 * bridge::target().map_or(1.0, |t| t.unit_factor));
                bridge::zoom_window([x0 - margin, y0 - margin], [x1 + margin, y1 + margin])?;
            }
            Ok(())
        });
        if let Err(e) = shown {
            PANEL.lock().unwrap().message = Some((TextStyle::Warning, e));
            redraw(None);
        }
    });
}

pub fn answer(host: &mut dyn HostApi, question: &'static str, answer: String, ids: HashSet<Uuid>) {
    spawn(Some(host), tr("Beantwoorden…", "Answering…").into(), move |_| {
        let outcome = in_drawing(|| change::answer(question, &answer, &ids).map(|(_, says)| says));
        Box::new(move |panel: &mut Panel| told(panel, outcome)) as Apply
    });
}

pub fn set(host: &mut dyn HostApi, layer: Layer) {
    let (ids, row, typed) = {
        let panel = PANEL.lock().unwrap();
        (chosen::ids(&panel), chosen::row(&panel).cloned(), panel.typed.clone())
    };
    let Some(row) = row else { return };
    let raw = if row.terms.is_empty() { chosen::raw_of(&row, &typed) } else { row.terms.get(PANEL.lock().unwrap().term).map(|(code, _)| code.clone()).unwrap_or_default() };
    if raw.is_empty() {
        PANEL.lock().unwrap().message = Some((TextStyle::Warning, tr("Typ eerst de nieuwe waarde.", "Type the new value first.").into()));
        return redraw(Some(host));
    }
    let shown = row.terms.iter().find(|(code, _)| *code == raw).map_or_else(|| with_unit(typed.trim().trim_end_matches(row.unit).trim(), row.unit), |(_, word)| word.clone());
    let as_what = match layer {
        Layer::Designed => tr("als ontwerp", "as design"),
        _ => tr("als correctie", "as correction"),
    };
    chosen::expect(&mut PANEL.lock().unwrap(), &row.property, shown.clone(), layer);
    spawn(Some(host), tr("Wijzigen…", "Changing…").into(), move |_| {
        let what = match row.property.as_str() {
            change::STATUS => change::Set::Status(raw),
            change::LIES => change::Set::Lies(raw),
            property => change::Set::Property(property.to_string(), raw),
        };
        let outcome = in_drawing(|| change::set(&ids, what, layer)).map(|_| format!("{}: {shown}, {as_what}.", row.name));
        Box::new(move |panel: &mut Panel| {
            if outcome.is_ok() {
                panel.typed.clear();
            } else {
                chosen::again();
            }
            told(panel, outcome);
        }) as Apply
    });
}

pub fn to_source(host: &mut dyn HostApi) {
    let (ids, row) = {
        let panel = PANEL.lock().unwrap();
        (chosen::ids(&panel), chosen::row(&panel).cloned())
    };
    let Some(row) = row else { return };
    if let Some(supplied) = row.supplied.clone() {
        chosen::expect(&mut PANEL.lock().unwrap(), &row.property, supplied, Layer::Supplied);
    }
    spawn(Some(host), tr("Terug naar de bron…", "Back to the source…").into(), move |_| {
        let outcome = in_drawing(|| change::set(&ids, change::Set::Supplied(row.property.clone()), Layer::Corrected)).map(|_| format!("{}: {}", row.name, tr("weer wat de bron zegt.", "back to what the source says.")));
        Box::new(move |panel: &mut Panel| {
            if outcome.is_err() {
                chosen::again();
            }
            told(panel, outcome)
        }) as Apply
    });
}

pub fn back(host: &mut dyn HostApi, step: u32) {
    let Some(id) = PANEL.lock().unwrap().chosen.as_ref().and_then(|c| c.ids.first().copied()) else { return };
    spawn(Some(host), tr("Terugzetten…", "Returning…").into(), move |_| {
        let outcome = in_drawing(|| change::back(id, step)).map(|(_, says)| says);
        Box::new(move |panel: &mut Panel| told(panel, outcome)) as Apply
    });
}

pub fn look(host: &mut dyn HostApi) {
    let picked = {
        let panel = PANEL.lock().unwrap();
        panel.present_picked.checked_sub(1).and_then(|i| panel.present.get(i)).map(|p| (p.form.clone(), p.name.clone()))
    };
    let Some((form, name)) = picked else { return };
    PANEL.lock().unwrap().review = None;
    spawn(Some(host), format!("{name}: {}", tr("kijken wat er bij de bron veranderd is…", "looking at what changed at the source…")), move |cancelled| {
        let progress = |m: String| {
            {
                let mut panel = PANEL.lock().unwrap();
                if panel.busy.is_none() {
                    return;
                }
                panel.busy = Some(m);
            }
            redraw(None);
        };
        let looked = in_drawing(|| update::look(&Args::of(&[("FORM", form.clone()), (update::TO_THE_SITE, "1".into())]), cancelled, &progress));
        Box::new(move |panel: &mut Panel| match looked {
            Ok((json, _)) => {
                let review = Review::of(&form, &name, &json);
                if review.items.is_empty() && review.confirmed == 0 && !review.fills_in {
                    let head = if review.notes.is_empty() { tr("Niets veranderd bij de bron sinds je het plaatste.", "Nothing changed at the source since you placed it.") } else { tr("Niets om over te nemen van de bron.", "Nothing to take over from the source.") };
                    panel.message = Some((TextStyle::Success, std::iter::once(head.to_string()).chain(review.notes.iter().cloned()).collect::<Vec<_>>().join(" ")));
                } else {
                    panel.review = Some(review);
                }
            }
            Err(e) => panel.message = Some((TextStyle::Danger, e)),
        }) as Apply
    });
}

pub fn take(host: &mut dyn HostApi) {
    let Some(args) = PANEL.lock().unwrap().review.as_ref().map(Review::args) else { return };
    spawn(Some(host), tr("Overnemen…", "Taking over…").into(), move |_| {
        let outcome = in_drawing(|| update::take(&args)).map(|(json, says)| match json["taken"].as_u64() {
            Some(0) => says,
            _ => {
                let n = |key: &str| json[key].as_u64().unwrap_or(0);
                let failed: Vec<&str> = json["failed"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str).collect();
                let failed = if failed.is_empty() { String::new() } else { format!(" {}: {}", tr("Niet overgenomen", "Not taken over"), failed.join("; ")) };
                let positions = json["positions"].as_str().map(|said| format!(" {said}")).unwrap_or_default();
                let measured = if n("renewed") > 0 { format!(", {} {}", n("renewed"), tr("met nieuwe meetwaarden", "with new measured values")) } else { String::new() };
                format!(
                    "{}: {} {}, {} {}, {} {}{measured}.{positions} {}{failed}",
                    tr("Overgenomen", "Taken over"),
                    n("new"),
                    tr("nieuw", "new"),
                    n("changed"),
                    tr("veranderd", "changed"),
                    n("gone"),
                    tr("weg", "gone"),
                    tr("Ongedaan maken zet alles in één stap terug.", "Undo puts everything back in one step.")
                )
            }
        });
        Box::new(move |panel: &mut Panel| {
            if outcome.is_ok() {
                panel.review = None;
            }
            told(panel, outcome);
        }) as Apply
    });
}

pub fn quantities(host: &mut dyn HostApi) {
    spawn(Some(host), tr("Hoeveelheden tellen…", "Counting quantities…").into(), move |_| {
        let outcome = in_drawing(|| {
            bridge::as_one_step(tr("Open Infra: hoeveelheden", "Open Infra: quantities"), || views::create_quantities(Vec::new(), None, crate::basisdata::NlcsOptions::default().scale, None))
        })
        .map(|v| {
            let csv = v["csv"].as_str().map(std::path::Path::new).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            format!("{} {} {} {csv}, {}", tr("Hoeveelhedenstaat", "Quantity table"), v["name"].as_str().unwrap_or_default(), tr("staat naast de kaart, en als tabel in", "stands beside the map, and as a table in"), tr("naast de tekening.", "beside the drawing."))
        });
        Box::new(move |panel: &mut Panel| told(panel, outcome)) as Apply
    });
}
