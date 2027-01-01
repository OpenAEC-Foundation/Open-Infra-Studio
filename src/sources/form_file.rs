use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::lang::tr;
use crate::sources::form::{self, Problem, Problems, Revisions};
use crate::things::kinds::{self, Kinds};

#[derive(Clone, Copy)]
enum Node {
    Form,
    Layer,
    Meaning,
    PropertySource,
    Evidence,
    KindFrom,
    Status,
    StatusRule,
    Missing,
    Outside,
    Together,
    Filter,
    Key,
    Coverage,
    Edition,
    Limits,
    Tiles,
    Catalogue,
    Step,
    Encoding,
    Check,
    Sample,
    Expect,
    Expected,
    Question,
    Kind,
    Property,
    Role,
    Bind,
    Radius,
    Plan,
    SizeSteps,
    Section,
    Count,
    Ifc,
    AtLeast,
}

enum Holds {
    One(Node),
    List(Node),
    Map(Node),
}

fn shape<T: DeserializeOwned>(value: &Value) -> Result<(), String> {
    serde_json::from_value::<T>(value.clone()).map(|_| ()).map_err(|e| e.to_string())
}

impl Node {
    fn read(self, value: &Value) -> Result<(), String> {
        match self {
            Node::Form => shape::<form::Form>(value),
            Node::Layer => shape::<form::Layer>(value),
            Node::Meaning => shape::<form::Meaning>(value),
            Node::PropertySource => shape::<form::PropertySource>(value),
            Node::Evidence => shape::<form::Evidence>(value),
            Node::KindFrom => shape::<form::FieldMap<String>>(value),
            Node::Status if value.get("all").is_none() && value.is_object() => shape::<form::StatusMapping>(value),
            Node::StatusRule => shape::<form::StatusMapping>(value),
            Node::Status => shape::<std::collections::BTreeMap<String, crate::things::record::Status>>(value),
            Node::Outside => shape::<form::Outside>(value),
            Node::Together => shape::<form::Together>(value),
            Node::Missing if value.is_object() => shape::<form::DeclaredEmpty>(value),
            Node::Missing => shape::<form::Missing>(value),
            Node::Filter => shape::<form::Filter>(value),
            Node::Key => shape::<form::Key>(value),
            Node::Coverage => shape::<form::Coverage>(value),
            Node::Edition => shape::<form::Edition>(value),
            Node::Limits => shape::<form::Limits>(value),
            Node::Tiles => shape::<form::Tiles>(value),
            Node::Catalogue => shape::<form::Catalogue>(value),
            Node::Step => shape::<form::Step>(value),
            Node::Encoding => shape::<form::Encoding>(value),
            Node::Check => shape::<form::Check>(value),
            Node::Sample => shape::<form::Sample>(value),
            Node::Expect => shape::<form::Expect>(value),
            Node::Expected => shape::<form::Expected>(value),
            Node::Question => shape::<form::Question>(value),
            Node::Kind => shape::<kinds::Kind>(value),
            Node::Property => shape::<kinds::Property>(value),
            Node::Role => shape::<kinds::Role>(value),
            Node::Bind => shape::<kinds::Bind>(value),
            Node::Radius => shape::<kinds::Binding>(value),
            Node::Plan => shape::<kinds::Plan>(value),
            Node::SizeSteps => shape::<kinds::SizeSteps>(value),
            Node::Section => shape::<kinds::Section>(value),
            Node::Count => shape::<kinds::Count>(value),
            Node::Ifc => shape::<kinds::Ifc>(value),
            Node::AtLeast => shape::<kinds::AtLeast>(value),
        }
    }

