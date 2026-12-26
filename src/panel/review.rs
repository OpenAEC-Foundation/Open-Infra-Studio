use std::collections::HashMap;

use serde_json::Value as Json;
use uuid::Uuid;

use crate::lang::tr;

pub const SHOWN: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    New,
    Changed,
    Measured,
    Gone,
    GoneMine,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::New, Group::Changed, Group::Measured, Group::Gone, Group::GoneMine];

    pub fn word(self) -> &'static str {
        match self {
            Group::New => tr("Nieuw", "New"),
            Group::Changed => tr("Veranderd", "Changed"),
            Group::Measured => tr("Nieuwe meetwaarden", "New measured values"),
            Group::Gone => tr("Weg bij de bron", "Gone at the source"),
            Group::GoneMine => tr("Weg bij de bron, maar door jou veranderd", "Gone at the source, but changed by you"),
        }
    }

    fn at(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub key: String,
    pub thing: Option<Uuid>,
    pub group: Group,
    pub line: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub key: String,
    pub thing: Uuid,
    pub property: String,
    pub thing_name: String,
    pub property_name: String,
    pub mine: String,
    pub source: String,
    pub source_wins: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub form: String,
    pub name: String,
    pub items: Vec<Item>,
    pub on: [bool; 5],
    pub picks: HashMap<String, bool>,
    pub conflicts: Vec<Conflict>,
    pub confirmed: usize,
    pub fills_in: bool,
    pub let_go: bool,
    pub notes: Vec<String>,
    pub complete: bool,
    pub pointed: Option<usize>,
}

