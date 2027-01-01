use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

use ocs_plugin_api::host::codec::tables::normalize_name;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{HostNotification, HostSettingValue};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::record::{self, Read};
use super::shape::{self, Ring};
use super::stands::{Stands, Strays};
use super::views::spots::{self, Arrived, Standing};
use super::views;
use super::kinds::Kinds;
use super::behind::{self, Behind, Dotted};
use super::{copies, journal, place};
use crate::bridge;
use crate::lang::tr;
use crate::sources::fetch::Area;

#[derive(Clone)]
struct Setup {
    things: bool,
    kinds: Kinds,
    frozen: bool,
    views: Vec<views::Stored>,
    credits: Vec<String>,
    placed_in: Vec<Area>,
}

#[derive(Clone, Default)]
struct Revision {
    instance: Arc<()>,
    changes: u64,
    setup: u64,
}

impl Revision {
    fn same_tab(&self, t: &Tab) -> bool {
        Arc::ptr_eq(&self.instance, &t.revision.instance)
    }

    fn matches(&self, t: &Tab) -> bool {
        self.same_tab(t) && self.changes == t.revision.changes && self.setup == t.revision.setup
    }
}

#[derive(Default)]
struct Tab {
    busy: bool,
    things: Option<bool>,
    setup: Option<Setup>,
    index: Option<Index>,
    changed: BTreeSet<Handle>,
    deleted: BTreeSet<Handle>,
    everything: bool,
    style_unread: bool,
    terrain_changed: bool,
    layers: HashSet<String>,
    expected: HashMap<Handle, Option<u64>>,
    refresh: bool,
    revision: Revision,
    lost: BTreeSet<Uuid>,
    arrived: Vec<Handle>,
    count: Option<Arc<Count>>,
    removed: RemovedViews,
    behind: Behind,
    dotted: Option<Dotted>,
    looked_behind: bool,
    met: HashMap<Uuid, BTreeSet<Uuid>>,
    held: Option<Held>,
    witness: HashMap<String, EntityType>,
}

#[derive(Default)]
struct Pending {
    due: BTreeSet<Uuid>,
    changed: BTreeSet<Handle>,
    deleted: BTreeSet<Handle>,
    everything: bool,
    terrain_changed: bool,
    behind: Behind,
}

impl Pending {
    fn catching_up_apart(mut self) -> Pending {
        let behind = &self.behind.things;
        self.due.retain(|thing| !behind.contains(thing));
        self
    }

    fn extend(&mut self, other: Pending) {
        self.due.extend(other.due);
        self.changed.extend(other.changed);
        self.deleted.extend(other.deleted);
        self.everything |= other.everything;
        self.terrain_changed |= other.terrain_changed;
        self.behind.extend(other.behind);
    }
}

#[derive(Default)]
struct Held {
    witnesses: Vec<EntityType>,
    pending: Pending,
    told: BTreeSet<String>,
}

#[derive(Default)]
pub struct Followed {
    reports: Vec<Json>,
    late: Option<String>,
}

impl Followed {
    pub fn note(self, report: &mut Json) {
        report["followed"] = json!(self.reports);
        if let Some(late) = self.late {
            report["views_follow"] = json!(late);
        }
    }

    pub fn tell(self, mut answer: Json, says: String) -> (Json, String) {
        let says = match &self.late {
            Some(late) => format!("{}. {late}.", says.trim_end_matches('.')),
            None => says,
        };
        self.note(&mut answer);
        if answer["says"].is_string() {
            answer["says"] = json!(says);
        }
        (answer, says)
    }
}

fn locked_says(witnesses: &[EntityType]) -> String {
    crate::lang::tr_format!(
        "Laag {} is vergrendeld; labels, doorsneden en tabellen volgen zodra je hem ontgrendelt",
        "Layer {} is locked; labels, sections and tables follow once you unlock it",
        bridge::layer_names(witnesses)
    )
}

pub fn locked_layers<'a>(there: impl IntoIterator<Item = &'a EntityType>, named: impl IntoIterator<Item = &'a str>) -> Result<Vec<EntityType>, String> {
    let tab = here()?;
    let mut on: BTreeMap<String, EntityType> = BTreeMap::new();
    for e in there.into_iter().filter(|e| !e.common().handle.is_null() && !matches!(e, EntityType::AttributeEntity(_))) {
        on.entry(normalize_name(&e.common().layer)).or_insert_with(|| e.clone());
    }
    let cached: HashMap<String, EntityType> = TABS.lock().unwrap().get(&tab).map(|t| t.witness.clone()).unwrap_or_default();
    let mut found = Vec::new();
    for name in named {
        let key = normalize_name(name);
        if on.contains_key(&key) {
            continue;
        }
        match cached.get(&key) {
            Some(e) => drop(on.insert(key, e.clone())),
            None => found.extend(bridge::witness_of(name)?),
        }
    }
    on.extend(found.iter().map(|e| (normalize_name(&e.common().layer), e.clone())));
    let probed = bridge::hand_locked(on.values())?;
    let mut locked = probed.locked;
    let mut fresh = Vec::new();
    for layer in &probed.unsure {
        fresh.extend(bridge::witness_of(layer)?);
    }
    if !fresh.is_empty() {
        locked.extend(bridge::hand_locked(&fresh)?.locked);
    }
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        for layer in &probed.unsure {
            t.witness.remove(&normalize_name(layer));
        }
        t.witness.extend(found.into_iter().chain(fresh).map(|e| (normalize_name(&e.common().layer), e)));
    }
    Ok(locked)
}

fn hold(tab: u64, witnesses: Vec<EntityType>, pending: Pending, told: BTreeSet<String>) -> Option<String> {
    let mut tabs = TABS.lock().unwrap();
    let t = tabs.get_mut(&tab)?;
    let h = t.held.get_or_insert_with(Held::default);
    let mut known: HashSet<String> = h.witnesses.iter().map(|e| normalize_name(&e.common().layer)).collect();
    h.witnesses.extend(witnesses.into_iter().filter(|e| known.insert(normalize_name(&e.common().layer))));
    h.pending.extend(pending);
    h.told.extend(told);
    let untold: Vec<EntityType> = h.witnesses.iter().filter(|e| !h.told.contains(&normalize_name(&e.common().layer))).cloned().collect();
    h.told.extend(untold.iter().map(|e| normalize_name(&e.common().layer)));
    (!untold.is_empty()).then(|| locked_says(&untold))
}

pub fn views_locked(witnesses: Vec<EntityType>, due: &BTreeSet<Uuid>) -> Followed {
    let late = locked_says(&witnesses);
    if let Ok(tab) = here() {
        let told = witnesses.iter().map(|e| normalize_name(&e.common().layer)).collect();
        hold(tab, witnesses, Pending { due: due.clone(), ..Pending::default() }, told);
    }
    Followed { reports: Vec::new(), late: Some(late) }
}

pub fn views_behind(due: &BTreeSet<Uuid>) -> Followed {
    unsure_here();
    later(due);
    Followed { reports: Vec::new(), late: Some(tr("Labels, doorsneden en tabellen volgen", "Labels, sections and tables follow").to_string()) }
}

fn release(tab: u64) -> Result<(), String> {
    let witnesses = match TABS.lock().unwrap().get(&tab) {
        Some(t) if !t.busy && !super::busy() => match &t.held {
            Some(h) => h.witnesses.clone(),
            None => return Ok(()),
        },
        _ => return Ok(()),
    };
    if bridge::hand_locked(&witnesses)?.locked.len() == witnesses.len() {
        return Ok(());
    }
    let mut tabs = TABS.lock().unwrap();
    let Some(t) = tabs.get_mut(&tab) else { return Ok(()) };
    let Some(h) = t.held.take() else { return Ok(()) };
    t.take_back(h.pending);
    Ok(())
}

#[derive(Default)]
struct RemovedViews {
    plan: HashMap<Uuid, Vec<EntityType>>,
    parts: HashMap<views::ViewPrint, Vec<Handle>>,
    detached: HashMap<Handle, Uuid>,
}

impl RemovedViews {
    fn keep(&mut self, e: &EntityType) {
        if let Some((thing, tag)) = crate::identity::view_of(e) {
            if views::plan::followed(&tag) {
                self.plan.entry(thing).or_default().push(e.clone());
            } else {
                self.parts.entry(views::view_print(e)).or_default().push(e.common().handle);
            }
        }
    }

    fn restore(&self, add: &mut [EntityType]) {
        let mut used: HashSet<_> = add.iter().map(|e| e.common().handle).filter(|h| !h.is_null()).collect();
        for e in add.iter_mut().filter(|e| e.common().handle.is_null()) {
            if let Some(handles) = self.parts.get(&views::view_print(e)) {
                if let Some(h) = handles.iter().find(|h| used.insert(**h)) {
                    e.common_mut().handle = *h;
                }
            }
        }
    }

    fn added(&mut self, e: &EntityType) {
        if let Some((thing, tag)) = crate::identity::view_of(e) {
            if views::plan::followed(&tag) {
                if let Some(kept) = self.plan.get_mut(&thing) {
                    kept.retain(|view| views::plan::likeness(view) != views::plan::likeness(e));
                }
            } else if !self.parts.is_empty() {
                let key = views::view_print(e);
                if let Some(handles) = self.parts.get_mut(&key) {
                    handles.retain(|h| *h != e.common().handle);
                    if handles.is_empty() {
                        self.parts.remove(&key);
                    }
                }
            }
        }
    }
}

impl Tab {
    fn indexed(&self) -> bool {
        self.index.is_some() && !self.refresh
    }

    fn unlooked(&self) -> bool {
        !self.looked_behind && self.things != Some(false)
    }

    fn idle(&self) -> bool {
        self.changed.is_empty() && self.deleted.is_empty() && self.lost.is_empty() && self.arrived.is_empty()
            && !self.everything && !self.style_unread && !self.terrain_changed && !self.refresh && self.behind.is_empty() && self.dotted.is_none() && !self.unlooked()
    }

    fn ready(&self) -> bool {
        self.indexed() && !self.unlooked()
    }

    fn forget(&mut self) {
        self.setup = None;
        self.revision.setup += 1;
    }

    fn take_back(&mut self, pending: Pending) {
        self.everything |= pending.everything;
        self.terrain_changed |= pending.terrain_changed;
        self.lost.extend(pending.due);
        self.behind.extend(pending.behind);
        self.changed.extend(pending.changed.into_iter().filter(|h| !self.deleted.contains(h)));
        self.deleted.extend(pending.deleted.into_iter().filter(|h| !self.changed.contains(h)));
    }
}

