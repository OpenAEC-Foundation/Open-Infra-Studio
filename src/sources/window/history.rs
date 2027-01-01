use super::*;
use crate::sources::form::{AnswerChoice, AxisOrder, DraftColumn, Encoding, Filter, Meaning, Question, Step, Tiles};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Review {
    questions: Vec<Question>,
    columns: BTreeMap<String, DraftColumn>,
    meaning: Option<Meaning>,
    encoding: Option<Encoding>,
    filter: Vec<Filter>,
    find: Vec<Step>,
    axis_order: AxisOrder,
    request_crs: Option<String>,
    tiles: Option<Tiles>,
    url: Option<String>,
    earlier: Vec<Answer>,
    later: Vec<Answer>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
struct Answer {
    question: String,
    choice: Option<String>,
    typed: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    columns: BTreeSet<String>,
    map: bool,
}

impl Answer {
    fn question(form: &Form, q: &Question) -> String {
        let field = q
            .claim
            .strip_prefix("properties.")
            .and_then(|s| s.split_once('.'))
            .and_then(|(name, _)| form.meaning.as_ref()?.properties.get(name)?.from.as_deref());
        crate::sources::form_file::digest_as_written(&serde_json::json!([q.claim, q.ask, q.codes, field]))
    }

    fn choice(q: &Question, c: &AnswerChoice) -> String {
        if q.claim == "assign" && c.value.parse::<usize>().is_ok() {
            format!("field:{}", c.label)
        } else {
            c.value.clone()
        }
    }

    fn new(form: &Form, q: &Question, selected: usize, typed: &str, map: bool) -> Self {
        let question = Self::question(form, q);
        if q.multiple {
            let numbers = typed.split(',').collect::<BTreeSet<_>>();
            let columns =
                questions::columns(q, form).into_iter().filter(|c| numbers.contains(c.value.as_str())).map(|c| c.label.clone()).collect();
            return Self { question, choice: None, typed: String::new(), columns, map };
        }
        let choice = q.choices.get(selected).map(|c| Self::choice(q, c));
        Self { question, choice, typed: typed.into(), columns: BTreeSet::new(), map }
    }

    fn numbers(&self, q: &Question, form: &Form) -> String {
        questions::columns(q, form)
            .into_iter()
            .filter(|c| self.columns.contains(&c.label))
            .map(|c| c.value.as_str())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn selection(&self, q: &Question) -> Option<usize> {
        match &self.choice {
            Some(choice) => q.choices.iter().position(|c| Self::choice(q, c) == *choice),
            None => Some(usize::MAX),
        }
    }

    fn apply(&self, form: &mut Form) -> Result<(), String> {
        let changed =
            || tr("De vragen zijn veranderd. Controleer deze bron opnieuw.", "The questions have changed. Check this source again.").to_owned();
        let q = form.questions.first().filter(|q| Self::question(form, q) == self.question).ok_or_else(changed)?;
        let selected = self.selection(q).ok_or_else(changed)?;
        let typed = if self.columns.is_empty() { self.typed.clone() } else { self.numbers(q, form) };
        let value = if !q.codes.is_empty() {
            typed
        } else if q.multiple && self.map {
            questions::mapping(q, form, &typed)?
        } else if questions::measurement(q, form) {
            questions::measurement_answer(q, selected, &typed)?
        } else {
            questions::answer(q, selected, &typed).ok_or_else(|| tr("Kies eerst een antwoord.", "Choose an answer first.").to_owned())?
        };
        let claim = q.claim.clone();
        personal::answer(form, &claim, &value)
    }
}

impl Review {
    fn new(form: &Form) -> Box<Self> {
        Box::new(Self {
            questions: form.questions.clone(),
            columns: form.draft_columns.clone(),
            meaning: form.meaning.clone(),
            encoding: form.encoding.clone(),
            filter: form.filter.clone(),
            find: form.find.clone(),
            axis_order: form.axis_order.clone(),
            request_crs: form.request_crs.clone(),
            tiles: form.tiles.clone(),
            url: form.tiles.as_ref().map(|_| form.url.clone()),
            earlier: vec![],
            later: vec![],
        })
    }

    fn restore(&self, form: &mut Form) -> Result<(), String> {
        form.questions = self.questions.clone();
        form.draft_columns = self.columns.clone();
        form.meaning = self.meaning.clone();
        form.encoding = self.encoding.clone();
        form.filter = self.filter.clone();
        form.find = self.find.clone();
        form.axis_order = self.axis_order.clone();
        form.request_crs = self.request_crs.clone();
        form.tiles = self.tiles.clone();
        if let Some(original) = &self.url {
            form.url = original.clone()
        }
        for answer in &self.earlier {
            answer.apply(form)?;
        }
        Ok(())
    }
}

impl Session {
    pub fn selection(&self) -> (usize, String) {
        let form = &self.form;
        if let (Some(review), Some(q)) = (&form.draft_review, form.questions.first()) {
            let question = Answer::question(form, q);
            let mut matching = review.later.iter().rev().filter(|a| a.question == question);
            if q.multiple {
                if let Some(a) = matching.next().or_else(|| review.earlier.iter().rev().find(|a| a.map)) {
                    return (usize::MAX, a.numbers(q, form));
                }
            } else if let Some(selection) = matching.find_map(|a| Some((a.selection(q)?, a.typed.clone()))) {
                return selection;
            }
        }
        (personal::suggested_choice(form).unwrap_or(usize::MAX), String::new())
    }

    fn keep(&mut self, mut next: Form, name: &str) -> Result<(), String> {
        if !name.trim().is_empty() {
            next.label.insert(draft::language().into(), name.trim().into());
        }
        store::keep(&next)?;
        self.form = next;
        Ok(())
    }

    pub fn back(&mut self, name: &str) -> Result<Option<(usize, String)>, String> {
        let mut next = self.form.clone();
        let Some(mut review) = next.draft_review.take() else { return Ok(None) };
        let Some(answer) = review.earlier.pop() else { return Ok(None) };
        review.restore(&mut next)?;
        review.later.push(answer);
        next.draft_review = Some(review);
        self.keep(next, name)?;
        Ok(Some(self.selection()))
    }

    pub fn change(&mut self, selected: usize, typed: &str, name: &str, map: bool) -> Result<(), String> {
        let mut next = self.form.clone();
        if let Some(q) = self.form.questions.first() {
            let mut review = next.draft_review.take().unwrap_or_else(|| Review::new(&next));
            let answer = Answer::new(&next, q, selected, typed, map);
            answer.apply(&mut next)?;
            if let Some(i) = review.later.iter().rposition(|a| a.question == answer.question) {
                review.later.remove(i);
            }
            review.earlier.push(answer);
            next.draft_review = Some(review);
        }
        self.keep(next, name)
    }
}
