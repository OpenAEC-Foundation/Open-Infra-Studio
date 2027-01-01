use std::cell::RefCell;
use std::collections::BTreeSet;

use html5ever::tokenizer::{BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer};
use serde_json::{Map, Value};

use crate::sources::{columns, fetch::Field};

#[derive(Default)]
struct Table {
    depth: usize,
    row: Option<Vec<String>>,
    in_cell: bool,
    rows: Vec<(String, String)>,
    description: String,
    invalid: bool,
}

impl Table {
    fn finish_row(&mut self) {
        let Some(row) = self.row.take() else { return };
        self.in_cell = false;
        match row.as_slice() {
            [key, value] if !key.trim().is_empty() => {
                let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                self.rows.push((plain(key), plain(value)));
            }
            [title] => self.text(title),
            [] => {}
            _ => self.invalid = true,
        }
        self.description.push(' ');
    }

    fn text(&mut self, text: &str) {
        if let Some(cell) = self.row.as_mut().filter(|_| self.in_cell).and_then(|row| row.last_mut()) {
            cell.push_str(text);
        } else {
            self.description.push_str(text);
        }
    }
}

#[derive(Default)]
struct Description(RefCell<Table>);

impl TokenSink for Description {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut table = self.0.borrow_mut();
        match token {
            TagToken(tag) => {
                let start = tag.kind == StartTag;
                match &*tag.name {
                    "table" if start => {
                        table.finish_row();
                        table.description.push(' ');
                        table.depth += 1;
                    }
                    "script" | "style" | "iframe" | "form" => table.invalid = true,
                    "br" | "p" | "div" | "li" | "caption" => table.text(" "),
                    _ if table.depth == 0 => {}
                    "table" => {
                        table.finish_row();
                        table.depth -= 1;
                    }
                    "tr" => {
                        table.finish_row();
                        table.row = start.then(Vec::new);
                    }
                    "td" | "th" => {
                        table.in_cell = start;
                        if let Some(row) = table.row.as_mut().filter(|_| start) {
                            row.push(String::new());
                        }
                    }
                    _ => {}
                }
            }
            CharacterTokens(text) => table.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn expand(properties: &mut Map<String, Value>) {
    let Some(text) = properties.get("description").and_then(Value::as_str) else { return };
    if !text.to_ascii_lowercase().contains("<table") {
        return;
    }
    let input = BufferQueue::default();
    input.push_back(text.into());
    let tokenizer = Tokenizer::new(Description::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let table = tokenizer.sink.0.into_inner();
    if table.invalid || table.depth != 0 || table.rows.is_empty() {
        return;
    }
    let mut seen = BTreeSet::new();
    if table.rows.iter().any(|(key, _)| !seen.insert(key.to_lowercase())) {
        return;
    }
    let description = table.description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() {
        properties.remove("description");
    } else {
        properties.insert("description".into(), Value::String(description));
    }
    let existing: BTreeSet<_> = properties.keys().map(|name| name.to_lowercase()).collect();
    for (name, value) in table.rows {
        if !existing.contains(&name.to_lowercase()) {
            let private = columns::private(&Field { name: name.clone(), ..Field::default() }, &[]);
            properties.insert(name, if private { Value::Null } else { Value::String(value) });
        }
    }
}
