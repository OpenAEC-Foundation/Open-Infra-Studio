use serde_json::Value as Json;

use super::fetch::{Area, Field};
use super::form::{self, AnswerChoice, Delivery, Form, Question, StatusSource};
use super::forms::question;
use super::{draft, meaning};
use crate::lang::tr;
use crate::things::kinds::{Kind, Plan, Property, Quantity, ValueType};
use crate::things::record::Status;
use crate::things::units::Unit;

pub(super) fn next(form: &Form, path: &std::path::Path) -> String {
    if !form.personal {
        return "edit the file; then >GIS_FORM_CHECK FORM=<id> BY=<somebody else>".into();
    }
    let Some(q) = form.questions.first() else { return format!(">GIS_FORM_SAVE FORM=\"{}\"", path.display()) };
    let answer = if suggested_choice(form).is_some() { "1" } else if q.choices.is_empty() || q.claim.ends_with(".datum") { tr("<antwoord>", "<answer>") } else { tr("<keuze>", "<choice>") };
    format!(">GIS_FORM_SAVE FORM={} QUESTION=1 ANSWER={answer}", form.id)
}

pub(super) fn suggested_choice(form: &Form) -> Option<usize> {
    let q = form.questions.first()?;
    if !q.claim.ends_with(".missing.0") { return None; }
    q.choices.iter().position(|c| c.value == "yes")
}

pub(super) fn choice(value: impl Into<String>, label: impl Into<String>) -> AnswerChoice {
    AnswerChoice { value: value.into(), label: label.into(), samples: Vec::new(), source: None, status: None, exclude: None, then: Vec::new() }
}

pub(super) fn ask(claim: impl Into<String>, text: impl Into<String>, choices: Vec<AnswerChoice>) -> Question {
    Question { choices, ..question(claim, text, Vec::new()) }
}

pub(super) fn optional(mut choices: Vec<AnswerChoice>) -> Vec<AnswerChoice> {
    choices.push(choice("none", tr("Geen van deze, laat leeg", "None of these, leave blank")));
    choices
}

pub(super) fn status_choices() -> Vec<AnswerChoice> {
    let mut choices = Vec::new();
    choices.push(choice("gone", tr("Al verwijderd, niet tekenen", "Already removed, do not draw")));
    for status in Status::ALL {
        let value = serde_json::to_value(status).unwrap();
        let label = if status == Status::Unknown {
            tr("Weet ik niet, teken als bestaand met onbekende status", "I don't know, draw like existing with unknown status")
        } else { crate::things::views::status_word(status, draft::language()) };
        choices.push(choice(value.as_str().unwrap(), label));
    }
    choices
}

pub(super) fn field_name(field: &str) -> &str {
    match field {
        super::city::HIGHEST => tr("het hoogste punt van het gebouw", "the highest point of the building"),
        super::city::LOWEST => tr("het laagste punt van het gebouw", "the lowest point of the building"),
        super::city::CEILING => tr("de onderkant boven de doorgang", "the underside above the passage"),
        super::city::VOLUME => tr("de inhoud van het gebouw", "the volume of the building"),
        _ => field,
    }
}

pub(super) fn number(text: &str) -> String {
    if draft::language() == "nl" && text.parse::<f64>().is_ok() { text.replace('.', ",") } else { text.to_owned() }
}

pub(super) fn range(lo: f32, hi: f32) -> String {
    format!("{} {} {}", number(&lo.to_string()), tr("tot", "to"), number(&hi.to_string()))
}

pub(super) fn unit_question(claim: &str, title: &str, units: &[&str], samples: &[String], optional: bool) -> Question {
    let mut choices: Vec<_> = units.iter().map(|&u| choice(u, match u {
        "m" => tr("Meter (m)", "Metres (m)"),
        "cm" => tr("Centimeter (cm)", "Centimetres (cm)"),
        "mm" => tr("Millimeter (mm)", "Millimetres (mm)"),
        "km" => tr("Kilometer (km)", "Kilometres (km)"),
        "in" => tr("Inch (in)", "Inches (in)"),
        "ft" => tr("Voet (ft)", "Feet (ft)"),
        "us-ft" => tr("Amerikaanse landmeetvoet (us-ft)", "US survey feet (us-ft)"),
        _ => u,
    })).collect();
    if optional { choices.push(choice("unknown", tr("Weet ik niet, laat de meting weg", "I don't know, omit the measurement"))); }
    let mut prompt = format!("{} {title}?", tr("Welke eenheid hoort bij", "Which unit is used for"));
    if !samples.is_empty() { prompt.push_str(&format!(" {} {}", tr("Bijvoorbeeld", "For example"), samples.iter().map(|s| number(s)).collect::<Vec<_>>().join(", "))); }
    ask(format!("{claim}.unit"), prompt, choices)
}

pub(super) fn units(property: &Property) -> Vec<&str> {
    if let Some(unit) = &property.unit {
        if property.quantity == Some(Quantity::Number) {
            return if unit.converts_to(&Unit::of("W")) { vec!["W", "kW"] } else { vec![unit.text()] };
        }
    }
    standard_units(property.quantity).to_vec()
}

fn standard_units(quantity: Option<Quantity>) -> &'static [&'static str] {
    match quantity {
        Some(Quantity::Elevation) => &["m", "ft", "us-ft", "cm", "mm"],
        Some(Quantity::Length) => &["m", "ft", "us-ft", "cm", "mm", "in", "km"],
        Some(Quantity::Area) => &["m2", "ha", "km2", "ft2", "acre"],
        Some(Quantity::Volume) => &["m3", "l", "ft3"],
        Some(Quantity::Flow) => &["m3/s", "m3/h", "l/s"],
        Some(Quantity::Angle) => &["deg", "gon", "rad"],
        _ => &["1", "%"],
    }
}

pub(super) fn datum_question(claim: &str, title: &str) -> Question {
    let help = tr("Kies een naam of geef het hoogtepeil of de verticale EPSG-code op.", "Choose a name or enter the height reference or vertical EPSG code.");
    ask(format!("{claim}.datum"), format!("{} «{title}»? {help}", tr("Welk hoogtepeil hoort bij", "Which height reference is used for")),
        vec![choice("unknown", tr("Weet ik niet, zonder hoogtepeil", "I don't know, no height reference"))])
}

pub(super) fn empty_question(claim: &str, field: &str, value: f32, count: usize) -> Question {
    let title = crate::lang::tr_format!("«{field}» is {value} bij {count} objecten.", "In {count} objects «{field}» is {value}.");
    missing_question(claim, &title)
}

