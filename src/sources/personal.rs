use std::collections::BTreeSet;

use serde_json::Value as Json;

use super::fetch::{Area, Field};
use super::form::{self, Delivery, Form, Question, StatusSource};
use super::forms::question;
use crate::lang::tr;

pub(super) fn next(form: &Form, path: &std::path::Path) -> String {
    if !form.personal {
        return "edit the file; then >GIS_FORM_CHECK FORM=<id> BY=<somebody else>".into();
    }
    let edit = if form.questions.is_empty() { "" } else {
        tr("Vul je antwoorden in het bestand in en verwijder de beantwoorde vragen uit questions. ", "Put your answers in the file and remove the answered questions from questions. ")
    };
    format!("{edit}>GIS_FORM_SAVE FORM=\"{}\"", path.display())
}

fn datum(project: &Area, name: &str, q: &Question) -> String {
    let stated = q.seen.iter().flat_map(|e| e.says.split_whitespace()).filter_map(crate::datum::Datum::coded)
        .find(|d| crate::gis::crs::is_vertical(&d.to_string()));
    let example = stated.or_else(|| {
        let [w, s, e, n] = project.lonlat()?;
        crate::gis::crs::in_netherlands((w + e) / 2.0, (s + n) / 2.0).then_some(crate::datum::Datum::NAP)
    });
    let mut ask = format!("{} {name}? {} meaning.properties.{name}  \"datum\": \"EPSG:<code>\".",
        tr("Welk peil is nul voor", "Which level is zero for"), tr("Zet de code van het hoogtepeil van de leverancier in", "Put the supplier's vertical datum code in"));
    if let Some(level) = example {
        ask.push_str(&format!(" {} {} {} \"datum\": \"{level}\".", tr("Alleen als de leverancier", "Only if the supplier specifies"), level.name(), tr("noemt, gebruik je", "use")));
    }
    ask
}

pub(super) fn conflicting_units(form: &Form) -> Vec<String> {
    let Some(m) = &form.meaning else { return Vec::new() };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return Vec::new() };
    m.properties.iter().filter_map(|(name, source)| {
        let field = source.from.as_ref()?;
        let given = source.unit.as_ref()?;
        let (named, _) = super::propose::unit(&Field { name: field.clone(), ..Field::default() }, kind.property(name)?)?;
        (!named.means(given)).then(|| format!("«{field}» {} {named}, {} {given}.", tr("noemt", "says"), tr("je koos", "you chose")))
    }).collect()
}

fn elevation(sample: &[Json]) -> Question {
    let z = super::forms::sample_z(sample);
    let fields = sample.iter().filter_map(|row| row["properties"].as_object()).flat_map(|row| row.iter())
        .filter(|(name, value)| !matches!(name.to_lowercase().as_str(), "id" | "gid" | "fid" | "objectid") && super::meaning::number(value).is_some())
        .map(|(name, _)| name).collect::<BTreeSet<_>>();
    let field = fields.first().map_or("…", |f| f.as_str());
    let source = if z.is_some() { serde_json::json!({"geometry":"z","unit":"m"}) } else { serde_json::json!({"from":field,"unit":"m"}) };
    let choices = fields.into_iter().cloned().chain(z.map(|v| format!("z ({v})"))).collect::<Vec<_>>().join(", ");
    question("properties.elevation", format!("{} {choices} {} meaning.properties  \"elevation\": {source}. {}",
        tr("Welk veld of welke z geeft de hoogte?", "Which field or z coordinate gives the elevation?"),
        tr("Bijvoorbeeld voor meters zet je in", "For example, for metres put in"),
        tr("Vul de werkelijke eenheid in en voeg datum toe als je het hoogtepeil kent.", "Use the actual unit and add datum if you know the height reference.")), Vec::new())
}

