use super::*;
use crate::sources::{
    draft,
    form::{AnswerChoice, Question},
    meaning, personal, remaining,
};

pub(super) fn kinds() -> Vec<(String, String)> {
    let all = store::kinds();
    let mut list: Vec<_> = all
        .iter()
        .filter(|k| all.get(&k.kind).is_some_and(|latest| latest.id() == k.id()))
        .map(|k| {
            let name = k.name.get(draft::language()).or_else(|| k.name.get("en")).unwrap_or(&k.kind);
            (k.kind.clone(), name.clone())
        })
        .collect();
    list.sort_by_cached_key(|(_, name)| name.to_lowercase());
    let mut choices = vec![
        (String::new(), tr("Herkennen: kaart, luchtfoto of hoogte", "Detect: map, aerial photo or elevation").into()),
        ("aerial".into(), tr("Luchtfoto", "Aerial photo").into()),
        ("map".into(), tr("Kaart", "Map").into()),
        ("height".into(), tr("Hoogtemodel", "Elevation model").into()),
    ];
    choices.extend(list);
    choices
}

pub(super) fn selectable(form: &Form, name: &str) -> bool {
    form.draft_columns.get(name).is_some_and(|info| info.selectable(name))
}

pub(super) fn details(s: &Session) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut visible = s.form.clone();
    visible.draft_columns.retain(|name, _| selectable(&s.form, name));
    let hidden = s.form.draft_columns.len() - visible.draft_columns.len();
    let (lines, mut omitted) = personal::describe(&visible, Some(&s.sample.rows));
    if hidden > 0 {
        omitted.push(format!("{hidden} {}", tr("kolommen weggelaten wegens persoonsgegevens.", "columns omitted for privacy.")));
    }
    let drawn = s.form.layers.first().and_then(|layer| meaning::objects(&s.form, &layer.name, &s.form.kinds, &s.sample.rows).ok());
    let seen = (s.form.delivery == Delivery::Objects && !s.sample.complete).then(|| only_a_sample(&s.sample));
    let lost = s.sample.left_out.iter().cloned().chain(drawn.iter().flat_map(|drawn| drawn.left_out_in_full(&s.form.kinds))).chain(seen).collect();
    (lines, lost, omitted)
}

fn only_a_sample(sample: &sample::Sample) -> String {
    let seen = sample.count;
    let of_all = sample.total.filter(|&all| all > seen as u64).map_or_else(String::new, |all| format!(" {} {all}", tr("van", "of")));
    tr_format!(
        "We bekeken {seen}{of_all} objecten. Wat er in de rest ontbreekt, staat na het tekenen in het paneel Objecten.",
        "We looked at {seen}{of_all} objects. What is missing in the rest is listed in the Objects panel after drawing."
    )
}

const CHECKBOX_LIMIT: usize = 8;

pub(super) fn columns<'a>(q: &'a Question, form: &Form) -> Vec<&'a AnswerChoice> {
    q.choices.iter().filter(|c| c.value.parse::<usize>().is_ok() && selectable(form, &c.label)).collect()
}

pub(super) fn extra(q: &Question, form: &Form, previous: &str) -> Vec<Control> {
    let mut fields = vec![
        heading(tr("Welke andere kolommen wil je bewaren?", "Which other columns do you want to keep?")),
        muted(tr(
            "Je ziet de gekozen kolommen bij elk object. Je mag deze stap overslaan.",
            "The columns you choose will appear on each object. You can skip this step.",
        )),
    ];
    let columns = columns(q, form);
    let mut options = Vec::new();
    let mut default_selected = Vec::new();
    for (i, c) in columns.iter().enumerate() {
        let name = personal::field_name(&c.label);
        let sample = c.samples.iter().map(|s| personal::number(s)).collect::<Vec<_>>().join(" · ");
        let label = if sample.is_empty() { name.into() } else { format!("{name}  ·  {sample}") };
        let default = previous.split(',').any(|v| v == c.value);
        if columns.len() <= CHECKBOX_LIMIT {
            fields.push(Control::Checkbox { id: format!("extra{i}"), label, default });
        } else {
            if default {
                default_selected.push(i);
            }
            options.push(label);
        }
    }
    if !options.is_empty() {
        fields.push(Control::ListBox {
            id: "extra".into(),
            label: String::new(),
            options,
            default_selected,
            multi_select: true,
            height: Some(126.),
        });
    }
    if columns.iter().any(|c| remaining::can_map(form, &c.label)) {
        fields.push(button("map_extra", tr("Een kolom ergens anders voor gebruiken", "Use a column for something else")));
    }
    fields
}

