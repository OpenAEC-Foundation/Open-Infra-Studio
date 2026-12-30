use std::collections::BTreeSet;

use super::form::{Delivery, DraftColumn, Form, Question};
use super::personal::{ask, choice, optional};
use super::{columns, draft};
use crate::lang::tr;
use crate::things::kinds::{tokens, ValueType};

fn technical(field: &str) -> bool {
    let words = tokens(field);
    let joined = words.concat();
    columns::identifier_only(&words) || field.contains("()")
        || words.iter().any(|w| matches!(w.as_str(), "shape" | "geometry" | "geom" | "gml"))
        || ["edit", "created", "creation", "modified", "updated", "lastedit"].iter().any(|prefix| joined.starts_with(prefix))
}

fn useful(field: &str, info: &DraftColumn) -> bool {
    !technical(field) && !columns::coordinate(&tokens(field), &info.examples) && !info.alias.as_deref().is_some_and(technical) && !info.examples.is_empty()
}

pub(super) fn prepare(form: &mut Form) {
    if !form.personal || form.delivery != Delivery::Objects || form.draft_columns.is_empty() { return; }
    let Some(m) = form.meaning.as_ref().filter(|m| m.keep.is_none()) else { return };
    let Some(kind) = m.kind.as_deref().and_then(|id| form.kinds.get(id)) else { return };
    let mut hints = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut count = 0;
    form.questions.retain(|q| {
        if !q.claim.starts_with("column.") && !q.claim.starts_with("properties.") { return true; }
        if !q.choices.iter().any(|c| c.source.is_some()) || q.choices.iter().any(|c| c.value == "z") { return true; }
        count += 1;
        if count <= 6 { return true; }
        for c in &q.choices {
            let Some(field) = c.source.as_ref().and_then(|s| s.from.as_ref()) else { continue };
            if let Some(name) = q.claim.strip_prefix("properties.").or_else(|| c.value.strip_prefix("property:")) {
                hints.entry(field.clone()).or_default().push(draft::property_name(kind, name));
            }
        }
        false
    });
    for (field, names) in hints {
        if let Some(info) = form.draft_columns.get_mut(&field) {
            info.reason = Some(format!("{} {}", tr("mogelijk", "possibly"), names.join(" / ")));
        }
    }
    refresh(form);
}

pub(super) fn refresh(form: &mut Form) {
    if !form.personal || form.delivery != Delivery::Objects || form.draft_columns.is_empty() { return; }
    form.questions.retain(|q| q.claim != "extra");
    let Some(m) = form.meaning.as_ref().filter(|m| m.keep.is_none()) else { return };
    let mut used = super::personal::offered(form);
    for id in &m.identifier {
        if !m.fields_told().contains(id) && !form.questions.iter().flat_map(|q| &q.choices).any(|c| c.source.as_ref().is_some_and(|s| s.fields().contains(id))) {
            used.remove(id);
        }
    }
    let mut choices = Vec::new();
    let mut total = 0;
    for (i, (field, info)) in form.draft_columns.iter().enumerate() {
        if used.contains(field) || !info.selectable(field) || info.reason.is_some() && info.examples.is_empty() { continue; }
        let mut option = choice((i + 1).to_string(), field);
        if let Some(why) = &info.reason { option.samples.push(why.clone()); }
        let ordinary = useful(field, info);
        if !ordinary { option.samples.push(tr("apart kiezen", "select separately").into()); }
        option.samples.extend(info.examples.iter().take(2).cloned());
        total += usize::from(ordinary);
        choices.push(((!ordinary, info.reason.is_none()), option));
    }
    if choices.is_empty() { return; }
    choices.sort_by_key(|(rank, _)| *rank);
    let mut choices = choices.into_iter().map(|(_, c)| c).collect::<Vec<_>>();
    let example = choices[0].value.clone();
    choices.insert(0, choice("map", tr("Kies eerst een eigenschap voor de gekozen kolommen", "Choose a property for the selected columns first")));
    if total > 0 {
        choices.insert(0, choice("all", format!("{} ({total})", tr("Alle bruikbare kolommen", "All useful columns"))));
    }
    let mut question = ask("extra", crate::lang::tr_format!(
        "Welke andere kolommen wil je bewaren? Kies nummers met komma’s, all of none. Met map,{example} kies je eerst een eigenschap voor kolom {example}.",
        "Which other columns do you want to keep? Pick numbers separated by commas, all or none. Use map,{example} to choose a property for column {example} first."), choices);
    question.multiple = true;
    form.questions.push(question);
}

