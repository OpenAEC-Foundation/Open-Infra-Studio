use std::collections::BTreeSet;

use serde_json::Value as Json;

use super::form::{Delivery, Form, Question};
use super::forms::question;
use crate::lang::tr;

pub(super) fn next(form: &Form) -> String {
    if !form.personal {
        return "edit the file; then >GIS_FORM_CHECK FORM=<id> BY=<somebody else>".into();
    }
    let edit = if form.questions.is_empty() { "" } else {
        tr("Vul je antwoorden in het bestand in en verwijder de beantwoorde vragen uit questions. ", "Put your answers in the file and remove the answered questions from questions. ")
    };
    format!("{edit}>GIS_FORM_SAVE FORM={}", form.id)
}

fn datum(form: &Form, name: &str, q: &Question) -> String {
    let stated = q.seen.iter().flat_map(|e| e.says.split_whitespace()).filter_map(crate::datum::Datum::coded)
        .find(|d| d.name() != d.to_string());
    let example = match form.crs.as_deref() {
        Some("EPSG:28992") => 5709,
        Some("EPSG:3067") => 3900,
        Some("EPSG:2056") => 5728,
        Some("EPSG:25832" | "EPSG:25833") => 7837,
        _ => 5703,
    };
    let level = stated.unwrap_or_else(|| crate::datum::Datum::known(example));
    format!("{} {name}? {} {}? {} meaning.properties.{name}  \"datum\": \"{level}\". {}",
        tr("Welk peil is nul voor", "Which level is zero for"), tr("Is dat", "Is it"), level.name(),
        tr("Zo ja, zet in", "If so, put in"), tr("Anders vul je de EPSG-code van het hoogtepeil van de leverancier in.", "Otherwise use the EPSG code of the supplier's height datum."))
}

pub(super) fn prepare(form: &mut Form, sample: &[Json]) -> Option<String> {
    if !form.personal {
        return None;
    }
    form.check = None;
    let mut ask = Vec::new();
    let mut used = BTreeSet::new();
    if let Some(meaning) = &mut form.meaning {
        let kind = meaning.kind.as_deref().and_then(|id| form.kinds.get(id));
        if let Some(kind) = kind {
            for (name, source) in &mut meaning.properties {
                let Some(property) = kind.property(name).filter(|p| p.quantity.is_some()) else { continue };
                let unit = source.unit.take().unwrap_or_else(|| property.own_unit().clone());
                let claim = format!("properties.{name}.unit");
                meaning.evidence.remove(&claim);
                let field = source.from.as_deref().unwrap_or(name);
                ask.push(question(claim, format!("{} «{field}» {unit}? {} meaning.properties.{name}  \"unit\": \"{unit}\". {} {}.",
                    tr("Is de eenheid van", "Is the unit of"), tr("Zo ja, zet in", "If so, put in"), tr("Mogelijkheden", "Choices include"), property.units_it_reads()), Vec::new()));
            }
        }
        used = meaning.fields_read();
    }
    for mut q in std::mem::take(&mut form.questions) {
        let name = q.claim.strip_prefix("properties.").and_then(|s| s.strip_suffix(".datum"));
        q.ask = match q.claim.as_str() {
            "status" if form.meaning.as_ref().is_some_and(|m| m.status.is_none()) =>
                tr(r#"Staan deze objecten er al? Zet dan in meaning  "status": {"all":"existing"}. Zijn ze gepland, zet dan "status": {"all":"planned"}. Laat status weg als je het niet weet."#,
                   r#"Are these objects already there? In meaning put  "status": {"all":"existing"}. For planned objects use "status": {"all":"planned"}. If unsure, leave status out."#).into(),
            "properties.height.unit" if form.delivery != Delivery::Objects =>
                tr(r#"Zijn de hoogtes in meters? Zet dan in meaning.properties.height  "unit": "m". Voor voet is dat "unit": "ft", voor Amerikaanse landmeetvoet "unit": "us-ft"."#,
                   r#"Are the heights in metres? In meaning.properties.height put  "unit": "m". For feet use "unit": "ft", for US survey feet "unit": "us-ft"."#).into(),
            "properties.height" if form.delivery == Delivery::Heights => {
                let ground = tr(r#"Voor de grond zelf zet je in meaning  "model": "ground"."#, r#"For bare ground put in meaning  "model": "ground"."#);
                let surface = tr(r#"Voor de bovenkant van bomen en gebouwen zet je in meaning  "model": "surface"."#, r#"For the tops of trees and buildings put in meaning  "model": "surface"."#);
                let (first, second) = if form.url.to_ascii_lowercase().contains("dsm") { (surface, ground) } else { (ground, surface) };
                format!("{} {first} {second}", tr("Wat is er gemeten?", "What was measured?"))
            }
            _ if name.is_some() => datum(form, name.unwrap(), &q),
            "start" if form.meaning.as_ref().is_some_and(|m| m.kind.as_deref().and_then(|id| form.kinds.get(id)).is_some_and(|k|
                m.properties.keys().any(|n| k.end_of(n).is_some()) || m.relations.keys().any(|n| k.role_end(n).is_some()))) =>
                tr(r#"Welk punt is het begin van de lijn? Zet in meaning  "start": "first_vertex" voor het eerste of "start": "last_vertex" voor het laatste punt."#,
                   r#"Which point starts the line? In meaning put  "start": "first_vertex" for the first point or "start": "last_vertex" for the last."#).into(),
            claim if claim.starts_with("find") || claim == "tiles" || claim == "request_crs" || claim.ends_with(".missing") => q.ask,
            _ => continue,
        };
        if !q.claim.starts_with("find") {
            q.seen.clear();
        }
        ask.push(q);
    }
    form.questions = ask;
    let omitted: BTreeSet<_> = sample.iter().filter_map(|row| row["properties"].as_object()).flat_map(|row| row.keys())
        .filter(|field| !used.contains(*field)).map(String::as_str).collect();
    (!omitted.is_empty()).then(|| format!("{} {}.", tr("Niet overgenomen uit het voorbeeld, zelf toe te voegen in meaning.properties", "Sample fields left out, which you can add under meaning.properties"),
        omitted.into_iter().collect::<Vec<_>>().join(", ")))
}
