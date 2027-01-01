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
    private_heading: Option<String>,
    description: String,
    invalid: bool,
}

impl Table {
    fn finish_row(&mut self) {
        let Some(row) = self.row.take() else { return };
        self.in_cell = false;
        if self.private_heading.is_none() {
            self.private_heading = row.iter().find(|cell| is_private(cell)).cloned();
        }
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

fn is_private(name: &str) -> bool {
    columns::private(&Field { name: name.to_owned(), ..Field::default() }, &[])
}

pub(super) fn expand_or_withhold(properties: &mut Map<String, Value>) -> Option<String> {
    let private_heading = expand(properties).err()??;
    properties.insert("description".into(), Value::Null);
    Some(private_heading)
}

fn expand(properties: &mut Map<String, Value>) -> Result<(), Option<String>> {
    let Some(text) = properties.get("description").and_then(Value::as_str) else { return Ok(()) };
    if !text.to_ascii_lowercase().contains("<table") {
        return Ok(());
    }
    let input = BufferQueue::default();
    input.push_back(text.into());
    let tokenizer = Tokenizer::new(Description::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut table = tokenizer.sink.0.into_inner();
    let whole = table.depth == 0;
    table.finish_row();
    if table.invalid || !whole || table.rows.is_empty() {
        return Err(table.private_heading);
    }
    let mut seen = BTreeSet::new();
    if table.rows.iter().any(|(key, _)| !seen.insert(key.to_lowercase())) {
        return Err(table.private_heading);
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
            let private = is_private(&name);
            properties.insert(name, if private { Value::Null } else { Value::String(value) });
        }
    }
    Ok(())
}
