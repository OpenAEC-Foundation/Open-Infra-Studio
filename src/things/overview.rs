use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use ocs_plugin_api::host::codec::Handle;
use ocs_plugin_api::host::HostNotification;
use uuid::Uuid;

use super::change::{self, Drawing, Question};
use super::kinds::Kinds;
use super::present::{self, Each, Present};
use super::reconcile::Finding;
use super::follow;
use super::journal::Listed;
use crate::bridge;
use crate::lang::tr;

struct Seen {
    kind: String,
    each: Option<Each>,
    findings: Vec<Finding>,
    listed: Option<Listed>,
}

#[derive(Default)]
struct Book {
    built: bool,
    whole: bool,
    things: HashMap<Uuid, Seen>,
    kinds: Kinds,
    due: HashSet<Uuid>,
    handles: HashSet<Handle>,
    records_changed: bool,
}

impl Book {
    fn listed_otherwise(&self, journal: &HashMap<Uuid, Listed>) -> HashSet<Uuid> {
        let seen = self.things.iter().filter(|(id, s)| s.listed != journal.get(id).copied()).map(|(id, _)| *id);
        let unseen = journal.keys().filter(|id| !self.things.contains_key(id)).copied();
        seen.chain(unseen).collect()
    }
}

const OF_THE_DRAWING: &str = "NOD";

static BOOKS: LazyLock<Mutex<HashMap<u64, Book>>> = LazyLock::new(Default::default);
static RENEWING: Mutex<()> = Mutex::new(());

pub fn notice(notification: &HostNotification) {
    match notification {
        HostNotification::DocumentOpened { tab_id } | HostNotification::DocumentTabClosed { tab_id } => {
            BOOKS.lock().unwrap().remove(tab_id);
        }
        HostNotification::DocumentChangedDelta { tab_id, added, modified, deleted, records, full_refresh_required, .. } => {
            let mut books = BOOKS.lock().unwrap();
            let Some(book) = books.get_mut(tab_id) else { return };
            if *full_refresh_required {
                book.whole = true;
                return;
            }
            let all: Vec<Handle> = added.iter().chain(modified).chain(deleted).copied().collect();
            book.due.extend(follow::owners_known(*tab_id, &all));
            book.handles.extend(added.iter().chain(modified));
            book.records_changed |= records.iter().any(|(_, of)| of == OF_THE_DRAWING);
        }
        _ => {}
    }
}

fn seen_of(d: &Drawing, ids: Option<&HashSet<Uuid>>) -> HashMap<Uuid, Seen> {
    d.things()
        .iter()
        .filter(|t| ids.is_none_or(|ids| ids.contains(&t.id)))
        .map(|t| (t.id, Seen { kind: t.kind.clone(), each: present::each_of(t, d.doc(), d.kinds()), findings: t.findings.clone(), listed: d.listed(&t.id) }))
        .collect()
}

fn renew(tab: u64) -> Result<(), String> {
    let (whole, due, handles, records_changed) = {
        let mut books = BOOKS.lock().unwrap();
        let book = books.entry(tab).or_default();
        let whole = !book.built || book.whole;
        book.whole = false;
        let mut due = std::mem::take(&mut book.due);
        due.extend(book.things.iter().filter(|(_, s)| !s.findings.is_empty()).map(|(id, _)| *id));
        (whole, due, std::mem::take(&mut book.handles).into_iter().collect::<Vec<_>>(), std::mem::take(&mut book.records_changed))
    };
    if whole {
        let d = Drawing::read_with(None, false)?;
        let things = seen_of(&d, None);
        let mut books = BOOKS.lock().unwrap();
        let book = books.entry(tab).or_default();
        *book = Book { built: true, things, kinds: d.kinds().clone(), ..std::mem::take(book) };
        return Ok(());
    }
    let mut ids = due;
    if !handles.is_empty() {
        ids.extend(follow::owners(&handles)?);
    }
    if records_changed {
        let journal = change::all_listed()?;
        ids.extend(BOOKS.lock().unwrap().entry(tab).or_default().listed_otherwise(&journal));
    }
    if ids.is_empty() {
        return Ok(());
    }
    let d = Drawing::read_with(Some(&ids), false)?;
    let mut seen = seen_of(&d, Some(&ids));
    let mut books = BOOKS.lock().unwrap();
    let book = books.entry(tab).or_default();
    for id in &ids {
        match seen.remove(id) {
            Some(s) => book.things.insert(*id, s),
            None => book.things.remove(id),
        };
    }
    book.kinds = d.kinds().clone();
    Ok(())
}

pub fn seed(tab: u64, entities: Vec<ocs_plugin_api::host::codec::EntityType>) {
    let _one = RENEWING.lock().unwrap_or_else(|e| e.into_inner());
    {
        let mut books = BOOKS.lock().unwrap();
        let book = books.entry(tab).or_default();
        if book.built {
            return;
        }
        book.due.clear();
        book.handles.clear();
        book.records_changed = false;
    }
    let Ok(d) = bridge::keeping_reads(|| Drawing::of(bridge::document_of(entities, &[]))) else { return };
    let things = seen_of(&d, None);
    let mut books = BOOKS.lock().unwrap();
    let book = books.entry(tab).or_default();
    *book = Book { built: true, things, kinds: d.kinds().clone(), ..std::mem::take(book) };
}

pub fn now() -> Result<(Vec<Present>, Vec<Question>), String> {
    let tab = bridge::target().map(|t| t.tab_id).ok_or_else(|| tr("geen tekening actief", "no drawing active").to_string())?;
    let _one = RENEWING.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = bridge::keeping_reads(|| renew(tab)) {
        BOOKS.lock().unwrap().entry(tab).or_default().whole = true;
        return Err(e);
    }
    let (found, questions, kinds) = {
        let books = BOOKS.lock().unwrap();
        let Some(book) = books.get(&tab) else { return Ok((Vec::new(), Vec::new())) };
        let found = present::grouped(book.things.values().filter_map(|s| s.each.as_ref()));
        let (questions, _) = change::open_of(book.things.iter().map(|(id, s)| (*id, s.kind.as_str(), s.findings.as_slice())), &book.kinds);
        (found, questions, book.kinds.clone())
    };
    Ok((bridge::keeping_reads(|| present::named(found, &kinds))?, questions))
}