#[derive(Default, Clone)]
struct Count {
    shown: BTreeMap<Uuid, views::Shown>,
    copy_of: HashMap<Uuid, Uuid>,
}

impl Count {
    fn of<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> Count {
        let mut count = Count::default();
        count.read(entities);
        count
    }

    fn put(&mut self, counted: Vec<(Uuid, views::Shown)>) {
        for (thing, shown) in counted {
            if thing != shown.id {
                self.copy_of.insert(shown.id, thing);
            }
            self.shown.insert(shown.id, shown);
        }
    }

    fn read<'a>(&mut self, entities: impl IntoIterator<Item = &'a EntityType>) {
        let mut families = HashMap::new();
        let mut handles = HashSet::new();
        let mut valid = true;
        let mut parts = Vec::new();
        for e in entities {
            let Some((thing, part)) = crate::identity::part_of(e) else { continue };
            let h = e.common().handle;
            valid &= !h.is_null() && handles.insert(h);
            *families.entry(thing).or_insert(0usize) += 1;
            parts.push((thing, part, e));
        }
        let mut grouped = None;
        for (thing, part, e) in parts {
            if !valid || families[&thing] > 1 {
                bridge::adopt(grouped.get_or_insert_with(CadDocument::new), e.clone());
            } else if let Some(shown) = views::shown(thing, &mut [(part, crate::identity::ring_of(e), e)]) {
                self.shown.insert(thing, shown);
            }
        }
        if let Some(doc) = grouped {
            self.put(views::counted(&doc));
        }
    }

    fn recount<'a>(&mut self, due: &BTreeSet<Uuid>, entities: impl IntoIterator<Item = &'a EntityType>) {
        if due.is_empty() {
            return;
        }
        for thing in due {
            self.shown.remove(thing);
            self.copy_of.remove(thing);
        }
        self.copy_of.retain(|id, owner| {
            if !due.contains(owner) {
                return true;
            }
            self.shown.remove(id);
            false
        });
        self.read(entities);
    }
}

#[derive(Default)]
struct Index {
    of: HashMap<Handle, (Uuid, bool)>,
    by: HashMap<Uuid, BTreeSet<Handle>>,
    in_view: HashMap<Handle, Uuid>,
    drawing: HashMap<Uuid, BTreeSet<Handle>>,
    print: HashMap<Handle, u64>,
    terrain: BTreeMap<Handle, (u64, Arc<EntityType>)>,
    standing: HashMap<Handle, Standing>,
    models: HashSet<Handle>,
}

impl Index {
    fn add(&mut self, e: &EntityType) -> Option<(Uuid, bool)> {
        self.add_printed(e, None)
    }

    fn add_printed(&mut self, e: &EntityType, print: Option<u64>) -> Option<(Uuid, bool)> {
        let h = e.common().handle;
        self.print.remove(&h);
        if terrain_input(e) {
            self.terrain.insert(h, (print.unwrap_or_else(|| bridge::print_of(e)), Arc::new(e.clone())));
        } else {
            self.terrain.remove(&h);
        }
        if let Some(v) = crate::identity::view_record_of(e) {
            self.in_view.insert(h, v);
            self.drawing.entry(v).or_default().insert(h);
        }
        match Standing::of(e) {
            Some(standing) => self.standing.insert(h, standing),
            None => self.standing.remove(&h),
        };
        if super::body::is_body(e) {
            self.models.insert(h);
        }
        let (thing, view) = thing_of(e)?;
        self.of.insert(h, (thing, view));
        self.by.entry(thing).or_default().insert(h);
        if !view {
            self.print.insert(h, print.unwrap_or_else(|| bridge::print_of(e)));
        }
        Some((thing, view))
    }

    fn forget(&mut self, h: Handle) {
        self.standing.remove(&h);
        self.models.remove(&h);
        self.print.remove(&h);
        self.terrain.remove(&h);
        if let Some((thing, _)) = self.of.remove(&h) {
            if let Some(set) = self.by.get_mut(&thing) {
                set.remove(&h);
            }
        }
        if let Some(v) = self.in_view.remove(&h) {
            if let Some(set) = self.drawing.get_mut(&v) {
                set.remove(&h);
            }
        }
    }

    fn band(&self, view: Uuid, met: &BTreeSet<Uuid>, due: &BTreeSet<Uuid>) -> Vec<Handle> {
        let mut handles: BTreeSet<Handle> = self.drawing.get(&view).into_iter().flatten().copied().collect();
        for thing in met.union(due) {
            handles.extend(self.by.get(thing).into_iter().flatten().filter(|h| !self.in_view.contains_key(h) || self.in_view.get(h) == Some(&view) || self.models.contains(h)));
        }
        handles.into_iter().collect()
    }

    fn shapes(&self, thing: &Uuid) -> impl Iterator<Item = Handle> + '_ {
        self.by.get(thing).into_iter().flatten().copied().filter(|h| self.of.get(h).is_some_and(|(_, view)| !view))
    }

    fn views_of_copies(&self, thing: &Uuid) -> impl Iterator<Item = Handle> + '_ {
        let thing = *thing;
        self.shapes(&thing).filter_map(move |h| self.by.get(&crate::identity::copy_of(thing, h))).flatten().copied().collect::<Vec<_>>().into_iter()
    }
}

static TABS: LazyLock<Mutex<HashMap<u64, Tab>>> = LazyLock::new(Default::default);
static WAKE: LazyLock<(Mutex<bool>, Condvar)> = LazyLock::new(Default::default);
static LAST: LazyLock<Mutex<Option<Json>>> = LazyLock::new(Default::default);
static START: Once = Once::new();
static BUILDING: Mutex<()> = Mutex::new(());
static PASSING: Mutex<()> = Mutex::new(());
const LARGE: usize = 50_000;

fn thing_of(e: &EntityType) -> Option<(Uuid, bool)> {
    if let Some((thing, _)) = crate::identity::view_of(e) {
        return Some((thing, true));
    }
    if crate::identity::view_record_of(e).is_some() {
        return None;
    }
    crate::identity::part_of(e).filter(|_| record::carried_by(e)).map(|(thing, _)| (thing, false))
}

fn terrain_input(e: &EntityType) -> bool {
    use crate::civiel::terrein::{terrain_status, TERRAIN_ID};
    matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) && terrain_status(e) == Some('B')
        || crate::object_data::fields(e).any(|(key, _)| matches!(key, "driehoeken" | TERRAIN_ID))
}

fn terrain(tab: u64) -> Option<CadDocument> {
    let parts: Vec<_> = {
        let tabs = TABS.lock().unwrap();
        let t = tabs.get(&tab)?;
        let index = t.index.as_ref()?;
        index.terrain.iter().filter(|(h, _)| !t.deleted.contains(h)).map(|(_, (_, e))| e.clone()).collect()
    };
    Some(bridge::document_of(parts.into_iter().map(|e| (*e).clone()).collect(), &[]))
}

fn plan_view(e: &EntityType) -> bool {
    crate::identity::view_of(e).is_some_and(|(_, tag)| crate::things::views::plan::followed(&tag))
}

fn wake() {
    START.call_once(|| {
        std::thread::Builder::new().name("open-infra-follow".into()).spawn(run).ok();
    });
    let (lock, signal) = &*WAKE;
    *lock.lock().unwrap() = true;
    signal.notify_one();
}

pub fn notice(notification: &HostNotification) {
    match notification {
        HostNotification::DocumentTabClosed { tab_id } => {
            TABS.lock().unwrap().remove(tab_id);
            KEEPING_DOTTED.lock().unwrap().remove(tab_id);
        }
        HostNotification::DocumentOpened { tab_id } => {
            TABS.lock().unwrap().remove(tab_id);
            KEEPING_DOTTED.lock().unwrap().remove(tab_id);
            wake();
        }
        HostNotification::CommandStateChanged { tab_id, command } => {
            let mut tabs = TABS.lock().unwrap();
            let tab = tabs.entry(*tab_id).or_default();
            tab.busy = command.is_some();
            let due = !tab.busy && (tab.refresh || tab.index.is_none() || !tab.changed.is_empty() || !tab.deleted.is_empty());
            drop(tabs);
            if due {
                wake();
            }
        }
        HostNotification::DocumentChangedDelta { tab_id, added, modified, deleted, records, full_refresh_required, .. } => {
            let mut tabs = TABS.lock().unwrap();
            let tab = tabs.entry(*tab_id).or_default();
            tab.revision.changes += 1;
            if tab.things == Some(false) && (!records.is_empty() || *full_refresh_required) {
                tab.things = None;
                tab.refresh = tab.index.is_some();
            } else if tab.things == Some(false) {
                tab.arrived.extend(added);
                let due = !added.is_empty();
                drop(tabs);
                if due {
                    wake();
                }
                return;
            }
            if !crate::settings::things() {
                tab.index = None;
                tab.looked_behind = false;
                return;
            }
            tab.style_unread = true;
            if !records.is_empty() || *full_refresh_required {
                tab.forget();
            }
            if *full_refresh_required {
                tab.layers.clear();
                tab.expected.clear();
                tab.refresh = tab.index.is_some();
            }
            if let Some(index) = &tab.index {
                tab.terrain_changed |= modified.iter().chain(deleted).any(|h| index.terrain.contains_key(h));
            }
            for h in added.iter().chain(modified) {
                tab.deleted.remove(h);
                tab.changed.insert(*h);
            }
            for h in deleted {
                tab.changed.remove(h);
                tab.deleted.insert(*h);
            }
            drop(tabs);
            wake();
        }
        _ => {}
    }
}

pub fn placed(tab: u64) {
    let mut tabs = TABS.lock().unwrap();
    let t = tabs.entry(tab).or_default();
    t.things = Some(true);
    t.forget();
    t.index = None;
    t.expected.clear();
}

pub fn forget_here() {
    let Some(target) = bridge::target() else { return };
    if let Some(t) = TABS.lock().unwrap().get_mut(&target.tab_id) {
        t.forget();
    }
}

pub fn thaw() {
    let Some(target) = bridge::target() else { return };
    let mut tabs = TABS.lock().unwrap();
    let t = tabs.entry(target.tab_id).or_default();
    t.forget();
    t.everything = true;
    drop(tabs);
    wake();
}

pub fn draw_all_again() -> Result<(), String> {
    thaw();
    settled(here()?, Reach::Released)
}

