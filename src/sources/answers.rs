use std::cell::RefCell;
use std::collections::BTreeSet;

use html5ever::tokenizer::{states::RawKind, BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value as Json};

use crate::gis::{files, http};
use crate::lang::tr;
use crate::sources::recognise::decoded;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Xml,
    Html,
    Csv,
    Lines,
}

impl Shape {
    pub fn of(text: &str) -> Option<Shape> {
        let start = text.trim_start_matches('\u{feff}').trim_start();
        if start.is_empty() || start.starts_with(['[', '{']) || start.contains('\0') {
            return None;
        }
        if start.starts_with('<') {
            let head = start.chars().take(2048).collect::<String>().to_ascii_lowercase();
            let html = ["<!doctype html", "<html", "<head>", "<body", "<a ", "<script", "<table", "<div", "<pre", "<ul"].iter().any(|tag| head.starts_with(tag));
            return Some(if html || head.starts_with("<!--") && head.contains("<html") { Shape::Html } else { Shape::Xml });
        }
        Some(if separator(start, true).is_some() { Shape::Csv } else { Shape::Lines })
    }

    pub fn rows(self, text: &str, address: &str) -> Result<Json, String> {
        let text = text.trim_start_matches('\u{feff}');
        if text.trim_start().starts_with(['[', '{']) && serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
            return Err(tr("JSON, laat as weg", "JSON, leave out as").into());
        }
        match self {
            Shape::Xml => {
                let tree = crate::xmldoc::shallow(text)?;
                Ok(element(tree.root_element()))
            }
            Shape::Html => links(text, address),
            Shape::Csv => csv(text),
            Shape::Lines => Ok(text.lines().map(|line| json!({"line": line, "words": line.split_whitespace().collect::<Vec<_>>()})).collect()),
        }
    }
}

fn element(node: roxmltree::Node) -> Json {
    let mut fields = Map::new();
    for child in node.children().filter(|child| child.is_element()) {
        let name = child.tag_name().name();
        let value = element(child);
        match fields.get_mut(name) {
            None => { fields.insert(name.to_owned(), value); }
            Some(Json::Array(list)) => list.push(value),
            Some(one) => { *one = Json::Array(vec![one.take(), value]); }
        }
    }
    for attr in node.attributes() {
        fields.entry(attr.name()).or_insert_with(|| Json::from(attr.value()));
    }
    let text: String = node.children().filter(|child| child.is_text()).filter_map(|child| child.text()).collect();
    if fields.is_empty() {
        return Json::from(text.trim());
    }
    if !text.trim().is_empty() {
        fields.entry("text").or_insert_with(|| Json::from(text.trim()));
    }
    if let Some(extent) = super::techniques::atom::around(node) {
        fields.entry("bbox").or_insert_with(|| json!(extent));
    }
    Json::Object(fields)
}

fn separator(text: &str, steady: bool) -> Option<char> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let head = lines.next()?;
    let count = |line: &str, sep: char| line.split('"').step_by(2).map(|part| part.matches(sep).count()).sum::<usize>();
    [',', ';', '\t', '|'].into_iter().filter_map(|sep| {
        let n = count(head, sep);
        (n > 0 && (!steady || lines.clone().next().is_some_and(|line| count(line, sep) == n))).then_some((n, sep))
    }).max().map(|(_, sep)| sep)
}

fn csv(text: &str) -> Result<Json, String> {
    let sep = separator(text, true).or_else(|| separator(text, false)).unwrap_or(',');
    let mut warnings = Vec::new();
    let mut records = files::csv_records(text, sep, &mut warnings).into_iter();
    if let Some(warning) = warnings.first() {
        return Err(warning.clone());
    }
    let (_, mut names) = records.next().ok_or(tr("CSV zonder kopregel", "CSV without a header"))?;
    let mut seen = BTreeSet::new();
    for (n, name) in names.iter_mut().enumerate() {
        *name = if name.trim().is_empty() { format!("column{}", n + 1) } else { name.trim().to_owned() };
        if !seen.insert(name.clone()) {
            return Err(format!("CSV · «{name}» {}", tr("staat twee keer in de kopregel", "occurs twice in the header")));
        }
    }
    records.map(|(line, fields)| {
        if fields.len() > names.len() {
            return Err(format!("CSV · {} {line} {}", tr("regel", "line"), tr("is langer dan de kopregel", "has more fields than the header")));
        }
        Ok(Json::Object(names.iter().cloned().zip(fields.into_iter().map(Json::from)).collect()))
    }).collect()
}

pub fn no_links() -> &'static str {
    tr("Geen passende links in de HTML. Een lijst die JavaScript opbouwt kan hier niet worden gelezen. Gebruik het adres van de lijst zelf.",
       "No matching links in the HTML. A list built by JavaScript cannot be read here. Use the address of the list itself.")
}

#[derive(Default)]
struct Page {
    links: Vec<Json>,
    href: Option<String>,
    text: String,
    after: String,
    inside: bool,
    hidden: bool,
}

impl Page {
    fn finish(&mut self, base: &str) {
        let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(href) = self.href.take().and_then(|href| http::joined(base, &href)).filter(|href| http::origin(href).is_some()) {
            let name = decoded(href.split('?').next().unwrap_or_default().rsplit('/').next().unwrap_or_default());
            self.links.push(json!({"href": href, "name": name, "text": plain(&self.text), "after": plain(&self.after)}));
        }
        self.text.clear();
        self.after.clear();
    }
}

struct Anchors<'a> {
    base: &'a str,
    page: RefCell<Page>,
}

impl TokenSink for Anchors<'_> {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut page = self.page.borrow_mut();
        match token {
            TagToken(tag) => match &*tag.name {
                "script" | "style" | "textarea" | "title" | "iframe" => {
                    page.hidden = tag.kind == StartTag;
                    if page.hidden {
                        return TokenSinkResult::RawData(if &*tag.name == "script" { RawKind::ScriptData } else { RawKind::Rawtext });
                    }
                }
                "a" if tag.kind == StartTag => {
                    page.finish(self.base);
                    page.href = tag.attrs.iter().find(|attr| &*attr.name.local == "href").map(|attr| attr.value.trim().to_owned()).filter(|s| !s.is_empty() && !s.starts_with('#'));
                    page.inside = true;
                }
                "a" => page.inside = false,
                "br" | "p" | "td" | "tr" | "div" | "li" => if page.inside { page.text.push(' ') } else { page.after.push(' ') },
                _ => {}
            }
            CharacterTokens(text) if !page.hidden && page.href.is_some() => if page.inside { page.text.push_str(&text) } else { page.after.push_str(&text) },
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn links(text: &str, address: &str) -> Result<Json, String> {
    let input = BufferQueue::default();
    input.push_back(text.into());
    let tokenizer = Tokenizer::new(Anchors { base: address, page: RefCell::default() }, Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut page = tokenizer.sink.page.into_inner();
    page.finish(address);
    if page.links.is_empty() {
        return Err(no_links().into());
    }
    Ok(Json::Array(page.links))
}