pub(super) fn missing_question(claim: &str, title: &str) -> Question {
    let text = if claim == "levels.missing.0" {
        crate::lang::tr_format!("Betekent 0 dat een meting ontbreekt in deze kolommen? {title}",
            "Does 0 mean a missing measurement in these columns? {title}")
    } else {
        format!("{title} {}", tr("Betekent dit dat de meting ontbreekt?", "Does this mean no measurement?"))
    };
    ask(claim, text,
        vec![choice("yes", tr("Ja, niet gemeten", "Yes, not measured")), choice("no", tr("Nee, echte meting", "No, real measurement")),
            choice("unknown", tr("Weet ik niet, laat deze waarde weg", "I don't know, omit this value"))])
}

fn catalogue_question(form: &Form, q: Question) -> Question {
    let Some(step) = form.find.last() else { return q };
    let mut choices = Vec::new();
    let text = match q.claim.as_str() {
        "find.link" => {
            choices.push(choice("keep", &step.link));
            choices.extend(q.seen.iter().map(|e| choice(&e.says, &e.says)));
            tr("Welk veld wijst het bestand aan?", "Which column links to the file?")
        }
        "find.where" => {
            let current = step.only.first().and_then(|f| f.value.as_ref()).and_then(meaning::text);
            choices.push(choice("keep", current.as_deref().unwrap_or(tr("Alle bestanden in het gebied", "All files in the area"))));
            for (i, e) in q.seen.iter().enumerate() {
                let label = serde_json::from_str::<form::Filter>(&e.says).ok().and_then(|f| meaning::text(&f.value?))
                    .unwrap_or_else(|| e.says.clone());
                choices.push(choice(i.to_string(), label));
            }
            tr("Welke bestanden tellen mee?", "Which files should be included?")
        }
        "find.next" => tr("Geef het veld met de volgende pagina, of none als dit alles is.", "Enter the next page field or none if this is all."),
        claim if claim.ends_with(".newest") => tr("Welk veld geeft de nieuwste datum? Geef none voor geen voorkeur.", "Which column gives the latest date? Enter none for no preference."),
        _ => return ask(q.claim, format!("{} {}", q.ask, tr("Toch doorgaan?", "Continue anyway?")), vec![choice("yes", tr("Ja", "Yes"))]),
    };
    Question { ask: text.into(), choices, ..q }
}

pub(super) fn offered(form: &Form) -> std::collections::BTreeSet<String> {
    let mut fields = form.meaning.as_ref().map(form::Meaning::fields_read).unwrap_or_default();
    for q in form.questions.iter().filter(|q| q.multiple) {
        fields.extend(q.choices.iter().filter(|c| c.value.parse::<usize>().is_ok()).map(|c| c.label.clone()));
    }
    for choice in form.questions.iter().flat_map(|q| &q.choices) {
        if let Some(source) = &choice.source { fields.extend(source.fields()); }
        if let Some(status) = &choice.status { fields.insert(status.field.clone()); }
        if let Some(key) = choice.value.strip_prefix("key:") { fields.insert(key.into()); }
    }
    fields
}

fn update_columns(form: &mut Form) {
    let offered = offered(form);
    for (field, info) in &mut form.draft_columns {
        if !offered.contains(field) {
            *info = form::DraftColumn { number: info.number, private: !info.selectable(field), reason: info.reason.take(), ..Default::default() };
        }
    }
    let Some(m) = &form.meaning else { return };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return };
    let assigned = m.properties.iter().filter_map(|(name, source)| {
        let field = source.from.as_deref().or(source.template.as_deref()).or(source.geometry.map(|_| "Z"))?;
        Some(form::Evidence::words(format!("{} ← {field}", draft::property_name(kind, name)), "assigned"))
    }).collect::<Vec<_>>();
    for q in &mut form.questions {
        if picks_field(q) || matches!(q.claim.as_str(), "identifier" | "extra" | "assign") {
            q.seen.retain(|e| e.at != "assigned");
            q.seen.extend_from_slice(&assigned);
        }
    }
}

pub(crate) fn omit_addresses(form: &Form, layer: &str, rows: &mut [Json]) -> Vec<String> {
    let Some(meaning) = form.meaning(layer).filter(|_| form.personal) else { return Vec::new() };
    let mut notes = Vec::new();
    for field in meaning.fields_read() {
        let mut count = 0;
        for row in &mut *rows {
            let Some(value) = row["properties"].get_mut(&field) else { continue };
            if super::columns::contains_address(value) {
                *value = Json::Null;
                count += 1;
            }
        }
        if count > 0 {
            notes.push(crate::lang::tr_format!(
                "«{field}» · Aantal waarden weggelaten vanwege een e-mailadres: {count}.",
                "«{field}» · Values left out because they contain an email address: {count}."));
        }
    }
    notes
}

pub(super) fn private_column(field: &str) -> String {
    crate::lang::tr_format!(
        "Kolom «{field}» is overgeslagen omdat deze persoonsgegevens kan bevatten. Kies een andere kolom.",
        "Column «{field}» was left out because it may contain personal data. Choose another column.")
}

fn local_references(form: &mut Form, project: Option<&Area>) {
    if !form.questions.iter().any(|q| q.claim.ends_with(".datum") || q.claim == "request_crs") { return; }
    let site = form.draft_sample.as_ref().map(|site| Area { bbox: site.area, crs: site.crs.clone() });
    let Some(area) = site.as_ref().or(project) else { return };
    let Some([w, s, e, n]) = area.lonlat() else { return };
    let heights = crate::gis::crs::height_systems((w + e) / 2.0, (s + n) / 2.0);
    for q in &mut form.questions {
        let codes = if q.claim == "request_crs" {
            super::forms::local_systems(area)
        } else if q.claim.ends_with(".datum") {
            heights.iter().take(3).map(|s| s.to_string()).collect()
        } else { continue };
        q.choices.retain(|c| !crate::gis::crs::is_code(&c.value));
        q.choices.splice(0..0, codes.into_iter().map(|code| {
            let label = crate::gis::crs::known(&code).filter(|_| crate::gis::crs::is_vertical(&code)).map(|info| {
                let name = info.name.strip_suffix(" height").unwrap_or(&info.name);
                let area = info.region.split(" - ").next().unwrap_or_default();
                format!("{name} ({area}) · {code}")
            }).unwrap_or_else(|| super::forms::crs_name(&code));
            choice(code, label)
        }));
    }
}