pub fn scale_changed(tab: u64) {
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.everything = true;
    }
    wake();
}

pub fn expect<'a>(written: impl IntoIterator<Item = (Handle, &'a EntityType)>, gone: impl IntoIterator<Item = Handle>) {
    let Some(target) = bridge::target() else { return };
    let mut tabs = TABS.lock().unwrap();
    let expected = &mut tabs.entry(target.tab_id).or_default().expected;
    expected.extend(written.into_iter().map(|(h, e)| (h, Some(bridge::print_of(e)))));
    expected.extend(gone.into_iter().map(|h| (h, None)));
}

pub fn last() -> Json {
    LAST.lock().unwrap().clone().unwrap_or(Json::Null)
}

fn run() {
    loop {
        {
            let (lock, signal) = &*WAKE;
            let mut woken = lock.lock().unwrap();
            if !*woken {
                woken = signal.wait_timeout(woken, Duration::from_millis(500)).unwrap().0;
            }
            *woken = false;
        }
        std::thread::sleep(Duration::from_millis(30));
        bridge::settle();
        let Some(target) = bridge::target() else { continue };
        let tab = target.tab_id;
        let site = bridge::site();
        let _one = PASSING.lock().unwrap_or_else(|e| e.into_inner());
        warm(&target, &site);
        let outcome = bridge::with_command_context(target, site, None, || pass(tab, Reach::Released));
        if let Ok(Some(report)) = outcome {
            *LAST.lock().unwrap() = Some(report);
        }
    }
}

fn on_sheet() -> bool {
    matches!(bridge::variable("TILEMODE"), Some(HostSettingValue::Number(n)) if n == 0.0)
}

fn retry(tab: u64, revision: &Revision, pending: Pending) {
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab).filter(|t| revision.same_tab(t)) {
        t.take_back(pending);
    }
}

fn unavailable() -> String {
    tr("de tekening is nu niet te lezen", "the drawing cannot be read right now").to_string()
}

fn setup(tab: u64) -> Result<Setup, String> {
    let mut read_at = {
        let mut tabs = TABS.lock().unwrap();
        let t = tabs.entry(tab).or_default();
        if let Some(s) = &t.setup {
            return Ok(s.clone());
        }
        t.revision.clone()
    };
    for _ in 0..2 {
        let s = read_setup()?;
        let mut tabs = TABS.lock().unwrap();
        let t = tabs.get_mut(&tab).filter(|t| read_at.same_tab(t)).ok_or_else(unavailable)?;
        if t.revision.setup == read_at.setup {
            t.things = Some(s.things);
            t.met.retain(|view, _| !s.views.iter().any(|v| v.frozen && v.id == *view));
            t.setup = Some(s.clone());
            if !counts(t.setup.as_ref()) {
                t.count = None;
            }
            return Ok(s);
        }
        read_at = t.revision.clone();
    }
    Err(unavailable())
}

fn read_setup() -> Result<Setup, String> {
    let path = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let head = bridge::carried(|| bridge::xrecords_read(&path(journal::PATH), &["HEAD"]));
    let listed = bridge::carried(|| bridge::xrecords_list(&path(place::VIEW_PATH)));
    let kinds = bridge::carried(copies::kinds);
    let credits = bridge::carried(views::quantity::sources_credited);
    let placed_in = bridge::carried(place::placed_in);
    let (head, listed, kinds, credits, placed_in) = std::thread::scope(|s| {
        let (head, listed, kinds, credits, placed_in) = (s.spawn(head), s.spawn(listed), s.spawn(kinds), s.spawn(credits), s.spawn(placed_in));
        (head.join(), listed.join(), kinds.join(), credits.join(), placed_in.join())
    });
    let (credits, placed_in) = (credits.map_err(|_| unavailable())?, placed_in.map_err(|_| unavailable())?);
    let things = !head.map_err(|_| unavailable())??.is_empty() || record::drawn_here()?;
    if !things {
        return Ok(Setup { things, kinds: Kinds::default(), frozen: false, views: Vec::new(), credits, placed_in });
    }
    let (listed, kinds) = (listed.map_err(|_| unavailable())??, kinds.map_err(|_| unavailable())??);
    let frozen = listed.iter().any(|(_, entries)| entries.first().and_then(|e| e.value.as_string()) == Some("plan") && entries.get(1).and_then(|e| e.value.as_bool()).unwrap_or(false));
    Ok(Setup { things, kinds, frozen, views: views::listed(&listed), credits, placed_in })
}

fn arrived(tab: u64) -> Result<bool, String> {
    let handles: Vec<Handle> = TABS.lock().unwrap().get_mut(&tab).map(|t| {
        t.deleted.clear();
        let changed = std::mem::take(&mut t.changed);
        std::mem::take(&mut t.arrived).into_iter().chain(changed).collect()
    }).unwrap_or_default();
    if handles.is_empty() || !crate::settings::things() {
        return Ok(false);
    }
    let mut got = HashMap::new();
    read(&handles, &mut got)?;
    if !got.values().any(|e| thing_of(e).is_some_and(|(_, view)| !view)) {
        return Ok(false);
    }
    let mut tabs = TABS.lock().unwrap();
    let t = tabs.entry(tab).or_default();
    t.things = None;
    t.forget();
    t.changed.extend(handles);
    drop(tabs);
    Ok(setup(tab)?.things)
}

fn counts(setup: Option<&Setup>) -> bool {
    setup.is_some_and(|s| s.views.iter().any(|v| !v.frozen && v.what == views::quantity::WHAT))
}

pub fn recounted(counted: Vec<(Uuid, views::Shown)>) {
    let Some(target) = bridge::target() else { return };
    let mut count = Count::default();
    count.put(counted);
    if let Some(t) = TABS.lock().unwrap().get_mut(&target.tab_id) {
        t.count = Some(Arc::new(count));
    }
}

fn built(tab: u64, read_at: &Revision, entities: &[(EntityType, u64)]) -> bool {
    let (wanted, looking) = {
        let tabs = TABS.lock().unwrap();
        let Some(t) = tabs.get(&tab).filter(|t| read_at.same_tab(t)) else { return false };
        if !read_at.matches(t) && t.index.is_some() {
            return false;
        }
        (read_at.matches(t) && t.count.is_none() && counts(t.setup.as_ref()), t.setup.clone().filter(|s| s.things && !t.looked_behind))
    };
    let all = || entities.iter().map(|(e, _)| e);
    let sheets = looking.as_ref().filter(|s| behind::followed(&s.views).next().is_some());
    let looks = looking.as_ref().and_then(|_| views::looks(crate::civiel::plot_scale()).ok());
    let dotted = looks.and_then(|looks| behind::dotted(all(), &looks));
    let (index, count, behind) = std::thread::scope(|s| {
        let labels = looking.as_ref().map(|setup| s.spawn(move || (if setup.frozen { BTreeSet::new() } else { behind::labels(all()) }, behind::stated(all()))));
        let counted = (wanted || sheets.is_some()).then(|| s.spawn(bridge::carried(move || {
            let count = Count::of(all());
            let now = sheets.and_then(|setup| behind::sheets(&setup.views, count.shown.values(), &setup.kinds, super::ground::print(all())).ok());
            (count, now.unwrap_or_default())
        })));
        let mut index = Index::default();
        for (e, print) in entities {
            index.add_printed(e, Some(*print));
        }
        let (count, now) = counted.and_then(|c| c.join().ok()).unzip();
        let now = now.unwrap_or_default();
        let behind = labels.and_then(|l| l.join().ok()).map(|(things, stated)| (behind::compared(things, &stated, &now), behind::met(now)));
        (index, count.filter(|_| wanted).map(Arc::new), behind)
    });
    let mut tabs = TABS.lock().unwrap();
    let Some(t) = tabs.get_mut(&tab).filter(|t| read_at.same_tab(t)) else { return false };
    if !read_at.matches(t) {
        if t.index.is_none() {
            t.lost.extend(t.deleted.iter().filter_map(|h| index.of.get(h).and_then(|(id, view)| (!view).then_some(*id))));
            t.terrain_changed |= t.deleted.iter().any(|h| index.terrain.contains_key(h));
        }
        return false;
    }
    if let Some(old) = t.index.take().filter(|_| t.refresh) {
        t.terrain_changed |= old.terrain.len() != index.terrain.len()
            || index.terrain.iter().any(|(h, (print, _))| old.terrain.get(h).is_none_or(|(before, _)| before != print));
        t.deleted.retain(|h| !index.of.contains_key(h) && !index.in_view.contains_key(h) && !index.terrain.contains_key(h));
        if let Some(setup) = &t.setup {
            for view in setup.views.iter().filter(|v| !v.frozen) {
                let previous = old.drawing.get(&view.id).into_iter().flatten();
                t.removed.detached.extend(previous.filter(|h| !index.in_view.contains_key(h)).map(|h| (*h, view.id)));
            }
        }
        t.changed.extend(t.removed.detached.iter().filter_map(|(h, id)| (index.in_view.get(h) == Some(id)).then_some(*h)));
        for (h, (_, view)) in &index.of {
            if !view && old.print.get(h) != index.print.get(h) {
                t.changed.insert(*h);
            }
        }
        for (h, (thing, view)) in &old.of {
            if !view && !index.of.contains_key(h) {
                t.lost.insert(*thing);
                t.deleted.insert(*h);
            }
        }
    }
    t.refresh = false;
    t.index = Some(index);
    if t.count.is_none() {
        t.count = count;
    }
    if looking.is_some() {
        t.looked_behind = true;
        t.dotted = dotted;
        (t.behind, t.met) = behind.unwrap_or_default();
    }
    true
}

const CATCH_UP: (&str, &str) = ("Open Infra: weergaven bijwerken", "Open Infra: catch up views");

static KEEPING_DOTTED: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(Default::default);

pub fn keeps_the_dotted_layer() -> bool {
    bridge::target().is_some_and(|t| KEEPING_DOTTED.lock().unwrap().contains(&t.tab_id))
}

fn dotted_layers_locked(dotted: &Dotted) -> Result<bool, String> {
    if !bridge::hand_locked(&dotted.from)?.locked.is_empty() || !locked_layers([], dotted.to.iter().map(String::as_str))?.is_empty() {
        return Ok(true);
    }
    let mut empty = Vec::new();
    for layer in &dotted.to {
        if bridge::witness_of(layer)?.is_none() {
            empty.push(layer.clone());
        }
    }
    Ok(bridge::refuse_locked(tr(CATCH_UP.0, CATCH_UP.1), &empty).is_err())
}

