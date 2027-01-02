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

fn priority(field: &str, info: &DraftColumn) -> u8 {
    if technical(field) || columns::coordinate(&tokens(field), &info.examples) || info.alias.as_deref().is_some_and(technical) { return 3; }
    if info.sensitive || info.examples.is_empty() { return 2; }
    if info.reason.is_some() && !info.multiple { return 0; }
    let short_code = info.codes.iter().any(|(_, n)| *n > 1) && info.examples.iter().all(|v| v.chars().count() <= 12 && !v.contains(char::is_whitespace));
    if short_code || info.range.is_some() || info.examples.iter().all(|v| crate::things::moment::iso(v).is_some()) { 1 } else { 2 }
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
        if q.choices.iter().filter_map(|c| c.source.as_ref()?.from.as_ref())
            .any(|field| form.draft_columns.get(field).is_some_and(|info| info.examples.is_empty() && !info.sensitive)) { return true; }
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
    if let Some(at) = form.questions.iter().position(|q| q.claim == "extra") {
        for c in form.questions.remove(at).choices {
            if let Some(info) = form.draft_columns.get_mut(&c.label) {
                if let Ok(number) = c.value.parse() { info.number = Some(number); }
            }
        }
    }
    if form.meaning.as_ref().is_none_or(|m| m.keep.is_some()) { return; }
    let used = super::personal::offered(form);
    let mut choices = Vec::new();
    for (field, info) in &form.draft_columns {
        if used.contains(field) || !info.selectable(field) { continue; }
        let mut option = choice("", field);
        if info.sensitive {
            option.samples.push(info.reason.clone().unwrap_or_else(|| columns::caution().into()));
        } else {
            if let Some(why) = &info.reason { option.samples.push(why.clone()); }
            option.samples.extend(info.examples.iter().take(2).cloned());
        }
        choices.push((priority(field, info), option));
    }
    if choices.is_empty() { return; }
    choices.sort_by_key(|(rank, c)| (form.draft_columns[&c.label].number.unwrap_or(usize::MAX), *rank));
    let mut last = form.draft_columns.values().filter_map(|c| c.number).max().unwrap_or(0);
    let mut choices = choices.into_iter().map(|(_, mut c)| {
        let info = form.draft_columns.get_mut(&c.label).unwrap();
        c.value = info.number.get_or_insert_with(|| { last += 1; last }).to_string();
        c
    }).collect::<Vec<_>>();
    if choices.iter().any(|c| can_map(form, &c.label)) {
        choices.insert(0, choice("map", tr("Kies eerst een eigenschap voor de gekozen kolommen", "Choose a property for the selected columns first")));
    }
    choices.push(choice("none", tr("Geen andere kolommen", "No other columns")));
    let mut question = ask("extra", tr("Welke andere kolommen wil je bewaren?", "Which other columns do you want to keep?"), choices);
    question.multiple = true;
    let index = form.questions.iter().position(|q| q.claim.starts_with("levels.") || q.claim.ends_with(".unit") || q.claim.ends_with(".datum") || q.claim.contains(".missing.")).unwrap_or(form.questions.len());
    form.questions.insert(index, question);
}

pub(super) fn can_map(form: &Form, field: &str) -> bool {
    form.draft_columns.get(field).is_some_and(|info| properties(form, field, info).is_some())
}

fn properties(form: &Form, field: &str, info: &DraftColumn) -> Option<Question> {
    let m = form.meaning.as_ref()?;
    let kind = form.kinds.get(m.kind.as_deref()?)?;
    let mut choices = Vec::new();
    let values = &info.examples;
    if !info.selectable(field) || !info.text_only && (values.is_empty() || columns::coordinate(&tokens(field), values)) { return None; }
    let dates = values.iter().all(|v| v.len() >= 8 && crate::things::moment::iso(v).is_some());
    for (name, p) in &kind.properties {
        if m.properties.contains_key(name) { continue; }
        if info.text_only {
            if p.value_type() == ValueType::Text && name != "number" && !name.ends_with("_year") && !p.tells_a_date() {
                let mut option = choice(format!("property:{name}"), draft::property_name(kind, name));
                option.source = Some(Box::new(super::form::PropertySource { from: Some(field.into()), ..Default::default() }));
                option.samples.push(info.reason.clone().unwrap_or_else(|| columns::caution().into()));
                choices.push(option);
            }
            continue;
        }
        if dates && !p.tells_a_date() && !name.ends_with("_year") && p.value_type() != ValueType::Date { continue; }
        let fits = match p.value_type() {
            ValueType::Number => info.accepts_measure(field, name, p) && columns::measures(p, values, None),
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
    let invalid = || tr("Kies kolomnummers uit de lijst, bijvoorbeeld 1,3-5, of none.", "Choose column numbers from the list, for example 1,3-5, or none.").to_owned();
    let index = form.questions.iter().position(|q| q.multiple && q.claim == "extra").ok_or_else(invalid)?;
    if value == "map" {
        let choices = form.questions[index].choices.iter().filter(|c| form.draft_columns.get(&c.label)
            .is_some_and(|info| properties(form, &c.label, info).is_some())).cloned().collect::<Vec<_>>();
        if choices.is_empty() {
            return Err(tr("Geen van deze kolommen past bij een eigenschap. Kies de kolommen die je wilt bewaren.",
                "None of these columns matches a property. Choose the columns you want to keep.").into());
        }
        form.questions.insert(index, ask("assign", tr("Voor welke kolom wil je een eigenschap kiezen?",
            "Which column do you want to assign to a property?"), optional(choices)));
        return Ok(());
    }
    let q = form.questions.remove(index);
    let map = value.starts_with("map,");
    let mut selected = BTreeSet::new();
    if value != "none" {
        for entry in value.strip_prefix("map,").unwrap_or(value).split(',').map(str::trim) {
            let (lo, hi) = entry.split_once('-').unwrap_or((entry, entry));
            let lo = lo.trim().parse::<usize>().map_err(|_| invalid())?;
            let hi = hi.trim().parse::<usize>().map_err(|_| invalid())?;
            if lo == 0 || hi < lo || hi - lo >= q.choices.len() { return Err(invalid()); }
            selected.extend(lo..=hi);
        }
    }
    let mut kept = Vec::new();
    for option in &q.choices {
        if !option.value.parse::<usize>().is_ok_and(|n| selected.remove(&n)) { continue; }
        let field = &option.label;
        let info = form.draft_columns.get(field).filter(|c| c.selectable(field)).ok_or_else(invalid)?;
        if map {
            let question = properties(form, field, info).ok_or_else(|| crate::lang::tr_format!(
                "Geen passende eigenschap voor «{field}». Bewaar de kolom als bronkolom.",
                "No matching property for «{field}». Keep it as a source column."))?;
            form.questions.push(question);
        } else {
            kept.push(field.clone());
        }
    }
    if !selected.is_empty() { return Err(invalid()); }
    if map {
        form.questions.sort_by_key(|q| !q.claim.starts_with("column."));
        refresh(form);
    } else {
        form.meaning.as_mut().ok_or_else(invalid)?.keep = Some(kept);
    }
    Ok(())
}