    fn keys(self, value: &Value) -> Option<Vec<String>> {
        let object = value.as_object()?;
        let fixed = match self {
            Node::Status if object.contains_key("all") => return Some(vec!["all".into()]),
            Node::Missing => return Some(vec!["field".into(), "values".into()]),
            Node::Encoding => return Some(vec!["rgb24".into(), "band".into()]),
            Node::Plan | Node::Section | Node::Count => {
                let tag = if matches!(self, Node::Count) { "rule" } else { "recipe" };
                let refused = self.read(&json!({tag: object.get(tag)?, "\u{1}": null})).err().filter(|e| !e.starts_with("unknown variant"))?;
                return Some(std::iter::once(tag.to_owned()).chain(listed(&refused)).collect());
            }
            other => other,
        };
        let names = listed(&fixed.read(&json!({"\u{1}": null})).err()?);
        (!names.is_empty()).then_some(names)
    }

    fn holds(self, key: &str, value: &Value) -> Option<Holds> {
        Some(match (self, key) {
            (Node::Form, "layers") => Holds::List(Node::Layer),
            (Node::Form | Node::Layer, "filter") | (Node::Step, "where") => Holds::List(Node::Filter),
            (Node::Form, "key") => Holds::One(Node::Key),
            (Node::Form, "coverage") => Holds::One(Node::Coverage),
            (Node::Form, "limits") => Holds::One(Node::Limits),
            (Node::Form, "alternatives") => Holds::List(Node::Edition),
            (Node::Form | Node::Edition, "tiles") => Holds::One(Node::Tiles),
            (Node::Form, "catalogue") => Holds::One(Node::Catalogue),
            (Node::Form, "find") => Holds::List(Node::Step),
            (Node::Form, "encoding") => Holds::One(Node::Encoding),
            (Node::Form | Node::Layer, "meaning") => Holds::One(Node::Meaning),
            (Node::Form, "check") => Holds::One(Node::Check),
            (Node::Form, "questions") => Holds::List(Node::Question),
            (Node::Question, "seen") => Holds::List(Node::Evidence),
            (Node::Meaning, "kind_from") => Holds::One(Node::KindFrom),
            (Node::Meaning, "status") if value.is_array() => Holds::List(Node::StatusRule),
            (Node::Meaning, "status") => Holds::One(Node::Status),
            (Node::Meaning, "properties") => Holds::Map(Node::PropertySource),
            (Node::Meaning, "evidence") => Holds::Map(Node::Evidence),
            (Node::PropertySource, "missing") => Holds::List(Node::Missing),
            (Node::PropertySource, "otherwise") => Holds::One(Node::PropertySource),
            (Node::Check, "sample") => Holds::One(Node::Sample),
            (Node::Check, "expect") => Holds::One(Node::Expect),
            (Node::Expect, "values") => Holds::List(Node::Expected),
            (Node::Kind, "properties") | (Node::Property, "columns") => Holds::Map(Node::Property),
            (Node::Kind, "roles") => Holds::Map(Node::Role),
            (Node::Kind, "bind") => Holds::One(Node::Bind),
            (Node::Bind, "radius") => Holds::One(Node::Radius),
            (Node::Kind, "plan") => Holds::List(Node::Plan),
            (Node::Plan, "size_mm") if value.is_object() => Holds::One(Node::SizeSteps),
            (Node::Kind, "section") => Holds::One(Node::Section),
            (Node::Kind, "count") => Holds::List(Node::Count),
            (Node::Kind, "ifc") => Holds::One(Node::Ifc),
            (Node::Property, "at_least") => Holds::One(Node::AtLeast),
            _ => return None,
        })
    }
}

pub(super) fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut last = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1).min(row[j] + 1).min(last + usize::from(ca != *cb));
            last = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn plain(error: &str) -> String {
    let error = error.split(" at line ").next().unwrap_or(error);
    let written = error.strip_prefix("unknown variant `").and_then(|rest| rest.split('`').next());
    match written.and_then(|written| near(written, &listed(error)).cloned()) {
        Some(near) => format!("{} «{near}»? {error}", tr("bedoel je", "did you mean")),
        None => error.to_owned(),
    }
}