pub(super) fn prepare(form: &mut Form, sample: &[Json], project: &Area) -> Option<String> {
    if !form.personal {
        return None;
    }
    form.check = None;
    let mut ask = Vec::new();
    let mut used = BTreeSet::new();
    if let Some(meaning) = &mut form.meaning {
        let kind = meaning.kind.as_deref().and_then(|id| form.kinds.get(id));
        if let Some(kind) = kind {
            if matches!(crate::things::kinds::without_revision(&kind.kind), "contour" | "spot_height") && !meaning.properties.contains_key("elevation") {
                ask.push(elevation(sample));
            }
            for (name, source) in &mut meaning.properties {
                let Some(property) = kind.property(name).filter(|p| p.quantity.is_some()) else { continue };
                if property.quantity == Some(crate::things::kinds::Quantity::Number) && property.unit.is_none() && source.unit.is_none() {
                    source.unit = Some(property.own_unit().clone());
                    continue;
                }
                let unit = source.unit.take().unwrap_or_else(|| property.own_unit().clone());
                let claim = format!("properties.{name}.unit");
                meaning.evidence.remove(&claim);
                let field = source.from.as_deref().unwrap_or(name);
                ask.push(question(claim, format!("{} «{field}»? {} {unit} {} meaning.properties.{name}  \"unit\": \"{unit}\". {} {}.",
                    tr("Welke eenheid gebruikt", "Which unit does the supplier use for"), tr("Voor", "For"), tr("zet je in", "put in"), tr("Mogelijkheden", "Choices include"), property.units_it_reads()), Vec::new()));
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
            "status" => {
                let Some(StatusSource::Field(rule)) = form.meaning.as_ref().and_then(|m| m.status.as_ref()) else { continue };
                let mut words = format!("{}? {} meaning.status.map. {}", q.ask,
                    tr("Zet de woorden bij de juiste status in", "Match the words to their status in"),
                    tr("Gebruik existing voor bestaand, planned voor gepland en disused voor buiten gebruik. Een onbekende status wordt getekend als bestaand.",
                       "Use existing for current objects, planned for future ones and disused for those out of use. Unknown status is drawn like existing."));
                for (term, _) in super::draft::counted(sample, &rule.field, &[]) {
                    if form::tells_gone(&rule.field, &term) && !rule.map.contains_key(&term) {
                        words.push_str(&format!(" {} «{term}» {} filter.", tr("Al weg? Dan klopt het voorstel om", "Already gone? The proposal excludes"),
                            tr("weg te laten met", "with")));
                        form.filter.push(form::Filter { field: rule.field.clone(), op: form::Op::NotEqual, value: Some(Json::String(term)) });
                    }
                }
                words
            }
            "properties.height.unit" if form.delivery != Delivery::Objects =>
                tr(r#"Zijn de hoogtes in meters? Zet dan in meaning.properties.height  "unit": "m". Voor voet is dat "unit": "ft", voor Amerikaanse landmeetvoet "unit": "us-ft"."#,
                   r#"Are the heights in metres? In meaning.properties.height put  "unit": "m". For feet use "unit": "ft", for US survey feet "unit": "us-ft"."#).into(),
            "properties.height" if form.delivery == Delivery::Heights => {
                let ground = tr(r#"Voor de grond zelf zet je in meaning  "model": "ground"."#, r#"For bare ground put in meaning  "model": "ground"."#);
                let surface = tr(r#"Voor de bovenkant van bomen en gebouwen zet je in meaning  "model": "surface"."#, r#"For the tops of trees and buildings put in meaning  "model": "surface"."#);
                let (first, second) = if form.url.to_ascii_lowercase().contains("dsm") { (surface, ground) } else { (ground, surface) };
                format!("{} {first} {second}", tr("Wat is er gemeten?", "What was measured?"))
            }
            _ if name.is_some() => datum(project, name.unwrap(), &q),
            "axis_order" => tr(r#"Welke coördinaat staat voorop? Zet in het formulier  "axis_order": "east-north" voor oost eerst of "axis_order": "north-east" voor noord eerst. Controleer de ligging met een bekend punt."#,
                               r#"Which coordinate comes first? Put  "axis_order": "east-north" for east first or "axis_order": "north-east" for north first in the form. Check the position against a known point."#).into(),
            "start" if form.meaning.as_ref().is_some_and(|m| m.kind.as_deref().and_then(|id| form.kinds.get(id)).is_some_and(|k|
                m.properties.keys().any(|n| k.end_of(n).is_some()) || m.relations.keys().any(|n| k.role_end(n).is_some()))) =>
                tr(r#"Welk punt is het begin van de lijn? Zet in meaning  "start": "first_vertex" voor het eerste of "start": "last_vertex" voor het laatste punt."#,
                   r#"Which point starts the line? In meaning put  "start": "first_vertex" for the first point or "start": "last_vertex" for the last."#).into(),
            claim if claim.starts_with("find") || claim == "tiles" || claim == "request_crs" || claim == "encoding.band.nodata" || claim.ends_with(".missing") => q.ask,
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