impl Review {
    pub fn of(form: &str, name: &str, looked: &Json) -> Review {
        let mut items = Vec::new();
        let mut conflicts = Vec::new();
        let mut confirmed = 0;
        let mut notes = Vec::new();
        let mut complete = true;
        let (mut left_out, mut erased) = (0, 0);
        for f in looked["forms"].as_array().into_iter().flatten() {
            complete &= f["complete"].as_bool().unwrap_or(true);
            for it in f["items"].as_array().into_iter().flatten() {
                let key = it["key"].as_str().unwrap_or_default().to_string();
                let thing = it["thing"].as_str().and_then(|t| Uuid::parse_str(t).ok());
                let own = it["own"].as_bool().unwrap_or(false);
                let group = match it["what"].as_str().unwrap_or_default() {
                    "new" => Group::New,
                    "changed" if it["renewed"] == true => Group::Measured,
                    "changed" => Group::Changed,
                    "gone" if own => Group::GoneMine,
                    "gone" => Group::Gone,
                    "left_out" => {
                        left_out += 1;
                        continue;
                    }
                    _ => {
                        erased += 1;
                        continue;
                    }
                };
                for c in it["conflicts"].as_array().into_iter().flatten() {
                    if !c["needed"].as_bool().unwrap_or(true) {
                        confirmed += 1;
                        continue;
                    }
                    let Some(thing) = thing else { continue };
                    conflicts.push(Conflict {
                        key: key.clone(),
                        thing,
                        property: c["property"].as_str().unwrap_or_default().to_string(),
                        thing_name: it["name"].as_str().unwrap_or_default().to_string(),
                        property_name: c["name"].as_str().unwrap_or_default().to_string(),
                        mine: c["mine_says"].as_str().unwrap_or_default().to_string(),
                        source: c["now_says"].as_str().unwrap_or_default().to_string(),
                        source_wins: false,
                    });
                }
                items.push(Item { key, thing, group, line: format!("{}: {}", it["name"].as_str().unwrap_or_default(), it["line"].as_str().unwrap_or_default()) });
            }
        }
        if left_out > 0 {
            notes.push(if left_out == 1 {
                tr("1 object valt nu buiten wat je van deze bron neemt; het blijft staan.", "1 object now falls outside what you take from this source; it stays.").to_string()
            } else {
                format!("{left_out} {}", tr("objecten vallen nu buiten wat je van deze bron neemt; ze blijven staan.", "objects now fall outside what you take from this source; they stay."))
            });
        }
        if erased > 0 {
            notes.push(if erased == 1 {
                tr("1 object had je zelf gewist; de bron heeft het nog. Een vraag hierboven biedt opnieuw tekenen.", "1 object you erased yourself; the source still has it. A question above offers to draw it again.").to_string()
            } else {
                format!("{erased} {}", tr("objecten had je zelf gewist; de bron heeft ze nog. Een vraag hierboven biedt opnieuw tekenen.", "objects you erased yourself; the source still has them. A question above offers to draw them again."))
            });
        }
        if !complete {
            notes.push(tr("Het antwoord van de bron was niet compleet: wat ontbreekt, telt niet als weg.", "The source's answer was not complete: what is missing does not count as gone.").into());
        }
        let fills_in = looked["positions"].is_object();
        notes.extend(looked["positions"]["says"].as_str().map(str::to_string));
        notes.extend(looked["notes"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)));
        Review { form: form.into(), name: name.into(), items, on: [true, true, true, true, false], picks: HashMap::new(), conflicts, confirmed, fills_in, let_go: true, notes, complete, pointed: None }
    }

    pub fn count(&self, g: Group) -> usize {
        self.items.iter().filter(|i| i.group == g).count()
    }

    pub fn taken(&self, item: &Item) -> bool {
        self.picks.get(&item.key).copied().unwrap_or(self.on[item.group.at()])
    }

    pub fn set_group(&mut self, g: Group, on: bool) {
        self.on[g.at()] = on;
        let keys: Vec<String> = self.items.iter().filter(|i| i.group == g).map(|i| i.key.clone()).collect();
        for k in keys {
            self.picks.remove(&k);
        }
    }

    pub fn pick_rows(&mut self, rows: &[Vec<String>]) {
        let take = take_word();
        for (row, item) in rows.iter().zip(self.items.iter().take(SHOWN)) {
            let Some(cell) = row.first() else { continue };
            let wanted = cell == take;
            if wanted == self.on[item.group.at()] {
                self.picks.remove(&item.key);
            } else {
                self.picks.insert(item.key.clone(), wanted);
            }
        }
    }

    pub fn choose(&mut self, at: usize, source_wins: bool) {
        if let Some(c) = self.conflicts.get_mut(at) {
            c.source_wins = source_wins;
        }
    }

    pub fn takes_any(&self) -> bool {
        self.items.iter().any(|i| self.taken(i)) || (self.let_go && self.confirmed > 0) || self.fills_in
    }

    pub fn args(&self) -> crate::civiel::api::Args {
        let keys: Vec<&str> = self.items.iter().filter(|i| self.taken(i)).map(|i| i.key.as_str()).chain(self.fills_in.then_some("positions")).collect();
        let mut pairs = vec![("TAKE", keys.join(";"))];
        if self.items.iter().any(|i| i.group == Group::GoneMine && self.taken(i)) {
            pairs.push(("GONE", "remove".into()));
        }
        if self.let_go {
            pairs.push(("LET_GO", "yes".into()));
        }
        let wins: Vec<String> = self.conflicts.iter().filter(|c| c.source_wins).map(|c| format!("{}:{}", c.key, c.property)).collect();
        if !wins.is_empty() {
            pairs.push(("CHOOSE", wins.join(";")));
        }
        crate::civiel::api::Args::of(&pairs)
    }

    pub fn head(&self) -> String {
        let n = |g| self.count(g);
        let mut head = format!("{} {}, {} {}, {} {}", n(Group::New), tr("nieuw", "new"), n(Group::Changed), tr("veranderd", "changed"), n(Group::Gone) + n(Group::GoneMine), tr("weg", "gone"));
        if n(Group::Measured) > 0 {
            head.push_str(&format!(", {} {}", n(Group::Measured), tr("met nieuwe meetwaarden", "with new measured values")));
        }
        match self.conflicts.len() {
            0 => {}
            1 => head.push_str(tr("; 1 keer zegt de bron iets anders dan jij", "; once the source says something else than you")),
            n => head.push_str(&format!("; {n} {}", tr("keer zegt de bron iets anders dan jij", "times the source says something else than you"))),
        }
        head
    }
}

pub fn take_word() -> &'static str {
    tr("overnemen", "take")
}

pub fn leave_word() -> &'static str {
    tr("laten", "leave")
}

pub fn sides(c: &Conflict) -> Vec<String> {
    vec![format!("{} · {}", tr("jij", "you"), c.mine), format!("{} · {}", tr("bron", "source"), c.source)]
}