fn properties(form: &Form, field: &str, info: &DraftColumn) -> Option<Question> {
    let m = form.meaning.as_ref()?;
    let kind = form.kinds.get(m.kind.as_deref()?)?;
    let mut choices = Vec::new();
    let values = &info.examples;
    if values.is_empty() || columns::coordinate(&tokens(field), values) { return None; }
    let dates = values.iter().all(|v| v.len() >= 8 && crate::things::moment::iso(v).is_some());
    for (name, p) in &kind.properties {
        if m.properties.contains_key(name) { continue; }
        if dates && !p.tells_a_date() && !name.ends_with("_year") && p.value_type() != ValueType::Date { continue; }
        let fits = match p.value_type() {
            ValueType::Number => info.range.is_some() && columns::measures(p, values, None),
            ValueType::Date => values.iter().all(|v| crate::things::moment::iso(v).is_some()),
            ValueType::Term => !info.codes.is_empty() && info.codes.len() <= 12,
            ValueType::Text if name == "number" => values.iter().all(|v| columns::code(v)),
            ValueType::Text if name.ends_with("_year") => dates || values.iter().all(|v| v.parse::<i32>().is_ok_and(|n| (1000..=2200).contains(&n))),
            ValueType::Text if p.tells_a_date() => values.iter().all(|v| crate::things::moment::iso(v).is_some()),
            ValueType::Text => values.iter().any(|v| v.chars().any(char::is_alphabetic)),
            ValueType::Table => false,
        };
        if !fits { continue; }
        let Some(mut option) = columns::typed(form, &format!("properties.{name}"), field) else { continue };
        option.value = format!("property:{name}");
        option.label = draft::property_name(kind, name);
        option.samples = values.clone();
        choices.push(option);
    }
    if choices.is_empty() { return None; }
    Some(ask(format!("column.{field}"), tr("Wat geeft «{}» aan?", "What does «{}» represent?").replace("{}", field), optional(choices)))
}

pub(super) fn answer(form: &mut Form, value: &str) -> Result<(), String> {
    let invalid = || tr("Kies kolomnummers uit de lijst, all of none.", "Choose column numbers from the list, all or none.").to_owned();
    let index = form.questions.iter().position(|q| q.multiple && q.claim == "extra").ok_or_else(invalid)?;
    let q = form.questions.remove(index);
    let mut selected = value.split(',').map(str::trim).collect::<BTreeSet<_>>();
    let map = selected.remove("map");
    let all = selected.remove("all");
    if all && !q.choices.iter().any(|c| c.value == "all") || map && (all || selected.is_empty()) || value != "none" && selected.contains("none") {
        return Err(invalid());
    }
    if value == "none" { selected.clear(); }
    let mut kept = Vec::new();
    for option in q.choices.iter().filter(|c| c.value.parse::<usize>().is_ok()) {
        let field = &option.label;
        let info = form.draft_columns.get(field).filter(|c| c.selectable(field)).ok_or_else(invalid)?;
        if !selected.remove(option.value.as_str()) && !(all && useful(field, info)) { continue; }
        if map {
            let question = properties(form, field, info).ok_or_else(|| crate::lang::tr_format!(
                "Geen passende eigenschap voor «{field}». Bewaar de kolom zonder map.",
                "No matching property for «{field}». Keep the column without map."))?;
            form.questions.push(question);
        } else {
            kept.push(field.clone());
        }
    }
    if !selected.is_empty() { return Err(invalid()); }
    if map {
        refresh(form);
    } else {
        form.meaning.as_mut().ok_or_else(invalid)?.keep = Some(kept);
    }
    Ok(())
}