fn leave_the_dotted_layer(tab: u64) -> Result<(), String> {
    let Some(dotted) = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.dotted.take()) else { return Ok(()) };
    let locked = dotted_layers_locked(&dotted);
    let mut tabs = TABS.lock().unwrap();
    let Some(t) = tabs.get_mut(&tab) else { return Ok(()) };
    match locked {
        Ok(true) => drop(KEEPING_DOTTED.lock().unwrap().insert(tab)),
        Ok(false) => {
            KEEPING_DOTTED.lock().unwrap().remove(&tab);
            if !t.setup.as_ref().is_some_and(|s| s.frozen) {
                t.behind.extend(dotted.behind);
            }
        }
        Err(e) => {
            t.dotted = Some(dotted);
            return Err(e);
        }
    }
    Ok(())
}

fn warm(target: &bridge::Target, site: &Option<crate::gis::site::Site>) {
    let tab = target.tab_id;
    if super::busy() || !crate::settings::things() {
        return;
    }
    let Ok(_building) = BUILDING.try_lock() else { return };
    let read_at = {
        let mut tabs = TABS.lock().unwrap();
        let t = tabs.entry(tab).or_default();
        if t.busy || t.things == Some(false) || t.ready() {
            return;
        }
        t.revision.clone()
    };
    let started = Instant::now();
    let Some(reader) = bridge::with_command_context(target.clone(), site.clone(), None, || {
        if !setup(tab).ok()?.things || !TABS.lock().unwrap().get(&tab).is_some_and(|t| !t.busy && read_at.matches(t)) {
            return None;
        }
        bridge::view_reader()
    }) else { return };
    let count = bridge::view_count(&reader);
    if count >= LARGE {
        bridge::post_info(&format!("{} {count} {}", tr("Open Infra leest de", "Open Infra reads the"), tr("tekeningobjecten in om wijzigingen te volgen; je kunt doorwerken.", "drawing objects to follow changes; you can go on working.")));
    }
    let Some(entities) = bridge::view_printed(&reader) else { return };
    drop(reader);
    let (target, site) = (target.clone(), site.clone());
    if !bridge::with_command_context(target.clone(), site.clone(), None, || built(tab, &read_at, &entities)) {
        return;
    }
    std::thread::spawn(move || {
        let entities = entities.into_iter().map(|(e, _)| e).collect();
        if current(tab, &read_at) {
            bridge::with_command_context(target, site, None, || super::overview::seed(tab, entities));
        }
    });
    if count >= LARGE {
        bridge::post_info(&format!("{} ({:.1} s).", tr("Open Infra volgt de wijzigingen", "Open Infra follows the changes"), started.elapsed().as_secs_f64()));
    }
}

fn index(tab: u64) -> Result<(), String> {
    let mut read_at = {
        let mut tabs = TABS.lock().unwrap();
        let t = tabs.entry(tab).or_default();
        if t.ready() {
            return Ok(());
        }
        t.revision.clone()
    };
    let _building = match BUILDING.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            bridge::post_info(tr("Open Infra leest de tekening nog in; dit gebeurt één keer na het openen.", "Open Infra is still reading the drawing; this happens once after opening."));
            BUILDING.lock().unwrap_or_else(|e| e.into_inner())
        }
    };
    for _ in 0..2 {
        let needs_setup = {
            let tabs = TABS.lock().unwrap();
            let t = tabs.get(&tab).filter(|t| read_at.same_tab(t)).ok_or_else(unavailable)?;
            if t.ready() {
                return Ok(());
            }
            if t.busy && !read_at.matches(t) {
                return Err(unavailable());
            }
            read_at = t.revision.clone();
            t.setup.is_none()
        };
        if needs_setup {
            setup(tab)?;
        }
        let reader = bridge::view_reader().ok_or_else(unavailable)?;
        let entities = bridge::view_printed(&reader).ok_or_else(unavailable)?;
        if built(tab, &read_at, &entities) {
            return Ok(());
        }
    }
    Err(unavailable())
}

fn read(handles: &[Handle], into: &mut HashMap<Handle, EntityType>) -> Result<(), String> {
    for part in handles.chunks(10_000) {
        for e in bridge::entities(part)?.into_iter().flatten() {
            into.insert(e.common().handle, e);
        }
    }
    Ok(())
}

fn here() -> Result<u64, String> {
    bridge::target().map(|t| t.tab_id).ok_or_else(|| tr("geen tekening actief", "no drawing active").to_string())
}

fn absorb(tab: u64) -> Result<(), String> {
    index(tab)?;
    let pending: Vec<Handle> = {
        let tabs = TABS.lock().unwrap();
        let Some(t) = tabs.get(&tab) else { return Ok(()) };
        let Some(index) = t.index.as_ref() else { return Ok(()) };
        t.changed.iter().filter(|h| !index.of.contains_key(h) && !index.in_view.contains_key(h)).copied().collect()
    };
    let mut got = HashMap::new();
    read(&pending, &mut got)?;
    if let Some(index) = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.index.as_mut()) {
        for e in got.values() {
            index.add(e);
        }
    }
    Ok(())
}

pub fn standing() -> Result<Vec<(Handle, Standing)>, String> {
    let tab = here()?;
    absorb(tab)?;
    Ok(standing_known(tab))
}

fn standing_known(tab: u64) -> Vec<(Handle, Standing)> {
    TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()).into_iter().flat_map(|index| &index.standing).map(|(h, s)| (*h, *s)).collect()
}

fn labels_apart(tab: u64, looks: &views::Looks, drawn: &mut HashMap<Handle, EntityType>, update: &mut Vec<EntityType>, add: &mut [EntityType], remove: &[Handle]) {
    let mut arrived = Arrived::default();
    drawn.values().for_each(|e| arrived.see_point(e));
    let mut elsewhere = remove.to_vec();
    for e in update.iter_mut() {
        elsewhere.push(e.common().handle);
        let before = drawn.get(&e.common().handle);
        arrived.add(e, before);
    }
    add.iter_mut().for_each(|e| arrived.add(e, None));
    let mut read = Vec::new();
    let moved = spots::apart(looks, arrived, &elsewhere, standing_known(tab), |handles| {
        read = bridge::entities(handles).unwrap_or_default().into_iter().flatten().collect();
        read.clone()
    });
    for label in read {
        drawn.entry(label.common().handle).or_insert(label);
    }
    update.extend(moved);
}

fn correct(tab: u64, drawn: &HashMap<Handle, EntityType>, due: &mut BTreeSet<Uuid>) -> Vec<Handle> {
    let mut tabs = TABS.lock().unwrap();
    let Some(index) = tabs.get_mut(&tab).and_then(|t| t.index.as_mut()) else { return Vec::new() };
    let mut moved = BTreeSet::new();
    for (h, e) in drawn {
        let now = thing_of(e);
        if index.of.get(h).copied() == now {
            continue;
        }
        index.forget(*h);
        index.add(e);
        if let Some((thing, false)) = now {
            if due.insert(thing) {
                moved.insert(thing);
            }
        }
    }
    moved.iter().flat_map(|t| index.by.get(t).into_iter().flatten()).filter(|h| !drawn.contains_key(h)).copied().collect()
}

pub fn reindex(entities: &[EntityType]) {
    let Some(target) = bridge::target() else { return };
    if let Some(index) = TABS.lock().unwrap().get_mut(&target.tab_id).and_then(|t| t.index.as_mut()) {
        for e in entities {
            index.forget(e.common().handle);
            index.add(e);
        }
    }
}

pub(super) type Parts<'a> = Vec<(u32, Option<Ring>, &'a EntityType)>;

pub(super) fn instances(thing: Uuid, shapes: Vec<&EntityType>) -> (Vec<&EntityType>, Vec<(Uuid, Parts<'_>)>) {
    let mut seen = HashSet::new();
    if shapes.iter().all(|e| crate::identity::part_of(e).is_none_or(|(_, part)| seen.insert(part))) {
        return (shapes, Vec::new());
    }
    let mut doc = CadDocument::new();
    for e in &shapes {
        bridge::adopt(&mut doc, (*e).clone());
    }
    let ids = crate::identity::Identities::read(&doc, Uuid::nil());
    let mut own = Vec::new();
    let mut copies: BTreeMap<Uuid, Parts> = BTreeMap::new();
    for e in shapes {
        let id = ids.get(e.common().handle);
        if id.object == thing {
            own.push(e);
        } else {
            copies.entry(id.object).or_default().push((id.part, crate::identity::ring_of(e), e));
        }
    }
    for parts in copies.values_mut() {
        parts.sort_by_key(|(part, ..)| *part);
    }
    (own, copies.into_iter().collect())
}

fn originals_of(index: &Index, copies: &HashSet<Uuid>) -> HashMap<Uuid, Uuid> {
    if copies.is_empty() {
        return HashMap::new();
    }
    let lent = |thing: &Uuid| index.shapes(thing).map(|h| crate::identity::copy_of(*thing, h)).filter(|copy| copies.contains(copy)).map(|copy| (copy, *thing)).collect::<Vec<_>>();
    index.by.keys().flat_map(lent).collect()
}

pub fn drawn_of(ids: &HashSet<Uuid>) -> Result<CadDocument, String> {
    let tab = here()?;
    absorb(tab)?;
    let handles: Vec<Handle> = TABS
        .lock()
        .unwrap()
        .get(&tab)
        .and_then(|t| t.index.as_ref())
        .map(|i| {
            let mut wanted: BTreeSet<Uuid> = ids.clone().into_iter().collect();
            let shapeless = ids.iter().filter(|id| i.shapes(id).next().is_none()).copied().collect();
            wanted.extend(originals_of(i, &shapeless).into_values());
            wanted.iter().flat_map(|id| i.by.get(id).into_iter().flatten().copied()).collect::<BTreeSet<_>>().into_iter().collect()
        })
        .unwrap_or_default();
    let mut got = HashMap::new();
    read(&handles, &mut got)?;
    let mut doc = CadDocument::new();
    for h in handles {
        if let Some(e) = got.remove(&h) {
            bridge::adopt(&mut doc, e);
        }
    }
    Ok(doc)
}

pub fn things_at(handles: &[Handle]) -> Result<HashSet<Uuid>, String> {
    let tab = here()?;
    absorb(tab)?;
    let picked: Vec<(Handle, Uuid, bool)> = TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()).map(|i| handles.iter().filter_map(|h| i.of.get(h).map(|(thing, view)| (*h, *thing, *view))).collect()).unwrap_or_default();
    let shaped: HashSet<Uuid> = picked.iter().filter(|(_, _, view)| !view).map(|(_, thing, _)| *thing).collect();
    let doc = if shaped.is_empty() { CadDocument::new() } else { drawn_of(&shaped)? };
    let ids = crate::identity::Identities::read(&doc, Uuid::nil());
    Ok(picked.into_iter().map(|(h, thing, view)| if view || doc.get_entity(h).is_none() { thing } else { ids.get(h).object }).collect())
}