pub(super) fn prepare(form: &mut Form, sample: &[Json], project: &Area) {
    if !form.personal { return; }
    if !form.draft_columns.is_empty() {
        form.draft_sample = form.check.as_mut().and_then(|check| check.sample.take());
    }
    form.check = None;
    for q in std::mem::take(&mut form.questions) {
        let question = match q.claim.as_str() {
            _ if !q.choices.is_empty() || q.claim.ends_with(".datum") && form.delivery == Delivery::Objects => q,
            "properties.height.unit" if form.delivery != Delivery::Objects => unit_question("properties.height", tr("hoogte", "height"), standard_units(Some(Quantity::Elevation)), &[], false),
            "properties.height.datum" => {
                if let Some(code) = form.crs.as_deref().and_then(crate::gis::crs::vertical_part) {
                    if let Some(height) = form.meaning.as_mut().and_then(|m| m.properties.get_mut("height")) {
                        height.datum = Some(code.into());
                        continue;
                    }
                }
                ask(q.claim, tr("Welk hoogtepeil hoort bij de metingen? Kies of geef de naam of de verticale EPSG-code.",
                    "Which height reference applies to the measurements? Choose or enter its name or vertical EPSG code."), Vec::new())
            }
            "properties.height" if form.delivery == Delivery::Heights => ask("properties.height", tr("Wat is er gemeten?", "What was measured?"), vec![
                choice("ground", tr("De grond", "Bare ground")), choice("surface", tr("De bovenkant van bomen en gebouwen", "Tops of trees and buildings"))]),
            "axis_order" => ask("axis_order", tr("Welke coördinaat staat voorop?", "Which coordinate comes first?"), vec![choice("east-north", tr("Oost", "East")), choice("north-east", tr("Noord", "North"))]),
            "request_crs" => ask("request_crs", tr("In welk stelsel kan de leverancier de gegevens leveren? Kies de naam of geef de EPSG-code.",
                "Which system can the supplier deliver? Choose its name or enter its EPSG code."), Vec::new()),
            "start" if needs_start(form) => start_question(),
            claim if claim.starts_with("find") => catalogue_question(form, q),
            _ => continue,
        };
        form.questions.push(question);
    }
    super::columns::missing_parts(form, sample);
    levels(form, true, true, true);
    local_references(form, Some(project));
    if sample.len() > 1 && form.meaning.as_ref().is_some_and(|m| m.identifier.is_empty()) {
        let used = offered(form);
        let mut choices = Vec::new();
        for (field, info) in &form.draft_columns {
            if used.contains(field) || !info.selectable(field) || info.reason.is_some() { continue; }
            let values = sample.iter().filter_map(|row| meaning::text(&row["properties"][field])).collect::<std::collections::BTreeSet<_>>();
            if values.len() != sample.len() || !values.iter().all(|v| super::columns::code(v)) { continue; }
            let mut option = choice(format!("key:{field}"), field);
            option.samples = info.examples.clone();
            choices.push(option);
        }
        if !choices.is_empty() {
            form.questions.push(ask("identifier", tr("Elke waarde komt hier maar één keer voor. Welke kolom herkent hetzelfde object bij een update?",
                "Each value occurs once here. Which column identifies the same object on a later update?"), optional(choices)));
        }
    }
    super::remaining::prepare(form);
    update_columns(form);
}

fn needs_start(form: &Form) -> bool {
    form.meaning.as_ref().is_some_and(|m| m.start.is_none() && m.kind.as_deref().and_then(|id| form.kinds.get(id)).is_some_and(|k|
        m.properties.keys().any(|n| k.end_of(n).is_some()) || m.relations.keys().any(|n| k.role_end(n).is_some())))
}

fn start_question() -> Question {
    ask("start", tr("Welk punt is het begin van de lijn?", "Which point starts the line?"), vec![
        choice("first_vertex", tr("Het eerste punt in het bestand", "The first point in the file")), choice("last_vertex", tr("Het laatste punt in het bestand", "The last point in the file")), choice("unknown", tr("Weet ik niet, eindwaarden blijven onbekend", "I don't know, leave end values unknown"))])
}

fn invalid() -> String {
    tr("Kies een getoond antwoord op een open vraag.", "Choose one of the answers shown for an open question.").into()
}

fn picks_field(q: &Question) -> bool {
    q.choices.iter().any(|c| c.source.is_some() || c.status.is_some())
}

fn levels(form: &mut Form, unit: bool, datum: bool, zero: bool) {
    if form.delivery != Delivery::Objects || !form.personal { return; }
    form.questions.sort_by_key(|q| !picks_field(q));
    if form.questions.first().is_some_and(picks_field) { return; }
    let Some(m) = &form.meaning else { return };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return };
    for (part, collect) in [("unit", unit), ("datum", datum), ("missing.0", zero)] {
        if !collect { continue; }
        let level = |q: &Question| {
            let (name, suffix) = q.claim.strip_prefix("properties.")?.split_once('.')?;
            if suffix != part || q.seen.iter().any(|e| e.at == "unit_conflict") { return None; }
            let source = m.properties.get(name)?;
            let field = source.from.as_deref().unwrap_or("Z");
            let property = kind.property(name)?;
            if part == "unit" && property.quantity != Some(Quantity::Elevation) {
                if property.quantity != Some(Quantity::Length) || !q.choices.iter().any(|c| c.value == "m") { return None; }
                if !kind.properties.values().any(|p| p.quantity == Some(Quantity::Elevation) && p.sum_of.iter().any(|part| part == name)) { return None; }
            }
            Some((field, property.quantity))
        };
        let fields = form.questions.iter().filter_map(|q| {
            let (field, quantity) = level(q)?;
            let caption = q.seen.iter().find(|e| e.at == "sample").map_or(field, |e| e.says.as_str());
            Some((caption, quantity))
        }).collect::<Vec<_>>();
        if fields.len() < 2 || part == "unit" && !fields.iter().any(|(_, quantity)| *quantity == Some(Quantity::Elevation)) { continue; }
        let names = fields.iter().map(|(caption, _)| *caption).collect::<Vec<_>>().join(", ");
        let mut common = if part == "unit" {
            let units = standard_units(Some(Quantity::Elevation)).iter().copied()
                .filter(|&unit| form.questions.iter().filter(|q| level(q).is_some()).all(|q| q.choices.iter().any(|c| c.value == unit)))
                .collect::<Vec<_>>();
            if units.is_empty() { continue; }
            unit_question("levels", &names, &units, &[], true)
        } else if part == "datum" {
            datum_question("levels", &names)
        } else {
            missing_question("levels.missing.0", &names)
        };
        let mut separate = choice("different", tr("Per kolom kiezen", "Different for each"));
        let mut at = form.questions.len();
        for q in std::mem::take(&mut form.questions) {
            if level(&q).is_some() {
                at = at.min(form.questions.len());
                separate.then.push(q);
            } else {
                form.questions.push(q);
            }
        }
        common.choices.push(separate);
        form.questions.insert(at, common);
    }
}

