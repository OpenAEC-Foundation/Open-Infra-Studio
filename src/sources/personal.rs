use serde_json::Value as Json;

use super::fetch::{Area, Field};
use super::form::{self, AnswerChoice, Delivery, Form, Question, StatusSource};
use super::forms::question;
use super::{draft, meaning};
use crate::lang::tr;
use crate::things::kinds::Quantity;
use crate::things::record::Status;
use crate::things::units::Unit;

pub(super) fn next(form: &Form, path: &std::path::Path) -> String {
    if !form.personal {
        return "edit the file; then >GIS_FORM_CHECK FORM=<id> BY=<somebody else>".into();
    }
    let Some(q) = form.questions.first() else { return format!(">GIS_FORM_SAVE FORM=\"{}\"", path.display()) };
    let answer = if q.choices.is_empty() { tr("<antwoord>", "<answer>") } else { tr("<keuze>", "<choice>") };
    format!(">GIS_FORM_SAVE FORM={} QUESTION=\"{}\" ANSWER={answer}", form.id, q.claim.replace('"', "\"\""))
}

pub(super) fn choice(value: impl Into<String>, label: impl Into<String>) -> AnswerChoice {
    AnswerChoice { value: value.into(), label: label.into(), samples: Vec::new(), source: None, status: None, exclude: None, then: Vec::new() }
}

pub(super) fn ask(claim: impl Into<String>, text: impl Into<String>, choices: Vec<AnswerChoice>) -> Question {
    Question { choices, ..question(claim, text, Vec::new()) }
}

pub(super) fn optional(mut choices: Vec<AnswerChoice>) -> Vec<AnswerChoice> {
    choices.push(choice("none", tr("Geen van deze", "None of these")));
    choices.push(choice("unknown", tr("Weet ik niet, laat weg", "I don't know, leave it out")));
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

pub(super) fn unit_question(claim: &str, title: &str, quantity: Option<Quantity>, samples: &[String], optional: bool) -> Question {
    let units: &[&str] = match quantity {
        Some(Quantity::Length | Quantity::Elevation) => &["m", "cm", "mm", "km", "in", "ft", "us-ft"],
        Some(Quantity::Area) => &["m2", "ha", "km2", "ft2", "acre"],
        Some(Quantity::Flow) => &["m3/s", "m3/h", "l/s"],
        Some(Quantity::Angle) => &["deg", "gon", "rad"],
        _ => &["1", "%"],
    };
    let mut choices: Vec<_> = units.iter().map(|&u| choice(u, u)).collect();
    if optional { choices.push(choice("unknown", tr("Weet ik niet, laat de meting weg", "I don't know, omit the measurement"))); }
    let examples = samples.join(", ");
    ask(format!("{claim}.unit"), format!("{} «{title}»? {examples}", tr("Welke eenheid gebruikt", "Which unit does the supplier use for")), choices)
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

pub(super) fn prepare(form: &mut Form, _sample: &[Json], _project: &Area) {
    if !form.personal { return; }
    form.check = None;
    for q in std::mem::take(&mut form.questions) {
        let question = match q.claim.as_str() {
            _ if !q.choices.is_empty() || q.claim.ends_with(".datum") && form.delivery == Delivery::Objects => q,
            "properties.height.unit" if form.delivery != Delivery::Objects => unit_question("properties.height", tr("hoogte", "height"), Some(Quantity::Elevation), &[], false),
            "properties.height.datum" => datum_question("properties.height", tr("hoogte", "height")),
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
}

fn needs_start(form: &Form) -> bool {
    form.meaning.as_ref().is_some_and(|m| m.start.is_none() && m.kind.as_deref().and_then(|id| form.kinds.get(id)).is_some_and(|k|
        m.properties.keys().any(|n| k.end_of(n).is_some()) || m.relations.keys().any(|n| k.role_end(n).is_some())))
}

fn start_question() -> Question {
    ask("start", tr("Welk punt is het begin van de lijn?", "Which point starts the line?"), vec![
        choice("first_vertex", tr("Eerste", "First")), choice("last_vertex", tr("Laatste", "Last")), choice("unknown", tr("Weet ik niet, eindwaarden blijven onbekend", "I don't know, leave end values unknown"))])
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
    if let Some(m) = &form.meaning {
        let kind = m.kind.as_deref().and_then(|id| form.kinds.get(id));
        for (name, source) in &m.properties {
            let Some(field) = source.from.as_deref().or(source.geometry.map(|_| "Z")).or(source.band.map(|_| tr("hoogteband", "height band"))) else { continue };
            let title = kind.map_or_else(|| name.clone(), |kind| draft::property_name(kind, name));
            let mut line = format!("{title} ← {field}");
            if source.unit.is_none() && kind.and_then(|k| k.property(name)).is_some_and(|p| p.quantity.is_some()) {
                line.push_str(tr(" (eenheid nog onbekend)", " (unit not yet known)"));
            }
            if let Some(unit) = &source.unit { line.push_str(&format!(" ({unit})")); }
            if let Some(datum) = &source.datum { line.push_str(&format!(" {datum}")); }
            else if source.band.is_some() || kind.and_then(|k| k.property(name)).is_some_and(|p| p.quantity == Some(Quantity::Elevation)) {
                line.push_str(tr(" · zonder hoogtepeil", " · without height reference"));
            }
            for (word, term) in &source.map { line.push_str(&format!(" · {word} = {term}")); }
            for value in source.missing.iter().filter_map(|m| m.marker()).filter_map(meaning::text) {
                line.push_str(&format!(" · {value} = {}", tr("leeg", "empty")));
            }
            lines.push(line);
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