pub fn owners_known(tab: u64, handles: &[Handle]) -> HashSet<Uuid> {
    TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()).map(|i| handles.iter().filter_map(|h| i.of.get(h).map(|(thing, _)| *thing)).collect()).unwrap_or_default()
}

pub fn owners(handles: &[Handle]) -> Result<HashSet<Uuid>, String> {
    let tab = here()?;
    absorb(tab)?;
    let unknown: Vec<Handle> = TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()).map(|i| handles.iter().filter(|h| !i.of.contains_key(h) && !i.in_view.contains_key(h)).copied().collect()).unwrap_or_default();
    let mut got = HashMap::new();
    read(&unknown, &mut got)?;
    if let Some(index) = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.index.as_mut()) {
        for e in got.values() {
            index.add(e);
        }
    }
    things_at(handles)
}

fn stale(tab: u64) {
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.revision.changes += 1;
        t.refresh = t.index.is_some();
        t.layers.clear();
        t.witness.clear();
        t.expected.clear();
    }
}

fn write_views(tab: u64, label: Option<&str>, layers: Vec<crate::nlcs::LayerSpec>, update: Vec<EntityType>, mut add: Vec<EntityType>, remove: &[Handle]) -> Result<(), String> {
    if update.is_empty() && add.is_empty() && remove.is_empty() {
        return Ok(());
    }
    let made = view_layers(tab, &layers);
    let added = match label {
        Some(label) => bridge::with_import_undo(label, || {
            bridge::entity_batches(update.clone(), |batch| bridge::update_drawn(label, batch).map(|_| ()))?;
            let added = bridge::replace_view_parts(label, remove, add.clone())?;
            super::views::beneath::lay_written_fills_beneath(add.iter().zip(added.iter().copied()));
            Ok(added)
        }),
        None => bridge::follow_views(update.clone(), add.clone(), remove),
    }.inspect_err(|_| stale(tab))?;
    views_done(tab, made, &update, remove, &mut add, &added);
    Ok(())
}

fn view_layers(tab: u64, layers: &[crate::nlcs::LayerSpec]) -> HashSet<String> {
    let mut made = TABS.lock().unwrap().get(&tab).map(|t| t.layers.clone()).unwrap_or_default();
    for spec in layers.iter().filter(|spec| made.insert(spec.name.to_ascii_uppercase())) {
        if spec.object_id != 0 {
            bridge::ensure_nlcs_layer(spec);
        } else {
            bridge::ensure_styled_layer(spec);
        }
    }
    made
}

fn views_done(tab: u64, made: HashSet<String>, update: &[EntityType], remove: &[Handle], add: &mut [EntityType], added: &[Handle]) {
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.layers = made;
    }
    reindex(update);
    views_written(remove, add, added);
}

pub struct Planned {
    tab: u64,
    redraw: views::Redraw,
}

pub struct ViewWrites {
    tab: u64,
    made: HashSet<String>,
    pub update: Vec<EntityType>,
    pub remove: Vec<Handle>,
    pub add: Vec<EntityType>,
    reports: Vec<Json>,
}

pub fn plan_redraw(kinds: Option<&BTreeSet<String>>, due: &BTreeSet<Uuid>, fresh: &[EntityType], gone: &[Handle]) -> Result<Option<Planned>, String> {
    let tab = here()?;
    if setup(tab)?.views.is_empty() {
        return Ok(None);
    }
    let redraw = redraw_now(tab, kinds, due, fresh, gone).inspect_err(|_| unsure(tab))?;
    Ok(Some(Planned { tab, redraw }))
}

fn forget(tab: u64, gone: &[Handle]) {
    if let Some(index) = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.index.as_mut()) {
        for h in gone {
            index.forget(*h);
        }
    }
}

fn unsure(tab: u64) {
    stale(tab);
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.count = None;
    }
}

impl Planned {
    pub fn removes(&self) -> &[Handle] {
        &self.redraw.remove
    }

    pub fn updates(&self) -> &[EntityType] {
        &self.redraw.update
    }

    pub fn adds(&self) -> &[EntityType] {
        &self.redraw.add
    }

    pub fn layered(self) -> ViewWrites {
        let made = view_layers(self.tab, &self.redraw.layers);
        let views::Redraw { update, remove, add, reports, .. } = self.redraw;
        ViewWrites { tab: self.tab, made, update, remove, add, reports }
    }
}

pub fn later(due: &BTreeSet<Uuid>) {
    let Some(target) = bridge::target() else { return };
    if let Some(t) = TABS.lock().unwrap().get_mut(&target.tab_id) {
        t.lost.extend(due.iter().copied());
    }
    wake();
}

pub fn unsure_here() {
    if let Some(target) = bridge::target() {
        unsure(target.tab_id);
    }
}

impl ViewWrites {
    pub fn written(mut self, added: &[Handle]) -> Followed {
        views_done(self.tab, self.made, &self.update, &self.remove, &mut self.add, added);
        Followed { reports: self.reports, late: None }
    }
}

pub fn views_written(remove: &[Handle], add: &mut [EntityType], handles: &[Handle]) {
    let Some(target) = bridge::target() else { return };
    for (e, h) in add.iter_mut().zip(handles) {
        e.common_mut().handle = *h;
    }
    if let Some(t) = TABS.lock().unwrap().get_mut(&target.tab_id) {
        if let Some(index) = &mut t.index {
            for h in remove {
                index.forget(*h);
            }
            for e in add {
                t.removed.added(e);
                index.add(e);
            }
        }
    }
}

pub fn redraw_written(label: &str, kinds: Option<&BTreeSet<String>>, due: &BTreeSet<Uuid>, fresh: impl FnOnce() -> Result<Vec<EntityType>, String>) -> Followed {
    let drawn = (|| {
        let tab = here()?;
        if setup(tab)?.views.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        let redraw = redraw_now(tab, kinds, due, &fresh()?, &[])?;
        let removed = bridge::entities(&redraw.remove)?;
        let locked = locked_layers(redraw.update.iter().chain(removed.iter().flatten()), redraw.add.iter().map(|e| e.common().layer.as_str()))?;
        if !locked.is_empty() {
            return Ok(Err(locked));
        }
        write_views(tab, Some(label), redraw.layers, redraw.update, redraw.add, &redraw.remove)?;
        Ok(Ok(redraw.reports))
    })();
    match drawn {
        Ok(Ok(reports)) => Followed { reports, late: None },
        Ok(Err(locked)) => views_locked(locked, due),
        Err::<_, String>(_) => views_behind(due),
    }
}

fn redraw_now(tab: u64, kinds: Option<&BTreeSet<String>>, due: &BTreeSet<Uuid>, fresh: &[EntityType], gone: &[Handle]) -> Result<views::Redraw, String> {
    let setup = setup(tab)?;
    for _ in 0..2 {
        absorb(tab)?;
        reindex(fresh);
        forget(tab, gone);
        if let Some(done) = redraw(tab, &setup, kinds, due, &mut HashMap::new(), fresh, Redraw::Command)? {
            return Ok(done);
        }
        stale(tab);
    }
    Err(tr("de tekening veranderde tijdens het tekenen van de weergaven", "the drawing changed while the views were drawn").into())
}

enum Redraw {
    Command,
    Objects,
    Terrain,
}

fn meets(tab: u64, view: Uuid, things: &[Uuid]) {
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.met.insert(view, things.iter().copied().collect());
    }
}

pub fn met_here(view: Uuid, things: &[Uuid]) {
    if let Some(target) = bridge::target() {
        meets(target.tab_id, view, things);
    }
}

fn section_things(tab: u64, view: Option<Uuid>, due: &BTreeSet<Uuid>, drawn: &mut HashMap<Handle, EntityType>, fresh: &[EntityType]) -> Result<Vec<views::Shown>, String> {
    let handles: Vec<Handle> = {
        let tabs = TABS.lock().unwrap();
        let Some((index, met)) = tabs.get(&tab).and_then(|t| t.index.as_ref().zip(Some(&t.met))) else { return Ok(Vec::new()) };
        match view.and_then(|id| Some((id, met.get(&id)?))) {
            Some((id, met)) => index.band(id, met, due),
            None => index.of.iter().filter_map(|(h, (_, view))| (!view || index.models.contains(h)).then_some(*h)).collect(),
        }
    };
    let written: HashMap<Handle, _> = fresh.iter().map(|e| (e.common().handle, e)).collect();
    read(&handles.iter().filter(|h| !written.contains_key(h) && !drawn.contains_key(h)).copied().collect::<Vec<_>>(), drawn)?;
    let mut doc = CadDocument::new();
    for h in handles {
        if let Some(e) = written.get(&h).copied().or_else(|| drawn.get(&h)) {
            bridge::adopt(&mut doc, e.clone());
        }
    }
    Ok(views::with_their_models(&doc))
}