pub(crate) fn answer(form: &mut Form, claim: &str, value: &str) -> Result<(), String> {
    if !form.personal || form.check.is_some() || value.trim().is_empty() { return Err(invalid()); }
    if let Ok(number) = claim.parse::<usize>() {
        let q = number.checked_sub(1).and_then(|i| form.questions.get(i)).ok_or_else(invalid)?;
        let answer = if q.multiple || q.choices.is_empty() || !q.codes.is_empty() {
            value
        } else if let Some(i) = value.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|&n| n < q.choices.len()) {
            &q.choices[i].value
        } else {
            value
        };
        let (claim, value) = (q.claim.clone(), answer.to_owned());
        return answer_choice(form, &claim, &value);
    }
    answer_choice(form, claim, value)
}

pub(super) fn keep_as_measured(form: &mut Form, claim: &str) -> Result<(), String> {
    let (name, marker) = claim.strip_prefix("properties.").and_then(|s| s.split_once(".missing.")).ok_or_else(invalid)?;
    let marker = marker.parse::<f64>().ok().filter(|z| z.is_finite()).ok_or_else(invalid)?;
    let source = form.meaning.as_mut().and_then(|m| m.properties.get_mut(name)).ok_or_else(invalid)?;
    source.missing.retain(|missing| !missing.marker().is_some_and(|said| meaning::number(said) == Some(marker)));
    if !source.measured.contains(&marker) { source.measured.push(marker); }
    Ok(())
}

fn answer_choice(form: &mut Form, claim: &str, value: &str) -> Result<(), String> {
    let choosing = form.questions.iter().any(picks_field) || value.starts_with("field:");
    let mut unit = choosing;
    let mut datum = choosing;
    let mut zero = choosing;
    let mut targets = vec![claim.to_string()];
    let mut updated = form.clone();
    if claim == "extra" || claim == "assign" {
        if claim == "assign" {
            let at = updated.questions.iter().position(|q| q.claim == claim && q.choices.iter().any(|c| c.value == value)).ok_or_else(invalid)?;
            updated.questions.remove(at);
            if value != "none" { super::remaining::answer(&mut updated, &format!("map,{value}"))?; }
        } else {
            super::remaining::answer(&mut updated, value)?;
        }
        update_columns(&mut updated);
        *form = updated;
        return Ok(());
    }
    for q in std::mem::take(&mut updated.questions) {
        if !matches!(q.claim.as_str(), "levels.unit" | "levels.datum" | "levels.missing.0") {
            updated.questions.push(q);
            continue;
        }
        let separate = q.choices.into_iter().find(|c| c.value == "different").ok_or_else(invalid)?;
        if claim == q.claim {
            targets.clear();
            if value != "different" {
                targets.extend(separate.then.iter().map(|q| q.claim.clone()));
            }
        } else if !separate.then.iter().any(|q| q.claim == claim) {
            unit |= q.claim == "levels.unit";
            datum |= q.claim == "levels.datum";
            zero |= q.claim == "levels.missing.0";
        }
        updated.questions.extend(separate.then);
    }
    for target in targets { apply(&mut updated, &target, value)?; }
    levels(&mut updated, unit, datum, zero);
    local_references(&mut updated, None);
    super::remaining::refresh(&mut updated);
    update_columns(&mut updated);
    *form = updated;
    Ok(())
}

fn unassign(form: &mut Form, name: &str) -> Result<(), String> {
    form.meaning.as_mut().and_then(|m| m.properties.remove(name)).ok_or_else(invalid)?;
    let prefix = format!("properties.{name}.");
    let start = needs_start(form);
    form.questions.retain(|q| !q.claim.starts_with(&prefix) && (q.claim != "start" || start));
    Ok(())
}

