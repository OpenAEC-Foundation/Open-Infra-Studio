use serde_json::Value as Json;

use super::fetch::{Area, Field};
use super::form::{self, AnswerChoice, Delivery, Form, Question, StatusSource};
use super::forms::question;
use super::{draft, meaning};
use crate::lang::tr;
use crate::things::kinds::{Property, Quantity, ValueType};
use crate::things::record::Status;
use crate::things::units::Unit;

pub(super) fn next(form: &Form, path: &std::path::Path) -> String {
    if !form.personal {
        return "edit the file; then >GIS_FORM_CHECK FORM=<id> BY=<somebody else>".into();
    }
    let Some(q) = form.questions.first() else { return format!(">GIS_FORM_SAVE FORM=\"{}\"", path.display()) };
    let answer = if q.choices.is_empty() || q.claim == "levels.datum" { tr("<antwoord>", "<answer>") } else { tr("<keuze>", "<choice>") };
    format!(">GIS_FORM_SAVE FORM={} QUESTION=\"{}\" ANSWER={answer}", form.id, q.claim.replace('"', "\"\""))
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

pub(super) fn unit_question(claim: &str, title: &str, units: &[&str], samples: &[String], optional: bool) -> Question {
    let mut choices: Vec<_> = units.iter().map(|&u| choice(u, u)).collect();
    if optional { choices.push(choice("unknown", tr("Weet ik niet, laat de meting weg", "I don't know, omit the measurement"))); }
    let examples = samples.join(", ");
    ask(format!("{claim}.unit"), format!("{} «{title}»? {examples}", tr("Welke eenheid gebruikt", "Which unit does the supplier use for")), choices)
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
        Some(Quantity::Length | Quantity::Elevation) => &["m", "cm", "mm", "km", "in", "ft", "us-ft"],
        Some(Quantity::Area) => &["m2", "ha", "km2", "ft2", "acre"],
        Some(Quantity::Volume) => &["m3", "l", "ft3"],
        Some(Quantity::Flow) => &["m3/s", "m3/h", "l/s"],
        Some(Quantity::Angle) => &["deg", "gon", "rad"],
        _ => &["1", "%"],
    }
}

pub(super) fn datum_question(claim: &str, title: &str) -> Question {
    let help = tr("Geef EPSG:<code> of unknown voor een hoogte zonder peil.", "Enter EPSG:<code> or unknown for a level without a reference.");
    ask(format!("{claim}.datum"), format!("{} «{title}»? {help}", tr("Welk hoogtepeil hoort bij", "Which vertical datum applies to")), Vec::new())
}