pub(super) fn mapping(q: &Question, form: &Form, selected: &str) -> Result<String, String> {
    if selected.is_empty() {
        return Err(tr("Kies eerst een kolom.", "Select a column first.").into());
    }
    let fields = columns(q, form)
        .into_iter()
        .filter(|c| selected.split(',').any(|v| v == c.value) && remaining::can_map(form, &c.label))
        .map(|c| c.value.as_str())
        .collect::<Vec<_>>();
    if fields.is_empty() {
        return Err(tr(
            "Geen passende eigenschap voor deze keuze. Kies Volgende om de kolommen te bewaren.",
            "No property matches this selection. Choose Next to keep the columns.",
        )
        .into());
    }
    Ok(format!("map,{}", fields.join(",")))
}

pub(super) fn chosen(q: &Question, form: &Form, values: &Values) -> String {
    let mut chosen = Vec::new();
    for (i, c) in columns(q, form).into_iter().enumerate() {
        let selected = match values.get("extra") {
            Some(Value::MultiChoice { indices, .. }) => indices.contains(&i),
            _ => matches!(values.get(&format!("extra{i}")), Some(Value::Bool(true))),
        };
        if selected {
            chosen.push(c.value.as_str());
        }
    }
    chosen.join(",")
}

pub(super) fn answer(q: &Question, index: usize, typed: &str) -> Option<String> {
    if q.multiple {
        return Some(if typed.is_empty() { "none".into() } else { typed.to_owned() });
    }
    if let Some(choice) = q.choices.get(index) {
        return Some(choice.value.clone());
    }
    let text = typed.trim();
    if text.is_empty() {
        return None;
    }
    Some(if q.claim.ends_with(".datum") || q.claim == "request_crs" {
        if text.bytes().all(|c| c.is_ascii_digit()) {
            format!("EPSG:{text}")
        } else {
            text.to_uppercase()
        }
    } else {
        text.to_owned()
    })
}

pub(super) fn options(q: &Question) -> Vec<String> {
    let mut names = q
        .choices
        .iter()
        .map(|c| {
            if !["field:", "key:", "property:"].iter().any(|prefix| c.value.starts_with(prefix)) {
                return c.label.clone();
            }
            let examples = c.samples.iter().take(3).map(|s| personal::number(s)).collect::<Vec<_>>().join("  ·  ");
            if examples.is_empty() || c.label.contains(&examples) {
                c.label.clone()
            } else {
                format!("{}   {examples}", c.label)
            }
        })
        .collect::<Vec<_>>();
    if q.claim.ends_with(".datum") && !names.is_empty() {
        names.push(tr("Ander peil of EPSG-code", "Other reference or EPSG code").into());
    }
    names
}

pub(super) fn radios(options: &[String]) -> bool {
    options.len() <= 5 && options.iter().map(|s| s.chars().count().div_ceil(37)).sum::<usize>() <= 7
}

pub(super) fn column(form: &Form, selected: usize) -> Option<&str> {
    let question = form.questions.first()?;
    let field = question
        .choices
        .get(selected)
        .and_then(|c| c.source.as_ref()?.from.as_deref())
        .or_else(|| question.claim.strip_prefix("column."))
        .or_else(|| form.meaning.as_ref()?.properties.get("number")?.from.as_deref())?;
    let info = form.draft_columns.get(field)?;
    let accepted = || form.meaning.as_ref().is_some_and(|m| m.fields_read().contains(field));
    (info.selectable(field) && (!info.sensitive || accepted())).then_some(field)
}

pub(super) fn paired(q: &Question) -> bool {
    q.choices.len() <= 4 && q.choices.iter().any(|c| c.value.starts_with("field:")) && q.choices.iter().all(|c| c.label.chars().count() < 65)
}

pub(super) fn help(q: &Question, form: &Form) -> Option<String> {
    if let Some(field) = q.claim.strip_prefix("column.").filter(|f| selectable(form, f)) {
        let detail = match form.draft_columns.get(field)?.range {
            Some([lo, hi]) => {
                let unit = form
                    .meaning
                    .as_ref()
                    .and_then(|m| m.properties.values().find(|p| p.from.as_deref() == Some(field)))
                    .and_then(|p| p.unit.as_ref())
                    .map(|u| u.text())
                    .or_else(|| {
                        let mut choices = q.choices.iter().filter_map(|c| c.source.as_ref());
                        let unit = choices.next()?.unit.as_ref()?.text();
                        choices.all(|s| s.unit.as_ref().map(|u| u.text()) == Some(unit)).then_some(unit)
                    });
                let range = personal::range(lo, hi);
                match unit {
                    Some("1") => range,
                    Some(u) => format!("{range} {u}"),
                    None => format!("{range}, {}", tr("eenheid nog onbekend", "unit not known yet")),
                }
            }
            None => q.choices.iter().find(|c| !c.samples.is_empty())?.samples.iter().take(3).cloned().collect::<Vec<_>>().join(" · "),
        };
        return Some(format!("{} {}, {detail}", tr("Kolom", "Column"), personal::field_name(field)));
    }
    match q.claim.as_str() {
        "properties.cover_level" => Some(tr("De hoogte van de bovenkant van het putdeksel.", "The elevation of the top of the manhole cover.")),
        "properties.invert_level" => Some(tr("De hoogte van de binnenonderkant van de put.", "The elevation of the inside bottom of the manhole.")),
        _ => None,
    }
    .map(str::to_owned)
}

