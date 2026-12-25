use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;

use ocs_plugin_api::host::codec::objects::ObjectType;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::XRecordEntry;
use serde_json::{json, Value as Json};

use super::originals;
use super::record::{self, Cell, Read, Record, Target, Value};
use crate::lang::tr;

const OURS: &str = "OPENINFRA";
const PEOPLE: &str = "PEOPLE";
const VISIBLE: &[&str] = &["value", "text", "user_text", "text_string", "default_value", "prompt", "tag", "single_line_value", "tooltip", "block_name"];
const SHOWN_PER_NAME: usize = 4;

pub struct Watch {
    pub names: Vec<String>,
    pub paths: Vec<String>,
}

impl Watch {
    pub fn new(names: impl IntoIterator<Item = String>, paths: impl IntoIterator<Item = String>) -> Watch {
        fn tidy(v: impl IntoIterator<Item = String>, least: usize) -> Vec<String> {
            let mut v: Vec<String> = v.into_iter().map(|s| s.trim().trim_end_matches(['/', '\\']).to_string()).filter(|s| s.chars().count() >= least).collect();
            v.sort();
            v.dedup();
            v
        }
        Watch { names: tidy(names, 3), paths: tidy(paths, 4) }
    }
}

struct Needle {
    what: String,
    path: bool,
    bytes: Vec<u8>,
    wide: bool,
}

struct Needles {
    list: Vec<Needle>,
    first: [bool; 256],
    longest: usize,
}

#[derive(Default)]
struct Hits {
    names: BTreeSet<String>,
    paths: BTreeSet<String>,
    keys: BTreeSet<String>,
}

impl Hits {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.paths.is_empty() && self.keys.is_empty()
    }

    fn settle(mut self) -> Hits {
        let paths: Vec<String> = self.paths.iter().map(|p| p.to_lowercase()).collect();
        self.names.retain(|n| !paths.iter().any(|p| p.contains(&n.to_lowercase())));
        self
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn letter(hay: &[u8], at: usize, wide: bool) -> bool {
    hay.get(at).is_some_and(|b| b.is_ascii_alphanumeric() || *b >= 0x80) && (!wide || hay.get(at + 1) == Some(&0))
}

impl Needles {
    fn new(w: &Watch) -> Needles {
        let mut list = Vec::new();
        for (words, path) in [(&w.names, false), (&w.paths, true)] {
            for s in words {
                let low = s.to_ascii_lowercase();
                list.push(Needle { what: s.clone(), path, bytes: low.as_bytes().to_vec(), wide: false });
                list.push(Needle { what: s.clone(), path, bytes: wide(&low), wide: true });
                if low.contains('\\') {
                    list.push(Needle { what: s.clone(), path, bytes: low.replace('\\', "\\\\").into_bytes(), wide: false });
                }
            }
        }
        let mut first = [false; 256];
        for n in &list {
            if let Some(b) = n.bytes.first() {
                first[*b as usize] = true;
            }
        }
        let longest = list.iter().map(|n| n.bytes.len()).max().unwrap_or(0);
        Needles { list, first, longest }
    }

    fn find(&self, hay: &[u8], last: bool, into: &mut Hits) {
        for i in 0..hay.len() {
            if !self.first[hay[i] as usize] {
                continue;
            }
            for n in &self.list {
                let end = i + n.bytes.len();
                if !hay[i..].starts_with(&n.bytes) || (!last && end >= hay.len()) {
                    continue;
                }
                let step = if n.wide { 2 } else { 1 };
                if !n.path && ((i >= step && letter(hay, i - step, n.wide)) || letter(hay, end, n.wide)) {
                    continue;
                }
                if n.path {
                    into.paths.insert(n.what.clone());
                } else {
                    into.names.insert(n.what.clone());
                }
            }
        }
        keys(hay, last, &mut into.keys);
    }

    fn hits(&self, bytes: &[u8]) -> Hits {
        let low = bytes.to_ascii_lowercase();
        let mut hits = Hits::default();
        self.find(&low, true, &mut hits);
        hits.settle()
    }
}

fn keys(hay: &[u8], last: bool, found: &mut BTreeSet<String>) {
    let mut from = 0;
    while let Some(at) = hay[from..].windows(3).position(|w| w == b"://").map(|p| p + from) {
        let start = hay[..at].iter().rposition(|b| !b.is_ascii_alphabetic()).map_or(0, |p| p + 1);
        let end = hay[at..].iter().position(|b| !b.is_ascii_graphic() || matches!(b, b'"' | b'\'' | b'<' | b'>' | b'\\')).map_or(hay.len(), |p| p + at);
        from = at + 3;
        if start == at || (!last && end == hay.len()) {
            continue;
        }
        let url = String::from_utf8_lossy(&hay[start..end]);
        if crate::gis::qgis::url_needs_auth(&url) {
            let host = url.split_once("://").map_or("", |(_, r)| r).split(['/', '?', '#']).next().unwrap_or("").rsplit('@').next().unwrap_or("").to_string();
            found.insert(host);
        }
    }
}

struct Stream<'a> {
    needles: &'a Needles,
    buf: Vec<u8>,
    hits: Hits,
}

