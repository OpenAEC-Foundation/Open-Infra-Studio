use std::cell::RefCell;
use std::collections::HashSet;

use html5ever::tokenizer::{states::RawKind, BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer};

use super::http;

pub(crate) struct Link {
    pub href: String,
    pub text: String,
    pub after: String,
    pub beside: String,
}

#[derive(Default)]
struct Page {
    links: Vec<Link>,
    base: Option<String>,
    href: Option<String>,
    text: String,
    before: String,
    after: String,
    in_row: bool,
    inside: bool,
    hidden: bool,
}

impl Page {
    fn finish(&mut self) {
        let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some(href) = self.href.take() {
            let following = self.after.split('\n').next().unwrap_or_default().trim();
            let beside = if following.is_empty() { self.before.clone() } else { plain(following) };
            self.links.push(Link { href, text: plain(&self.text), after: plain(&self.after), beside });
        }
        self.before = plain(self.after.rsplit('\n').next().unwrap_or_default());
        self.text.clear();
        self.after.clear();
    }
}

struct Anchors {
    page: RefCell<Page>,
}

impl TokenSink for Anchors {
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
                "base" if tag.kind == StartTag && page.base.is_none() => {
                    page.base = tag.attrs.iter().find(|attr| &*attr.name.local == "href").map(|attr| attr.value.trim().to_owned());
                }
                "a" if tag.kind == StartTag => {
                    page.finish();
                    page.href = tag.attrs.iter().find(|attr| &*attr.name.local == "href").map(|attr| attr.value.trim().to_owned()).filter(|s| !s.is_empty() && !s.starts_with('#'));
                    page.inside = true;
                }
                "a" => page.inside = false,
                "br" | "p" | "td" | "tr" | "div" | "li" | "pre" => {
                    if &*tag.name == "tr" { page.in_row = tag.kind == StartTag; }
                    if page.inside { page.text.push(' ') } else { page.after.push(if &*tag.name == "td" { ' ' } else { '\n' }); }
                }
                _ => {}
            }
            CharacterTokens(text) if !page.hidden => {
                if page.inside { page.text.push_str(&text) }
                else if page.in_row { page.after.extend(text.chars().map(|c| if c == '\n' { ' ' } else { c })); }
                else { page.after.push_str(&text) }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub(crate) fn anchors(text: &str, address: &str) -> Vec<Link> {
    let input = BufferQueue::default();
    input.push_back(text.into());
    let tokenizer = Tokenizer::new(Anchors { page: RefCell::default() }, Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut page = tokenizer.sink.page.into_inner();
    page.finish();
    let base = page.base.and_then(|href| http::joined(address, &href));
    page.links.into_iter().filter_map(|mut link| {
        link.href = http::joined(base.as_deref().unwrap_or(address), &link.href)?;
        http::origin(&link.href).map(|_| link)
    }).collect()
}

pub(crate) fn is_page(text: &str) -> bool {
    let start = text.trim_start_matches('\u{feff}').trim_start();
    if !start.starts_with('<') {
        return false;
    }
    let head = start.chars().take(2048).collect::<String>().to_ascii_lowercase();
    ["<!doctype html", "<html", "<head>", "<body", "<a ", "<script", "<table", "<div", "<pre", "<ul"].iter().any(|tag| head.starts_with(tag))
        || (head.starts_with("<!--") || head.starts_with("<?xml")) && head.contains("<html")
}

pub(crate) fn addresses(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    let mut rest = text;
    while let Some(start) = rest.find("http") {
        let tail = &rest[start..];
        if !tail.starts_with("http://") && !tail.starts_with("https://") {
            rest = &tail[4..];
            continue;
        }
        let mut open = 0;
        let end = tail.find(|c: char| {
            open += i32::from(c == '(') - i32::from(c == ')');
            c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | ']' | '\\') || open < 0
        }).unwrap_or(tail.len());
        let address = tail[..end].trim_end_matches(['.', ',', ';']).to_owned();
        if seen.insert(address.clone()) {
            found.push(address);
        }
        rest = &tail[end..];
    }
    found
}
