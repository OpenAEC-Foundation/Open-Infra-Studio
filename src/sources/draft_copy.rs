use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::bridge::OpenedDrawing;
use crate::gis::http::{self, Caller, Downloaded, Fetched};
use super::fetch::Area;
use super::form::Form;
use super::techniques::file::short;

const FRESH: Duration = Duration::from_secs(30 * 60);
const MAX_DRAFTS: usize = 8;
const ANSWERS: usize = 32 << 20;

#[derive(PartialEq)]
enum Owner {
    Address(String),
    Form(String, String),
}

impl Owner {
    fn of(form: &Form) -> Self {
        let layers: Vec<_> = form.layers.iter().map(|layer| (&layer.name, &layer.filter)).collect();
        let request = (&form.url, &form.technique, layers, &form.crs, &form.request_crs, &form.csv_columns, &form.filter, &form.key);
        Self::Form(form.id.clone(), short(&serde_json::to_string(&request).unwrap()))
    }
}

struct Copy {
    owner: Owner,
    drawing: Option<OpenedDrawing>,
    finished: bool,
    started: Instant,
    answers: BTreeMap<String, Fetched>,
    files: BTreeMap<String, (Downloaded, File)>,
    count: Option<(String, Area, u64)>,
}

struct Reading {
    copy: Copy,
    folder: tempfile::TempDir,
    refused: Option<http::Error>,
    much: Option<u64>,
}

thread_local! { static CURRENT: RefCell<Option<Reading>> = const { RefCell::new(None) }; }

fn waiting() -> MutexGuard<'static, VecDeque<Copy>> {
    static WAITING: Mutex<VecDeque<Copy>> = Mutex::new(VecDeque::new());
    let mut copies = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    copies.retain(|copy| copy.started.elapsed() < FRESH);
    copies
}

pub fn forget(id: &str) {
    waiting().retain(|copy| !matches!(&copy.owner, Owner::Form(name, _) if name == id));
}

fn this_drawing() -> Option<OpenedDrawing> {
    crate::bridge::target().map(|target| target.opened())
}

pub fn finish(id: &str) {
    for copy in waiting().iter_mut().filter(|copy| matches!(&copy.owner, Owner::Form(name, _) if name == id)) {
        copy.finished = true;
    }
}

pub fn holds(form: &Form, bytes: u64) -> bool {
    let (owner, drawing) = (Owner::of(form), this_drawing());
    waiting().iter().any(|copy| copy.owner == owner && copy.drawing == drawing && copy.files.values().any(|(got, _)| got.size >= bytes))
}

pub fn note_much(bytes: u64) {
    CURRENT.with_borrow_mut(|reading| {
        if let Some(reading) = reading.as_mut().filter(|_| bytes > super::fetch::MUCH) {
            reading.much = reading.much.max(Some(bytes));
        }
    });
}

pub fn much() -> Option<u64> {
    CURRENT.with_borrow(|reading| reading.as_ref()?.much)
}

#[derive(Clone, Copy, PartialEq)]
enum For {
    TheDraft,
    WhatFollows { own_file: bool },
}

pub struct Draft {
    keep: bool,
}

impl Draft {
    fn open(owner: Owner, wanted: For, keep: bool) -> Option<Self> {
        if CURRENT.with_borrow(Option::is_some) {
            return None;
        }
        let drawing = this_drawing();
        let mut copies = waiting();
        let usable = |copy: &Copy| copy.owner == owner && copy.drawing == drawing && (copy.finished || wanted == For::TheDraft);
        let copy = match copies.iter().position(usable) {
            Some(i) => copies.remove(i)?,
            None if wanted == (For::WhatFollows { own_file: false }) => return None,
            None => Copy { owner, drawing, finished: false, started: Instant::now(), answers: BTreeMap::new(), files: BTreeMap::new(), count: None },
        };
        drop(copies);
        let folder = tempfile::tempdir().ok()?;
        CURRENT.set(Some(Reading { copy, folder, refused: None, much: None }));
        Some(Self { keep })
    }

    pub fn starting(address: &str) -> Option<Self> {
        Self::open(Owner::Address(short(address)), For::TheDraft, true)
    }

    pub fn continuing(form: &Form) -> Option<Self> {
        Self::open(Owner::of(form), For::TheDraft, true)
    }

    fn following(form: &Form, keep: bool) -> Option<Self> {
        Self::open(Owner::of(form), For::WhatFollows { own_file: form.personal && super::own_file::is_name(&form.url) }, keep)
    }

    pub fn counting(form: &Form) -> Option<Self> {
        Self::following(form, true)
    }

    pub fn placing(form: &Form) -> Option<Self> {
        Self::following(form, false)
    }

    pub fn named(&mut self, form: &Form, area: &Area, count: Option<u64>) {
        CURRENT.with_borrow_mut(|r| {
            let copy = &mut r.as_mut().unwrap().copy;
            copy.owner = Owner::of(form);
            copy.finished = false;
            copy.count = form.layers.first().zip(count.filter(|_| form.key.is_none() && form.filter.is_empty() && form.layers.iter().all(|l| l.filter.is_empty()) && !super::own_file::is_name(&form.url))).map(|(layer, n)| (layer.name.clone(), area.clone(), n));
        });
    }