pub(super) fn empty_question(claim: &str, field: &str, value: f32, count: usize) -> Question {
    ask(claim, format!("«{field}» · {value} ×{count} · {}", tr("Betekent dit dat de meting ontbreekt?", "Does this mean no measurement?")),
        vec![choice("yes", tr("Ja, laat leeg", "Yes, leave blank")), choice("no", tr("Nee, echte meting", "No, real measurement")),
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

fn forget_unused(form: &mut Form) {
    let offered = offered(form);
    for (field, info) in &mut form.draft_columns {
        if !offered.contains(field) {
            *info = form::DraftColumn { number: info.number, private: !info.selectable(field), reason: info.reason.take(), ..Default::default() };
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

pub(super) fn prepare(form: &mut Form, sample: &[Json], _project: &Area) {
    if !form.personal { return; }
    if !form.draft_columns.is_empty() {
        form.draft_sample = form.check.as_mut().and_then(|check| check.sample.take());
    }
    form.check = None;
    for q in std::mem::take(&mut form.questions) {
        let question = match q.claim.as_str() {
            _ if !q.choices.is_empty() || q.claim.ends_with(".datum") && form.delivery == Delivery::Objects => q,
            "properties.height.unit" if form.delivery != Delivery::Objects => unit_question("properties.height", tr("hoogte", "height"), standard_units(Some(Quantity::Elevation)), &[], false),
            "properties.height.datum" => ask(q.claim, tr("Welk hoogtepeil hoort bij de metingen? Geef de verticale EPSG-code.", "Which vertical datum applies to the measurements? Enter the vertical EPSG code."), Vec::new()),
            "properties.height" if form.delivery == Delivery::Heights => ask("properties.height", tr("Wat is er gemeten?", "What was measured?"), vec![
                choice("ground", tr("De grond", "Bare ground")), choice("surface", tr("De bovenkant van bomen en gebouwen", "Tops of trees and buildings"))]),
            "axis_order" => ask("axis_order", tr("Welke coördinaat staat voorop?", "Which coordinate comes first?"), vec![choice("east-north", tr("Oost", "East")), choice("north-east", tr("Noord", "North"))]),
            "request_crs" => ask("request_crs", format!("{} EPSG:<code>?", q.ask), Vec::new()),
            "start" if needs_start(form) => start_question(),
            claim if claim.starts_with("find") => catalogue_question(form, q),
            _ => continue,
        };
        form.questions.push(question);
    }
    levels(form, true, true);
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
    forget_unused(form);
}

fn needs_start(form: &Form) -> bool {
    form.meaning.as_ref().is_some_and(|m| m.start.is_none() && m.kind.as_deref().and_then(|id| form.kinds.get(id)).is_some_and(|k|
        m.properties.keys().any(|n| k.end_of(n).is_some()) || m.relations.keys().any(|n| k.role_end(n).is_some())))
}

fn start_question() -> Question {
    ask("start", tr("Welk punt is het begin van de lijn?", "Which point starts the line?"), vec![
        choice("first_vertex", tr("Eerste", "First")), choice("last_vertex", tr("Laatste", "Last")), choice("unknown", tr("Weet ik niet, eindwaarden blijven onbekend", "I don't know, leave end values unknown"))])
}

fn invalid() -> String {
    tr("Kies een getoond antwoord op een open vraag.", "Choose one of the answers shown for an open question.").into()
}

fn picks_field(q: &Question) -> bool {
    q.choices.iter().any(|c| c.source.is_some() || c.status.is_some())
}

fn levels(form: &mut Form, unit: bool, datum: bool) {
    if form.delivery != Delivery::Objects || !form.personal { return; }
    form.questions.sort_by_key(|q| !picks_field(q));
    if form.questions.first().is_some_and(picks_field) { return; }
    let Some(m) = &form.meaning else { return };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return };
    for (part, collect) in [("unit", unit), ("datum", datum)] {
        if !collect { continue; }
        let level = |q: &Question| {
            let (name, suffix) = q.claim.strip_prefix("properties.")?.split_once('.')?;
            if suffix != part || kind.property(name)?.quantity != Some(Quantity::Elevation) { return None; }
            let source = m.properties.get(name)?;
            Some(source.from.as_deref().unwrap_or("Z"))
        };
        let fields = form.questions.iter().filter_map(|q| {
            let field = level(q)?;
            let caption = q.seen.iter().find(|e| e.at == "sample").map_or(field, |e| e.says.as_str());
            Some((field, caption))
        }).collect::<Vec<_>>();
        if fields.len() < 2 { continue; }
        let names = fields.iter().map(|(_, caption)| *caption).collect::<Vec<_>>().join(", ");
        let mut common = if part == "unit" {
            unit_question("levels", &names, standard_units(Some(Quantity::Elevation)), &[], true)
        } else {
            let mut q = datum_question("levels", &names);
            q.choices.push(choice("unknown", tr("Weet ik niet, zonder hoogtepeil", "I don't know, no height reference")));
            q
        };
        for (field, _) in fields {
            if let Some((_, notice)) = form.draft_columns.get(field).and_then(|f| f.isolated.as_ref()) {
                common.ask.push_str(&format!(" {field} · {notice} {}", tr("Kies per kolom om een leegcode op te geven.", "Choose different for each to specify an empty value.")));
            }
        }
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
    let choosing = form.questions.iter().any(picks_field) || value.starts_with("field:");
    let mut unit = choosing;
    let mut datum = choosing;
    let mut targets = vec![claim.to_string()];
    let mut updated = form.clone();
    if claim == "extra" {
        super::remaining::answer(&mut updated, value)?;
        forget_unused(&mut updated);
        *form = updated;
        return Ok(());
    }
    for q in std::mem::take(&mut updated.questions) {
        if !matches!(q.claim.as_str(), "levels.unit" | "levels.datum") {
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
        }
        updated.questions.extend(separate.then);
    }
    for target in targets { apply(&mut updated, &target, value)?; }
    levels(&mut updated, unit, datum);
    super::remaining::refresh(&mut updated);
    forget_unused(&mut updated);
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
    let typed_field = shown.is_none() && !typed_unit && (index.is_none() || !choices.is_empty());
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
        let bounds = super::columns::intervals(&info.codes).ok_or_else(invalid)?;
        let properties = &mut m.as_mut().ok_or_else(invalid)?.properties;
        for (end, classes) in ["least", "most"].into_iter().zip(bounds) {
            if classes.values().all(Option::is_none) { continue; }
            let key = format!("{name}_{end}");
            if properties.contains_key(&key) { return Err(invalid()); }
            properties.insert(key, form::PropertySource { classes, ..source.clone() });
        }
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
                let (datum, marker) = match value.split_once(" empty=") {
                    Some((datum, marker)) if form.delivery == Delivery::Objects => (datum, Some(marker.parse::<f64>().ok().filter(|z| z.is_finite()).ok_or_else(invalid)?)),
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
                    let code = crate::gis::crs::normalize(datum);
                    if !crate::gis::crs::is_vertical(&code) { return Err(tr("Geef een verticale EPSG-code.", "Give a vertical EPSG code.").into()); }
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
                if value != "no" { source.missing.push(form::Missing::Value(marker.into())); }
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

pub(crate) fn summary(form: &Form) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some([x, y]) = &form.csv_columns { lines.push(format!("X = {x}, Y = {y}")); }
    if let Some(form::Encoding::Band(band)) = &form.encoding {
        for z in band.nodata.iter().flat_map(form::Empty::values) {
            lines.push(format!("{} {z} = {}", tr("Hoogte", "Height"), tr("leeg", "empty")));
        }
    }
    if let Some(m) = &form.meaning {
        let example = |field: &str| form.draft_columns.get(field).filter(|c| c.selectable(field) && !c.examples.is_empty())
            .map(|c| format!(" · {}", c.examples.join(", "))).unwrap_or_default();
        if !m.identifier.is_empty() {
            let keys = m.identifier.iter().map(|key| format!("{key}{}", example(key))).collect::<Vec<_>>();
            let title = if m.proven_stable() { tr("Sleutel voor updates", "Update key") } else {
                tr("Kenmerk bij de bron (updates vergelijken ook plaats en inhoud)", "Source identifier (updates also compare location and content)")
            };
            lines.push(format!("{title} ← {}", keys.join(" + ")));
        }
        if let Some(model) = m.model {
            lines.push(match model {
                form::Model::Ground => tr("Hoogtes van de grond", "Bare ground elevations"),
                form::Model::Surface => tr("Hoogtes inclusief bomen en gebouwen", "Elevations include trees and buildings"),
            }.into());
        }
        if let Some(form::LineStart::All(start)) = &m.start {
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
        if !groups.is_empty() {
            let grouped = groups.into_iter().map(|(why, fields)| format!("{why} ({})", fields.join(", "))).collect::<Vec<_>>().join(" · ");
            lines.push(format!("{} · {grouped}", tr("Niet gebruikt", "Not used")));
            if form.draft_columns.iter().any(|(f, c)| c.selectable(f) && !used.contains(f)) {
                lines.push(format!("{} >GIS_FORM_SAVE FORM={} QUESTION=properties.{} ANSWER=field:{}", tr("Zelf kiezen", "Choose a field"), form.id,
                    tr("<eigenschap>", "<property>"), tr("<kolom>", "<column>")));
            }
        }
        let kind = m.kind.as_deref().and_then(|id| form.kinds.get(id));
        for (name, source) in &m.properties {
            let Some(field) = source.from.as_deref().or(source.template.as_deref()).or(source.geometry.map(|_| "Z")).or(source.band.map(|_| tr("hoogteband", "height band"))) else { continue };
            let property = kind.and_then(|k| k.property(name));
            let column = source.from.as_ref().and_then(|f| form.draft_columns.get(f));
            let title = kind.map_or_else(|| name.clone(), |kind| draft::property_name(kind, name));
            let mut line = format!("{title} ← {field}");
            if source.unit.is_none() && property.is_some_and(|p| p.quantity.is_some()) {
                line.push_str(tr(" (eenheid nog onbekend)", " (unit not yet known)"));
            }
            if let Some(unit) = &source.unit { line.push_str(&format!(" ({unit})")); }
            line.push_str(&example(field));
            if let Some(datum) = &source.datum { line.push_str(&format!(" {datum}")); }
            else if source.band.is_some() || property.is_some_and(|p| p.quantity == Some(Quantity::Elevation)) {
                line.push_str(tr(" · zonder hoogtepeil", " · without height reference"));
            }
            if property.is_some_and(|p| p.value_type() == ValueType::Number) {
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
            if let Some((value, notice)) = column.and_then(|f| f.isolated.as_ref()) {
                let pending = form.questions.iter().any(|q| q.claim == format!("properties.{name}.datum") || q.claim == format!("properties.{name}.unit"));
                if !pending && !source.missing.iter().flat_map(|m| m.marker()).filter_map(meaning::number).any(|v| v as f32 == *value) {
                    line.push_str(&format!(" · {notice} {} >GIS_FORM_SAVE FORM={} QUESTION=\"properties.{name}.missing.{value}\" ANSWER=yes",
                        tr("Leeg laten?", "Leave it blank?"), form.id));
                }
            }
            lines.push(line);
        }
        if let Some(kind) = kind.filter(|k| k.has_a_body()) {
            let ready = m.properties.iter().any(|(name, source)| {
                source.from.as_deref().is_some_and(|s| s.starts_with(super::city::OF_THE_BODY))
                    && kind.property(name).is_some_and(|p| p.quantity == Some(Quantity::Elevation))
                    && source.datum.is_some() && source.unit.is_some()
            });
            lines.push(if ready {
                tr("De tekening toont de omtrek en de beschikbare 3D-vlakken.", "The drawing shows the outline and any available 3D surfaces.")
            } else {
                tr("Alleen de omtrek. Voor de 3D-vlakken is een hoogte uit het 3D-model nodig met eenheid en hoogtepeil.", "Outline only. To draw 3D surfaces, select a level from the 3D model with its unit and vertical datum.")
            }.into());
        }
        let status = |s| crate::things::views::status_word(s, draft::language());
        match &m.status {
            Some(StatusSource::Field(rule)) => {
                for (word, state) in &rule.map { lines.push(format!("{} · {word} = {}", rule.field, status(*state))); }
            }
            Some(StatusSource::All { all }) => lines.push(format!("Status · {}", status(*all))),
            None if form.delivery == Delivery::Objects => lines.push(tr("Geen status vermeld. De objecten worden als bestaand getekend.", "No status stated. Objects are drawn like existing objects.").into()),
            _ => {}
        }
        lines.extend(m.relations.iter().map(|(role, r)| format!("{role} ← {}", r.field())));
    }
    lines.extend(form.filter.iter().map(|f| format!("{} · {}", tr("Alleen tekenen als", "Draw only when"), f.says())));
    lines.extend(plan_height(form).map(str::to_owned));
    lines
}