fn redraw(tab: u64, setup: &Setup, kinds: Option<&BTreeSet<String>>, due: &BTreeSet<Uuid>, drawn: &mut HashMap<Handle, EntityType>, fresh: &[EntityType], cause: Redraw) -> Result<Option<views::Redraw>, String> {
    let reports = matches!(cause, Redraw::Command);
    let mut out = views::Redraw::default();
    let active = setup.views.iter().filter(|v| !v.frozen && kinds.is_none_or(|ks| ks.iter().any(|k| v.shows(k))));
    let sections = active.clone().any(|v| v.what == views::section::WHAT);
    let levels = active.clone().any(|v| v.what == views::quantity::WHAT && views::quantity::needs_levels(v, &setup.kinds));
    let terrain = if sections || levels {
        let Some(doc) = terrain(tab) else { return Ok(None) };
        Some(doc)
    } else {
        None
    };
    let ground = terrain.as_ref().filter(|_| sections).map(views::ground).transpose()?.flatten();
    let tables = active.clone().any(|v| v.what == views::quantity::WHAT) || TABS.lock().unwrap().get(&tab).is_some_and(|t| t.count.is_some());
    let count = tables.then(|| counted(tab, due, drawn, fresh)).transpose()?.map(|count| {
        let marked = terrain.as_ref().filter(|_| levels).map_or_else(views::Levels::default, |doc| levels_marked(&count, &setup.kinds, doc));
        (count, marked)
    });
    let all = (sections && matches!(cause, Redraw::Terrain)).then(|| section_things(tab, None, due, drawn, fresh)).transpose()?;
    for view in active {
        let old: Vec<Handle> = TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()).and_then(|i| i.drawing.get(&view.id)).into_iter().flatten().copied().collect();
        read(&old.iter().filter(|h| !drawn.contains_key(h)).copied().collect::<Vec<_>>(), drawn)?;
        if old.iter().any(|h| drawn.get(h).and_then(crate::identity::view_record_of) != Some(view.id)) {
            return Ok(None);
        }
        let (made, table) = if let Some((count, marked)) = count.as_ref().filter(|_| view.what == views::quantity::WHAT) {
            let (rows, looks) = views::quantity::prepare(view, count.shown.values(), &setup.kinds, marked, &setup.placed_in, reports)?;
            let made = views::quantity::layout(view, &rows, &looks, &setup.credits);
            let before = || old.iter().filter_map(|h| drawn.get(h));
            if rows.differ_only_in_words(before()) && !locked_layers(before(), made.entities.iter().map(|(layer, _)| layer.name.as_str()))?.is_empty() {
                continue;
            }
            (made, reports.then_some((rows, looks)))
        } else {
            let band;
            let shown = match &all {
                Some(all) => all,
                None => {
                    band = section_things(tab, Some(view.id), due, drawn, fresh)?;
                    &band
                }
            };
            (views::section::draw(view, shown, &setup.kinds, ground.as_ref())?, None)
        };
        meets(tab, view.id, &made.things);
        let next = out.reports.len();
        views::replace(view, old.iter().filter_map(|h| drawn.get(h)), made, &mut out);
        if let (Some(report), Some((rows, looks))) = (out.reports.get_mut(next), table) {
            report["rows"] = views::quantity::report(&rows.entries, &looks);
        }
    }
    Ok(Some(out))
}

fn levels_marked(count: &Count, kinds: &Kinds, terrain: &CadDocument) -> views::Levels {
    let ground = super::ground::print(terrain.entities());
    if !count.shown.values().any(|s| kinds.get(&s.record.kind).is_some_and(|k| k.kind == super::levels::CHAMBER)) {
        return views::Levels { marked: HashSet::new(), ground };
    }
    let shown: Vec<views::Shown> = count.shown.values().cloned().collect();
    let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
    views::Levels { marked: super::levels::conflicts(terrain, &shown, kinds, unit_factor).into_keys().collect(), ground }
}

fn counted(tab: u64, due: &BTreeSet<Uuid>, drawn: &HashMap<Handle, EntityType>, fresh: &[EntityType]) -> Result<Arc<Count>, String> {
    let kept = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.count.take());
    let Some(mut count) = kept else {
        let count = Arc::new(Count::of(views::drawing(fresh.to_vec())?.entities()));
        if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
            t.count = Some(count.clone());
        }
        return Ok(count);
    };
    let members: Vec<(Uuid, Vec<Handle>)> = {
        let tabs = TABS.lock().unwrap();
        let index = tabs.get(&tab).and_then(|t| t.index.as_ref());
        due.iter().map(|thing| (*thing, index.and_then(|i| i.by.get(thing)).into_iter().flatten().filter(|h| index.is_some_and(|i| i.of.get(h).is_some_and(|(_, view)| !view))).copied().collect())).collect()
    };
    let written: HashMap<Handle, &EntityType> = fresh.iter().map(|e| (e.common().handle, e)).collect();
    let mut more = HashMap::new();
    read(&members.iter().flat_map(|(_, hs)| hs).filter(|h| !written.contains_key(h) && !drawn.contains_key(h)).copied().collect::<Vec<_>>(), &mut more)?;
    let entities = members.iter().flat_map(|(thing, handles)| {
        handles.iter()
            .filter_map(|h| written.get(h).copied().or_else(|| drawn.get(h)).or_else(|| more.get(h)))
            .filter(move |e| crate::identity::stored_id(e) == Some(*thing))
    });
    Arc::make_mut(&mut count).recount(due, entities);
    if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
        t.count = Some(count.clone());
    }
    Ok(count)
}

#[derive(Default)]
struct Told {
    moved: usize,
    kept: usize,
    solid: usize,
    removed: usize,
    hatched: usize,
    without_body: usize,
}

impl Told {
    fn of(drawn: &HashMap<Handle, EntityType>, update: &[EntityType], remove: &[Handle]) -> Told {
        let was_dotted = |e: &&EntityType| drawn.get(&e.common().handle).is_some_and(|then| views::on_the_dotted_layer(&then.common().layer));
        let mut told = Told { solid: update.iter().filter(was_dotted).filter_map(|e| thing_of(e)).filter(|(_, view)| !view).map(|(thing, _)| thing).collect::<BTreeSet<_>>().len(), ..Told::default() };
        for e in update.iter().filter(|e| plan_view(e)) {
            match (views::plan::spot(e), drawn.get(&e.common().handle).and_then(views::plan::spot)) {
                (Some(now), Some(then)) if now == then && was_dotted(&e) => {}
                (None, _) if was_dotted(&e) => {}
                (Some(now), Some(then)) if now == then => told.kept += 1,
                (Some(_), _) => told.moved += 1,
                _ => told.hatched += 1,
            }
        }
        let mut without_body = BTreeSet::new();
        for e in remove.iter().filter_map(|h| drawn.get(h)) {
            match e {
                EntityType::Text(_) => told.removed += 1,
                e if super::body::is_body(e) => without_body.extend(thing_of(e).map(|(thing, _)| thing)),
                _ => told.hatched += 1,
            }
        }
        let still_with_one: HashSet<Uuid> = update.iter().filter(|e| super::body::is_body(e)).filter_map(thing_of).map(|(thing, _)| thing).collect();
        without_body.retain(|thing| !still_with_one.contains(thing) && drawn.values().any(|e| thing_of(e) == Some((*thing, false))));
        told.without_body = without_body.len();
        told
    }

    fn says(&self, sheets: usize, drawing_changed: bool) -> Option<String> {
        let sheets = (sheets, tr("doorsnede(n) of hoeveelhedenstaat bijgewerkt", "section(s) or quantity table(s) updated"));
        let solid = (self.solid, tr("object(en) zonder vermelde status van de gestippelde laag naar de gewone laag gezet", "object(s) without a stated status moved from the dotted layer to the ordinary layer"));
        let told: Vec<String> = [
            (self.moved, tr("label(s) meegezet met het object", "label(s) moved along with the object")),
            (self.removed, tr("label(s) weggehaald, het object is weg", "label(s) removed, the object is gone")),
            (self.kept, tr("label(s) gelaten waar u ze zette", "label(s) left where you put them")),
            (self.hatched, tr("arcering(en) of omtrek(ken) aangepast", "hatch(es) or outline(s) adjusted")),
            (self.without_body, tr("object(en) staan nu zonder 3D-model, omdat hun omtrek een andere vorm kreeg", "object(s) now stand without their 3D model, because their outline got another shape")),
            solid,
            sheets,
        ].into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        let told = (!told.is_empty()).then(|| told.join("; "))?;
        Some(if drawing_changed {
            format!("{}: {told}. {}", tr("Deze tekening is veranderd terwijl Open Infra de objecten niet volgde", "This drawing changed while Open Infra did not follow the objects"), tr("Met U draait u dit in één keer terug.", "U takes this back in one go."))
        } else {
            format!("{told}.")
        })
    }
}

fn current(tab: u64, revision: &Revision) -> bool {
    TABS.lock().unwrap().get(&tab).is_some_and(|t| revision.matches(t) && !t.refresh)
}

pub struct UpToDate {
    _nothing_else_passes: std::sync::MutexGuard<'static, ()>,
}

pub fn up_to_date() -> Result<UpToDate, String> {
    let one = PASSING.lock().unwrap_or_else(|e| e.into_inner());
    settled(here()?, Reach::Released)?;
    Ok(UpToDate { _nothing_else_passes: one })
}

impl UpToDate {
    pub fn with_the_fixed_views(&self) -> Result<(), String> {
        let tab = here()?;
        TABS.lock().unwrap().entry(tab).or_default().everything = true;
        let done = settled(tab, Reach::AlsoFixed);
        forget_here();
        done
    }
}