fn apply(form: &mut Form, claim: &str, value: &str) -> Result<(), String> {
    let index = form.questions.iter().position(|q| q.claim == claim);
    if let Some(i) = index.filter(|&i| !form.questions[i].codes.is_empty()) {
        let q = &form.questions[i];
        let name = claim.strip_prefix("properties.").and_then(|s| s.strip_suffix(".map")).ok_or_else(invalid)?;
        if value == "none" { return unassign(form, name); }
        let mut answers = value.split(',').map(str::trim);
        let source = form.meaning.as_mut().and_then(|m| m.properties.get_mut(name)).ok_or_else(invalid)?;
        let incomplete = || tr("Kies voor elke waarde een betekenis of laat de kolom weg.",
            "Choose a meaning for every value or leave out the column.").to_owned();
        for (code, _) in &q.codes {
            let answer = answers.next().ok_or_else(incomplete)?;
            let option = q.choices.iter().find(|c| c.value == answer)
                .or_else(|| q.choices.get(answer.parse::<usize>().ok()?.checked_sub(1)?)).ok_or_else(incomplete)?;
            if option.value != "skip" { source.map.insert(code.clone(), option.value.clone()); }
        }
        if answers.next().is_some() { return Err(incomplete()); }
        form.questions.remove(i);
        return Ok(());
    }
    if index.is_none() && value == "none" {
        if let Some(name) = claim.strip_prefix("properties.") { return unassign(form, name); }
    }
    if index.is_none() && value == "yes" {
        if let Some((name, marker)) = claim.strip_prefix("properties.").and_then(|s| s.split_once(".missing.")) {
            let source = form.meaning.as_mut().and_then(|m| m.properties.get_mut(name)).ok_or_else(invalid)?;
            let info = source.from.as_ref().and_then(|f| form.draft_columns.get(f)).ok_or_else(invalid)?;
            let (z, _) = info.isolated.as_ref().filter(|(z, _)| z.to_string() == marker).ok_or_else(invalid)?;
            source.missing.push(form::Missing::Value((*z as f64).into()));
            return Ok(());
        }
    }
    let choices = index.map_or(&[][..], |i| form.questions[i].choices.as_slice());
    let value = match value {
        "unknown" if choices.iter().any(|c| c.value == "none") => "none",
        "none" if choices.iter().any(|c| c.value == "unknown") => "unknown",
        _ => value,
    };
    let shown = choices.iter().position(|c| c.value == value);
    let typed_unit = index.is_some() && claim.ends_with(".unit") && shown.is_none() && form.delivery == Delivery::Objects;
    let typed_field = shown.is_none() && !typed_unit && !claim.ends_with(".datum") && claim != "request_crs" && (index.is_none() || !choices.is_empty());
    let field = value.strip_prefix("field:").unwrap_or(value);
    if typed_field || value.starts_with("field:") {
        if let Some(info) = form.draft_columns.get(field) {
            if !info.selectable(field) { return Err(private_column(field)); }
            if typed_field && (!offered(form).contains(field) || claim == "status" && info.codes.is_empty()) {
                super::columns::read_selected(form, field, claim == "status")?;
            }
        }
    }
    let shown = index.zip(shown).map(|(i, j)| &form.questions[i].choices[j]);
    let typed = if typed_field {
        Some(super::columns::typed(form, claim, field).ok_or_else(invalid)?)
    } else { None };
    let choice = shown.or(typed.as_ref());
    let mut next = choice.map(|c| c.then.clone()).unwrap_or_default();
    let kind = form.meaning.as_ref().and_then(|m| m.kind.as_deref()).and_then(|id| form.kinds.get(id));
    let m = &mut form.meaning;
    let omit = matches!(value, "none" | "unknown");
    let parsed = || serde_json::from_value(Json::from(value)).map_err(|_| invalid());
    if let Some(key) = value.strip_prefix("key:").filter(|_| claim == "identifier" && shown.is_some()) {
        if !form.draft_columns.get(key).is_some_and(|c| c.selectable(key)) { return Err(invalid()); }
        m.as_mut().ok_or_else(invalid)?.identifier = vec![key.into()];
    } else if let Some(field) = claim.strip_prefix("bounds.").filter(|_| !omit) {
        let source = shown.and_then(|c| c.source.as_deref()).ok_or_else(invalid)?;
        let name = value.strip_prefix("bounds:").and_then(|v| v.split_once(':')).ok_or_else(invalid)?.0;
        let info = form.draft_columns.get(field).filter(|c| c.selectable(field)).ok_or_else(invalid)?;
        let (bounds, _) = super::columns::intervals(&info.codes).ok_or_else(invalid)?;
        if !super::columns::set_limits(m.as_mut().ok_or_else(invalid)?, name, source, bounds) { return Err(invalid()); }
    } else if let Some(source) = choice.and_then(|c| c.source.as_deref()) {
        let name = claim.strip_prefix("properties.").or_else(|| value.strip_prefix("property:")).ok_or_else(invalid)?;
        let properties = &mut m.as_mut().ok_or_else(invalid)?.properties;
        if properties.contains_key(name) && typed.is_none() { return Err(invalid()); }
        properties.insert(name.into(), source.clone());
        if needs_start(form) && !form.questions.iter().any(|q| q.claim == "start") { next.push(start_question()); }
    } else if let Some(status) = choice.and_then(|c| c.status.clone()) {
        m.as_mut().ok_or_else(invalid)?.status = Some(StatusSource::Field(status));
    } else if let Some(exclude) = choice.and_then(|c| c.exclude.clone()) {
        form.filter.push(exclude);
    } else if let Some(word) = claim.strip_prefix("status.") {
        let Some(StatusSource::Field(rule)) = m.as_mut().and_then(|m| m.status.as_mut()) else { return Err(invalid()) };
        let state: Status = parsed()?;
        rule.map.insert(word.into(), state);
    } else if let Some(marker) = claim.strip_prefix("encoding.band.nodata.") {
        let Some(form::Encoding::Band(band)) = &mut form.encoding else { return Err(invalid()) };
        let z = marker.parse::<f64>().map_err(|_| invalid())?;
        let mut values = band.nodata.as_ref().map(|v| v.values().to_vec()).unwrap_or_default();
        values.retain(|v| *v != z);
        if value != "no" { values.push(z); }
        band.nodata = Some(form::Empty::Several(values));
    } else if let Some((name, part)) = claim.strip_prefix("properties.").and_then(|s| s.split_once('.')) {
        let properties = &mut m.as_mut().ok_or_else(invalid)?.properties;
        let source = properties.get_mut(name).ok_or_else(invalid)?;
        match part {
            "unit" if omit => return unassign(form, name),
            "unit" | "datum" => {
                let entry = value.split_once(" empty=").or_else(|| value.strip_prefix("empty=").map(|s| ("unknown", s)));
                let (datum, marker) = match entry {
                    Some((datum, marker)) if form.delivery == Delivery::Objects => {
                        let number = marker.trim().replace(',', ".").parse::<f64>().ok().filter(|z| z.is_finite())
                            .ok_or_else(|| tr("Vul één getal in voor een ontbrekende meting.", "Enter one number for a missing measurement.").to_owned())?;
                        (datum.trim(), Some(number))
                    }
                    _ => (value, None),
                };
                if part == "unit" {
                    let unit = Unit::known(datum).ok_or_else(invalid)?;
                    if typed_unit {
                        let property = kind.and_then(|k| k.property(name)).ok_or_else(invalid)?;
                        if !unit.converts_to(property.own_unit()) { return Err(invalid()); }
                    }
                    source.unit = Some(unit);
                } else if form.delivery == Delivery::Objects && matches!(datum, "unknown" | "none") {
                    source.datum = None;
                } else {
                    let code = crate::gis::crs::height_code(datum).ok_or_else(||
                        tr("Kies een hoogtepeil uit de lijst of geef een verticale EPSG-code.",
                            "Choose a height reference from the list or enter a vertical EPSG code.").to_owned())?;
                    if source.unit.as_ref().is_some_and(|u| u.means(&Unit::of("ft"))) {
                        let survey = Unit::of("us-ft");
                        let metres = survey.turned_into(&Unit::of("m"), 1.);
                        if crate::gis::crs::stated_height_unit(&code).is_some_and(|m| (m - metres).abs() < 1e-10) {
                            source.unit = Some(survey);
                        }
                    }
                    source.datum = Some(code);
                }
                if let Some(z) = marker {
                    source.missing.push(form::Missing::Value(z.into()));
                    let answered = format!("properties.{name}.missing.{z}");
                    form.questions.retain(|q| q.claim != answered);
                }
            }
            _ if part.starts_with("missing.") => {
                let marker = part[8..].parse::<f64>().map_err(|_| invalid())?;
                if value == "no" { source.measured.push(marker); } else { source.missing.push(form::Missing::Value(marker.into())); }
            }
            _ if part.starts_with("map.") => {
                if !omit { source.map.insert(part[4..].into(), value.into()); }
            }
            _ => return Err(invalid()),
        }
    } else if claim.starts_with("find") {
        let q = &form.questions[index.ok_or_else(invalid)?];
        let index = claim.strip_prefix("find[").and_then(|s| s.split_once(']')).and_then(|(i, _)| i.parse().ok()).unwrap_or_else(|| form.find.len().saturating_sub(1));
        let step = form.find.get_mut(index).ok_or_else(invalid)?;
        match claim {
            "find" | "find.where" | "find.link" if value == "keep" || value == "yes" => {}
            "find.where" => {
                let e = q.seen.get(value.parse::<usize>().map_err(|_| invalid())?).ok_or_else(invalid)?;
                let filter = serde_json::from_str(&e.says).or_else(|_| e.says.split_once(" = ").map(|(field, v)| form::Filter { field: field.into(), op: form::Op::Equal, value: Some(v.into()) }).ok_or_else(invalid))?;
                step.only = vec![filter];
            }
            "find.link" => step.link = value.into(),
            "find.next" => step.next = (!omit).then(|| value.to_owned()),
            _ if claim.ends_with(".newest") => step.newest = (!omit).then(|| value.to_owned()),
            _ => return Err(invalid()),
        }
    } else {
        match claim {
            "start" if !omit => m.as_mut().ok_or_else(invalid)?.start = Some(form::LineStart::All(serde_json::from_value(Json::from(value)).map_err(|_| invalid())?)),
            "properties.height" if form.delivery == Delivery::Heights => m.as_mut().ok_or_else(invalid)?.model = Some(serde_json::from_value(Json::from(value)).map_err(|_| invalid())?),
            "axis_order" => form.axis_order = serde_json::from_value(Json::from(value)).map_err(|_| invalid())?,
            "request_crs" => { crate::gis::crs::ensure(value)?; form.request_crs = Some(value.into()); }
            "tiles" if value != "all" => { form.url = value.into(); form.tiles = None; }
            _ if omit || claim == "tiles" => {}
            _ => return Err(invalid()),
        }
    }
    if let Some(index) = index {
        form.questions.splice(index..=index, next);
    } else {
        let prefix = format!("{claim}.");
        form.questions.retain(|q| !q.claim.starts_with(&prefix));
        form.questions.extend(next);
    }
    if let Some(m) = &form.meaning {
        super::columns::remove_assigned(&mut form.questions, m);
    }
    Ok(())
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

pub(crate) fn plan_height(form: &Form) -> Option<&'static str> {
    let m = form.meaning.as_ref()?;
    let kind = form.kinds.get(m.kind.as_deref()?)?;
    (form.personal && kind.shape == crate::things::kinds::Shape::Line && matches!(kind.section, Some(crate::things::kinds::Section::Mark { level: Some(_), .. })))
        .then(|| tr("De lijn ligt in bovenaanzicht op Z=0. Een gekozen hoogte komt in het bijschrift en de doorsnede.",
                    "The plan line is at Z=0. A selected elevation is used in the label and section."))
}