    pub fn count(&self, layers: &[String], area: &Area) -> Option<u64> {
        CURRENT.with_borrow(|r| {
            let (layer, seen, n) = r.as_ref()?.copy.count.as_ref()?;
            (layers == std::slice::from_ref(layer) && seen == area).then_some(*n)
        })
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let Some(reading) = CURRENT.take() else { return };
        let copy = reading.copy;
        if !self.keep || reading.refused.is_some() || copy.answers.is_empty() && copy.files.is_empty() {
            return;
        }
        let mut copies = waiting();
        copies.retain(|old| old.owner != copy.owner || old.drawing != copy.drawing);
        copies.truncate(MAX_DRAFTS - 1);
        copies.push_front(copy);
    }
}

pub fn folder() -> Option<PathBuf> {
    CURRENT.with_borrow(|r| Some(r.as_ref()?.folder.path().to_owned()))
}

pub fn refused() -> Option<http::Error> {
    CURRENT.with_borrow(|r| r.as_ref()?.refused.clone())
}

pub fn stop(error: &http::Error) {
    if matches!(error.status, Some(403 | 502..=599)) {
        CURRENT.with_borrow_mut(|r| {
            if let Some(reading) = r {
                reading.refused = Some(error.clone());
            }
        });
    }
}

fn reusable(caller: &Caller, url: &str) -> bool {
    !caller.has_key() && !caller.reads_from_disk(url) && !http::lets_somebody_in(url)
}

pub fn answer(caller: &Caller, url: &str, headers: &[(&str, &str)], limit: Option<u64>, read: impl FnOnce() -> Result<Fetched, http::Error>) -> Result<Fetched, http::Error> {
    if !CURRENT.with_borrow(Option::is_some) || !reusable(caller, url) || headers.iter().any(|(name, _)| !name.eq_ignore_ascii_case("Accept")) {
        return read();
    }
    let preview = limit.is_some() && headers == [("Accept", super::recognise::ACCEPTED)];
    let key = if preview { short(url) } else { short(&format!("{url} {headers:?} {limit:?}")) };
    if let Some(mut found) = CURRENT.with_borrow(|r| r.as_ref()?.copy.answers.get(&key).cloned()) {
        if let Some(limit) = limit {
            found.body.truncate(limit as usize);
        }
        return Ok(found);
    }
    let got = read()?;
    if got.status == 200 && limit.is_none_or(|n| (got.body.len() as u64) < n || size(url).is_some()) && reusable(caller, &got.url) && !got.content_type.contains("html") {
        CURRENT.with_borrow_mut(|r| {
            let answers = &mut r.as_mut().unwrap().copy.answers;
            if got.body.len() + answers.values().map(|a| a.body.len()).sum::<usize>() <= ANSWERS {
                answers.insert(key, got.clone());
            }
        });
    }
    Ok(got)
}

pub fn finish_table(caller: &Caller, url: &str, head: &Fetched, rest: &mut impl Read, length: Option<u64>) -> std::io::Result<()> {
    use super::answers::Shape;
    if !CURRENT.with_borrow(Option::is_some) || head.status != 200 || !reusable(caller, url) || !reusable(caller, &head.url) {
        return Ok(());
    }
    let Some(length) = length.filter(|n| *n <= super::fetch::MUCH) else { return Ok(()) };
    if Shape::of(&String::from_utf8_lossy(&head.body[..head.body.len().min(65536)])) != Some(Shape::Csv) {
        return Ok(());
    }
    let mut file = tempfile::tempfile()?;
    file.write_all(&head.body)?;
    let size = head.body.len() as u64 + std::io::copy(&mut rest.take(length + 1), &mut file)?;
    if size != length {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let got = Downloaded { unchanged: false, held_back: None, from: head.url.clone(), size, etag: None, modified: None, content_type: head.content_type.clone() };
    CURRENT.with_borrow_mut(|r| r.as_mut().unwrap().copy.files.insert(short(url), (got, file)));
    Ok(())
}

pub fn size(url: &str) -> Option<u64> {
    CURRENT.with_borrow(|r| {
        let copy = &r.as_ref()?.copy;
        let key = short(url);
        copy.files.get(&key).map(|(got, _)| got.size).or_else(|| copy.answers.get(&key).map(|a| a.body.len() as u64))
    })
}

pub fn download(caller: &Caller, url: &str, to: &Path) -> Result<Option<Downloaded>, http::Error> {
    let Some(size) = size(url).filter(|_| reusable(caller, url)) else { return Ok(None) };
    CURRENT.with_borrow_mut(|r| {
        let copy = &mut r.as_mut().unwrap().copy;
        let key = short(url);
        let mut file = File::create(to).map_err(|e| e.to_string())?;
        if let Some((got, source)) = copy.files.get_mut(&key) {
            source.rewind().and_then(|_| std::io::copy(source, &mut file)).map_err(|e| e.to_string())?;
            return Ok(Some(got.clone()));
        }
        let answer = &copy.answers[&key];
        file.write_all(&answer.body).map_err(|e| e.to_string())?;
        Ok(Some(Downloaded { unchanged: false, held_back: None, from: answer.url.clone(), size, etag: None, modified: None, content_type: answer.content_type.clone() }))
    })
}

pub fn remember(caller: &Caller, url: &str, to: &Path, got: &Downloaded) {
    CURRENT.with_borrow_mut(|r| {
        let Some(reading) = r else { return };
        if to.starts_with(reading.folder.path()) && reusable(caller, url) && reusable(caller, &got.from) {
            if let Ok(file) = File::open(to) {
                reading.copy.files.insert(short(url), (got.clone(), file));
            }
        }
    })
}