fn settled(tab: u64, reach: Reach) -> Result<(), String> {
    let started = Instant::now();
    loop {
        pass(tab, reach)?;
        match TABS.lock().unwrap().get(&tab) {
            Some(Tab { held: Some(held), .. }) => return Err(locked_says(&held.witnesses)),
            Some(t) if !t.idle() && t.things != Some(false) && crate::settings::things() => {}
            _ => return Ok(()),
        }
        if started.elapsed() > Duration::from_secs(2) && on_sheet() {
            return Err(tr("labels en doorsneden worden alleen in de modelruimte bijgewerkt; ga daar eerst heen", "labels and sections are brought up to date in model space only; go there first").into());
        }
        if started.elapsed() > Duration::from_secs(30) {
            return Err(unavailable());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn caught_up() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    let one = PASSING.lock().unwrap_or_else(|e| e.into_inner());
    let tab = here()?;
    let mut revision = TABS.lock().unwrap().entry(tab).or_default().revision.clone();
    for _ in 0..2 {
        if let Some(report) = pass(tab, Reach::Released)? {
            *LAST.lock().unwrap() = Some(report);
            if TABS.lock().unwrap().get(&tab).is_none_or(|t| t.behind.is_empty()) {
                break;
            }
        }
        let tabs = TABS.lock().unwrap();
        let t = tabs.get(&tab).filter(|t| revision.same_tab(t)).ok_or_else(unavailable)?;
        if revision.matches(t) && !t.refresh {
            break;
        }
        revision = t.revision.clone();
    }
    Ok(one)
}

struct Brought<'a> {
    tab: u64,
    id: Uuid,
    kind: &'a super::kinds::Kind,
    record: &'a record::Record,
    looks: &'a views::Looks,
    renamed: &'a HashSet<Handle>,
    together: &'a dyn Fn(Handle) -> bool,
}

impl Brought<'_> {
    fn along(&self, shapes: &Parts, mut shown: Vec<EntityType>, out: &mut views::plan::Followed) -> bool {
        let Brought { tab, id, kind, record, looks, renamed, together } = self;
        let removed = TABS.lock().unwrap().get(tab).and_then(|t| t.removed.plan.get(id).cloned()).unwrap_or_default();
        let placed = views::plan::placed_of(shapes);
        let stands_here_again = |view: &EntityType| super::body::is_body(view) && placed.as_ref().is_some_and(|placed| !super::body::left_behind(view, placed));
        let missing = |view: &EntityType| shown.iter().all(|other| views::plan::likeness(other) != views::plan::likeness(view));
        let back: Vec<EntityType> = removed.into_iter().filter(|view| shown.is_empty() || stands_here_again(view) && missing(view)).collect();
        let returning: HashSet<Handle> = back.iter().map(|e| e.common().handle).collect();
        shown.extend(back);
        if shown.is_empty() {
            return false;
        }
        let value = |n: &str| record.value(kind, n);
        let mut f = views::plan::follow(kind, looks, *id, place::status_of(record), &value, shapes, &shown, together);
        let look = place::shape_look(kind, record, looks);
        if shapes.iter().any(|(.., e)| place::on_the_layer_of_an_older_table(e, kind, record, &look, looks)) {
            f.keep_layers(&shown);
        }
        let followed = !f.is_empty();
        let touched: HashSet<Handle> = f.remove.iter().copied().chain(f.update.iter().map(|e| e.common().handle)).collect();
        let untouched = shown.into_iter().filter(|e| !touched.contains(&e.common().handle));
        let (added, changed): (Vec<EntityType>, Vec<EntityType>) = untouched.chain(f.update).partition(|e| returning.contains(&e.common().handle));
        out.add.extend(added);
        out.update.extend(changed.into_iter().filter(|e| renamed.contains(&e.common().handle) || touched.contains(&e.common().handle)));
        out.remove.extend(f.remove.into_iter().filter(|h| !returning.contains(h)));
        out.add.extend(f.add);
        out.layers.extend(f.layers);
        followed
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Released,
    AlsoFixed,
}

fn read_the_style_again(tab: u64) -> Result<(), String> {
    let unread = || TABS.lock().unwrap().get_mut(&tab).is_some_and(|t| std::mem::take(&mut t.style_unread));
    if unread() {
        crate::civiel::style_was_read(tab, bridge::style_record().inspect_err(|_| {
            if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
                t.style_unread = true;
            }
        })?);
    }
    Ok(())
}