pub(super) fn terms(form: &Form) -> String {
    let licence = form.licence_said();
    if licence == tr("licentie onbekend", "licence unknown") {
        return tr("Gebruiksvoorwaarden onbekend", "Terms of use unknown").into();
    }
    if licence.eq_ignore_ascii_case("See data provider") {
        return tr("Gebruiksvoorwaarden: zie de aanbieder.", "Terms of use: see the data provider.").into();
    }
    format!("{}: {licence}", tr("Gebruiksvoorwaarden", "Terms of use"))
}

pub(crate) fn summary(form: &Form) -> Vec<String> {
    describe(form, None).0
}

fn observed_status(form: &Form, rows: &[Json], source: &StatusSource) -> Option<String> {
    let layer = &form.layers.first()?.name;
    let objects = meaning::objects(form, layer, &form.kinds, rows).ok()?;
    let fields = source.rules().iter().map(|rule| rule.field.as_str()).collect::<Vec<_>>().join(", ");
    let mut parts = Vec::new();
    if !fields.is_empty() {
        parts.push(format!("{} {fields}", tr("kolom", "column")));
    }
    for state in Status::ALL {
        let n = objects.things.iter().filter(|v| v.status == state).count();
        if n == 0 { continue; }
        let word = crate::things::views::status_word(state, draft::language());
        parts.push(format!("{n} {word}"));
    }
    (!objects.things.is_empty()).then(|| format!("Status: {}", parts.join(", ")))
}