fn listed(refused: &str) -> Vec<String> {
    refused.split_once("expected").map(|(_, listed)| listed.split('`').skip(1).step_by(2).map(str::to_owned).collect()).unwrap_or_default()
}

fn near<'a>(written: &str, known: &'a [String]) -> Option<&'a String> {
    known.iter().min_by_key(|k| distance(k, written)).filter(|k| distance(k, written) <= 2.max(written.len() / 3))
}

pub fn allowed<T: DeserializeOwned>(wrong: &Value) -> Vec<String> {
    shape::<T>(wrong).err().map(|refused| listed(&refused)).unwrap_or_default()
}

pub fn keys_of_a_kind() -> (Vec<String>, Vec<String>) {
    let keys = |node: Node| node.keys(&json!({})).unwrap_or_default();
    (keys(Node::Kind), keys(Node::Property))
}

pub fn wrong_in_a_kind(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    let mut problems = Problems::default();
    walk(Node::Kind, &value, "", &mut problems);
    let problems = problems.list();
    (!problems.is_empty()).then(|| form::said(&problems))
}

fn join(at: &str, key: &str) -> String {
    if at.is_empty() { key.to_owned() } else { format!("{at}.{key}") }
}

const STAND_INS: [fn() -> Value; 6] = [|| json!("x"), || json!(1), || json!([]), || json!({}), || json!(false), || json!([0, 0, 0, 0])];

fn missing_fields(node: Node, object: &Map<String, Value>) -> Vec<(String, Value)> {
    if matches!(node, Node::Status) && object.contains_key("all") {
        return Vec::new();
    }
    let mut probe = Map::new();
    let mut missing = Vec::new();
    while let Err(error) = node.read(&Value::Object(probe.clone())) {
        let Some(field) = error.strip_prefix("missing field `").and_then(|r| r.split('`').next()).map(str::to_owned) else { break };
        if probe.contains_key(&field) {
            break;
        }
        let fits = STAND_INS.iter().map(|make| make()).find(|candidate| {
            let mut tried = probe.clone();
            tried.insert(field.clone(), candidate.clone());
            node.read(&Value::Object(tried)).err().is_none_or(|e| e.starts_with("missing field `") && !e.starts_with(&format!("missing field `{field}`")))
        });
        let Some(candidate) = fits else {
            missing.push((field, Value::Null));
            break;
        };
        probe.insert(field.clone(), candidate.clone());
        missing.push((field, candidate));
    }
    missing.retain(|(field, _)| !object.contains_key(field));
    missing
}