impl Stream<'_> {
    fn drain(&mut self, last: bool) {
        self.buf.make_ascii_lowercase();
        self.needles.find(&self.buf, last, &mut self.hits);
        let keep = self.needles.longest + 4096;
        let cut = if last { self.buf.len() } else { self.buf.len().saturating_sub(keep) };
        self.buf.drain(..cut);
    }
}

impl Write for Stream<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 1 << 22 {
            self.drain(false);
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
pub struct Findings {
    pub names: BTreeSet<String>,
    pub paths: BTreeSet<String>,
    pub keys: BTreeSet<String>,
    pub remains: Vec<String>,
    pub places: Vec<String>,
}

impl Findings {
    pub fn clean(&self) -> bool {
        self.names.is_empty() && self.paths.is_empty() && self.keys.is_empty() && self.remains.is_empty()
    }

    fn take(&mut self, hits: Hits, place: impl FnOnce() -> String) {
        if hits.is_empty() {
            return;
        }
        if self.places.len() < 6 {
            let p = place();
            if !self.places.contains(&p) {
                self.places.push(p);
            }
        }
        self.names.extend(hits.names);
        self.paths.extend(hits.paths);
        self.keys.extend(hits.keys);
    }

    pub fn says(&self) -> String {
        let mut parts = Vec::new();
        let list = |s: &BTreeSet<String>| s.iter().cloned().collect::<Vec<_>>().join(", ");
        if !self.names.is_empty() {
            parts.push(format!("{}: {}", tr("namen op een verborgen plek", "names in a hidden place"), list(&self.names)));
        }
        if !self.paths.is_empty() {
            parts.push(format!("{}: {}", tr("mappen van deze computer", "folders of this computer"), list(&self.paths)));
        }
        if !self.keys.is_empty() {
            parts.push(format!("{}: {}", tr("sleutels in adressen van", "keys in addresses of"), list(&self.keys)));
        }
        parts.extend(self.remains.iter().cloned());
        let mut says = parts.join("; ");
        if !self.places.is_empty() {
            says.push_str(&format!(" ({}: {})", tr("in", "in"), self.places.join(", ")));
        }
        says
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown(BTreeMap<String, BTreeMap<String, usize>>);

impl Shown {
    fn add(&mut self, names: &BTreeSet<String>, place: &str) {
        for n in names {
            *self.0.entry(n.clone()).or_default().entry(place.to_string()).or_default() += 1;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn names(&self) -> BTreeSet<String> {
        self.0.keys().cloned().collect()
    }

    pub fn json(&self) -> Json {
        json!(self.0)
    }

    pub fn says(&self) -> String {
        self.0
            .iter()
            .map(|(name, places)| {
                let mut by_count: Vec<(&String, &usize)> = places.iter().collect();
                by_count.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
                let mut listed: Vec<String> = by_count.iter().take(SHOWN_PER_NAME).map(|(p, n)| if **n == 1 { (*p).clone() } else { format!("{p}, {n}×") }).collect();
                if by_count.len() > SHOWN_PER_NAME {
                    listed.push(format!("{} {} {}", tr("en op", "and in"), by_count.len() - SHOWN_PER_NAME, tr("andere plekken", "other places")));
                }
                format!("‘{name}’ {} {}", tr("in", "in"), listed.join("; "))
            })
            .collect::<Vec<_>>()
            .join(". ")
    }
}

pub struct Look {
    pub shown: Shown,
    pub found: Findings,
}

fn type_of(v: &dyn std::fmt::Debug) -> String {
    format!("{v:?}").split(['(', ' ', '{']).next().unwrap_or_default().to_string()
}

fn word_for(e: &EntityType) -> &'static str {
    match e {
        EntityType::Text(_) | EntityType::MText(_) => tr("tekst", "text"),
        EntityType::Insert(_) | EntityType::AttributeEntity(_) | EntityType::AttributeDefinition(_) => tr("attribuut", "attribute"),
        EntityType::Dimension(_) => tr("maat", "dimension"),
        EntityType::Table(_) => tr("tabel", "table"),
        EntityType::MultiLeader(_) | EntityType::Leader(_) => tr("verwijzing", "leader"),
        _ => tr("tekst in", "text in"),
    }
}

fn excerpt(text: &str, name: &str) -> String {
    let plain = text.replace("\\P", " ").replace(['\n', '\r', '\t'], " ");
    let chars: Vec<char> = plain.chars().collect();
    if chars.len() <= 40 {
        return plain.trim().to_string();
    }
    let at = plain.to_lowercase().find(&name.to_lowercase()).map_or(0, |b| plain[..b].chars().count());
    let from = at.saturating_sub(15);
    let to = (from + 40).min(chars.len());
    format!("{}{}{}", if from > 0 { "…" } else { "" }, chars[from..to].iter().collect::<String>().trim(), if to < chars.len() { "…" } else { "" })
}

fn take_strings(v: &mut Json, into: &mut Vec<String>) {
    match v {
        Json::String(s) => into.push(std::mem::take(s)),
        Json::Array(a) => a.iter_mut().for_each(|x| take_strings(x, into)),
        Json::Object(m) => m.values_mut().for_each(|x| take_strings(x, into)),
        _ => {}
    }
}

fn split(v: &mut Json, visible: &mut Vec<String>) {
    match v {
        Json::Object(m) => {
            for (k, child) in m.iter_mut() {
                match k.as_str() {
                    "extended_data" => {
                        if let Some(Json::Array(records)) = child.get_mut("records") {
                            records.retain(|r| !r.get("application_name").and_then(Json::as_str).is_some_and(|a| a.to_ascii_uppercase().starts_with(OURS)));
                        }
                    }
                    "layer" => {
                        if let Json::String(s) = child {
                            s.clear();
                        }
                    }
                    k if VISIBLE.contains(&k) => take_strings(child, visible),
                    _ => split(child, visible),
                }
            }
        }
        Json::Array(a) => a.iter_mut().for_each(|x| split(x, visible)),
        _ => {}
    }
}

fn record_texts(r: &Record) -> Vec<(String, String)> {
    let mut out = vec![("kind".to_string(), r.kind.clone())];
    if let Some(o) = &r.origin {
        out.push(("form".into(), o.form.clone()));
        out.extend(o.source.iter().map(|id| ("source".to_string(), id.clone())));
        out.extend(o.version.iter().map(|v| ("source".to_string(), v.clone())));
        o.more.iter().for_each(|(name, v)| leaves(v, name, &mut out));
    }
    for (name, values) in &r.properties {
        for (_, v) in values {
            match v {
                Value::Text(t) => out.push((name.clone(), t.clone())),
                Value::Table(rows) => out.extend(rows.iter().flatten().filter_map(|c| match c {
                    Cell::Text(t) => Some((name.clone(), t.clone())),
                    Cell::Number(_) => None,
                })),
                _ => {}
            }
        }
    }
    for (role, target) in &r.relations {
        if let Target::Source(s) = target {
            out.push((role.clone(), s.clone()));
        }
    }
    r.others.iter().chain(&r.members).for_each(|(name, v)| leaves(v, name, &mut out));
    for ((name, _), kept) in &r.kept {
        kept.more.values().chain(&kept.attribute).for_each(|v| leaves(v, name, &mut out));
    }
    out
}

fn leaves(v: &Json, field: &str, into: &mut Vec<(String, String)>) {
    match v {
        Json::Object(m) => m.iter().for_each(|(k, x)| leaves(x, k, into)),
        Json::Array(a) => a.iter().for_each(|x| leaves(x, field, into)),
        Json::String(s) => into.push((field.to_string(), s.clone())),
        Json::Null => {}
        other => into.push((field.to_string(), other.to_string())),
    }
}

fn ours(doc: &CadDocument) -> HashMap<Handle, Vec<String>> {
    fn walk(doc: &CadDocument, at: Handle, path: Vec<String>, out: &mut HashMap<Handle, Vec<String>>) {
        if let Some(ObjectType::Dictionary(d)) = doc.objects.get(&at) {
            for (name, child) in d.iter() {
                let mut p = path.clone();
                p.push(name.to_string());
                walk(doc, child, p, out);
            }
        }
        out.insert(at, path);
    }
    let mut out = HashMap::new();
    if let Some(at) = super::journal::dictionary(doc, &[OURS]) {
        walk(doc, at, Vec::new(), &mut out);
    }
    out
}

fn strings(entries: &[XRecordEntry], glue: &str) -> String {
    entries.iter().filter_map(|e| e.value.as_string()).collect::<Vec<_>>().join(glue)
}

struct Checker {
    needles: Needles,
    shown: Shown,
    found: Findings,
}

impl Checker {
    fn seen(&mut self, text: &str, place: impl Fn(&str) -> String) {
        let hits = self.needles.hits(text.as_bytes());
        if hits.is_empty() {
            return;
        }
        let first = hits.names.iter().next().cloned().unwrap_or_default();
        self.shown.add(&hits.names, &place(&excerpt(text, &first)));
        self.found.take(Hits { names: BTreeSet::new(), ..hits }, || place(""));
    }

    fn hidden(&mut self, bytes: &[u8], place: impl FnOnce() -> String) {
        let hits = self.needles.hits(bytes);
        self.found.take(hits, place);
    }

    fn entity(&mut self, e: &EntityType) -> Result<(), String> {
        let layer = e.common().layer.clone();
        let label = || format!("{} {:X} ({} {})", type_of(e), e.common().handle.value(), tr("laag", "layer"), layer);
        let mut v = serde_json::to_value(e).map_err(|err| err.to_string())?;
        let mut visible = Vec::new();
        split(&mut v, &mut visible);
        for text in visible.iter().filter(|t| !t.is_empty()) {
            self.seen(text, |x| if x.is_empty() { label() } else { format!("{} «{x}» {} {layer}", word_for(e), tr("op laag", "on layer")) });
        }
        let thing = match record::of(e) {
            Some(Read::Thing(thing)) => Some(thing),
            _ => None,
        };
        for thing in &thing {
            for (property, text) in record_texts(thing) {
                self.seen(&text, |_| format!("{} {} ({}), {} {property}", tr("gegevens van", "data of"), tr("dingen", "things"), thing.kind, tr("veld", "field")));
            }
        }
        for r in e.common().extended_data.records().iter().filter(|r| r.application_name.to_ascii_uppercase().starts_with(OURS) || r.application_name == record::APP) {
            if thing.is_none() || !record::is_store(&r.application_name) {
                let text = serde_json::to_string(&r.values).map_err(|err| err.to_string())?;
                self.seen(&text, |_| format!("{} {}", tr("gegevens van Open Infra in", "Open Infra data in"), label()));
            }
        }
        let rest = serde_json::to_vec(&v).map_err(|err| err.to_string())?;
        self.hidden(&rest, label);
        Ok(())
    }

    fn row(&mut self, entries: &[XRecordEntry], delivery: &str) -> Result<(), String> {
        for (source, properties) in originals::read_row(entries)? {
            let source = source.unwrap_or_default();
            if self.needles.hits(properties.as_bytes()).is_empty() && self.needles.hits(source.as_bytes()).is_empty() {
                continue;
            }
            let mut fields = Vec::new();
            match serde_json::from_str::<Json>(&properties) {
                Ok(v) => leaves(&v, "", &mut fields),
                Err(_) => fields.push((String::new(), properties.clone())),
            }
            for (field, text) in fields {
                self.seen(&text, |_| format!("{} {delivery}, {} {field}", tr("oorspronkelijke gegevens van", "original data of"), tr("veld", "field")));
            }
            self.seen(&source, |_| format!("{} {delivery}", tr("bronnummers van", "source ids of")));
        }
        Ok(())
    }

    fn ours(&mut self, o: &ObjectType, path: &[String], deliveries: &HashMap<String, String>) -> Result<(), String> {
        let top = path.first().map(String::as_str).unwrap_or_default();
        let ObjectType::XRecord(x) = o else {
            let text = path.join("/");
            self.seen(&text, |_| format!("{} {OURS}/{text}", tr("woordenboek", "dictionary")));
            return Ok(());
        };
        let name = path.last().map(String::as_str).unwrap_or_default();
        if top == "DELIVERY" && name.starts_with('R') && name.len() == 6 {
            let id = path.get(1).cloned().unwrap_or_default();
            let delivery = deliveries.get(&id).cloned().unwrap_or(id);
            return self.row(&x.entries, &delivery).map_err(|err| format!("{}: {err}", path.join("/")));
        }
        let glue = if matches!(top, "KIND" | "FORM") { "" } else { "\n" };
        let text = strings(&x.entries, glue);
        let what = match top {
            "JOURNAL" => tr("de wijzigingsgeschiedenis", "the change history"),
            "KIND" | "FORM" => tr("de beschrijving van soorten en bronnen", "the description of kinds and sources"),
            "DELIVERY" => tr("de leveringen", "the deliveries"),
            "VIEW" => tr("de weergaven", "the views"),
            _ => tr("de gegevens van Open Infra", "the Open Infra data"),
        };
        self.seen(&text, |_| what.to_string());
        Ok(())
    }

    fn object(&mut self, h: Handle, o: &ObjectType) -> Result<(), String> {
        let label = || format!("{} {:X}", type_of(o), h.value());
        if let ObjectType::Layout(l) = o {
            let name = l.name.clone();
            self.seen(&name, |x| format!("{} «{x}»", tr("indelingsnaam", "layout name")));
            let mut quiet = l.clone();
            quiet.name.clear();
            let bytes = serde_json::to_vec(&quiet).map_err(|err| err.to_string())?;
            self.hidden(&bytes, label);
            return Ok(());
        }
        let bytes = serde_json::to_vec(o).map_err(|err| err.to_string())?;
        self.hidden(&bytes, label);
        Ok(())
    }

    fn rest(&mut self, doc: &CadDocument) -> Result<(), String> {
        let mut rest = doc.clone();
        let all: Vec<Handle> = doc.entities().map(|e| e.common().handle).collect();
        for h in all {
            rest.remove_entity_arc(h);
        }
        for e in rest.entities_mut() {
            e.common_mut().layer.clear();
            if let EntityType::Block(b) = e {
                b.name.clear();
            }
        }
        rest.objects.clear();
        rest.source_path = None;
        for l in rest.layers.iter_mut() {
            l.name.clear();
        }
        for b in rest.block_records.iter_mut() {
            b.name.clear();
        }
        let mut stream = Stream { needles: &self.needles, buf: Vec::new(), hits: Hits::default() };
        serde_json::to_writer(&mut stream, &rest).map_err(|err| err.to_string())?;
        stream.drain(true);
        let hits = std::mem::take(&mut stream.hits).settle();
        if hits.is_empty() {
            return Ok(());
        }
        let place = match serde_json::to_value(&rest) {
            Ok(Json::Object(top)) => top
                .into_iter()
                .filter(|(_, v)| !self.needles.hits(v.to_string().as_bytes()).is_empty())
                .map(|(k, _)| k)
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::new(),
        };
        self.found.take(hits, || place);
        Ok(())
    }
}

pub fn look(doc: &CadDocument, w: &Watch, deliveries: &HashMap<String, String>) -> Result<Look, String> {
    let mut c = Checker { needles: Needles::new(w), shown: Shown::default(), found: Findings::default() };
    for l in doc.layers.iter() {
        c.seen(&l.name, |x| format!("{} «{x}»", tr("laagnaam", "layer name")));
    }
    for b in doc.block_records.iter() {
        c.seen(&b.name, |x| format!("{} «{x}»", tr("bloknaam", "block name")));
    }
    for e in doc.entities() {
        c.entity(e)?;
    }
    let ours = ours(doc);
    for (h, o) in &doc.objects {
        match ours.get(h) {
            Some(path) if path.first().map(String::as_str) != Some(PEOPLE) => c.ours(o, path, deliveries)?,
            _ => c.object(*h, o)?,
        }
    }
    c.rest(doc)?;
    Ok(Look { shown: c.shown, found: c.found })
}

pub fn row(entries: &[XRecordEntry], delivery: &str, w: &Watch, into: &mut Shown) -> Result<(), String> {
    let mut c = Checker { needles: Needles::new(w), shown: Shown::default(), found: Findings::default() };
    c.row(entries, delivery)?;
    for (name, places) in c.shown.0 {
        for (place, n) in places {
            *into.0.entry(name.clone()).or_default().entry(place).or_default() += n;
        }
    }
    Ok(())
}

pub fn file(bytes: &[u8], w: &Watch, shown: &Shown, into: &mut Findings) {
    let mut hits = Needles::new(w).hits(bytes);
    let allowed = shown.names();
    hits.names.retain(|n| !allowed.contains(n));
    into.take(hits, || tr("de bytes van het bestand", "the bytes of the file").to_string());
}
