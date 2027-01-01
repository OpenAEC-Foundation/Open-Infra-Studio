use std::cell::RefCell;
use std::collections::BTreeSet;

use html5ever::tokenizer::{BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer};
use serde_json::{Map, Value};

use crate::sources::{columns, fetch::Field};

#[derive(Default)]
struct Row {
    cells: Vec<String>,
    heading_cells: usize,
    heads_a_column: bool,
    in_cell: bool,
    merges_columns: bool,
    merges_rows: bool,
}

#[derive(Default)]
struct Table {
    row: Option<Row>,
    in_heading: bool,
    has_pairs: bool,
}

#[derive(Default)]
struct Reading {
    open: Vec<Table>,
    tables_with_pairs: usize,
    pairs: Vec<(String, String)>,
    line_outside: String,
    description: String,
    personal_column: bool,
    personal_elsewhere: bool,
    unreadable: bool,
}

fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_personal(text: &str) -> bool {
    columns::private(&Field { name: text.to_owned(), ..Field::default() }, &[])
}

fn heads_a_column(tag: &Tag) -> bool {
    tag.attrs.iter().any(|a| &*a.name.local == "scope" && matches!(a.value.trim().to_ascii_lowercase().as_str(), "col" | "colgroup"))
}

fn merges(tag: &Tag, attribute: &str) -> bool {
    tag.attrs.iter().any(|a| &*a.name.local == attribute && a.value.trim() != "1")
}

impl Reading {
    fn finish_line_outside(&mut self) {
        let line = plain(&std::mem::take(&mut self.line_outside));
        self.personal_elsewhere |= is_personal(&line);
        self.description.push_str(&line);
        self.description.push(' ');
    }

    fn finish_row(&mut self) {
        let Some(table) = self.open.last_mut() else { return };
        let Some(row) = table.row.take() else { return };
        let cells: Vec<String> = row.cells.iter().map(|cell| plain(cell)).collect();
        self.unreadable |= row.merges_rows;
        match cells.as_slice() {
            [] => {}
            [title] => {
                self.personal_elsewhere |= is_personal(title);
                self.description.push_str(title);
            }
            [name, value] => {
                if !table.has_pairs {
                    table.has_pairs = true;
                    self.tables_with_pairs += 1;
                }
                self.unreadable |= row.merges_columns || name.is_empty();
                let personal = is_personal(name);
                let names_columns = table.in_heading || row.heads_a_column || row.heading_cells == 2;
                let only_a_name = name.split_once(':').is_none_or(|(_, detail)| detail.trim().is_empty());
                let emptied_address = personal && columns::contains_address(&Value::from(value.as_str()));
                self.personal_column |= personal;
                self.personal_elsewhere |= personal && (names_columns || !only_a_name) || is_personal(value) && !emptied_address;
                self.pairs.push((name.clone(), value.clone()));
            }
            cells => {
                self.unreadable = true;
                self.personal_elsewhere |= cells.iter().any(|cell| is_personal(cell));
            }
        }
        self.description.push(' ');
    }

    fn start_cell(&mut self, tag: &Tag) {
        let Some(table) = self.open.last_mut() else { return };
        let row = table.row.get_or_insert_default();
        row.cells.push(String::new());
        row.heading_cells += usize::from(&*tag.name == "th");
        row.heads_a_column |= heads_a_column(tag);
        row.in_cell = true;
        row.merges_columns |= merges(tag, "colspan");
        row.merges_rows |= merges(tag, "rowspan");
    }

    fn text(&mut self, text: &str) {
        let Some(table) = self.open.last_mut() else { return self.line_outside.push_str(text) };
        if let Some(cell) = table.row.as_mut().filter(|row| row.in_cell).and_then(|row| row.cells.last_mut()) {
            cell.push_str(text);
        } else if !text.trim().is_empty() {
            self.unreadable = true;
            self.personal_elsewhere |= is_personal(text);
        }
    }