fn walk(node: Node, value: &Value, at: &str, p: &mut Problems) -> (bool, Value) {
    let node = match node {
        Node::Missing if value.get("value").is_some() => Node::Together,
        Node::Missing if value.get("range").is_some() || value.get("where").is_some() => Node::Outside,
        other => other,
    };
    let mut clean = true;
    let mut own = value.clone();
    if let (Some(known), Some(object)) = (node.keys(value), own.as_object_mut()) {
        let unknown: Vec<String> = object.keys().filter(|k| !known.contains(k)).cloned().collect();
        for key in unknown {
            let right = match near(&key, &known) {
                Some(near) => format!("{} «{near}»? {} {}", tr("bedoel je", "did you mean"), tr("bekend hier:", "known here:"), known.join(", ")),
                None => format!("{} {}", tr("bekend hier:", "known here:"), known.join(", ")),
            };
            p.add(join(at, &key), tr("onbekende sleutel", "unknown key"), right);
            object.remove(&key);
            clean = false;
        }
    }
    let Some(object) = own.as_object().cloned() else {
        if let Err(error) = node.read(&own) {
            p.add(at, short(value), plain(&error));
            return (false, own);
        }
        return (clean, own);
    };
    let mut pruned = Map::new();
    for (key, child) in &object {
        let here = join(at, key);
        match node.holds(key, child) {
            Some(Holds::One(inner)) if !child.is_null() => {
                let (fine, kept) = walk(inner, child, &here, p);
                clean &= fine;
                if fine || inner.read(&kept).is_ok() {
                    pruned.insert(key.clone(), kept);
                }
            }
            Some(Holds::List(inner)) => match child.as_array() {
                Some(items) => {
                    let kept: Vec<Value> = items.iter().enumerate().map(|(i, item)| {
                        let (fine, kept) = walk(inner, item, &format!("{here}[{i}]"), p);
                        clean &= fine;
                        kept
                    }).collect();
                    pruned.insert(key.clone(), Value::Array(kept));
                }
                None => {
                    p.add(&here, short(child), tr("een lijst [ … ]", "a list [ … ]"));
                    clean = false;
                }
            },
            Some(Holds::Map(inner)) => match child.as_object() {
                Some(items) => {
                    let kept: Map<String, Value> = items.iter().filter_map(|(name, item)| {
                        let (fine, kept) = walk(inner, item, &join(&here, name), p);
                        clean &= fine;
                        (fine || inner.read(&kept).is_ok()).then(|| (name.clone(), kept))
                    }).collect();
                    pruned.insert(key.clone(), Value::Object(kept));
                }
                None => {
                    p.add(&here, short(child), tr("een object { naam: … }", "an object { name: … }"));
                    clean = false;
                }
            },
            _ => {
                let alone = Value::Object(Map::from_iter([(key.clone(), child.clone())]));
                match node.read(&alone) {
                    Err(error) if !error.starts_with("missing field `") => {
                        p.add(&here, short(child), plain(&error));
                        clean = false;
                    }
                    _ => {
                        pruned.insert(key.clone(), child.clone());
                    }
                }
            }
        }
    }
    for (field, stand_in) in missing_fields(node, &object) {
        p.add(join(at, &field), tr("ontbreekt", "missing"), tr("verplicht", "required"));
        pruned.insert(field, stand_in);
        clean = false;
    }
    if clean {
        if let Err(error) = node.read(&own) {
            p.add(at, short(value), plain(&error));
            clean = false;
        }
    }
    (clean, Value::Object(pruned))
}

fn overlaps(a: &str, b: &str) -> bool {
    let within = |inner: &str, outer: &str| inner == outer || outer.is_empty() || inner.starts_with(&format!("{outer}.")) || inner.starts_with(&format!("{outer}["));
    within(a, b) || within(b, a)
}

fn short(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 60 { format!("{}…", text.chars().take(60).collect::<String>()) } else { text }
}

fn written(value: Value, kinds: &Kinds, revisions: Revisions) -> serde_json::Result<form::Form> {
    serde_json::from_value::<form::Form>(value).map(|form| form.with_its_kinds(kinds, revisions))
}

fn revisions_of(value: &Value) -> Revisions {
    if value["check"]["digest"] == json!(digest_of(value)) { Revisions::Checked } else { Revisions::Newest }
}

pub fn accepted_before(text: &str, kinds: &Kinds) -> Option<form::Form> {
    written(serde_json::from_str(text).ok()?, kinds, Revisions::Drawn).ok()
}

pub fn kinds_named_in(text: &str) -> Vec<String> {
    let form: Value = serde_json::from_str(text).unwrap_or_default();
    let layers = form["layers"].as_array().into_iter().flatten().map(|layer| &layer["meaning"]);
    let named = std::iter::once(&form["meaning"]).chain(layers).flat_map(|meaning| std::iter::once(&meaning["kind"]).chain(meaning["kind_from"]["map"].as_object().into_iter().flat_map(|map| map.values())));
    named.filter_map(|kind| kind.as_str().map(str::to_owned)).collect()
}

pub fn stored(text: &str, kinds: &Kinds) -> serde_json::Result<form::Form> {
    let value: Value = serde_json::from_str(text)?;
    let revisions = revisions_of(&value);
    written(value, kinds, revisions)
}