fn measured(kind: &Kind, name: &str, source: &form::PropertySource, rows: &[Json]) -> Option<String> {
    let field = source.from.as_deref()?;
    let property = kind.property(name)?;
    let title = match name {
        "invert_start" => tr("Binnenonderkant aan het begin", "Invert at the start").into(),
        "invert_end" => tr("Binnenonderkant aan het einde", "Invert at the end").into(),
        _ => draft::property_name(kind, name),
    };
    if property.value_type() != ValueType::Number {
        if source.map.is_empty() { return None; }
        let mut words = Vec::new();
        for term in source.map.values() {
            let label = draft::term_name(property, term);
            let word = if draft::language() == "en" && term.contains('_') && label.chars().all(|c| c.is_ascii_uppercase()) {
                format!("{} ({label})", term.replace('_', " "))
            } else { label };
            if !words.contains(&word) { words.push(word); }
        }
        let last = words.pop()?;
        let names = if words.is_empty() { last } else { format!("{} {} {last}", words.join(", "), tr("en", "and")) };
        return Some(format!("{title}: {names}"));
    }
    let unit = source.unit.as_ref()?;
    let mut values = rows.iter().filter_map(|row| {
        let raw = &row["properties"][field];
        let value = meaning::number(raw)?;
        meaning::reaches_the_drawing(source, kind, name, raw).then_some(value)
    });
    let first = values.next()?;
    let (lo, hi, count) = values.fold((first, first, 1), |(lo, hi, n), x| (lo.min(x), hi.max(x), n+1));
    let range = |a: f64, b: f64, decimals: usize| {
        let num = |v: f64| {
            let places = if decimals == 2 && v.fract() == 0. { 0 }
                else if decimals == 2 && (v * 10.).fract() == 0. { 1 }
                else { decimals };
            crate::things::views::fixed(v, places, draft::language())
        };
        let (a,b) = (num(a),num(b));
        if a == b { a } else { format!("{a} {} {b}", tr("tot", "to")) }
    };
    let decimals = if field.starts_with(super::city::OF_THE_BODY) { 1 } else { 2 };
    let column = if super::city::MEASURED.contains(&field) { String::new() } else { format!("{field}, ") };
    let mut line = format!("{title}: {column}{}", range(lo, hi, decimals));
    let symbol = match unit.text() {
        "1" => "",
        "in" => "inch",
        "m3" => "m³",
        "m2" => "m²",
        "us-ft" => "US survey ft",
        other => other,
    };
    if !symbol.is_empty() { line.push_str(&format!(" {symbol}")); }
    let drawn = kind.plan.iter().find_map(|rule| {
        let Plan::Label { text, .. } = rule else { return None };
        crate::things::kinds::placeholders(text).ok()?.into_iter().find_map(|(key, shown)| (key == name).then_some(shown).flatten())
    }).and_then(|u| Unit::known(&u)).or_else(|| (property.quantity == Some(Quantity::Elevation)).then(|| Unit::of("m")));
    if let Some(to) = drawn.filter(|to| unit.converts_to(to) && !unit.means(to)) {
        let convert = |n| unit.turned_into(&to, n);
        let figures = range(convert(lo),convert(hi),if to.text()=="mm" { 0 } else { 2 });
        line.push_str(&format!(", {} {figures} {to}", tr("getekend als", "drawn as")));
    }
    let missing = rows.len()-count;
    if missing > 0 {
        let what = match (kind.kind.as_str(), name, missing) {
            ("sewer_pipe","diameter",1) => tr("leiding zonder diameter", "pipe without a diameter"),
            ("sewer_pipe","diameter",_) => tr("leidingen zonder diameter", "pipes without a diameter"),
            _ => tr("zonder waarde", "without a value"),
        };
        line.push_str(&format!(". {missing} {what}."));
    }
    Some(line)
}