    fn finish(mut self) -> Result<Pairs, Unread> {
        self.finish_line_outside();
        self.unreadable |= !self.open.is_empty() || self.tables_with_pairs != 1;
        while !self.open.is_empty() {
            self.finish_row();
            self.open.pop();
        }
        let mut seen = BTreeSet::new();
        self.unreadable |= self.pairs.iter().any(|(name, _)| !seen.insert(name.to_lowercase()));
        if self.personal_elsewhere || self.unreadable && self.personal_column {
            Err(Unread::Personal)
        } else if self.unreadable {
            Err(Unread::Harmless)
        } else {
            Ok(Pairs { rows: self.pairs, personal: self.personal_column, text_around: plain(&self.description) })
        }
    }
}

struct Pairs {
    rows: Vec<(String, String)>,
    personal: bool,
    text_around: String,
}

enum Unread {
    Personal,
    Harmless,
}

#[derive(PartialEq)]
pub(super) enum Told {
    AsGiven,
    WithoutTheTable,
    Nothing,
}

#[derive(Default)]
struct Description(RefCell<Reading>);

impl TokenSink for Description {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut reading = self.0.borrow_mut();
        match token {
            TagToken(tag) => {
                let start = tag.kind == StartTag;
                match &*tag.name {
                    "table" if start => {
                        reading.finish_line_outside();
                        reading.open.push(Table::default());
                    }
                    "table" => {
                        reading.finish_row();
                        reading.open.pop();
                    }
                    "script" | "style" | "iframe" | "form" => reading.unreadable = true,
                    "br" | "p" | "div" | "li" | "hr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        if reading.open.is_empty() {
                            reading.finish_line_outside();
                        } else {
                            reading.text(" ");
                        }
                    }
                    "thead" => {
                        reading.finish_row();
                        if let Some(table) = reading.open.last_mut() {
                            table.in_heading = start;
                        }
                    }
                    "tr" => reading.finish_row(),
                    "caption" => {
                        reading.finish_row();
                        if start {
                            reading.start_cell(&tag);
                        }
                    }
                    "td" | "th" if start => reading.start_cell(&tag),
                    "td" | "th" => {
                        if let Some(row) = reading.open.last_mut().and_then(|table| table.row.as_mut()) {
                            row.in_cell = false;
                        }
                    }
                    _ => {}
                }
            }
            CharacterTokens(text) => reading.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

pub(super) fn expand_or_withhold(properties: &mut Map<String, Value>) -> Told {
    let Some(text) = properties.get("description").and_then(Value::as_str) else { return Told::AsGiven };
    if !text.to_ascii_lowercase().contains("<table") {
        return Told::AsGiven;
    }
    let input = BufferQueue::default();
    input.push_back(text.into());
    let tokenizer = Tokenizer::new(Description::default(), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    match tokenizer.sink.0.into_inner().finish() {
        Ok(pairs) => {
            let told = if pairs.personal { Told::WithoutTheTable } else { Told::AsGiven };
            expand(properties, pairs);
            told
        }
        Err(Unread::Personal) => {
            properties.insert("description".into(), Value::Null);
            Told::Nothing
        }
        Err(Unread::Harmless) => Told::AsGiven,
    }
}

fn expand(properties: &mut Map<String, Value>, pairs: Pairs) {
    if pairs.personal {
        if pairs.text_around.is_empty() {
            properties.remove("description");
        } else {
            properties.insert("description".into(), Value::String(pairs.text_around));
        }
    }
    let existing: BTreeSet<_> = properties.keys().filter(|name| *name != "description").map(|name| name.to_lowercase()).collect();
    for (name, value) in pairs.rows {
        if !existing.contains(&name.to_lowercase()) && !properties.contains_key(&name) {
            let personal = is_personal(&name);
            properties.insert(name, if personal { Value::Null } else { Value::String(value) });
        }
    }
}