pub fn problems(text: &str, kinds: &Kinds, revisions: Option<Revisions>) -> (Option<form::Form>, Vec<Problem>) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(e) => {
            let at = format!("{} {} {} {}", tr("regel", "line"), e.line(), tr("kolom", "column"), e.column());
            return (None, vec![Problem { at, wrong: plain(&e.to_string()), right: tr("geldige JSON", "valid JSON").into() }]);
        }
    };
    let mut p = Problems::default();
    if !value.is_object() {
        p.add("", short(&value), tr("een object { \"form\": 1, … }", "an object { \"form\": 1, … }"));
        return (None, p.list());
    }
    let revisions = revisions.unwrap_or_else(|| revisions_of(&value));
    let (clean, pruned) = walk(Node::Form, &value, "", &mut p);
    if !clean {
        let mut found = p.list();
        if let Ok(form) = written(pruned, kinds, revisions) {
            let reported: Vec<String> = found.iter().map(|f| f.at.clone()).collect();
            let claimed = |at: &str| at.replacen("meaning.evidence.", "meaning.", 1).replacen("].meaning.evidence.", "].meaning.", 1);
            found.extend(form.problems(kinds).into_iter().filter(|q| !reported.iter().any(|r| overlaps(&q.at, r) || overlaps(&claimed(&q.at), r))));
        }
        return (None, found);
    }
    match written(value, kinds, revisions) {
        Ok(form) => {
            let problems = form.problems(kinds);
            (Some(form), problems)
        }
        Err(e) => {
            p.add("", plain(&e.to_string()), tr("een formulier volgens GIS_FORM_KINDS", "a form as GIS_FORM_KINDS describes it"));
            (None, p.list())
        }
    }
}

pub fn digest(text: &str) -> Option<String> {
    serde_json::from_str(text).ok().map(|value| digest_of(&value))
}

pub fn digest_of(form: &Value) -> String {
    digest_as_written(&without_stamp(form))
}

pub fn digest_as_written(value: &Value) -> String {
    let mut said = String::new();
    canonical(value, &mut said);
    let hash = said.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

fn without_stamp(form: &Value) -> Value {
    let mut bare = form.clone();
    if let Some(form) = bare.as_object_mut() {
        for told in ["countries", "label", "finest"] {
            form.remove(told);
        }
        if let Some(limits) = form.get_mut("limits").and_then(Value::as_object_mut) {
            limits.remove("max_area");
        }
    }
    for list in ["layers", "alternatives"] {
        for named in bare.get_mut(list).and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
            named.remove("label");
        }
    }
    if let Some(check) = bare.get_mut("check").and_then(Value::as_object_mut) {
        for stamp in ["by", "checked", "result", "digest"] {
            check.remove(stamp);
        }
    }
    bare
}

fn says_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(items) => items.iter().all(says_nothing),
        Value::Object(map) => map.values().all(says_nothing),
        _ => false,
    }
}

fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match (n.as_u64(), n.as_i64(), n.as_f64()) {
            (Some(u), _, _) => out.push_str(&u.to_string()),
            (_, Some(i), _) => out.push_str(&i.to_string()),
            (_, _, Some(f)) => out.push_str(&f.to_string()),
            _ => out.push_str(&n.to_string()),
        },
        Value::String(s) => out.push_str(&Value::String(s.clone()).to_string()),
        Value::Array(items) => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().filter(|(_, v)| !says_nothing(v)).collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            for (n, (key, item)) in entries.into_iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                canonical(item, out);
            }
            out.push('}');
        }
    }
}

pub fn read(text: &str, kinds: &Kinds) -> Result<form::Form, Vec<Problem>> {
    read_with(text, kinds, None)
}

pub fn read_with(text: &str, kinds: &Kinds, revisions: Option<Revisions>) -> Result<form::Form, Vec<Problem>> {
    match problems(text, kinds, revisions) {
        (Some(form), problems) if problems.is_empty() => Ok(form),
        (_, problems) => Err(problems),
    }
}