pub(super) fn describe(form: &Form, sample: Option<&[Json]>) -> (Vec<String>, Vec<String>) {
    let mut omitted = Vec::new();
    let mut lines = Vec::new();
    let coordinates = form.csv_columns.as_ref().map(|[x,y]| {
        if sample.is_some() {
            format!("{} {x} {} {y}", tr("Plaats: kolommen", "Position: columns"), tr("en", "and"))
        } else { format!("X = {x}, Y = {y}") }
    });
    if sample.is_none() { lines.extend(coordinates.clone()); }
    let mut missing_reference = false;
    let mut references = std::collections::BTreeSet::new();
    if let Some(form::Encoding::Band(band)) = &form.encoding {
        for z in band.nodata.iter().flat_map(form::Empty::values) {
            lines.push(format!("{} {z} = {}", tr("Hoogte", "Height"), tr("leeg", "empty")));
        }
    }
    if let Some(m) = &form.meaning {
        let example = |field: &str| form.draft_columns.get(field).filter(|c| c.selectable(field) && !c.examples.is_empty())
            .map(|c| format!(" · {}", c.examples.join(", "))).unwrap_or_default();
        if !m.identifier.is_empty() {
            let keys = m.identifier.iter().map(|key| if sample.is_some() && key == form::OWN_ID { tr("objectnummer", "object ID").into() } else if sample.is_some() { key.clone() } else { format!("{key}{}", example(key)) }).collect::<Vec<_>>();
            let title = if sample.is_some() { tr("Nummer bij de bron", "Source number") } else if m.proven_stable() { tr("Sleutel voor updates", "Update key") } else {
                tr("Kenmerk bij de bron (updates vergelijken ook plaats en inhoud)", "Source identifier (updates also compare location and content)")
            };
            lines.push(if sample.is_some() { format!("{title}: {}", keys.join(" + ")) } else { format!("{title} ← {}", keys.join(" + ")) });
        }
        if let Some(model) = m.model {
            lines.push(match model {
                form::Model::Ground => tr("Hoogtes van de grond", "Bare ground elevations"),
                form::Model::Surface => tr("Hoogtes inclusief bomen en gebouwen", "Elevations include trees and buildings"),
            }.into());
        }
        if let (None, Some(form::LineStart::All(start))) = (sample, &m.start) {
            lines.push(match start {
                form::StartAt::FirstVertex => tr("De lijn begint bij het eerste punt.", "The line starts at the first vertex."),
                form::StartAt::LastVertex => tr("De lijn begint bij het laatste punt.", "The line starts at the last vertex."),
            }.into());
        }
        let used = offered(form);
        if let Some(fields) = m.keep.as_ref().filter(|names| !names.is_empty()) {
            lines.push(format!("{} · {}", tr("Extra bronkolommen", "Extra source columns"), fields.join(", ")));
        }
        let mut groups = std::collections::BTreeMap::<&str, Vec<&str>>::new();
        for (field, info) in &form.draft_columns {
            if used.contains(field) { continue; }
            let reason = if !info.selectable(field) { tr("kan persoonsgegevens bevatten", "may contain personal data") }
                else { info.reason.as_deref().unwrap_or(tr("geen zekere koppeling", "no clear match")) };
            groups.entry(reason).or_default().push(field);
        }
        if sample.is_some() {
            for (reason, fields) in groups {
                if reason == tr("geen zekere koppeling", "no clear match") {
                    omitted.extend(fields.into_iter().map(str::to_owned));
                } else {
                    omitted.extend(fields.into_iter().map(|name| format!("{name} · {reason}")));
                }
            }
        } else if !groups.is_empty() {
            let grouped = groups.into_iter().map(|(why, fields)| format!("{why} ({})", fields.join(", "))).collect::<Vec<_>>().join(" · ");
            lines.push(format!("{} · {grouped}", tr("Niet gebruikt", "Not used")));
        }
        let kind = m.kind.as_deref().and_then(|id| form.kinds.get(id));
        let separate_datums = m.properties.values().filter_map(|s| s.datum.as_ref()).collect::<std::collections::BTreeSet<_>>().len() > 1;
        for (name, source) in &m.properties {
            let Some(field) = source.from.as_deref().or(source.template.as_deref()).or(source.geometry.map(|_| "Z")).or(source.band.map(|_| tr("hoogteband", "height band"))) else { continue };
            let property = kind.and_then(|k| k.property(name));
            let column = source.from.as_ref().and_then(|f| form.draft_columns.get(f));
            let title = kind.map_or_else(|| name.clone(), |kind| draft::property_name(kind, name));
            let numeric = property.is_some_and(|p| p.value_type() == ValueType::Number);
            if let (Some(rows),Some(kind)) = (sample,kind) {
                if let Some(code) = &source.datum {
                    references.insert(crate::datum::Datum::coded(code).map_or_else(|| code.clone(), |d| d.name()));
                } else if property.is_some_and(|p| p.quantity == Some(Quantity::Elevation)) {
                    missing_reference = true;
                }
                if let Some(mut line) = measured(kind, name, source, rows) {
                    if let Some(code) = source.datum.as_ref().filter(|_| separate_datums) {
                        line.push_str(&format!(" {code}"));
                    }
                    lines.push(line);
                    continue;
                }
            }
            let mut line = if let Some(rows) = sample {
                let mut line = if numeric {
                    let range = column.and_then(|c| c.range).map(|[a,b]| format!(", {a} {} {b}", tr("tot", "to"))).unwrap_or_default();
                    format!("{title}: {field}{range}")
                } else if source.from.is_some() {
                    format!("{title}: {} {field}", tr("kolom", "column"))
                } else {
                    format!("{title}: {field}")
                };
                if !numeric && column.is_some() {
                    if let Some(example) = rows.iter().find_map(|r| meaning::text(&r["properties"][field])) {
                        line.push_str(&format!(", {} {example}", tr("zoals", "such as")));
                    }
                }
                line
            } else { format!("{title} ← {field}") };
            if source.unit.is_none() && property.is_some_and(|p| p.quantity.is_some()) {
                line.push_str(tr(" (eenheid nog onbekend)", " (unit not yet known)"));
            }
            if let Some(unit) = &source.unit {
                if sample.is_some() {
                    line.push_str(&format!(" {unit}"));
                    if let Some(p) = property.filter(|p| p.quantity == Some(Quantity::Elevation) && !unit.means(&Unit::of("m"))) {
                        if let Some([lo,hi]) = column.and_then(|c| c.range) {
                            let metres = |n: f32| crate::things::views::fixed(p.from_unit(unit, n as f64), 2, draft::language());
                            line.push_str(&format!(", {} {} {} {} m", tr("getekend als", "drawn as"), metres(lo), tr("tot", "to"), metres(hi)));
                        }
                    }
                } else { line.push_str(&format!(" ({unit})")); }
            }
            if sample.is_none() { line.push_str(&example(field)); }
            if let Some(datum) = &source.datum { line.push_str(&format!(" {}", super::forms::crs_name(datum))); }
            else if source.band.is_some() || property.is_some_and(|p| p.quantity == Some(Quantity::Elevation)) {
                if sample.is_some() { missing_reference = true; }
                else { line.push_str(tr(" · zonder hoogtepeil", " · without height reference")); }
            }
            if sample.is_none() && numeric {
                if let Some(range) = column.and_then(form::DraftColumn::sample_range) {
                    line.push_str(&format!(" · {range}"));
                }
            }
            for (word, term) in &source.map {
                let label = property.map_or_else(|| term.clone(), |p| draft::term_name(p, term));
                line.push_str(&format!(" · {word} = {label}"));
            }
            for value in source.missing.iter().filter_map(|m| m.marker()).filter_map(meaning::text) {
                line.push_str(&format!(" · {value} = {}", tr("leeg", "empty")));
            }
            if sample.is_some() && name == "number" { lines.insert(0,line); } else { lines.push(line); }
        }
        if references.len() == 1 {
            lines.insert(0, format!("{} {}.", tr("Hoogtes ten opzichte van", "Heights are relative to"), references.first().unwrap()));
        }
        if missing_reference { lines.push(tr("De bron zegt niet vanaf welk nulpunt de hoogtes zijn gemeten.", "The source does not say which zero level its heights use.").into()); }
        if let Some(kind) = kind.filter(|k| k.has_a_body()) {
            let levels: Vec<_> = super::meaning::levels_of_the_body(m, kind).filter(|(_, source)| source.unit.is_some()).collect();
            lines.push(if levels.is_empty() {
                tr("Alleen de omtrek. Voor de 3D-vlakken is een hoogte met eenheid uit het 3D-model nodig.", "Outline only. To draw 3D surfaces, select a level from the 3D model with its unit.")
            } else if levels.iter().all(|(_, source)| source.datum.is_none() && source.datum_field.is_none()) {
                tr("De tekening toont de omtrek en de beschikbare 3D-vlakken. Het hoogtepeil daarvan is onbekend.", "The drawing shows the outline and any available 3D surfaces. Their vertical datum is unknown.")
            } else {
                tr("De tekening toont de omtrek en de beschikbare 3D-vlakken.", "The drawing shows the outline and any available 3D surfaces.")
            }.into());
        }
        let status = |s| crate::things::views::status_word(s, draft::language());
        let observed = sample.and_then(|rows| observed_status(form, rows, m.status.as_ref()?));
        match (observed, &m.status) {
            (Some(line), _) => lines.insert(0, line),
            (_, Some(StatusSource::Field(rule))) => {
                for (word, state) in &rule.map { lines.push(format!("{} · {word} = {}", rule.field, status(*state))); }
            }
            (_, Some(StatusSource::All { all })) => lines.push(format!("Status · {}", status(*all))),
            (_, None) if form.delivery == Delivery::Objects => lines.push(tr("Geen status vermeld. De objecten worden als bestaand getekend.", "No status stated. Objects are drawn like existing objects.").into()),
            _ => {}
        }
        let separator = if sample.is_some() { ": " } else { " ← " };
        lines.extend(m.relations.iter().map(|(role, r)| format!("{role}{separator}{}", r.field())));
    }
    lines.extend(form.filter.iter().map(|f| format!("{} · {}", tr("Alleen tekenen als", "Draw only when"), f.says())));
    lines.extend(plan_height(form).map(str::to_owned));
    if sample.is_some() {
        lines.extend(coordinates);
        for text in lines.iter_mut().chain(&mut omitted) {
            for field in super::city::MEASURED {
                if text.contains(field) { *text = text.replace(field, field_name(field)); }
            }
        }
    }
    (lines, omitted)
}