fn pass(tab: u64, reach: Reach) -> Result<Option<Json>, String> {
    release(tab)?;
    let waiting = |t: &Tab| t.busy || super::busy() || t.idle();
    if TABS.lock().unwrap().get(&tab).is_none_or(waiting) || !crate::settings::things() {
        return Ok(None);
    }
    if !setup(tab)?.things && !arrived(tab)? {
        return Ok(None);
    }
    index(tab)?;
    if !crate::settings::things() {
        return Ok(None);
    }
    read_the_style_again(tab)?;
    leave_the_dotted_layer(tab)?;
    let (mut setup, changed, deleted, everything, mut terrain_changed, expected, lost, behind, revision) = {
        let mut tabs = TABS.lock().unwrap();
        let Some(t) = tabs.get_mut(&tab) else { return Ok(None) };
        if waiting(t) || !t.indexed() {
            return Ok(None);
        }
        let Some(mut setup) = t.setup.clone().filter(|s| s.things) else { return Ok(None) };
        if reach == Reach::AlsoFixed {
            setup.frozen = false;
            setup.views.iter_mut().for_each(|v| v.frozen = false);
        }
        let arrived = std::mem::take(&mut t.arrived);
        t.changed.extend(arrived.into_iter().filter(|h| !t.deleted.contains(h)));
        let (changed, deleted) = (std::mem::take(&mut t.changed), std::mem::take(&mut t.deleted));
        let expected: HashMap<Handle, Option<u64>> = changed.iter().chain(&deleted).filter_map(|h| t.expected.remove(h).map(|p| (*h, p))).collect();
        let ordinary = !(changed.is_empty() && deleted.is_empty() && t.lost.is_empty() && !t.everything && !t.terrain_changed);
        let behind = if ordinary { Behind::default() } else { std::mem::take(&mut t.behind) };
        (setup, changed, deleted, std::mem::take(&mut t.everything), std::mem::take(&mut t.terrain_changed), expected, std::mem::take(&mut t.lost), behind, t.revision.clone())
    };
    let (catching_up, drawing_changed) = (!behind.is_empty(), behind.drawing_changed);
    if catching_up {
        setup.views.retain(|v| behind.views.contains(&v.id));
    }
    let ours = |h: &Handle, e: Option<&EntityType>| match (expected.get(h), e) {
        (Some(None), None) => true,
        (Some(Some(print)), Some(e)) => bridge::print_of(e) == *print,
        _ => false,
    };
    let mut verify: Vec<(Handle, Uuid)> = Vec::new();
    let started = Instant::now();
    let mut due = lost;
    due.extend(&behind.things);
    let mut wanted: BTreeSet<Handle> = BTreeSet::new();
    let mut labelled: BTreeSet<Uuid> = BTreeSet::new();
    let mut erased: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut strays: HashSet<Uuid> = HashSet::new();
    let mut unknown: Vec<Handle> = Vec::new();
    {
        let mut tabs = TABS.lock().unwrap();
        let Some(t) = tabs.get_mut(&tab) else { return Ok(None) };
        let Some(index) = t.index.as_mut() else { return Ok(None) };
        let shapeless = due.iter().filter(|thing| index.shapes(thing).next().is_none()).copied().collect();
        strays.extend(behind.things.intersection(&due));
        for (copy, original) in originals_of(index, &shapeless) {
            due.remove(&copy);
            due.insert(original);
        }
        for h in &deleted {
            if let Some(id) = index.in_view.get(h).copied().filter(|id| setup.views.iter().any(|v| !v.frozen && v.id == *id)) {
                t.removed.detached.insert(*h, id);
            }
            if let Some((thing, false)) = index.of.get(h).copied().filter(|_| !ours(h, None)) {
                due.insert(thing);
                erased.entry(thing).or_default().push(crate::identity::copy_of(thing, *h));
            }
            index.forget(*h);
        }
        if everything {
            due.extend(index.of.values().filter(|(_, view)| !view).map(|(thing, _)| *thing));
        }
        for h in &changed {
            match index.of.get(h) {
                Some((thing, false)) if expected.contains_key(h) => verify.push((*h, *thing)),
                Some((thing, false)) => {
                    due.insert(*thing);
                }
                Some((thing, true)) if !setup.frozen && !setup.views.iter().any(|v| index.in_view.get(h) == Some(&v.id)) => {
                    wanted.insert(*h);
                    labelled.insert(*thing);
                }
                Some((_, true)) => {}
                None if index.in_view.contains_key(h) => {}
                None => unknown.push(*h),
            }
        }
    }
    let mut drawn: HashMap<Handle, EntityType> = HashMap::new();
    unknown.extend(verify.iter().map(|(h, _)| *h));
    read(&unknown, &mut drawn)?;
    for (h, thing) in &verify {
        if !ours(h, drawn.get(h)) {
            due.insert(*thing);
        }
    }
    let returned: HashMap<_, _> = {
        let mut tabs = TABS.lock().unwrap();
        let Some(t) = tabs.get_mut(&tab) else { return Ok(None) };
        let Some(index) = t.index.as_mut() else { return Ok(None) };
        for h in &unknown {
            let Some(e) = drawn.get(h) else { continue };
            let owner = index.add(e);
            terrain_changed |= index.terrain.contains_key(h);
            let Some((thing, view)) = owner else { continue };
            if view {
                if !deleted.is_empty() && plan_view(e) && index.shapes(&thing).next().is_some() {
                    due.insert(thing);
                }
                strays.insert(thing);
            } else if !ours(h, drawn.get(h)) {
                due.insert(thing);
            }
        }
        strays.extend(&labelled);
        strays.retain(|thing| !due.is_empty() && index.shapes(thing).next().is_none());
        let known = originals_of(index, &strays);
        strays.retain(|thing| !known.contains_key(thing));
        for thing in &due {
            let erased = erased.get(thing).into_iter().flatten().filter_map(|copy| index.by.get(copy)).flatten().copied();
            wanted.extend(index.by.get(thing).into_iter().flatten().copied().chain(index.views_of_copies(thing)).chain(erased).filter(|h| !drawn.contains_key(h)));
        }
        wanted.extend(strays.iter().filter_map(|thing| index.by.get(thing)).flatten().filter(|h| !drawn.contains_key(h)));
        for thing in labelled.difference(&due) {
            wanted.extend(index.shapes(thing).filter(|h| !drawn.contains_key(h)));
        }
        for (view, met) in setup.views.iter().filter(|v| !v.frozen && v.what == views::section::WHAT).filter_map(|v| Some((v.id, t.met.get(&v.id)?))) {
            wanted.extend(index.band(view, met, &due).into_iter().filter(|h| !drawn.contains_key(h)));
        }
        changed.iter().filter_map(|h| {
            let id = t.removed.detached.get(h)?;
            (index.in_view.get(h) == Some(id)).then_some((*h, *id))
        }).collect()
    };
    if due.is_empty() && !catching_up {
        setup.views.retain(|v| {
            returned.values().any(|id| *id == v.id)
                || terrain_changed && (v.what == views::section::WHAT || views::quantity::needs_levels(v, &setup.kinds))
        });
        if setup.views.is_empty() && wanted.is_empty() {
            return Ok(None);
        }
    }
    if let Some(index) = TABS.lock().unwrap().get(&tab).and_then(|t| t.index.as_ref()) {
        for view in setup.views.iter().filter(|v| !v.frozen) {
            wanted.extend(index.drawing.get(&view.id).into_iter().flatten().filter(|h| !drawn.contains_key(h)));
        }
    }
    let wanted: Vec<Handle> = wanted.into_iter().collect();
    let (wanted_read, sheet) = std::thread::scope(|s| {
        let sheet = s.spawn(bridge::carried(on_sheet));
        (read(&wanted, &mut drawn), sheet.join().unwrap_or(true))
    });
    wanted_read?;
    let unread = correct(tab, &drawn, &mut due);
    read(&unread, &mut drawn)?;
    if let Some(index) = TABS.lock().unwrap().get_mut(&tab).and_then(|t| t.index.as_mut()) {
        for (h, e) in &drawn {
            if index.of.get(h).is_some_and(|(_, view)| !view) {
                index.print.insert(*h, bridge::print_of(e));
            }
            index.standing.extend(Standing::of(e).map(|standing| (*h, standing)));
        }
    }
    let views_changed: HashSet<Handle> = changed.iter().filter(|h| drawn.get(h).is_some_and(|e| crate::identity::view_of(e).is_some())).copied().collect();
    let mut handles: BTreeMap<Uuid, (Vec<Handle>, Vec<Handle>)> = BTreeMap::new();
    {
        let tabs = TABS.lock().unwrap();
        let Some(index) = tabs.get(&tab).and_then(|t| t.index.as_ref()) else { return Ok(None) };
        for thing in &due {
            let erased = erased.get(thing).into_iter().flatten().filter_map(|copy| index.by.get(copy)).flatten().copied();
            handles.insert(*thing, (index.by.get(thing).into_iter().flatten().copied().collect(), index.views_of_copies(thing).chain(erased).collect()));
        }
    }
    let read_ms = started.elapsed().as_millis() as u64;
    let looks = views::looks(crate::civiel::plot_scale())?;
    let mut out = views::plan::Followed::default();
    let mut kinds_touched: BTreeSet<String> = BTreeSet::new();
    let mut followed = 0usize;
    let mut handed_over = 0usize;
    let mut kind_unknown = false;
    let mut strays = Strays::of(drawn.values().filter(|e| plan_view(e) && thing_of(e).is_some_and(|(thing, _)| strays.contains(&thing))));
    let mut taken: HashSet<Handle> = HashSet::new();
    let (standing, shapeless): (Vec<_>, Vec<_>) = handles.iter().partition(|(_, (hs, _))| hs.iter().filter_map(|h| drawn.get(h)).any(|e| crate::identity::view_of(e).is_none()));
    let together = |h: Handle| catching_up || views_changed.contains(&h);
    for (thing, (hs, of_copies)) in standing.into_iter().chain(shapeless) {
        let entities: Vec<&EntityType> = hs.iter().filter_map(|h| drawn.get(h)).filter(|e| thing_of(e).is_some_and(|(t, _)| t == *thing)).collect();
        let (own, copies) = instances(*thing, entities.iter().filter(|e| crate::identity::view_of(e).is_none()).copied().collect());
        let mut shown = Vec::new();
        let mut renamed = HashSet::new();
        if !setup.frozen {
            let stands = Stands::of(*thing, &own, &copies);
            let mut theirs: Vec<EntityType> = entities.iter().copied().chain(of_copies.iter().filter_map(|h| drawn.get(h))).filter(|e| plan_view(e) && !taken.contains(&e.common().handle)).cloned().collect();
            let arrived = strays.taken_by(&stands);
            taken.extend(arrived.iter().map(|view| view.common().handle));
            theirs.extend(arrived.into_iter().cloned());
            let shared = stands.share(theirs);
            handed_over += shared.renamed.len();
            out.remove.extend(shared.gone.iter().filter(|v| !(catching_up && super::body::is_body(v))).map(|v| v.common().handle));
            renamed = shared.renamed;
            let mut of = shared.of.into_iter();
            shown = of.next().unwrap_or_default();
            for ((copy, parts), shown) in copies.iter().zip(of) {
                let Some(r) = parts.iter().find_map(|(.., e)| if let Some(Read::Thing(r)) = record::of(e) { Some(r) } else { None }) else { continue };
                if let Some(kind) = setup.kinds.get(&r.kind).filter(|_| !parts.iter().any(|(_, ring, e)| ring.is_some() && shape::is_fragment(e))) {
                    Brought { tab, id: *copy, kind, record: &r, looks: &looks, renamed: &renamed, together: &together }.along(parts, shown, &mut out);
                }
            }
        }
        let mut parts: BTreeMap<u32, &EntityType> = BTreeMap::new();
        let mut fragments = false;
        for e in own {
            let Some((_, part)) = crate::identity::part_of(e) else { continue };
            fragments |= shape::is_fragment(e) && crate::identity::ring_of(e).is_some();
            let slot = parts.entry(part).or_insert(e);
            if e.common().handle.value() < slot.common().handle.value() {
                *slot = e;
            }
        }
        if fragments {
            kind_unknown = true;
            continue;
        }
        if parts.is_empty() {
            kind_unknown = true;
            continue;
        }
        let Some(r) = parts.values().find_map(|e| match record::of(e)? {
            Read::Thing(r) => Some(r),
            _ => None,
        }) else {
            kind_unknown = true;
            continue;
        };
        kinds_touched.insert(r.kind.clone());
        if !catching_up && !parts.values().any(|e| changed.contains(&e.common().handle)) {
            for (_, pieces) in &copies {
                if pieces.len() == parts.len() && pieces.iter().all(|(.., e)| crate::identity::copied_from(e).is_none()) {
                    out.update.extend(pieces.iter().map(|(.., e)| {
                        let mut e = (*e).clone();
                        crate::identity::mark_copied(&mut e, *thing);
                        e
                    }));
                }
            }
        }
        if setup.frozen {
            continue;
        }
        let Some(kind) = setup.kinds.get(&r.kind) else { continue };
        let look = place::shape_look(kind, &r, &looks);
        let own_or_copied: Vec<&EntityType> = if catching_up { entities.iter().filter(|e| crate::identity::view_of(e).is_none()).copied().collect() } else { parts.values().copied().collect() };
        for e in own_or_copied.into_iter().filter(|e| !looks.dotted && views::on_the_dotted_layer(&e.common().layer)) {
            let mut moved = e.clone();
            place::wear(&mut moved, &look);
            out.update.push(moved);
            out.layers.push(look.layer.clone());
        }
        let shapes: Parts = parts.iter().map(|(part, e)| (*part, crate::identity::ring_of(e), *e)).collect();
        followed += usize::from(Brought { tab, id: *thing, kind, record: &r, looks: &looks, renamed: &renamed, together: &together }.along(&shapes, shown, &mut out));
    }
    let views::plan::Followed { mut update, mut add, mut remove, mut layers } = out;
    if !setup.frozen {
        labels_apart(tab, &looks, &mut drawn, &mut update, &mut add, &remove);
    }
    if !setup.frozen {
        let shapes: HashMap<Uuid, Vec<&EntityType>> = {
            let tabs = TABS.lock().unwrap();
            let index = tabs.get(&tab).and_then(|t| t.index.as_ref());
            labelled.difference(&due).filter_map(|thing| Some((*thing, index?.shapes(thing).filter_map(|h| drawn.get(&h)).collect()))).collect()
        };
        update.extend(views_changed.iter().filter_map(|h| {
            let label = drawn.get(h)?;
            let (thing, _) = crate::identity::view_of(label)?;
            views::plan::put_by_hand(label, &behind::placed(shapes.get(&thing)?.iter().copied())?)
        }));
    }
    let plan_ms = started.elapsed().as_millis() as u64;
    let told = Told::of(&drawn, &update, &remove);
    let affected = (!kind_unknown && returned.is_empty()).then_some(&kinds_touched);
    let (affected, cause) = match (catching_up, terrain_changed) {
        (true, _) => (None, Redraw::Objects),
        (false, true) => (None, Redraw::Terrain),
        (false, false) => (affected, Redraw::Objects),
    };
    let things = due.len();
    let redraw = redraw(tab, &setup, affected, &due, &mut drawn, &update, cause)?;
    let pending = Pending { due, changed, deleted, everything, terrain_changed, behind }.catching_up_apart();
    let Some(redraw) = redraw else {
        stale(tab);
        retry(tab, &revision, pending);
        wake();
        return Ok(None);
    };
    let finished = |remove: &[Handle]| {
        if returned.is_empty() && remove.is_empty() {
            return;
        }
        if let Some(t) = TABS.lock().unwrap().get_mut(&tab) {
            for h in returned.keys() {
                t.removed.detached.remove(h);
            }
            for h in remove {
                if let Some(e) = drawn.get(h) {
                    t.removed.keep(e);
                }
            }
        }
    };
    if update.is_empty() && add.is_empty() && remove.is_empty() && redraw.views == 0 {
        finished(&[]);
        return Ok((things > 0).then(|| json!({"things": things, "followed": 0, "read_ms": read_ms, "ms": started.elapsed().as_millis() as u64})));
    }
    if sheet {
        retry(tab, &revision, pending);
        return Ok(None);
    }
    let written = (update.len(), add.len(), remove.len());
    layers.extend(redraw.layers);
    update.extend(redraw.update);
    add.extend(redraw.add);
    remove.extend(redraw.remove);
    let locked = locked_layers(update.iter().chain(remove.iter().filter_map(|h| drawn.get(h))), add.iter().map(|e| e.common().layer.as_str()))?;
    if !locked.is_empty() {
        let waiting = bridge::layer_names(&locked);
        if reach == Reach::AlsoFixed {
            retry(tab, &revision, pending);
            return Err(bridge::unlock_and_repeat(&waiting));
        }
        if let Some(says) = hold(tab, locked, pending, BTreeSet::new()) {
            bridge::post_info(&format!("{says}."));
        }
        return Ok(Some(json!({"things": things, "followed": 0, "waiting": waiting, "read_ms": read_ms, "ms": started.elapsed().as_millis() as u64})));
    }
    let applied = bridge::with_writes_held(|| {
        if !current(tab, &revision) {
            return Ok(false);
        }
        if let Some(t) = TABS.lock().unwrap().get(&tab) {
            t.removed.restore(&mut add);
        }
        let step = (catching_up || reach == Reach::AlsoFixed).then(|| tr(CATCH_UP.0, CATCH_UP.1));
        bridge::known_in_model_space(|| write_views(tab, step, layers, update, add, &remove)).map(|_| true)
    });
    if !matches!(applied, Ok(true)) {
        retry(tab, &revision, pending);
        applied?;
        wake();
        return Ok(None);
    }
    finished(&remove);
    let says = if catching_up { told.says(redraw.views, drawing_changed) } else { Told { without_body: told.without_body, ..Told::default() }.says(0, false) };
    says.iter().for_each(|told| bridge::post_info(told));
    Ok(Some(json!({
        "things": things,
        "followed": followed,
        "handed_over": handed_over,
        "updated": written.0,
        "added": written.1,
        "removed": written.2,
        "sections": redraw.views,
        "read_ms": read_ms,
        "plan_ms": plan_ms,
        "ms": started.elapsed().as_millis() as u64,
    })))
}