pub(super) fn example(c: &AnswerChoice, form: &Form) -> (String, String) {
    let Some(field) = c.value.strip_prefix("field:") else { return (c.label.clone(), String::new()) };
    let column = form.draft_columns.get(field);
    if column.is_some_and(|col| col.sensitive) {
        return (personal::field_name(field).into(), crate::sources::columns::caution().into());
    }
    let sample = if let Some([lo, hi]) = column.and_then(|col| col.range) {
        let middle = c.samples.get(1).or(c.samples.first());
        let example = middle.map(|v| format!(", {} {}", tr("bijvoorbeeld", "for example"), personal::number(v))).unwrap_or_default();
        format!("{}{example}", personal::range(lo, hi))
    } else if c.samples.is_empty() {
        String::new()
    } else {
        format!("{} {}", tr("bijvoorbeeld", "for example"), c.samples.iter().take(2).cloned().collect::<Vec<_>>().join(", "))
    };
    (personal::field_name(field).into(), compact(&sample, 49))
}

pub(super) fn codes(q: &Question, typed: &str) -> Vec<Control> {
    let mut fields = vec![
        heading(&q.ask),
        Control::Checkbox { id: "omit_codes".into(), label: tr("Deze kolom weglaten", "Leave this column out").into(), default: typed == "none" },
    ];
    let mut previous = typed.split(',');
    let choices: Vec<_> =
        std::iter::once(tr("Kies een betekenis", "Choose a meaning").to_owned()).chain(q.choices.iter().map(|c| c.label.clone())).collect();
    for (i, (code, count)) in q.codes.iter().enumerate() {
        let default_index = previous.next().and_then(|value| q.choices.iter().position(|c| c.value == value)).map_or(0, |n| n + 1);
        fields.push(Control::Choice { id: format!("code{i}"), label: format!("{code} ({count}×)"), options: choices.clone(), default_index });
    }
    fields
}

pub(super) fn meanings(q: &Question, values: &Values) -> String {
    if matches!(values.get("omit_codes"), Some(Value::Bool(true))) {
        return "none".into();
    }
    (0..q.codes.len())
        .map(|i| {
            let Some(Value::Choice { index, .. }) = values.get(&format!("code{i}")) else { return "" };
            q.choices.get(index.wrapping_sub(1)).map_or("", |c| c.value.as_str())
        })
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn measurement(q: &Question, form: &Form) -> bool {
    form.delivery == Delivery::Objects && (q.claim.ends_with(".unit") || q.claim.ends_with(".datum"))
}

pub(super) fn written(values: &Values) -> String {
    let part = |id: &str| match values.get(id) {
        Some(Value::Text(s)) => s.trim(),
        _ => "",
    };
    let text = part("typed");
    let marker = part("marker");
    if marker.is_empty() {
        return text.into();
    }
    format!("{text} empty={}", marker.strip_prefix("empty=").unwrap_or(marker)).trim().to_owned()
}

pub(super) fn measurement_answer(q: &Question, index: usize, typed: &str) -> Result<String, String> {
    let (other, marker) = typed.split_once("empty=").map_or((typed, None), |(a, b)| (a.trim(), Some(b)));
    let choice = q.choices.get(index).map(|c| c.value.as_str());
    let datum = q.claim.ends_with(".datum");
    let answer = match (choice, other) {
        (Some(answer), "") => answer.to_owned(),
        (None, "") if datum && marker.is_some() => "unknown".to_owned(),
        (None, s) if !s.is_empty() && datum => s.to_owned(),
        (None, "") => return Err(tr("Kies eerst een antwoord.", "Choose an answer first.").into()),
        _ => return Err(tr("Kies één antwoord of vul zelf een hoogtepeil in.", "Choose one answer or enter a height reference.").into()),
    };
    if let Some(value) = marker {
        if answer == "different" || !datum && matches!(answer.as_str(), "unknown" | "none") {
            return Err(tr(
                "Kies eerst een eenheid of wis het getal voor ontbrekende metingen.",
                "Choose a unit or clear the number for missing measurements.",
            )
            .into());
        }
        return Ok(format!("{answer} empty={value}"));
    }
    Ok(answer)
}
