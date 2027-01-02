use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use ocs_plugin_api::host::{
    codec::{Color, EntityType, Handle, LineWeight},
    CommandRequest, CommandStep, DrawOrderPlacement, ExtendedDataRecord, HostApi, HostNotification, HostSettingValue, InteractiveCommand, InteractiveInputKind, LayerConfig, ObjectPickRef, PluginRequestError, PluginRequestSender, PreviewWire, TableOperation, XDataValue, XRecordEntry, XRecordValue,
};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::shm::{DocumentViewDataV4, SharedDocumentReader};
use ocs_plugin_api::host::codec::tables::normalize_name;

use crate::object_data::pieces;
use crate::beside::Way;
use crate::civiel::api::Reply;
use crate::gis::crs::Position;
use crate::gis::site::{unit_factor_for_insunits, Place, Site};
use crate::gis::vector::{inside, Rect};

mod asking;
mod operations;
mod refresh;
pub(crate) use refresh::{are_around_each_other, corners, corners_read, cut, extent, object_ids, object_key, outline, same_pen, Found, LeftOut, ObjectKey, Unrecorded, reaches, Imported, refresh_import, refresh_map, refresh_own, Delivery, Refreshed, Service, EVERYTHING, union};
pub(crate) use asking::a_command_of_ours_waits_in;
pub(crate) use operations::{all_layer_names, hidden_layers};
use asking::{Asking, HostStep, OpenCommand};
use refresh::{Look, Origin};

#[derive(Clone)]
pub struct Target {
    pub sender: Arc<dyn PluginRequestSender>,
    pub tab_id: u64,
    pub unit_factor: f64,
    pub doc_path: Option<PathBuf>,
    pub writes: Writes,
}

#[derive(Clone)]
pub struct OpenedDrawing(Weak<dyn PluginRequestSender>);

impl PartialEq for OpenedDrawing {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::addr_eq(self.0.as_ptr(), other.0.as_ptr())
    }
}

impl OpenedDrawing {
    pub fn is_open(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl Target {
    pub fn opened(&self) -> OpenedDrawing {
        OpenedDrawing(Arc::downgrade(&self.sender))
    }

    pub(crate) fn post_info(&self, msg: &str) {
        if !self.is_closed() {
            let _ = self.sender.post(PluginRequest::PushInfo(format!("[Open Infra] {}", crate::typed::keeping_its_spaces(msg))));
        }
    }

    pub(crate) fn file_name(&self) -> Option<String> {
        Some(self.doc_path.as_ref()?.file_name()?.to_string_lossy().into_owned())
    }

    pub(crate) fn is_closed(&self) -> bool {
        CLOSED_WHILE_WORKING.lock().unwrap().contains(&self.opened())
    }
}

static CLOSED_WHILE_WORKING: Mutex<Vec<OpenedDrawing>> = Mutex::new(Vec::new());

pub(crate) fn works_for_a_closed_drawing() -> bool {
    COMMAND_CONTEXT.with(|context| context.borrow().as_ref().and_then(|context| context.target.as_ref()).is_some_and(Target::is_closed))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Writes {
    #[default]
    Replace,
    Fresh,
}

thread_local! { static CALL_WRITES: std::cell::Cell<Writes> = const { std::cell::Cell::new(Writes::Replace) }; }

pub fn with_call_writes<R>(writes: Writes, f: impl FnOnce() -> R) -> R {
    struct Restore(Writes);
    impl Drop for Restore { fn drop(&mut self) { CALL_WRITES.with(|c| c.set(self.0)); } }
    let _restore = Restore(CALL_WRITES.with(|c| c.replace(writes)));
    f()
}

struct DrawingSender {
    sender: Box<dyn PluginRequestSender>,
    closed: AtomicBool,
    tab: u64,
    asking: Asking,
}

impl DrawingSender {
    fn new(sender: Box<dyn PluginRequestSender>, tab: u64) -> Self {
        Self { sender, closed: AtomicBool::new(false), tab, asking: Asking::default() }
    }
}

fn leaves_drawing_alone(req: &PluginRequest) -> bool {
    use PluginRequest as Q;
    matches!(
        req,
        Q::BeginUndoGroup { .. } | Q::BeginUndoGroupJoining { .. } | Q::EndUndoGroup | Q::SetDirty | Q::PushInfo(..) | Q::PushOutput { .. } | Q::PushError(..) | Q::ReadRecord { .. } | Q::DocumentSnapshot | Q::OpenDocumentView { .. }
            | Q::OpenDocumentViewV4 { .. } | Q::CloseDocumentViewV4 { .. } | Q::GetTabId | Q::DocumentPath { .. } | Q::GetSystemVariable { .. }
            | Q::GetSelection | Q::SetSelection { .. } | Q::ReadXRecord { .. } | Q::ListXRecords { .. } | Q::GetEntitiesBatch { .. }
            | Q::ReadXRecords { .. } | Q::ListXRecordsWithEntries { .. } | Q::QueryEntities { .. } | Q::RegisterPanel(..) | Q::UpdatePanel { .. }
            | Q::TogglePanel { .. } | Q::PanelSnapshot { .. } | Q::SetStatusText { .. } | Q::UpdatePanelValues { .. } | Q::RefreshPanelTable { .. }
    ) || matches!(req, Q::UpdateEntitiesTransaction { entities, .. } if never_written(entities))
        || matches!(req, Q::OpInvoke { request } if operations::writes_nothing(request))
}

fn never_written(entities: &[EntityType]) -> bool {
    entities.last().is_some_and(|e| e.common().handle.is_null())
}

impl PluginRequestSender for DrawingSender {
    fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PluginRequestError(crate::lang::tr(
                "de tekening is gesloten voordat het werk klaar was",
                "the drawing was closed before the work was done",
            ).into()));
        }
        let req = with_texts_split(req)?;
        if leaves_drawing_alone(&req) {
            return self.asking.ask(&*self.sender, req).map(with_texts_joined);
        }
        forget_reads(self.tab);
        let answer = self.asking.ask(&*self.sender, req);
        forget_reads(self.tab);
        answer.map(with_texts_joined)
    }

    fn post(&self, req: PluginRequest) -> Result<(), PluginRequestError> {
        if self.closed.load(Ordering::Acquire) || !self.asking.arrives_unanswered(&*self.sender)? {
            return self.request(req).map(|_| ());
        }
        let req = with_texts_split(req)?;
        if !leaves_drawing_alone(&req) {
            forget_reads(self.tab);
        }
        self.asking.post(&*self.sender, req)
    }
}

fn with_texts_split(mut req: PluginRequest) -> Result<PluginRequest, PluginRequestError> {
    use PluginRequest as Q;
    let prepare = |e: &mut EntityType| {
        pieces::fits(e)?;
        pieces::split_texts(e);
        Ok(())
    };
    match &mut req {
        Q::AddEntity(e) | Q::UpdateEntity(e) => prepare(e),
        Q::AddEntities(entities) | Q::UpdateEntities(entities) | Q::UpdateEntitiesTransaction { entities, .. } => entities.iter_mut().try_for_each(prepare),
        Q::WriteRecord { record, .. } => match pieces::stored_bytes(record) {
            bytes if bytes > pieces::RECORD_BYTES => Err(pieces::too_much(bytes, pieces::RECORD_BYTES)),
            _ => {
                *record = pieces::split_texts_of(std::mem::replace(record, ExtendedDataRecord::new("")));
                Ok(())
            }
        },
        _ => Ok(()),
    }
    .map_err(PluginRequestError)?;
    Ok(req)
}

fn with_texts_joined(mut answer: PluginResponse) -> PluginResponse {
    use PluginResponse as A;
    match &mut answer {
        A::Record(record) => *record = record.take().map(pieces::join_texts_of),
        A::GetEntitiesBatchResult(Ok(entities)) => entities.iter_mut().flatten().for_each(pieces::join_texts),
        A::EntityPage(Ok(page)) => page.entities.iter_mut().for_each(pieces::join_texts),
        _ => {}
    }
    answer
}

pub(crate) fn entity_in(data: &[u8]) -> Option<EntityType> {
    let mut e: EntityType = bincode::deserialize(data).ok()?;
    pieces::join_texts(&mut e);
    Some(e)
}

#[derive(Default)]
struct Reads {
    generation: u64,
    lists: HashMap<Vec<String>, Vec<(String, Vec<XRecordEntry>)>>,
    records: HashMap<(Vec<String>, String), Option<Vec<XRecordEntry>>>,
    entities: HashMap<Handle, Option<EntityType>>,
}

const KEPT_ENTITIES: usize = 20_000;

fn reads() -> &'static Mutex<HashMap<u64, Reads>> {
    static READS: OnceLock<Mutex<HashMap<u64, Reads>>> = OnceLock::new();
    READS.get_or_init(Default::default)
}

pub(crate) fn forget_reads(tab: u64) {
    let mut all = reads().lock().unwrap();
    let r = all.entry(tab).or_default();
    *r = Reads { generation: r.generation + 1, ..Reads::default() };
}

thread_local! { static KEEPING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

pub fn keeping_reads<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore { fn drop(&mut self) { KEEPING.with(|k| k.set(self.0)); } }
    let _restore = Restore(KEEPING.with(|k| k.replace(true)));
    f()
}

fn kept_tab() -> Option<u64> {
    KEEPING.with(|k| k.get()).then(target).flatten().map(|t| t.tab_id)
}

fn read_through<V: Clone>(look: impl Fn(&Reads) -> Option<V>, fetch: impl FnOnce() -> Result<V, String>, keep: impl FnOnce(&mut Reads, &V)) -> Result<V, String> {
    let Some(tab) = kept_tab() else { return fetch() };
    let generation = {
        let all = reads().lock().unwrap();
        if let Some(found) = all.get(&tab).and_then(&look) {
            return Ok(found);
        }
        all.get(&tab).map_or(0, |r| r.generation)
    };
    let fetched = fetch()?;
    let mut all = reads().lock().unwrap();
    let r = all.entry(tab).or_default();
    if r.generation == generation {
        keep(r, &fetched);
    }
    Ok(fetched)
}

#[cfg(test)]
#[test]
fn closed_drawing_sender_refuses_and_does_not_forward_a_request() {
    struct NeverSend;
    impl PluginRequestSender for NeverSend {
        fn request(&self, _: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
            panic!("a request for a closed drawing reached CAD");
        }
    }

    let sender = DrawingSender::new(Box::new(NeverSend), 1);
    sender.closed.store(true, Ordering::Release);
    assert!(sender.request(PluginRequest::PushInfo("probe".into())).is_err());
}

struct CommandContext { target: Option<Target>, site: Option<Site>, reply: Option<Reply>, check_project: bool }
thread_local! { static COMMAND_CONTEXT: std::cell::RefCell<Option<CommandContext>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static SELECTED_AT_THE_START: std::cell::RefCell<Option<Vec<Handle>>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static IMPORT_UNDO_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static IMPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static WRITES_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! {
    static STEP_IMPORTS: std::cell::RefCell<Option<StepImports>> = const { std::cell::RefCell::new(None) };
}

pub fn with_command_context<R>(target: Target, site: Option<Site>, reply: Option<Reply>, f: impl FnOnce() -> R) -> R {
    with_context(Some(target), site, reply, f)
}

pub(crate) fn with_workbench_document<R>(target: Option<Target>, site: Option<Site>, f: impl FnOnce() -> R) -> R {
    with_context(target, site, None, f)
}

fn with_context<R>(target: Option<Target>, site: Option<Site>, reply: Option<Reply>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<CommandContext>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if self.0.is_none() && !std::thread::panicking() {
                record_credits_without_a_step();
            }
            let current = COMMAND_CONTEXT.with(|c| std::mem::replace(&mut *c.borrow_mut(), self.0.take()));
            if std::thread::panicking() {
                if let Some(reply) = current.and_then(|c| c.reply) {
                    crate::civiel::api::write(&reply, false, crate::lang::tr("de opdracht brak af door een interne fout", "the command stopped on an internal error"), Default::default());
                }
            }
        }
    }
    let old = COMMAND_CONTEXT.with(|c| c.replace(Some(CommandContext { target, site, reply, check_project: false })));
    if old.is_none() {
        crate::read_back::starts();
    }
    let _restore = Restore(old);
    let _sheet = SheetKept::open();
    crate::identity::in_command(|| crate::sources::heights::in_command(|| crate::gis::crs::Placement::for_command(f)))
}

fn selected_at_the_start() -> Option<Vec<Handle>> {
    SELECTED_AT_THE_START.with(|s| s.borrow().clone())
}

pub fn with_selection_at_the_start<R>(selected: Option<Vec<Handle>>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Vec<Handle>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SELECTED_AT_THE_START.set(self.0.take());
        }
    }
    let _restore = Restore(SELECTED_AT_THE_START.replace(selected));
    f()
}

pub fn carried<R>(f: impl FnOnce() -> R) -> impl FnOnce() -> R {
    let (target, site) = workbench_document();
    let selected = selected_at_the_start();
    let keeping = KEEPING.with(|k| k.get());
    let host_waits = asking::host_waits_for_this_thread();
    move || {
        asking::the_host_waits_for_this_thread(host_waits);
        with_context(target, site, None, || with_selection_at_the_start(selected, || if keeping { keeping_reads(f) } else { f() }))
    }
}

#[derive(Default)]
struct Sheet {
    chosen: bool,
    away_from: Option<String>,
    back_on: Option<String>,
    drawn: bool,
    in_model_space: bool,
}

thread_local! { static SHEET: std::cell::RefCell<Option<Sheet>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static LAST_REQUEST_SENT: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) }; }

const A_PERSON_COULD_SWITCH_SHEETS: std::time::Duration = std::time::Duration::from_secs(1);

struct SheetKept(bool);

impl SheetKept {
    fn open() -> SheetKept {
        SheetKept(SHEET.with(|s| {
            let mut s = s.borrow_mut();
            let fresh = s.is_none();
            if fresh {
                *s = Some(Sheet::default());
            }
            fresh
        }))
    }
}

impl Drop for SheetKept {
    fn drop(&mut self) {
        if self.0 {
            back_to_the_sheet();
            SHEET.with(|s| s.borrow_mut().take());
        }
    }
}

pub(crate) fn back_to_the_sheet() {
    back_to_the_sheet_before_the_step_ends();
    let announced = SHEET.with(|s| {
        let mut s = s.borrow_mut();
        let state = s.as_mut()?;
        let sheet = state.back_on.take()?;
        std::mem::take(&mut state.drawn).then_some(sheet)
    });
    if let (Some(sheet), Some(t)) = (announced, target()) {
        announce_back_on(&t, &sheet);
    }
}

fn back_to_the_sheet_before_the_step_ends() {
    let away_from = SHEET.with(|s| {
        let mut s = s.borrow_mut();
        let state = s.as_mut()?;
        state.in_model_space = false;
        state.away_from.take()
    });
    let (Some(sheet), Some(t)) = (away_from, target()) else { return };
    let back = with_writes_held(|| back_from_model_space(&t, &sheet));
    SHEET.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.back_on = back.then_some(sheet);
        }
    });
}

pub(crate) fn drew_in_model_space() {
    SHEET.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.drawn = true;
        }
    });
}

fn layout_set(t: &Target, name: &str) -> Result<(), String> {
    match send_on(t, PluginRequest::TableOperation { operation: TableOperation::LayoutSetCurrent { name: name.into() } })? {
        PluginResponse::TableResult(Ok(_)) => Ok(()),
        PluginResponse::TableResult(Err(error)) => Err(error),
        other => Err(format!("LayoutSetCurrent: {other:?}")),
    }
}

fn current_layout(t: &Target) -> Result<String, String> {
    match system_variable(t, "CTAB") {
        Some(HostSettingValue::Text(name)) => Ok(name),
        _ => Err(crate::lang::tr("onbekende indeling", "unknown layout").into()),
    }
}

pub(crate) fn on_layout<R>(name: &str, write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let before = current_layout(&t)?;
    layout_set(&t, name)?;
    let saved = SHEET.replace(Some(Sheet { chosen: true, ..Default::default() }));
    let result = write();
    SHEET.set(saved);
    if let Err(e) = layout_set(&t, &before) {
        push_error(&crate::lang::tr_format!("Terug naar {before} is niet gelukt. {e}", "Could not return to {before}. {e}"));
    }
    result
}

fn back_to_sheet(t: &Target, sheet: &str, drawn: bool) {
    if back_from_model_space(t, sheet) && drawn {
        announce_back_on(t, sheet);
    }
}

fn back_from_model_space(t: &Target, sheet: &str) -> bool {
    let still_in_model_space = matches!(system_variable(t, "CTAB"), Some(HostSettingValue::Text(tab)) if tab.eq_ignore_ascii_case("Model"));
    still_in_model_space && layout_set(t, sheet).is_ok()
}

fn announce_back_on(t: &Target, sheet: &str) {
    let _ = send_on(t, PluginRequest::PushInfo(format!("[Open Infra] {}", crate::lang::tr_format!(
        "Getekend in de modelruimte; u staat weer op blad {sheet}.",
        "Drawn in model space; you are back on sheet {sheet}.",
    ))));
}

fn system_variable(t: &Target, name: &str) -> Option<HostSettingValue> {
    match send_on(t, PluginRequest::GetSystemVariable { name: name.into() }) {
        Ok(PluginResponse::SystemVariable(value)) => value,
        _ => None,
    }
}

fn sheet_in_paper_space(t: &Target) -> Option<String> {
    let Some(HostSettingValue::Text(tab)) = system_variable(t, "CTAB") else { return None };
    if tab.eq_ignore_ascii_case("Model") {
        return None;
    }
    match system_variable(t, "CVPORT") {
        Some(HostSettingValue::Number(n)) if n == 1.0 => Some(tab),
        Some(HostSettingValue::Text(n)) if n.trim() == "1" => Some(tab),
        _ => None,
    }
}

fn forget_the_sheet_after_a_pause() {
    let now = std::time::Instant::now();
    if LAST_REQUEST_SENT.replace(Some(now)).is_some_and(|sent| now - sent > A_PERSON_COULD_SWITCH_SHEETS) {
        SHEET.with(|s| {
            if let Some(state) = s.borrow_mut().as_mut() {
                state.in_model_space = false;
            }
        });
    }
}

fn into_model_space(t: &Target) -> Result<Option<String>, String> {
    forget_the_sheet_after_a_pause();
    let known = SHEET.with(|s| s.borrow().as_ref().is_some_and(|s| s.chosen || s.in_model_space));
    if known {
        return Ok(None);
    }
    let sheet = sheet_in_paper_space(t);
    if sheet.is_some() {
        layout_set(t, "Model")?;
    }
    Ok(SHEET.with(|s| match s.borrow_mut().as_mut() {
        Some(state) => {
            state.in_model_space = true;
            state.back_on = None;
            if sheet.is_some() {
                state.away_from = sheet;
            }
            None
        }
        None => sheet,
    }))
}

pub(crate) fn learn_model_space() {
    let Some(t) = target() else { return };
    forget_the_sheet_after_a_pause();
    if SHEET.with(|s| s.borrow().as_ref().is_none_or(|s| s.chosen || s.in_model_space)) {
        return;
    }
    if sheet_in_paper_space(&t).is_none() {
        SHEET.with(|s| {
            if let Some(state) = s.borrow_mut().as_mut() {
                state.in_model_space = true;
            }
        });
    }
}

pub(crate) fn known_in_model_space<R>(f: impl FnOnce() -> R) -> R {
    let _kept = SheetKept::open();
    SHEET.with(|s| {
        if let Some(state) = s.borrow_mut().as_mut() {
            state.in_model_space = true;
        }
    });
    f()
}

pub(crate) fn drawing_in_model_space() -> Result<(), String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    with_writes_held(|| into_model_space(&t)).map(drop)
}

pub fn spawn_command(f: impl FnOnce() + Send + 'static) {
    let Some(target) = target() else {
        return reply(false, crate::lang::tr("geen tekening actief", "no active drawing"));
    };
    let site = site();
    let reply = take_reply_id();
    let selected = selected_at_the_start();
    std::thread::spawn(move || with_command_context(target, site, reply, || with_selection_at_the_start(selected, f)));
}

pub struct Opener(DrawingSender);

pub fn opener(host: &mut dyn HostApi) -> Option<Opener> {
    let tab_id = host.tab_id();
    host.plugin_request_sender().map(|sender| Opener(DrawingSender::new(sender, tab_id)))
}

impl Opener {
    pub fn continue_in(self, path: &std::path::Path) -> Result<(), String> {
        let ask = |request| match self.0.request(request).map_err(|e| e.to_string())? {
            PluginResponse::Error(e) | PluginResponse::TableResult(Err(e)) => Err(e),
            answer => Ok(answer),
        };
        ask(PluginRequest::TableOperation { operation: TableOperation::DrawingOpen { path: path.to_string_lossy().into_owned(), layout: None } })?;
        let tab_id = match ask(PluginRequest::GetTabId)? {
            PluginResponse::TabId(id) => id,
            other => return Err(format!("{other:?}")),
        };
        let sender = Arc::new(DrawingSender::new(self.0.sender, tab_id));
        let mut target = Target { sender, tab_id, unit_factor: 1.0, doc_path: Some(path.to_path_buf()), writes: Writes::Replace };
        if let Ok(PluginResponse::SystemVariable(Some(units))) = send_on(&target, PluginRequest::GetSystemVariable { name: "INSUNITS".into() }) {
            target.unit_factor = unit_factor_from_variable(units).unwrap_or(target.unit_factor);
        }
        COMMAND_CONTEXT.with(|c| {
            if let Some(context) = c.borrow_mut().as_mut() {
                context.target = Some(target);
                context.site = None;
            }
        });
        Ok(())
    }
}

pub fn take_reply_id() -> Option<Reply> {
    let bound = COMMAND_CONTEXT.with(|c| c.borrow_mut().as_mut().map(|v| v.reply.take()));
    bound.unwrap_or_else(|| pending_reply().lock().unwrap().take())
}

fn model_for_point(t: &Target) -> Result<(), String> {
    if !current_layout(t)?.eq_ignore_ascii_case("Model") {
        layout_set(t, "Model").map_err(|e| crate::lang::tr_format!("Open Model om een punt aan te wijzen. {e}", "Open Model to pick a point. {e}"))?;
        push_info(crate::lang::tr("Model geopend om een punt aan te wijzen.", "Switched to Model to pick a point."));
    }
    Ok(())
}

pub fn start_interactive(host: &mut dyn HostApi, command: Box<dyn InteractiveCommand>) {
    let Some(target) = target() else { return };
    let selected = host.selection();
    if command.input_kind() == InteractiveInputKind::Point && command.modal_dialog().is_none() {
        if let Err(e) = model_for_point(&target) {
            warn(host, &e);
            return reply(false, &e);
        }
    }
    let tab = target.tab_id;
    let context = CommandContext { target: Some(target), site: site(), reply: take_reply_id(), check_project: false };
    host.start_interactive(Box::new(BoundInteractive { command, context, selected, _open: OpenCommand::on(tab) }));
}

struct BoundInteractive {
    command: Box<dyn InteractiveCommand>,
    context: CommandContext,
    selected: Vec<Handle>,
    _open: OpenCommand,
}

impl BoundInteractive {
    fn look<R>(&self, f: impl FnOnce(&dyn InteractiveCommand) -> R) -> R {
        let _step = HostStep::begin();
        f(self.command.as_ref())
    }

    fn call<R>(&mut self, f: impl FnOnce(&mut dyn InteractiveCommand) -> R) -> R {
        let _step = HostStep::begin();
        let (target, site, reply) = (self.context.target.clone(), self.context.site.clone(), self.context.reply.take());
        crate::gis::crs::Placement::for_interactive_step(|| with_context(target, site, reply, || {
            let out = with_selection_at_the_start(Some(self.selected.clone()), || f(self.command.as_mut()));
            COMMAND_CONTEXT.with(|c| {
                let mut c = c.borrow_mut();
                let active = c.as_mut().unwrap();
                self.context.site = active.site.clone();
                self.context.reply = active.reply.take();
            });
            out
        }))
    }
}

impl InteractiveCommand for BoundInteractive {
    fn prompt(&self) -> String { self.look(|c| c.prompt()) }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep { self.call(|c| c.on_point(pt)) }
    fn on_enter(&mut self) -> CommandStep { self.call(|c| c.on_enter()) }
    fn needs_object_pick(&self) -> bool { self.look(|c| c.needs_object_pick()) }
    fn on_object_pick(&mut self, h: Handle, pt: [f64; 3]) -> CommandStep { self.call(|c| c.on_object_pick(h, pt)) }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> { self.call(|c| c.on_cursor_move(pt)) }
    fn is_selection_gathering(&self) -> bool { self.look(|c| c.is_selection_gathering()) }
    fn accepts_drag_selection(&self) -> bool { self.look(|c| c.accepts_drag_selection()) }
    fn on_selection_complete(&mut self, handles: Vec<Handle>) -> CommandStep { self.call(|c| c.on_selection_complete(handles)) }
    fn selection_rejects_locked_layers(&self) -> bool { self.look(|c| c.selection_rejects_locked_layers()) }
    fn modal_dialog(&self) -> Option<ocs_plugin_api::dialog::DialogDef> { self.look(|c| c.modal_dialog()) }
    fn on_dialog_response(&mut self, response: ocs_plugin_api::dialog::DialogResponse) -> CommandStep { self.call(|c| c.on_dialog_response(response)) }
    fn take_pending_panel_updates(&mut self) -> Vec<(String, std::collections::HashMap<String, ocs_plugin_api::dialog::DialogValue>)> {
        self.call(|c| c.take_pending_panel_updates())
    }
    fn on_dialog_action(&mut self, event: ocs_plugin_api::dialog::DialogEvent) -> ocs_plugin_api::dialog::DialogActionResponse { self.call(|c| c.on_dialog_action(event)) }
    fn on_undo_step(&mut self) -> Option<CommandStep> { self.call(|c| c.on_undo_step()) }
    fn input_kind(&self) -> InteractiveInputKind { self.look(|c| c.input_kind()) }
    fn on_text_input(&mut self, text: &str) -> CommandStep { self.call(|c| c.on_text_input(text)) }
    fn on_object_pick_ref(&mut self, pick: ObjectPickRef) -> CommandStep { self.call(|c| c.on_object_pick_ref(pick)) }
    fn drafting_base(&self) -> Option<[f64; 3]> { self.look(|c| c.drafting_base()) }
}

#[derive(Default)]
struct Shared {
    target: Option<Target>,
    drawing_senders: HashMap<u64, Arc<DrawingSender>>,
    tab_views: HashMap<u64, Arc<Mutex<()>>>,
    nlcs_layers: Vec<(u64, crate::nlcs::LayerSpec)>,
    site_guards: HashMap<u64, SiteGuards>,
    layer_groups: Vec<WaitingGroup>,
    group_retries: HashSet<usize>,
    unsettled: Option<u64>,
    changed: bool,
    told_of_scale: HashSet<PathBuf>,
    told_that_the_sheet_stays: HashSet<usize>,
}

impl Shared {
    fn is_open(&self, target: &Target) -> bool {
        self.drawing_senders.get(&target.tab_id).is_some_and(|sender| {
            std::ptr::addr_eq(Arc::as_ptr(sender), Arc::as_ptr(&target.sender))
        })
    }

    fn current_site(&self) -> Option<Site> {
        self.site_guards.get(&self.target.as_ref()?.tab_id)?.site.clone()
    }

    fn scale_to_tell(&mut self, site: Option<&Site>, drawing: Option<PathBuf>) -> Option<String> {
        LISTENER.get()?;
        let notice = site?.scale_notice()?;
        drawing.is_none_or(|path| self.told_of_scale.insert(path)).then_some(notice)
    }
}

pub(crate) fn to_drawing(p: [f64; 2]) -> [f64; 2] {
    let f = target().map_or(1.0, |t| t.unit_factor);
    site().map_or_else(|| p.map(|v| v * f), |s| s.to_drawing(p, f))
}

pub(crate) fn from_drawing(p: [f64; 2]) -> [f64; 2] {
    let f = target().map_or(1.0, |t| t.unit_factor);
    site().map_or_else(|| p.map(|v| v / f), |s| s.from_drawing(p, f))
}

#[derive(Default)]
struct SiteGuards {
    site: Option<Site>,
    geodata_tried: bool,
    site_written: Arc<Mutex<bool>>,
    newest_change: Option<u64>,
}

fn site_written(tab: u64) -> Arc<Mutex<bool>> {
    shared().lock().unwrap().site_guards.entry(tab).or_default().site_written.clone()
}

fn newest_change(tab: u64) -> Option<asking::Change> {
    shared().lock().unwrap().site_guards.get(&tab)?.newest_change.map(|version| asking::Change { tab, version })
}

pub(crate) fn first_try_at_geodata(tab: u64) -> bool {
    !std::mem::replace(&mut shared().lock().unwrap().site_guards.entry(tab).or_default().geodata_tried, true)
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(Default::default)
}

const SITE_DICT: &[&str] = &["OPENINFRA"];
const SITE_RECORD: &str = "SITE";

fn stored_site(entries: Vec<XRecordEntry>) -> Option<Site> {
    entries.into_iter().find_map(|e| match e.value {
        XRecordValue::String(s) if e.code == 1 => Site::from_record(&s),
        _ => None,
    })
}

fn site_from_read(read: Result<Vec<XRecordEntry>, String>) -> Result<Option<Site>, String> {
    match read {
        Ok(entries) => stored_site(entries).map(Some).ok_or_else(|| crate::lang::tr("Ongeldige projectlocatie", "Invalid project location").into()),
        Err(e) if e == format!("XRecord {SITE_RECORD:?} does not exist")
            || e == format!("dictionary {:?} does not exist", SITE_DICT[0])
            || e == "the drawing has no named-object dictionary" => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn site_of_drawing(doc: &ocs_plugin_api::host::codec::CadDocument) -> Option<Site> {
    crate::things::journal::records_in(doc, SITE_DICT).into_iter().find(|(name, _)| name == SITE_RECORD).and_then(|(_, entries)| stored_site(entries))
}

fn in_its_folder(drawing: PathBuf) -> PathBuf {
    std::path::absolute(&drawing).unwrap_or(drawing)
}

pub fn attach(host: &mut dyn HostApi) {
    asking::the_host_waits_for_this_thread(true);
    let Some(sender) = host.plugin_request_sender() else { return };
    let tab_id = host.tab_id();
    let stored = site_from_read(host.read_xrecord(SITE_DICT, SITE_RECORD));
    let doc_path = host.document_path(tab_id).map(in_its_folder);
    while let Some((_, notification)) = host.try_recv_notification() {
        match LISTENER.get() {
            Some(now) => {
                now(&notification);
                HELD.lock().unwrap().push_back(notification);
            }
            None => handle_document_notification(&notification),
        }
    }
    let told = units_told(host, tab_id);
    let scale_notice = {
        let mut s = shared().lock().unwrap();
        let same_tab = s.target.as_ref().is_some_and(|t| t.tab_id == tab_id);
        let unit_factor = told.or_else(|| s.target.as_ref().filter(|_| same_tab).map(|t| t.unit_factor)).unwrap_or(1.0);
        let sender = s.drawing_senders.entry(tab_id).or_insert_with(|| {
            Arc::new(DrawingSender::new(sender, tab_id))
        }).clone();
        let notice = s.scale_to_tell(stored.as_ref().ok().and_then(Option::as_ref), doc_path.clone());
        s.target = Some(Target { sender, tab_id, unit_factor, doc_path, writes: Writes::Replace });
        if let Ok(site) = stored {
            s.site_guards.entry(tab_id).or_default().site = site;
        }
        notice
    };
    if let Some(notice) = scale_notice {
        host.push_info(&format!("[Open Infra] {notice}"));
    }
    crate::civiel::style_was_read(tab_id, host.read_xrecord(SITE_DICT, crate::civiel::STYLE_RECORD).ok().map(record_text));
    if told.is_some() || require_work_folder().is_err() { return; }
    let f = units_from_drawing(host, tab_id);
    if let Some(t) = shared().lock().unwrap().target.as_mut() {
        t.unit_factor = f;
    }
}

pub fn follow(host: &mut dyn HostApi, notification: &HostNotification, notice: fn(&HostNotification)) {
    let elsewhere = |tab: &u64| target().is_none_or(|t| t.tab_id != *tab);
    match notification {
        HostNotification::TabActivated { .. } => front(host),
        HostNotification::DocumentChangedDelta { tab_id, .. } if elsewhere(tab_id) => front(host),
        _ => {}
    }
    notice(notification);
    if matches!(notification, HostNotification::DocumentOpened { .. }) {
        front(host);
    }
    if matches!(notification, HostNotification::TabActivated { .. } | HostNotification::DocumentOpened { .. } | HostNotification::DocumentChangedDelta { .. } | HostNotification::DocumentTabClosed { .. }) {
        shared().lock().unwrap().changed = true;
        crate::ui::repaint();
    }
}

pub(crate) fn read_what_changed() {
    static READING: AtomicBool = AtomicBool::new(false);
    let changed = || std::mem::take(&mut shared().lock().unwrap().changed);
    if !shared().lock().unwrap().changed || READING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        while changed() {
            if let Some(t) = target() {
                read_in_front(t);
            }
        }
        READING.store(false, Ordering::Release);
        crate::ui::repaint();
    });
}

fn front(host: &mut dyn HostApi) {
    asking::the_host_waits_for_this_thread(true);
    let Some(sender) = host.plugin_request_sender() else { return };
    let tab_id = host.tab_id();
    if shared().lock().unwrap().target.as_ref().is_some_and(|t| t.tab_id == tab_id) {
        return;
    }
    let doc_path = host.document_path(tab_id).map(in_its_folder);
    let unit_factor = units_told(host, tab_id).unwrap_or(1.0);
    let mut s = shared().lock().unwrap();
    let sender = s.drawing_senders.entry(tab_id).or_insert_with(|| Arc::new(DrawingSender::new(sender, tab_id))).clone();
    s.target = Some(Target { sender, tab_id, unit_factor, doc_path, writes: Writes::Replace });
    s.unsettled = Some(tab_id);
}

pub fn settle() {
    let unsettled = || shared().lock().unwrap().unsettled.take();
    while let Some(tab) = unsettled() {
        settle_tab(tab);
    }
}

fn settle_tab(tab: u64) {
    let Some(t) = target().filter(|t| t.tab_id == tab) else { return };
    let (sender, doc_path) = (t.sender.clone(), t.doc_path.clone());
    let Some(site) = read_in_front(t) else { return };
    let notice = shared().lock().unwrap().scale_to_tell(site.as_ref(), doc_path);
    if let Some(notice) = notice {
        let _ = sender.post(PluginRequest::PushInfo(format!("[Open Infra] {notice}")));
    }
}

fn read_in_front(t: Target) -> Option<Option<Site>> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (tab, sender) = (t.tab_id, t.sender.clone());
    let before = shared().lock().unwrap().current_site();
    let (site, style, unit_factor) = with_command_context(t, None, None, || {
        let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
        let mut records = xrecords_from_host(&path, &[SITE_RECORD, crate::civiel::STYLE_RECORD]).ok()?.into_iter();
        let site = site_from_read(records.next()?);
        let style = records.next()?.ok().map(record_text);
        Some((site, style, variable("INSUNITS").and_then(unit_factor_from_variable)))
    })?;
    let mut s = shared().lock().unwrap();
    let front = s.target.as_mut().filter(|t| Arc::ptr_eq(&t.sender, &sender))?;
    front.unit_factor = unit_factor.unwrap_or(front.unit_factor);
    crate::civiel::style_was_read(tab, style);
    let current = &mut s.site_guards.entry(tab).or_default().site;
    if *current == before {
        if let Ok(site) = site { *current = site; }
    }
    Some(current.clone())
}

pub(crate) fn style_record() -> Result<Option<String>, String> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    Ok(xrecords_read(&path, &[crate::civiel::STYLE_RECORD])?.into_iter().next().map(|(_, entries)| record_text(entries)))
}

static LISTENER: OnceLock<fn(&HostNotification)> = OnceLock::new();
static HELD: Mutex<VecDeque<HostNotification>> = Mutex::new(VecDeque::new());

pub fn listen(now: fn(&HostNotification)) {
    let _ = LISTENER.set(now);
}

pub fn held() -> Option<HostNotification> {
    HELD.lock().unwrap().pop_front()
}

pub fn handle_document_notification(notification: &HostNotification) {
    crate::pointing::notice(notification);
    if let HostNotification::DocumentChangedDelta { tab_id, .. } | HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } = notification {
        forget_reads(*tab_id);
    }
    if let HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } = notification {
        drawing_closed(*tab_id);
    }
    if let HostNotification::DocumentChangedDelta { tab_id, version, .. } = notification {
        shared().lock().unwrap().site_guards.entry(*tab_id).or_default().newest_change = Some(*version);
    }
}

pub fn drawing_closed(tab_id: u64) {
    UNITS.lock().unwrap().remove(&tab_id);
    let mut state = shared().lock().unwrap();
    if let Some(sender) = state.drawing_senders.remove(&tab_id) {
        sender.closed.store(true, Ordering::Release);
        let sender: Arc<dyn PluginRequestSender> = sender;
        let mut closed = CLOSED_WHILE_WORKING.lock().unwrap();
        closed.retain(OpenedDrawing::is_open);
        closed.push(OpenedDrawing(Arc::downgrade(&sender)));
    }
    state.tab_views.retain(|_, view| Arc::strong_count(view) > 1);
    state.layer_groups.retain(|group| group.tab != tab_id);
    state.site_guards.remove(&tab_id);
    if state.target.as_ref().is_some_and(|target| target.tab_id == tab_id) {
        state.target = None;
    }
    drop(state);
    crate::civiel::style_forgotten(tab_id);
    crate::ui::send(crate::ui::UiMsg::DrawingClosed(tab_id));
}

pub(crate) fn workbench_document() -> (Option<Target>, Option<Site>) {
    if let Some(document) = COMMAND_CONTEXT.with(|ctx| {
        ctx.borrow().as_ref().map(|ctx| (ctx.target.clone(), ctx.site.clone()))
    }) {
        return document;
    }
    let state = shared().lock().unwrap();
    (state.target.clone(), state.current_site())
}

pub(crate) fn workbench_target_is_open(target: &Target) -> bool {
    shared().lock().unwrap().is_open(target)
}

#[cfg(test)]
pub(crate) fn workbench_test_target(tab_id: u64, sender: Box<dyn PluginRequestSender>) -> Target {
    let sender = Arc::new(DrawingSender::new(sender, tab_id));
    shared().lock().unwrap().drawing_senders.insert(tab_id, sender.clone());
    Target { sender, tab_id, unit_factor: 1.0, doc_path: None, writes: Writes::Replace }
}

static UNITS: Mutex<BTreeMap<u64, f64>> = Mutex::new(BTreeMap::new());

pub(crate) fn units_told(host: &mut dyn HostApi, tab_id: u64) -> Option<f64> {
    let told = host.system_variable("INSUNITS").and_then(unit_factor_from_variable);
    let mut known = UNITS.lock().unwrap();
    if let Some(f) = told {
        known.insert(tab_id, f);
    }
    known.get(&tab_id).copied()
}

fn units_from_drawing(host: &mut dyn HostApi, tab_id: u64) -> f64 {
    let recorded = || -> Option<f64> {
        host.read_xrecord(SITE_DICT, UNITS_RECORD).ok()?.into_iter().find_map(|e| match e.value {
            XRecordValue::String(s) => s.trim().parse::<f64>().ok().filter(|f| *f > 0.0),
            _ => None,
        })
    };
    let f = match view_entities(|_| false) {
        Some((_, _, size)) if size < SNAPSHOT_SAFE => unit_factor_for_insunits(host.document().header.insertion_units as i64),
        _ => recorded().unwrap_or(1.0),
    };
    UNITS.lock().unwrap().insert(tab_id, f);
    f
}

fn unit_factor_from_variable(value: ocs_plugin_api::host::HostSettingValue) -> Option<f64> {
    use ocs_plugin_api::host::HostSettingValue;
    match value {
        HostSettingValue::Number(n) if n.is_finite() => Some(unit_factor_for_insunits(n as i64)),
        HostSettingValue::Text(t) => t.trim().parse().ok().map(unit_factor_for_insunits),
        _ => None,
    }
}

const UNITS_RECORD: &str = "UNITS";

const BETWEEN_SIGNS_OF_LIFE: std::time::Duration = std::time::Duration::from_secs(1);

pub fn with_signs_of_life<R>(label: &str, work: impl FnOnce(&dyn Fn(String)) -> R) -> R {
    static SLOTS: AtomicU64 = AtomicU64::new(0);
    let slot = format!("open-infra/{}", SLOTS.fetch_add(1, Ordering::Relaxed));
    let show = move |text: Option<String>| request(PluginRequest::SetStatusText { slot: slot.clone(), text });
    let begun = std::time::Instant::now();
    let doing = Arc::new(Mutex::new(format!("{label} …")));
    let (_working, finished) = std::sync::mpsc::channel::<()>();
    let step = doing.clone();
    std::thread::spawn(carried(move || {
        let mut shown = false;
        while finished.recv_timeout(BETWEEN_SIGNS_OF_LIFE) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let now = format!("{} {} s", step.lock().unwrap_or_else(|e| e.into_inner()), begun.elapsed().as_secs());
            let _ = show(Some(now));
            shown = true;
        }
        let drawing_open = || target().as_ref().is_some_and(workbench_target_is_open);
        while shown && drawing_open() && show(None).is_err() {
            std::thread::sleep(BETWEEN_SIGNS_OF_LIFE);
        }
    }));
    work(&|step| *doing.lock().unwrap_or_else(|e| e.into_inner()) = step)
}

pub fn target() -> Option<Target> {
    if let Some(t) = COMMAND_CONTEXT.with(|c| c.borrow().as_ref().map(|v| v.target.clone())) { return t; }
    let writes = CALL_WRITES.with(|c| c.get());
    shared().lock().unwrap().target.clone().map(|t| Target { writes, ..t })
}

pub fn site() -> Option<Site> {
    if let Some(s) = COMMAND_CONTEXT.with(|c| c.borrow().as_ref().map(|v| v.site.clone())) { return s; }
    shared().lock().unwrap().current_site()
}

pub fn require_work_folder() -> Result<(), String> {
    if std::env::var("OPENAEC_BEHEERD").as_deref() != Ok("1") { return Ok(()) }
    let root = std::env::var_os("OPENAEC_MAP").map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .and_then(|p| p.canonicalize().ok())
        .ok_or(crate::lang::tr("beheerde modus zonder bestaande absolute werkmap", "managed mode without an existing absolute work folder"))?;
    let drawing = target().and_then(|t| t.doc_path).ok_or(crate::lang::tr("sla de tekening eerst op in de werkmap", "save the drawing in the work folder first"))?;
    let path = drawing.canonicalize().map_err(|_| crate::lang::tr("de tekening staat niet in de werkmap", "the drawing is not in the work folder"))?;
    let parent = drawing.parent().and_then(|p| p.canonicalize().ok()).ok_or(crate::lang::tr("de tekening staat niet in de werkmap", "the drawing is not in the work folder"))?;
    if !path.starts_with(&root) || !parent.starts_with(&root) {
        return Err(crate::lang::tr("de tekening staat niet in de werkmap", "the drawing is not in the work folder").into());
    }
    Ok(())
}

fn placed_objects() -> Result<usize, String> {
    let reader = document_reader().ok_or_else(|| crate::lang::tr("De tekening is nu niet te lezen; probeer het zo opnieuw.", "The drawing cannot be read right now; try again shortly.").to_string())?;
    let imported: HashSet<u64> = ImportRecord::all().iter().flat_map(ImportRecord::handles).map(|h| h.value()).collect();
    let ours = |bytes: &[u8]| bytes.windows(XDATA_APP.len()).any(|w| w == XDATA_APP.as_bytes());
    Ok(reader.payload().map_or(0, |p| p.entities.iter().filter(|e| imported.contains(&e.handle) || ours(e.data.as_slice())).count()))
}

fn objects_in_project_coordinates(site: &Site) -> Result<usize, String> {
    let unit = target().map_or(1.0, |t| t.unit_factor);
    let [x, y] = Site { absolute: true, ..site.clone() }.to_drawing([site.origin_e, site.origin_n], unit);
    let halfway_to_zero = x.abs().max(y.abs()) / 2.0;
    let around = [x - halfway_to_zero, y - halfway_to_zero, x + halfway_to_zero, y + halfway_to_zero];
    let touching = |area: [f64; 4]| -> Result<HashSet<Handle>, String> {
        let mut found = HashSet::new();
        visit_query(serde_json::json!({"bounds": area}), |e| {
            found.insert(e.common().handle);
            Ok(())
        })?;
        Ok(found)
    };
    let mut found = touching(around)?;
    if !found.is_empty() {
        let also_around_zero = touching([-halfway_to_zero, -halfway_to_zero, halfway_to_zero, halfway_to_zero])?;
        found.retain(|handle| !also_around_zero.contains(handle));
    }
    Ok(found.len())
}

fn keep_placed_objects_in_place(next: &Site) -> Result<Site, String> {
    let now = site();
    if now.as_ref().is_some_and(|now| now.places_like(next)) {
        return Ok(next.clone());
    }
    let becomes_relative = !next.absolute && now.as_ref().is_none_or(|now| now.absolute);
    let placed = if now.is_some() { placed_objects()? } else { 0 };
    let Some(now) = now.filter(|_| placed > 0) else {
        return match if becomes_relative { objects_in_project_coordinates(next)? } else { 0 } {
            0 => Ok(next.clone()),
            drawn => Err(crate::lang::tr_format!(
                "De tekening houdt {drawn} objecten op projectcoördinaten. Met RELATIEF zouden ze op een verkeerde plek liggen. Laat RELATIEF weg, of gebruik een nieuwe tekening.",
                "The drawing holds {drawn} objects at project coordinates. With RELATIEF they would lie in the wrong place. Leave RELATIEF out, or use a new drawing."
            )),
        };
    };
    if now.names_same_place(next) {
        return Ok(Site { origin_e: now.origin_e, origin_n: now.origin_n, ..next.clone() });
    }
    Err(if now.crs == next.crs && now.absolute {
        crate::lang::tr_format!(
            "De tekening houdt {placed} objecten die Open Infra in projectcoördinaten geplaatst heeft. Met RELATIEF zouden ze op een verkeerde plek liggen. Laat RELATIEF weg, of gebruik een nieuwe tekening.",
            "The drawing holds {placed} objects placed by Open Infra in project coordinates. With RELATIEF they would lie in the wrong place. Leave RELATIEF out, or use a new drawing."
        )
    } else if now.crs == next.crs {
        crate::lang::tr_format!(
            "De tekening houdt {placed} objecten die Open Infra geplaatst heeft vanaf het basispunt X {:.3} Y {:.3}. Met een ander basispunt zouden ze op een verkeerde plek liggen. Gebruik een nieuwe tekening voor de andere locatie.",
            "The drawing holds {placed} objects placed by Open Infra from the origin X {:.3} Y {:.3}. With another origin they would lie in the wrong place. Use a new drawing for the other location.",
            now.origin_e, now.origin_n
        )
    } else {
        crate::lang::tr_format!(
            "De tekening houdt {placed} objecten die Open Infra in {} geplaatst heeft. In {} zouden ze op een verkeerde plek liggen. Houd {} aan, of gebruik een nieuwe tekening voor {}.",
            "The drawing holds {placed} objects placed by Open Infra in {}. In {} they would lie in the wrong place. Keep {}, or use a new drawing for {}.",
            now.crs, next.crs, now.crs, next.crs
        )
    })
}

pub fn place(site: &mut Site, at: Place) -> Result<(), String> {
    let still_open = self::site().is_none() || query_page(&serde_json::json!({"limit": 1})).is_ok_and(|page| page.entities.is_empty());
    site.place(at, still_open)
}

pub fn save_site(site: &Site) -> Result<Site, String> {
    change_site(|_| Ok(site.clone()))
}

pub(crate) fn save_region(region: crate::localisation::Region) -> Result<Site, String> {
    change_site(|now| {
        let now = now.ok_or(crate::lang::tr("stel eerst de projectlocatie in", "set the project location first"))?;
        Ok(Site { region, region_chosen: true, ..now })
    })
}

fn change_site(next: impl FnOnce(Option<Site>) -> Result<Site, String>) -> Result<Site, String> {
    let unit = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let label = crate::lang::tr("Projectlocatie", "Project location");
    with_import_undo(label, || {
        let now = site_in_the_drawing()?;
        let site = keep_placed_objects_in_place(&next(now)?)?;
        let way = match self::site().filter(|before| before.crs == site.crs) {
            Some(before) => Way::out_of(before.drawing_rect(unit), site.drawing_rect(unit), unit),
            None => Ok(Way::default()),
        };
        write_site(&site)?;
        if way.as_ref().is_ok_and(Way::is_free) {
            return Ok(site);
        }
        match way.and_then(|way| way.make(label)) {
            Ok(moved) => push_info(&moved),
            Err(why) => push_error(&crate::lang::tr_format!(
                "Een profiel of hoeveelhedenstaat naast je oude gebied is blijven staan en kan onder de kaart komen: {}.",
                "A profile or bill of quantities beside your old area stayed where it was and can end up under the map: {}.",
                why.trim_end_matches('.')
            )),
        }
        Ok(site)
    })
}

pub(crate) fn require_current_project() {
    COMMAND_CONTEXT.with(|c| {
        if let Some(context) = c.borrow_mut().as_mut() {
            context.check_project = true;
        }
    });
}

fn check_project_before_writing() -> Result<(), String> {
    if !COMMAND_CONTEXT.with(|c| c.borrow().as_ref().is_some_and(|c| c.check_project)) {
        return Ok(());
    }
    let (active, location) = active_project()?;
    if !target().is_some_and(|t| t.opened() == active.opened() && t.unit_factor == active.unit_factor) || location != site() {
        return Err(crate::sources::window::changed_place().into());
    }
    Ok(())
}

pub(crate) fn in_front() -> Option<Target> {
    shared().lock().unwrap().target.clone()
}

pub(crate) fn active_project() -> Result<(Target, Option<Site>), String> {
    let absent = || crate::lang::tr("Open een tekening.", "Open a drawing.").to_owned();
    let target = shared().lock().unwrap().target.clone().ok_or_else(absent)?;
    let active = || matches!(send_on(&target, PluginRequest::GetTabId), Ok(PluginResponse::TabId(id)) if id == target.tab_id);
    if !active() { return Err(absent()); }
    let site = with_command_context(target.clone(), None, None, fresh_site)?;
    if !active() || !shared().lock().unwrap().target.as_ref().is_some_and(|t| t.opened() == target.opened()) {
        return Err(absent());
    }
    Ok((target, site))
}

fn fresh_site() -> Result<Option<Site>, String> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let mut records = xrecords_from_host(&path, &[SITE_RECORD])?;
    site_from_read(records.pop().ok_or("ReadXRecords: SITE")?)
}

fn site_in_the_drawing() -> Result<Option<Site>, String> {
    let stored = fresh_site()?;
    site_seen_by_this_command(stored.as_ref());
    Ok(stored)
}

fn site_seen_by_this_command(site: Option<&Site>) {
    COMMAND_CONTEXT.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() { c.site = site.cloned(); }
    });
}

fn write_site(site: &Site) -> Result<(), String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let another_area = self::site().is_some_and(|before| before.drawing_rect(1.0) != site.drawing_rect(1.0));
    let tab = t.tab_id;
    let written = site_written(tab);
    let mut written = written.lock().unwrap();
    let sender = t.sender.clone();
    let stored = store_site(site, t.clone());
    let geodata = stored.is_ok().then(|| {
        let ask = |req: PluginRequest| traced(trace_on().then(|| kind(&req)), || sender.request(req)).map_err(|e| e.to_string());
        let f = match ask(PluginRequest::GetSystemVariable { name: "INSUNITS".into() })? {
            PluginResponse::SystemVariable(value) => value.and_then(unit_factor_from_variable).ok_or(crate::lang::tr("INSUNITS niet beschikbaar", "INSUNITS not available"))?,
            PluginResponse::Error(e) => return Err(e),
            other => return Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
        };
        COMMAND_CONTEXT.with(|c| {
            if let Some(target) = c.borrow_mut().as_mut()
                .and_then(|ctx| ctx.target.as_mut()).filter(|target| target.tab_id == tab)
            {
                target.unit_factor = f;
            }
        });
        if let Some(current) = shared().lock().unwrap().target.as_mut().filter(|t| t.tab_id == tab) { current.unit_factor = f; }
        match ask(PluginRequest::RemoveGeoLocation)? {
            PluginResponse::GeoLocationRemoved(r) => r.map(|_| ()),
            PluginResponse::Error(e) => Err(e),
            other => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
        }?;
        match ask(PluginRequest::SetGeoLocation { location: crate::gis::geodata::location_for(site, f) })? {
            PluginResponse::GeoLocationSet(r) => r.map(|_| ()),
            PluginResponse::Error(e) => Err(e),
            other => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
        }
    });
    stored?;
    *written = true;
    if let Some(Err(e)) = geodata {
        crate::civiel::api::note("geodata_geweigerd", e.clone());
        let _ = sender.request(PluginRequest::PushError(format!(
            "[Open Infra] {} {}: {e}. {}",
            crate::lang::tr("GEODATA niet gezet voor", "GEODATA not set for"),
            site.crs,
            crate::lang::tr(
                "De projectlocatie is opgeslagen. GEODATA kon niet worden bijgewerkt; andere CAD-programma's kunnen daardoor een oude of geen locatie lezen. Kies bij een onbekend stelsel een EPSG-code.",
                "The project location is stored. GEODATA could not be updated; other CAD programs may read an old location or none. For an unknown coordinate system, choose an EPSG code."
            )
        )));
    }
    if another_area {
        let (in_the_model, on_paper) = (sheets(), crate::tekenblad::standing::in_the_drawing());
        let area = site.drawing_rect(target().map_or(t.unit_factor, |t| t.unit_factor));
        if !(in_the_model.is_empty() && on_paper.is_empty()) && no_sheet_holds(&in_the_model, area) && !on_paper.iter().any(|sheet| sheet.holds(area)) {
            push_info(crate::lang::tr(
                "Het tekenblad blijft staan waar het stond en omvat dit gebied niet. GIS_SHEET maakt een blad om dit gebied.",
                "The drawing sheet stays where it was and does not hold this area. GIS_SHEET makes one around this area.",
            ));
        }
    }
    Ok(())
}

fn store_site(site: &Site, t: Target) -> Result<(), String> {
    let json = serde_json::to_string(site).map_err(|e| e.to_string())?;
    let entries = vec![XRecordEntry::string(1, json)];
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: SITE_RECORD.into(), entries: entries.clone() };
    if !matches!(traced(trace_on().then(|| "UpdateXRecord SITE".into()), || t.sender.request(update)), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        match traced(trace_on().then(|| "CreateXRecord SITE".into()), || t.sender.request(PluginRequest::CreateXRecord { dictionary_path: path, name: SITE_RECORD.into(), entries })) {
            Ok(PluginResponse::XRecordCreateResult(Ok(_))) => Ok(()),
            Ok(PluginResponse::XRecordCreateResult(Err(e))) | Ok(PluginResponse::Error(e)) => Err(e),
            Ok(other) => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
            Err(e) => Err(e.to_string()),
        }?;
    }
    site_seen_by_this_command(Some(site));
    let mut s = shared().lock().unwrap();
    if s.is_open(&t) {
        s.site_guards.entry(t.tab_id).or_default().site = Some(site.clone());
    }
    Ok(())
}

pub fn adopt_site(site: &Site) -> Result<bool, String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    with_writes_held(|| {
        let written = site_written(t.tab_id);
        let mut written = written.lock().unwrap();
        if *written { return Ok(false); }
        let _step = UndoGroup::joining(&t, crate::lang::tr("Projectlocatie", "Project location"), newest_change(t.tab_id))?;
        store_site(site, t.clone())?;
        *written = true;
        Ok(true)
    })
}

fn trace_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("OI_BRIDGE_TRACE").is_some() || crate::gis::servers::config_dir().join("bridge-trace").exists();
        if on {
            crate::ui::allow_debugger();
        }
        on
    })
}

fn trace_line(line: &str) {
    use std::io::Write;
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = crate::gis::servers::config_dir().join("bridge-trace.log");
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
    });
    if let Some(f) = file {
        let _ = writeln!(f.lock().unwrap_or_else(|e| e.into_inner()), "{line}");
    }
}

fn traced<R>(what: Option<String>, f: impl FnOnce() -> R) -> R {
    let Some(what) = what else { return f() };
    let th = std::thread::current();
    let name = th.name().unwrap_or("?").to_string();
    let t0 = std::time::Instant::now();
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.);
    trace_line(&format!("{:.4} {name} → {what}", now()));
    let r = f();
    trace_line(&format!("{:.4} {name} ← {what} ({} ms)", now(), t0.elapsed().as_millis()));
    r
}

fn kind(req: &PluginRequest) -> String {
    let d = format!("{req:?}");
    d[..d.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(d.len())].to_string()
}

pub(crate) fn request(req: PluginRequest) -> Result<PluginResponse, String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief — klik eerst in Open CAD Studio op het GIS-tabblad", "no active drawing — first click the GIS tab in Open CAD Studio"))?;
    request_on(&t, req)
}

fn request_on(t: &Target, req: PluginRequest) -> Result<PluginResponse, String> {
    match &req {
        PluginRequest::AddEntity(_) | PluginRequest::AddEntities(_) | PluginRequest::SetDrawOrder { .. } => {
            return with_writes_held(|| {
                let left = into_model_space(t)?;
                let sent = send_on(t, req);
                let drawn = sent.as_ref().is_ok_and(added_something);
                match left {
                    Some(sheet) => back_to_sheet(t, &sheet, drawn),
                    None if drawn => drew_in_model_space(),
                    None => {}
                }
                sent
            });
        }
        PluginRequest::TableOperation { operation: TableOperation::LayoutSetCurrent { .. } } => SHEET.with(|s| {
            if let Some(state) = s.borrow_mut().as_mut() {
                state.chosen = true;
            }
        }),
        _ => {}
    }
    send_on(t, req)
}

const REQUESTS_IN_FLIGHT: usize = 64;

pub(crate) fn requests_together(requests: impl ExactSizeIterator<Item = PluginRequest> + Send) -> Result<Vec<Result<PluginResponse, String>>, String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let threads = requests.len().min(REQUESTS_IN_FLIGHT);
    let host_waits = asking::host_waits_for_this_thread();
    let queue = Mutex::new(requests.enumerate());
    let next = || queue.lock().unwrap_or_else(|e| e.into_inner()).next();
    let mut answers: Vec<(usize, Result<PluginResponse, String>)> = std::thread::scope(|s| {
        let senders: Vec<_> = (0..threads)
            .map(|_| s.spawn(|| {
                asking::the_host_waits_for_this_thread(host_waits);
                std::iter::from_fn(next).map(|(at, req)| (at, send_on(&t, req))).collect::<Vec<_>>()
            }))
            .collect();
        senders.into_iter().flat_map(|sender| sender.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    answers.sort_unstable_by_key(|(at, _)| *at);
    Ok(answers.into_iter().map(|(_, answer)| answer).collect())
}

fn send_ahead(req: PluginRequest) {
    if let Some(t) = target() {
        forget_the_sheet_after_a_pause();
        let _ = t.sender.post(req);
    }
}

fn added_something(response: &PluginResponse) -> bool {
    match response {
        PluginResponse::Handle(handle) => *handle != Handle::NULL,
        PluginResponse::Handles(handles) => handles.iter().any(|handle| *handle != Handle::NULL),
        _ => false,
    }
}

fn send_on(t: &Target, req: PluginRequest) -> Result<PluginResponse, String> {
    forget_the_sheet_after_a_pause();
    match traced(trace_on().then(|| kind(&req)), || t.sender.request(req)) {
        Ok(PluginResponse::Error(e)) => Err(e),
        Ok(r) => Ok(r),
        Err(e) => Err(e.0),
    }
}

pub fn variable(name: &str) -> Option<ocs_plugin_api::host::HostSettingValue> {
    match request(PluginRequest::GetSystemVariable { name: name.to_string() }) {
        Ok(PluginResponse::SystemVariable(value)) => value,
        _ => None,
    }
}

pub fn info(msg: &str) {
    match crate::read_back::said(msg) {
        Ok(said) => {
            push_info(&said);
            reply(true, &said);
        }
        Err(why) => error(&why),
    }
}

pub fn push_info(msg: &str) {
    let _ = request(PluginRequest::PushInfo(format!("[Open Infra] {}", crate::typed::keeping_its_spaces(msg))));
}

pub(crate) fn post_info(msg: &str) {
    if let Some(t) = target() {
        t.post_info(msg);
    }
}

pub fn tell(host: &mut dyn HostApi, msg: &str) {
    host.push_info(&crate::typed::keeping_its_spaces(msg));
}

pub fn warn(host: &mut dyn HostApi, msg: &str) {
    host.push_error(&crate::typed::keeping_its_spaces(msg));
}

pub fn error(msg: &str) {
    push_error(msg);
    reply(false, msg);
}

pub fn push_error(msg: &str) {
    let _ = request(PluginRequest::PushError(format!("[Open Infra] {}", crate::typed::keeping_its_spaces(msg))));
}

fn pending_reply() -> &'static Mutex<Option<Reply>> {
    static R: OnceLock<Mutex<Option<Reply>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

pub fn expect_reply(reply: Option<Reply>) {
    *pending_reply().lock().unwrap() = reply;
}

pub fn scripted() -> bool {
    COMMAND_CONTEXT.with(|c| c.borrow().as_ref().is_some_and(|v| v.reply.is_some())) || pending_reply().lock().unwrap().is_some()
}

pub fn reply(ok: bool, msg: &str) {
    let data = crate::civiel::api::take();
    let followed = crate::civiel::api::followed(&data);
    crate::civiel::api::warning(&data).into_iter().chain(followed.as_deref()).for_each(push_info);
    let msg = &std::iter::once(msg).chain(followed.as_deref()).collect::<Vec<_>>().join(" ");
    let bound = COMMAND_CONTEXT.with(|c| c.borrow_mut().as_mut().map(|v| v.reply.take()));
    if let Some(reply) = bound.unwrap_or_else(|| pending_reply().lock().unwrap().take()) {
        crate::civiel::api::write(&reply, ok, msg, data);
        if let Reply::Script(_) = reply {
            crate::gis::routes::questions_are_on_screen();
        }
    }
    crate::typed::put_the_question_on_screen();
    crate::memory::give_back_when_quiet();
}

pub fn split_id(cmd: &str) -> (String, Option<String>) {
    let (typed, file) = cmd.split_once(crate::civiel::api::CHOSEN_FILE).unwrap_or((cmd, ""));
    let mut id = None;
    let rest: String = typed
        .split_inclusive(char::is_whitespace)
        .filter(|w| match w.trim_end().split_once('=') {
            Some((k, v)) if k.eq_ignore_ascii_case("ID") => {
                id = crate::civiel::api::Args::parse(&format!("ID={v}")).id();
                false
            }
            _ => true,
        })
        .collect();
    let (verb, rest) = rest.trim().split_once(char::is_whitespace).unwrap_or((rest.trim(), ""));
    let line: Vec<&str> = [verb, rest.trim_start(), file.trim()].into_iter().filter(|part| !part.is_empty()).collect();
    (line.join(" "), id)
}

pub fn ensure_layer(name: &str, color: Color) {
    send_ahead(PluginRequest::AddLayer(LayerConfig { name: name.into(), color: Some(color), ..Default::default() }));
}

pub(crate) fn adopt_layer(old: &str, new: &str) -> Result<(), String> {
    let operation = TableOperation::LayerRename { from: old.into(), to: new.into() };
    match request(PluginRequest::TableOperation { operation })? {
        PluginResponse::TableResult(Ok(_)) => Ok(()),
        PluginResponse::TableResult(Err(e)) if e.contains("does not exist") || e.contains("already exists") => Ok(()),
        PluginResponse::TableResult(Err(e)) => Err(format!("{old} → {new}: {e}")),
        other => Err(format!("LayerRename: {other:?}")),
    }
}

pub const XDATA_APP: &str = "OPENINFRA";

pub fn ensure_nlcs_layer(spec: &crate::nlcs::LayerSpec) {
    let Some(tab) = target().map(|t| t.tab_id) else { return };
    {
        let mut s = shared().lock().unwrap();
        if !s.nlcs_layers.iter().any(|(t, layer)| *t == tab && layer.name == spec.name) {
            s.nlcs_layers.push((tab, spec.clone()));
        }
    }
    ensure_styled_layer(spec);
}

pub(crate) fn layer_to_add(spec: &crate::nlcs::LayerSpec) -> (Option<TableOperation>, LayerConfig) {
    if spec.object_id != 0 {
        if let Some(tab) = target().map(|t| t.tab_id) {
            let mut s = shared().lock().unwrap();
            if !s.nlcs_layers.iter().any(|(t, layer)| *t == tab && layer.name == spec.name) {
                s.nlcs_layers.push((tab, spec.clone()));
            }
        }
    }
    let linetype = linetype_create(&spec.linetype);
    let config = LayerConfig {
        name: spec.name.clone(),
        color: Some(nlcs_color(spec)),
        linetype: linetype.is_some().then(|| spec.linetype.clone()),
        lineweight: spec.lineweight.map(LineWeight::from_value),
        description: (spec.object_id != 0).then(|| format!("{}{}", crate::nlcs::DESCRIBES_AN_OBJECT, spec.object_id)),
        ..Default::default()
    };
    (linetype, config)
}

pub fn ensure_styled_layer(spec: &crate::nlcs::LayerSpec) {
    let create = linetype_create(&spec.linetype);
    let styled = create.is_some() || !(spec.linetype.is_empty() || spec.linetype.eq_ignore_ascii_case("CONTINUOUS"));
    let layer = LayerConfig {
        name: spec.name.clone(),
        color: Some(nlcs_color(spec)),
        lineweight: spec.lineweight.map(LineWeight::from_value),
        description: (spec.object_id != 0).then(|| format!("{}{}", crate::nlcs::DESCRIBES_AN_OBJECT, spec.object_id)),
        ..Default::default()
    };
    if let Some(operation) = create {
        send_ahead(PluginRequest::TableOperation { operation });
    }
    if styled {
        send_ahead(PluginRequest::AddLayer(LayerConfig { linetype: Some(spec.linetype.clone()), ..layer.clone() }));
    }
    send_ahead(PluginRequest::AddLayer(layer));
}

pub fn define_linetype(name: &str, description: &str, pattern: Vec<f64>) -> Result<bool, String> {
    let op = TableOperation::LinetypeCreate { name: name.to_string(), description: description.to_string(), pattern };
    match request(PluginRequest::TableOperation { operation: op })? {
        PluginResponse::TableResult(Ok(_)) => Ok(true),
        PluginResponse::TableResult(Err(e)) if e.contains("already exists") => Ok(false),
        PluginResponse::TableResult(Err(e)) => Err(e),
        other => Err(format!("LinetypeCreate: {other:?}")),
    }
}

pub(crate) fn change_table(operation: TableOperation) -> Result<Handle, String> {
    let used_up = if let TableOperation::BlockCreate { entities, erase_originals: true, .. } = &operation { entities.clone() } else { Vec::new() };
    match request(PluginRequest::TableOperation { operation })? {
        PluginResponse::TableResult(done) => done.inspect(|_| crate::read_back::took_out(&used_up)),
        other => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
    }
}

pub(crate) fn create_symbol(block: &str, description: String, geometry: Vec<EntityType>) -> Result<(), String> {
    let handles = add_entities_handles(&format!("Open Infra: {block}"), geometry)?;
    change_table(TableOperation::BlockCreate { name: block.into(), entities: handles, base_point: [0.0, 0.0, 0.0], erase_originals: true, description: Some(description) })?;
    change_table(TableOperation::BlockModify { name: block.into(), description: None, explodable: None, scale_uniformly: Some(true) })?;
    Ok(())
}

pub fn block_exists(name: &str) -> bool {
    let op = TableOperation::BlockModify { name: name.to_string(), description: None, explodable: None, scale_uniformly: None };
    match request(PluginRequest::TableOperation { operation: op }) {
        Ok(PluginResponse::TableResult(Err(e))) => !e.contains("does not exist"),
        Ok(PluginResponse::TableResult(Ok(_))) => true,
        _ => false,
    }
}

pub fn nlcs_color(spec: &crate::nlcs::LayerSpec) -> Color {
    match spec.true_color {
        Some((r, g, b)) => Color::Rgb { r, g, b },
        None => Color::Index(spec.color.max(1)),
    }
}

pub(crate) fn linetype_create(name: &str) -> Option<TableOperation> {
    let (pattern, description) = match crate::nlcs::linetype_pattern(name) {
        Some(pattern) => (pattern, crate::nlcs::linetype_description(name)),
        None => (crate::things::views::linetype_pattern(name)?, name.to_string()),
    };
    Some(TableOperation::LinetypeCreate { name: name.to_string(), description, pattern })
}

pub(crate) fn ensure_linetype(name: &str) -> Option<String> {
    let op = linetype_create(name)?;
    match request(PluginRequest::TableOperation { operation: op }) {
        Ok(PluginResponse::TableResult(Ok(_))) => Some(name.to_string()),
        Ok(PluginResponse::TableResult(Err(e))) if e.contains("already exists") => Some(name.to_string()),
        _ => None,
    }
}

const SNAPSHOT_SAFE: usize = 40 * 1024 * 1024;

fn document_reader() -> Option<SharedDocumentReader<DocumentViewDataV4>> {
    let t = target()?;
    {
        let tab = shared().lock().unwrap().tab_views.entry(t.tab_id).or_default().clone();
        let _guard = tab.lock().unwrap_or_else(|e| e.into_inner());
        let view = match request_on(&t, PluginRequest::OpenDocumentViewV4 { tab_id: t.tab_id }) {
            Ok(PluginResponse::DocumentViewV4 { path, .. }) => {
                SharedDocumentReader::<DocumentViewDataV4>::open(std::path::Path::new(&path)).ok()
            }
            _ => None,
        };
        let _ = request_on(&t, PluginRequest::CloseDocumentViewV4 { tab_id: t.tab_id });
        view
    }
}

pub(crate) type ViewReader = SharedDocumentReader<DocumentViewDataV4>;

pub(crate) fn view_reader() -> Option<ViewReader> {
    document_reader()
}

pub(crate) fn view_count(reader: &ViewReader) -> usize {
    reader.payload().map_or(0, |p| p.entities.len())
}

pub(crate) fn view_printed(reader: &ViewReader) -> Option<Vec<(EntityType, u64)>> {
    use crate::civiel::terrein::{TERRAIN_ID, TRIANGULATION};
    let terrain: [&[u8]; 3] = [TRIANGULATION.as_bytes(), b"driehoeken=", TERRAIN_ID.as_bytes()];
    let ours = |bytes: &[u8]| bytes.windows(OURS.len()).any(|w| w == OURS) || terrain.iter().any(|m| bytes.windows(m.len()).any(|w| w == *m));
    Some(printed_where(&reader.payload()?.entities.iter().map(|e| e.data.as_slice()).collect::<Vec<_>>(), ours))
}

const OURS: &[u8] = b"OPENINFRA_";

fn view_entities(decode: impl FnOnce(usize) -> bool) -> Option<(Vec<EntityType>, Vec<String>, usize)> {
    let reader = document_reader()?;
    let p = reader.payload()?;
    let size: usize = p.entities.iter().map(|e| e.data.len()).sum();
    if !decode(size) {
        return Some((Vec::new(), Vec::new(), size));
    }
    let layers = p.layers.iter().map(|l| l.name.as_str().to_string()).collect();
    let entities = crate::parallel::map(&p.entities, |e| entity_in(e.data.as_slice())).into_iter().flatten().collect();
    Some((entities, layers, size))
}

pub(crate) fn may_name(word: &str) -> bool {
    let names_it = |bytes: &[u8]| bytes.windows(word.len()).any(|window| window == word.as_bytes());
    document_reader().as_ref().and_then(|reader| reader.payload()).is_none_or(|payload| payload.entities.iter().any(|entity| names_it(&entity.data)))
}

pub(crate) fn elements_of_klic(ours: impl Fn(&EntityType) -> bool) -> Result<Vec<EntityType>, String> {
    elements_from(KLIC_GROUP, ours)
}

pub(crate) fn elements_from(source: &str, ours: impl Fn(&EntityType) -> bool) -> Result<Vec<EntityType>, String> {
    elements_marked(&format!("bron={source}"), ours)
}

pub(crate) fn own_elements() -> Result<Vec<EntityType>, String> {
    elements_marked(XDATA_APP, |entity| entity.common().extended_data.get_record(XDATA_APP).is_some())
}

fn elements_marked(mark: &str, ours: impl Fn(&EntityType) -> bool) -> Result<Vec<EntityType>, String> {
    let in_model = serde_json::json!({ "xdata_app": XDATA_APP, "layout": "Model" });
    let mut found: Vec<EntityType> = match document_reader().as_ref().and_then(|reader| reader.payload()) {
        Some(payload) => {
            let written: Vec<&[u8]> = payload.entities.iter().map(|entity| entity.data.as_slice()).collect();
            let marked = |bytes: &[u8]| bytes.windows(mark.len()).any(|window| window == mark.as_bytes());
            printed_where(&written, marked).into_iter().map(|(entity, _)| entity).filter(&ours).collect()
        }
        None => query(in_model)?.into_iter().filter(&ours).collect(),
    };
    if found.is_empty() {
        return Ok(found);
    }
    let model = owner_in_the_model()?;
    found.retain(|entity| Some(entity.common().owner_handle) == model);
    Ok(found)
}

fn owner_in_the_model() -> Result<Option<Handle>, String> {
    let any = query_page(&serde_json::json!({ "layout": "Model", "limit": 1 }))?;
    Ok(any.entities.first().map(|entity| entity.common().owner_handle))
}

pub(crate) fn without_record(mut elements: Vec<EntityType>) -> Result<Vec<EntityType>, String> {
    if elements.is_empty() {
        return Ok(elements);
    }
    let recorded: HashSet<Handle> = ImportRecord::all_readable()?.iter().flat_map(ImportRecord::handles).collect();
    elements.retain(|entity| !recorded.contains(&entity.common().handle));
    Ok(elements)
}

pub(crate) fn is_recorded(label: &str) -> bool {
    ImportRecord::all().iter().any(|import| import.service().is_some_and(|service| service == label))
}

pub(crate) fn print(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ u64::from(*x)).wrapping_mul(0x0100_0000_01b3))
}

pub(crate) fn print_of(e: &EntityType) -> u64 {
    if pieces::has_long_text(e) {
        let mut as_stored = e.clone();
        pieces::split_texts(&mut as_stored);
        return print(&bincode::serialize(&as_stored).unwrap_or_default());
    }
    print(&bincode::serialize(e).unwrap_or_default())
}

fn printed_where(all: &[&[u8]], wanted: impl Fn(&[u8]) -> bool + Sync) -> Vec<(EntityType, u64)> {
    crate::parallel::map(all, |bytes| wanted(bytes).then(|| Some((entity_in(bytes)?, print(bytes)))).flatten()).into_iter().flatten().collect()
}

pub(crate) fn document_of(entities: Vec<EntityType>, layers: &[String]) -> ocs_plugin_api::host::codec::CadDocument {
    use ocs_plugin_api::host::codec::{tables::Layer, CadDocument};
    let mut doc = CadDocument::new();
    for l in layers {
        let _ = doc.layers.add(Layer::new(l.as_str()));
    }
    for e in entities {
        adopt(&mut doc, e);
    }
    doc
}

pub(crate) fn adopt(doc: &mut ocs_plugin_api::host::codec::CadDocument, mut e: EntityType) {
    let owner = std::mem::replace(&mut e.common_mut().owner_handle, Handle::NULL);
    if !doc.layers.contains(&e.common().layer) {
        let _ = doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(e.common().layer.as_str()));
    }
    if let Ok(handle) = doc.add_entity(e) {
        if let Some(e) = doc.get_entity_mut(handle).filter(|_| !owner.is_null()) {
            e.common_mut().owner_handle = owner;
        }
    }
}

pub(crate) fn view_of(handles: &[Handle]) -> Option<Vec<Option<EntityType>>> {
    let reader = document_reader()?;
    let p = reader.payload()?;
    let wanted: HashSet<u64> = handles.iter().map(|h| h.value()).collect();
    let found: HashMap<u64, EntityType> = p.entities.iter().filter(|e| wanted.contains(&e.handle)).filter_map(|e| Some((e.handle, entity_in(e.data.as_slice())?))).collect();
    Some(handles.iter().map(|h| found.get(&h.value()).cloned()).collect())
}

pub fn view_list() -> Option<Vec<EntityType>> {
    view_entities(|_| true).map(|(entities, _, _)| entities)
}

pub fn view() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    let (entities, layers, _) = view_entities(|_| true)?;
    Some(document_of(entities, &layers))
}

const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 5 });

pub(crate) fn view_once_free() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    once_free(view)
}

pub(crate) fn model_once_free() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    once_free(|| {
        let (mut entities, layers, _) = view_entities(|_| true)?;
        let model = owner_in_the_model().ok()?;
        entities.retain(|entity| Some(entity.common().owner_handle) == model);
        Some(document_of(entities, &layers))
    })
}

fn once_free(read: impl Fn() -> Option<ocs_plugin_api::host::codec::CadDocument>) -> Option<ocs_plugin_api::host::codec::CadDocument> {
    let since = std::time::Instant::now();
    loop {
        let seen = read();
        if seen.is_some() || since.elapsed() > BUSY_WAIT {
            return seen;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

const SNAPSHOT_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 60 });

fn full_snapshot() -> Result<Box<ocs_plugin_api::host::Document>, String> {
    full_snapshot_within(SNAPSHOT_WAIT)
}

fn full_snapshot_within(wait: std::time::Duration) -> Result<Box<ocs_plugin_api::host::Document>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ask = carried(|| request(PluginRequest::DocumentSnapshot));
    std::thread::spawn(move || {
        let _ = tx.send(ask());
    });
    match rx.recv_timeout(wait) {
        Ok(Ok(PluginResponse::Document(doc))) => Ok(doc),
        Ok(Ok(other)) => Err(crate::lang::tr_format!("onverwacht antwoord op de tekeningopvraag: {other:?}", "unexpected answer when asking for the drawing: {other:?}")),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(crate::lang::tr(
            "Open CAD Studio stuurde de tekening niet binnen een minuut. Er is niets gewijzigd; probeer het opnieuw.",
            "Open CAD Studio did not send the drawing within a minute. Nothing was changed; try again.",
        )
        .into()),
    }
}

pub(crate) fn look_of_the_model() -> ocs_plugin_api::host::codec::entities::ViewportRenderMode {
    let active = |drawing: ocs_plugin_api::host::codec::CadDocument| drawing.vports.iter().find(|view| view.name.eq_ignore_ascii_case("*Active")).map(|view| view.render_mode);
    small_drawing().and_then(active).unwrap_or_default()
}

pub(crate) fn handles_brought_in() -> HashSet<Handle> {
    ImportRecord::all().iter().flat_map(ImportRecord::handles).collect()
}

pub fn small_drawing() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    view_entities(|_| false).filter(|(_, _, size)| *size < SNAPSHOT_SAFE)?;
    Some(drawing_in(*full_snapshot().ok()?))
}

#[allow(clippy::type_complexity)]
pub fn style_tables() -> Option<(
    ocs_plugin_api::host::codec::tables::Table<ocs_plugin_api::host::codec::tables::Layer>,
    ocs_plugin_api::host::codec::tables::Table<ocs_plugin_api::host::codec::tables::LineType>,
)> {
    snapshot().ok().map(|doc| (doc.layers, doc.line_types))
}

pub fn snapshot() -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    full_snapshot().map(|doc| drawing_in(*doc))
}

fn drawing_in(snapshot: ocs_plugin_api::host::Document) -> ocs_plugin_api::host::codec::CadDocument {
    let mut doc: ocs_plugin_api::host::codec::CadDocument = snapshot.into();
    doc.entities_mut().for_each(pieces::join_texts);
    doc
}

pub fn partial_document(handles: &[Handle], per_request: usize) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let mut all = Vec::new();
    for chunk in handles.chunks(per_request.max(1)) {
        all.extend(entities(chunk)?.into_iter().flatten());
    }
    Ok(document_of(all, &[]))
}

pub fn query(query: serde_json::Value) -> Result<Vec<EntityType>, String> {
    let mut out = Vec::new();
    visit_query(query, |e| {
        out.push(e);
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn visit_query(query: serde_json::Value, visit: impl FnMut(EntityType) -> Result<(), String>) -> Result<(), String> {
    visit_query_pages(query, 500, visit)
}

pub(crate) fn visit_query_pages(mut query: serde_json::Value, page: u64, mut visit: impl FnMut(EntityType) -> Result<(), String>) -> Result<(), String> {
    let mut offset = 0u64;
    loop {
        query["offset"] = offset.into();
        query["limit"] = page.max(1).into();
        let page = query_page(&query)?;
        for e in page.entities {
            visit(e)?;
        }
        match page.next_offset {
            Some(next) if next > offset => offset = next,
            _ => return Ok(()),
        }
    }
}

fn of_the_model_when_it_asks_for_an_area(query: &serde_json::Value) -> serde_json::Value {
    let mut query = query.clone();
    if query.get("bounds").is_some() && query.get("layout").is_none() {
        query["layout"] = "Model".into();
    }
    query
}

pub(crate) fn query_page(query: &serde_json::Value) -> Result<ocs_plugin_api::host::EntityPage, String> {
    match request(PluginRequest::QueryEntities { query: of_the_model_when_it_asks_for_an_area(query).to_string() })? {
        PluginResponse::EntityPage(page) => page,
        other => Err(crate::lang::tr_format!("onverwacht antwoord op de opvraag: {other:?}", "unexpected answer to the request: {other:?}")),
    }
}

pub fn layers_touching<T: Ord + std::hash::Hash + Clone>(area: [f64; 4], layers_of: &dyn Fn(&EntityType) -> Vec<T>) -> Result<Vec<T>, String> {
    let Some(entities) = view_list() else {
        let mut found = BTreeSet::new();
        visit_query(serde_json::json!({"bounds": area}), |e| {
            found.extend(layers_of(&e));
            Ok(())
        })?;
        return Ok(found.into_iter().collect());
    };
    let mut places: HashMap<T, Vec<Handle>> = HashMap::new();
    for e in entities.iter().filter(|e| !matches!(e, EntityType::AttributeEntity(_))) {
        for layer in layers_of(e) {
            places.entry(layer).or_default().push(e.common().handle);
        }
    }
    let (mut found, mut tries) = (Vec::new(), 4);
    while !places.is_empty() {
        let tried: HashSet<Handle> = places.values().flat_map(|handles| handles.iter().rev().take(tries)).copied().collect();
        let tried: Vec<String> = tried.iter().map(|h| format!("{:X}", h.value())).collect();
        let mut inside = HashSet::new();
        visit_query(serde_json::json!({"handles": tried, "bounds": area}), |e| {
            inside.insert(e.common().handle);
            Ok(())
        })?;
        places.retain(|layer, handles| {
            let rest = handles.split_off(handles.len().saturating_sub(tries));
            let touches = rest.iter().any(|h| inside.contains(h));
            if touches {
                found.push(layer.clone());
            }
            !touches && !handles.is_empty()
        });
        tries *= 16;
    }
    found.sort();
    Ok(found)
}

pub fn layout_spot(side: &str, size: [f64; 2], area: [f64; 4], gap: f64) -> [f64; 2] {
    let mut spot = [area[2] + gap, area[3]];
    let _ = in_step(|| {
        spot = layout_spot_held(side, size, area, gap);
        Ok(())
    });
    spot
}

fn layout_spot_held(side: &str, size: [f64; 2], area: [f64; 4], gap: f64) -> [f64; 2] {
    let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let mut cursors: Vec<(String, f64, f64)> = match request(PluginRequest::ReadXRecord { dictionary_path: path.clone(), name: "LAYOUT".into() }) {
        Ok(PluginResponse::XRecordEntries(Ok(entries))) => entries
            .into_iter()
            .filter_map(|e| match e.value {
                XRecordValue::String(s) => {
                    let mut p = s.split(' ');
                    Some((p.next()?.to_string(), p.next()?.parse().ok()?, p.next()?.parse().ok()?))
                }
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    let (x, y) = match cursors.iter().find(|c| c.0 == side) {
        Some(c) => (c.1, c.2),
        None if side == "rechts" => (area[2] + gap, area[3]),
        None => (area[0], area[1] - gap),
    };
    let (spot, next) = if side == "rechts" {
        ([x, y], (x + size[0] + gap, y))
    } else {
        ([x, y - size[1]], (x, y - size[1] - gap))
    };
    cursors.retain(|c| c.0 != side);
    cursors.push((side.to_string(), next.0, next.1));
    let entries: Vec<XRecordEntry> = cursors.iter().map(|(k, a, b)| XRecordEntry::string(1, format!("{k} {a} {b}"))).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: "LAYOUT".into(), entries: entries.clone() };
    if !matches!(request(update), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        let _ = request(PluginRequest::CreateXRecord { dictionary_path: path, name: "LAYOUT".into(), entries });
    }
    spot
}

const INDEX_RECORD: &str = "INDEX";

fn index_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub fn json_record_read(name: &str) -> Option<String> {
    json_record_asked(name).ok().filter(|text| !text.is_empty())
}

fn json_record_asked(name: &str) -> Result<String, String> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    match request(PluginRequest::ReadXRecord { dictionary_path: path, name: name.into() })? {
        PluginResponse::XRecordEntries(entries) => entries.map(record_text),
        other => Err(format!("ReadXRecord: {other:?}")),
    }
}

fn record_text(entries: Vec<XRecordEntry>) -> String {
    entries.into_iter().filter_map(|e| match e.value {
        XRecordValue::String(s) => Some(s),
        _ => None,
    }).collect()
}

pub fn json_record_write(name: &str, json: &str) -> Result<(), String> {
    in_step(|| json_record_write_held(name, json))
}

fn json_record_write_held(name: &str, json: &str) -> Result<(), String> {
    let chars: Vec<char> = json.chars().collect();
    let entries: Vec<XRecordEntry> = chars.chunks(2000).map(|c| XRecordEntry::string(1, c.iter().collect::<String>())).collect();
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: name.into(), entries: entries.clone() };
    if matches!(request(update), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        return Ok(());
    }
    match request(PluginRequest::CreateXRecord { dictionary_path: path, name: name.into(), entries })? {
        PluginResponse::XRecordCreateResult(Ok(_)) => Ok(()),
        PluginResponse::XRecordCreateResult(Err(e)) => Err(e),
        _ => Ok(()),
    }
}

pub(crate) fn xrecords_list(path: &[String]) -> Result<Vec<(String, Vec<XRecordEntry>)>, String> {
    read_through(
        |r| r.lists.get(path).cloned(),
        || match request(PluginRequest::ListXRecordsWithEntries { dictionary_path: path.to_vec() })? {
            PluginResponse::ListXRecordsWithEntriesResult(Ok(all)) => Ok(all),
            PluginResponse::ListXRecordsWithEntriesResult(Err(_)) => Ok(Vec::new()),
            other => Err(format!("ListXRecordsWithEntries: {other:?}")),
        },
        |r, all| {
            r.lists.insert(path.to_vec(), all.clone());
        },
    )
}

pub(crate) fn xrecords_read(path: &[String], names: &[&str]) -> Result<Vec<(String, Vec<XRecordEntry>)>, String> {
    let key = |name: &str| (path.to_vec(), name.to_string());
    let known: HashMap<String, Option<Vec<XRecordEntry>>> = match kept_tab() {
        Some(tab) => reads().lock().unwrap().get(&tab).map(|r| names.iter().filter_map(|n| r.records.get(&key(n)).map(|v| (n.to_string(), v.clone()))).collect()).unwrap_or_default(),
        None => HashMap::new(),
    };
    let missing: Vec<&str> = names.iter().copied().filter(|n| !known.contains_key(*n)).collect::<BTreeSet<_>>().into_iter().collect();
    let fetched = if missing.is_empty() {
        HashMap::new()
    } else {
        read_through(|_| None, || xrecords_fetch(path, &missing), |r, got: &HashMap<String, Option<Vec<XRecordEntry>>>| {
            for (name, entries) in got {
                r.records.insert(key(name), entries.clone());
            }
        })?
    };
    Ok(names.iter().filter_map(|n| known.get(*n).or_else(|| fetched.get(*n)).cloned().flatten().map(|entries| (n.to_string(), entries))).collect())
}

fn xrecords_fetch(path: &[String], names: &[&str]) -> Result<HashMap<String, Option<Vec<XRecordEntry>>>, String> {
    let each = xrecords_from_host(path, names)?;
    Ok(names.iter().zip(each).map(|(name, read)| (name.to_string(), read.ok())).collect())
}

fn xrecords_from_host(path: &[String], names: &[&str]) -> Result<Vec<Result<Vec<XRecordEntry>, String>>, String> {
    let reads = names.iter().map(|name| ocs_plugin_api::host::XRecordRead { dictionary_path: path.to_vec(), name: name.to_string() }).collect();
    match request(PluginRequest::ReadXRecords { reads })? {
        PluginResponse::ReadXRecordsResult(Ok(each)) if each.len() == names.len() => Ok(each),
        PluginResponse::ReadXRecordsResult(Err(e)) => Err(e),
        other => Err(format!("ReadXRecords: {other:?}")),
    }
}

pub(crate) fn xrecord_names(path: &[String]) -> Vec<String> {
    match request(PluginRequest::ListXRecords { dictionary_path: path.to_vec() }) {
        Ok(PluginResponse::XRecordNames(Ok(names))) => names,
        _ => Vec::new(),
    }
}

pub(crate) fn xrecords_write(path: &[String], records: Vec<(String, Vec<XRecordEntry>)>) -> Result<(), String> {
    in_step(|| {
        let updates = records.iter().map(|(name, entries)| ocs_plugin_api::host::XRecordUpdate { dictionary_path: path.to_vec(), name: name.clone(), entries: entries.clone() }).collect();
        let create: Vec<(String, Vec<XRecordEntry>)> = match request(PluginRequest::UpdateXRecords { updates })? {
            PluginResponse::UpdateXRecordsResult(Ok(each)) => records.into_iter().zip(each).filter(|(_, done)| done.is_err()).map(|(record, _)| record).collect(),
            PluginResponse::UpdateXRecordsResult(Err(e)) => return Err(e),
            other => return Err(format!("UpdateXRecords: {other:?}")),
        };
        for (name, entries) in create {
            match request(PluginRequest::CreateXRecord { dictionary_path: path.to_vec(), name, entries })? {
                PluginResponse::XRecordCreateResult(Ok(_)) => {}
                PluginResponse::XRecordCreateResult(Err(e)) => return Err(e),
                other => return Err(format!("CreateXRecord: {other:?}")),
            }
        }
        Ok(())
    })
}

pub(crate) fn xrecords_delete(path: &[String], names: &[String]) -> Result<(), String> {
    in_step(|| {
        for name in names {
            match request(PluginRequest::DeleteXRecord { dictionary_path: path.to_vec(), name: name.clone() })? {
                PluginResponse::XRecordDeleteResult(Err(e)) => return Err(e),
                _ => {}
            }
        }
        Ok(())
    })
}

pub(crate) type Put = (Vec<String>, String, Vec<XRecordEntry>);

pub(crate) fn xrecords_present(records: &[(Vec<String>, String)]) -> Result<Vec<Option<Vec<XRecordEntry>>>, String> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let reads = records.iter().map(|(path, name)| ocs_plugin_api::host::XRecordRead { dictionary_path: path.clone(), name: name.clone() }).collect();
    match request(PluginRequest::ReadXRecords { reads })? {
        PluginResponse::ReadXRecordsResult(Ok(each)) => Ok(each.into_iter().map(Result::ok).collect()),
        PluginResponse::ReadXRecordsResult(Err(e)) => Err(e),
        other => Err(format!("ReadXRecords: {other:?}")),
    }
}

pub(crate) fn xrecords_put(records: Vec<Put>) -> Result<(), String> {
    if records.is_empty() {
        return Ok(());
    }
    in_step(|| {
        let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
        for (path, name, _) in &records {
            t.sender.post(PluginRequest::CreateXRecord { dictionary_path: path.clone(), name: name.clone(), entries: Vec::new() }).map_err(|e| e.to_string())?;
        }
        let updates = records.into_iter().map(|(dictionary_path, name, entries)| ocs_plugin_api::host::XRecordUpdate { dictionary_path, name, entries }).collect();
        match request(PluginRequest::UpdateXRecords { updates })? {
            PluginResponse::UpdateXRecordsResult(Ok(each)) => each.into_iter().find_map(Result::err).map_or(Ok(()), Err),
            PluginResponse::UpdateXRecordsResult(Err(e)) => Err(e),
            other => Err(format!("UpdateXRecords: {other:?}")),
        }
    })
}

#[derive(Default)]
pub(crate) struct Burst {
    pub label: String,
    pub linetypes: Vec<TableOperation>,
    pub layers: Vec<LayerConfig>,
    pub entities: Vec<EntityType>,
    pub replaced: Vec<EntityType>,
    pub removes: Vec<Handle>,
    pub creates: Vec<Put>,
    pub updates: Vec<Put>,
    pub deletes: Vec<(Vec<String>, String)>,
}

const HOST_ENTITY_BATCH: usize = 6_000;
const HOST_XRECORD_BATCH: usize = 10_000;
const HOST_HANDLE_BATCH: usize = 1_000_000;

fn burst_posts(b: Burst) -> Vec<PluginRequest> {
    let mut posts: Vec<PluginRequest> = b.linetypes.into_iter().map(|operation| PluginRequest::TableOperation { operation }).collect();
    posts.extend(b.layers.into_iter().map(PluginRequest::AddLayer));
    posts.extend(batches(with_sizes(b.entities)).map(PluginRequest::AddEntities));
    posts.extend(batches(with_sizes(b.replaced)).map(|entities| PluginRequest::UpdateEntitiesTransaction { label: b.label.clone(), entities }));
    posts.extend(b.removes.chunks(HOST_HANDLE_BATCH).map(|handles| PluginRequest::RemoveEntities { handles: handles.to_vec() }));
    posts.extend(b.deletes.into_iter().map(|(dictionary_path, name)| PluginRequest::DeleteXRecord { dictionary_path, name }));
    posts.extend(b.creates.into_iter().map(|(dictionary_path, name, entries)| PluginRequest::CreateXRecord { dictionary_path, name, entries }));
    let mut updates: Vec<ocs_plugin_api::host::XRecordUpdate> = b.updates.into_iter().map(|(dictionary_path, name, entries)| ocs_plugin_api::host::XRecordUpdate { dictionary_path, name, entries }).collect();
    while !updates.is_empty() {
        let rest = updates.split_off(updates.len().min(HOST_XRECORD_BATCH));
        posts.push(PluginRequest::UpdateXRecords { updates: std::mem::replace(&mut updates, rest) });
    }
    posts.push(PluginRequest::SetDirty);
    posts
}

pub(crate) fn burst(b: Burst) -> Result<(), String> {
    burst_checked(b, || Ok(None))
}

pub(crate) fn burst_checked(b: Burst, take_back_unless_whole: impl FnOnce() -> Result<Option<Burst>, String>) -> Result<(), String> {
    let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let label = b.label.clone();
    let posts = burst_posts(b);
    let draws = posts.iter().any(|p| matches!(p, PluginRequest::AddEntities(_)));
    let post = |p: PluginRequest| t.sender.post(p).map_err(|e| e.0);
    with_writes_held(|| {
        let _step = UndoGroup::open(&t, &label)?;
        crate::things::unless_stopping()?;
        let left = if draws { into_model_space(&t)? } else { None };
        let written = posts.into_iter().try_for_each(post)
            .and_then(|()| take_back_unless_whole())
            .and_then(|back| back.map_or(Ok(()), |back| burst_posts(back).into_iter().try_for_each(post)));
        match left {
            Some(sheet) => back_to_sheet(&t, &sheet, true),
            None if draws => {
                drew_in_model_space();
                back_to_the_sheet();
            }
            None => {}
        }
        written
    })
}

pub fn json_record_delete(name: &str) -> Result<(), String> {
    in_step(|| json_record_delete_held(name))
}

fn json_record_delete_held(name: &str) -> Result<(), String> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    match request(PluginRequest::DeleteXRecord { dictionary_path: path, name: name.into() })? {
        PluginResponse::XRecordDeleteResult(Ok(_)) => Ok(()),
        PluginResponse::XRecordDeleteResult(Err(e)) => Err(e),
        other => Err(format!("DeleteXRecord: {other:?}")),
    }
}

pub fn index_read() -> Vec<(String, String, Vec<Handle>)> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let Ok(PluginResponse::XRecordEntries(Ok(entries))) = request(PluginRequest::ReadXRecord { dictionary_path: path, name: INDEX_RECORD.into() }) else {
        return Vec::new();
    };
    let mut out: Vec<(String, String, Vec<Handle>)> = Vec::new();
    let mut places: HashMap<(String, String), usize> = HashMap::new();
    for e in entries {
        let XRecordValue::String(s) = e.value else { continue };
        let mut parts = s.splitn(3, '\t');
        let (Some(kind), Some(key), Some(list)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let hs = list.split(' ').filter_map(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from);
        let at = *places.entry((kind.to_string(), key.to_string())).or_insert_with(|| {
            out.push((kind.to_string(), key.to_string(), Vec::new()));
            out.len() - 1
        });
        out[at].2.extend(hs);
    }
    out
}

pub fn index_add(kind: &str, key: &str, handles: &[Handle], replace: bool) {
    if handles.is_empty() {
        return;
    }
    let _ = in_step(|| {
        index_add_held(kind, key, handles, replace);
        Ok(())
    });
}

pub fn index_in_order(kind: &str, handles: &[Handle]) {
    let _ = in_step(|| {
        let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut all = index_read();
        if !all.iter().any(|(k, n, _)| k == kind && n.is_empty()) {
            all.push((kind.to_string(), String::new(), Vec::new()));
        }
        for (_, _, order) in all.iter_mut().filter(|(k, n, _)| k == kind && n.is_empty()) {
            let place: HashMap<Handle, usize> = order.iter().enumerate().map(|(at, h)| (*h, at)).collect();
            let mut at = handles.iter().find_map(|h| place.get(h)).copied().unwrap_or(order.len());
            let mut before: Vec<Vec<Handle>> = vec![Vec::new(); order.len() + 1];
            for handle in handles {
                match place.get(handle) {
                    Some(known) => at = known + 1,
                    None => before[at].push(*handle),
                }
            }
            let old = std::mem::take(order);
            for (new, known) in before.into_iter().zip(old.into_iter().map(Some).chain([None])) {
                order.extend(new.into_iter().chain(known));
            }
        }
        index_store(&all);
        Ok(())
    });
}

const INDEX_STEP: (&str, &str) = ("Objectindex", "Object index");

fn in_step<R>(write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    if IMPORT_UNDO_OPEN.get() || COMMAND_STEP.with(|s| s.borrow().is_some()) {
        with_import_undo(crate::lang::tr(INDEX_STEP.0, INDEX_STEP.1), write)
    } else {
        write()
    }
}

fn index_add_held(kind: &str, key: &str, handles: &[Handle], replace: bool) {
    let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut all = index_read();
    match all.iter_mut().find(|(k, n, _)| k == kind && n == key) {
        Some((_, _, v)) => {
            if replace {
                v.clear();
            }
            v.extend_from_slice(handles);
        }
        None => all.push((kind.to_string(), key.to_string(), handles.to_vec())),
    }
    index_store(&all);
}

pub fn index_set_many(kind: &str, keys: &[(String, Vec<Handle>)]) {
    if keys.is_empty() {
        return;
    }
    let _ = in_step(|| {
        let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut all = index_read();
        let latest: HashMap<&str, usize> = keys.iter().enumerate().map(|(i, (key, _))| (key.as_str(), i)).collect();
        all.retain(|(k, n, _)| k != kind || !latest.contains_key(n.as_str()));
        for (i, (key, handles)) in keys.iter().enumerate() {
            if latest[key.as_str()] == i && !handles.is_empty() {
                all.push((kind.to_string(), key.clone(), handles.clone()));
            }
        }
        index_store(&all);
        Ok(())
    });
}

pub(crate) fn index_forget(handles: &HashSet<Handle>) {
    if handles.is_empty() {
        return;
    }
    let _ = in_step(|| {
        let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut all = index_read();
        let before: usize = all.iter().map(|(_, _, hs)| hs.len()).sum();
        for (_, _, hs) in &mut all {
            hs.retain(|h| !handles.contains(h));
        }
        all.retain(|(_, _, hs)| !hs.is_empty());
        if all.iter().map(|(_, _, hs)| hs.len()).sum::<usize>() != before {
            index_store(&all);
        }
        Ok(())
    });
}

pub(crate) fn index_drop(kind: &str, handles: &HashSet<Handle>) {
    if handles.is_empty() {
        return;
    }
    let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut all = index_read();
    let before: usize = all.iter().map(|(_, _, hs)| hs.len()).sum();
    for (k, _, hs) in &mut all {
        if k == kind {
            hs.retain(|h| !handles.contains(h));
        }
    }
    all.retain(|(_, _, hs)| !hs.is_empty());
    if all.iter().map(|(_, _, hs)| hs.len()).sum::<usize>() != before {
        index_store(&all);
    }
}

fn index_store(all: &[(String, String, Vec<Handle>)]) {
    let mut entries = Vec::new();
    for (k, n, hs) in all {
        let mut seen = HashSet::new();
        let list: Vec<String> = hs.iter().filter(|h| seen.insert(**h)).map(|h| format!("{:X}", u64::from(*h))).collect();
        for chunk in list.chunks(200) {
            entries.push(XRecordEntry::string(1, format!("{k}\t{n}\t{}", chunk.join(" "))));
        }
    }
    if entries.is_empty() {
        entries.push(XRecordEntry::string(1, "-\t-\t".to_string()));
    }
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: INDEX_RECORD.into(), entries: entries.clone() };
    if !matches!(request(update), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        let _ = request(PluginRequest::CreateXRecord { dictionary_path: path, name: INDEX_RECORD.into(), entries });
    }
}

pub fn entities(handles: &[Handle]) -> Result<Vec<Option<EntityType>>, String> {
    let known: HashMap<Handle, Option<EntityType>> = match kept_tab() {
        Some(tab) => reads().lock().unwrap().get(&tab).map(|r| handles.iter().filter_map(|h| r.entities.get(h).map(|e| (*h, e.clone()))).collect()).unwrap_or_default(),
        None => HashMap::new(),
    };
    let missing: Vec<Handle> = handles.iter().copied().filter(|h| !known.contains_key(h)).collect();
    let fetched: HashMap<Handle, Option<EntityType>> = if missing.is_empty() {
        HashMap::new()
    } else {
        read_through(
            |_| None,
            || match request(PluginRequest::GetEntitiesBatch { handles: missing.clone() })? {
                PluginResponse::GetEntitiesBatchResult(r) => Ok(missing.iter().copied().zip(r?).collect()),
                other => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
            },
            |r, got: &HashMap<Handle, Option<EntityType>>| {
                if r.entities.len() + got.len() <= KEPT_ENTITIES {
                    r.entities.extend(got.iter().map(|(h, e)| (*h, e.clone())));
                }
            },
        )?
    };
    Ok(handles.iter().map(|h| known.get(h).or_else(|| fetched.get(h)).cloned().flatten()).collect())
}

pub fn selection() -> Result<Vec<Handle>, String> {
    let Some(selected) = selected_at_the_start() else { return selection_now() };
    if selected.is_empty() {
        return Ok(selected);
    }
    for some in selected.chunks(500) {
        if entities(some)?.iter().any(Option::is_some) {
            return Ok(selected);
        }
    }
    Err(crate::lang::tr("wat je geselecteerd had, staat niet meer in de tekening: selecteer het opnieuw", "what you had selected is no longer in the drawing: select it again").into())
}

pub fn selection_now() -> Result<Vec<Handle>, String> {
    match request(PluginRequest::GetSelection)? {
        PluginResponse::Selection(h) => Ok(h),
        other => Err(crate::lang::tr_format!("onverwacht antwoord op de selectie: {other:?}", "unexpected answer to the selection: {other:?}")),
    }
}

pub fn select(handles: &[Handle]) -> Result<(), String> {
    request(PluginRequest::SetSelection { handles: handles.to_vec() }).map(|_| ())?;
    if selected_at_the_start().is_some() {
        SELECTED_AT_THE_START.set(Some(handles.to_vec()));
    }
    Ok(())
}

pub fn restyle_layer(name: &str, pen: &crate::nlcs::Pen) -> Result<(), String> {
    let linetype = pen.linetype.as_ref().map(|linetype| ensure_linetype(linetype).unwrap_or_else(|| "Continuous".into()));
    let config = LayerConfig {
        name: name.into(),
        color: pen.color.map(|color| Color::Index(color.max(1))),
        lineweight: pen.lineweight.map(LineWeight::from_value),
        linetype,
        ..Default::default()
    };
    request(PluginRequest::ModifyLayer(config)).map(|_| ())
}

pub fn remove_entities(label: &str, handles: &[Handle]) -> Result<usize, String> {
    remove_entities_as(label, handles, true)
}

pub(crate) fn follow_views(update: Vec<EntityType>, add: Vec<EntityType>, remove: &[Handle]) -> Result<Vec<Handle>, String> {
    let restore: Vec<_> = add.iter().map(|e| e.common().handle).filter(|h| !h.is_null()).collect();
    if restore.iter().collect::<HashSet<_>>().len() != restore.len() {
        return Err(crate::lang::tr("dubbele weergave", "duplicate view").into());
    }
    for handles in restore.chunks(10_000) {
        let present = entities(handles)?;
        if present.len() != handles.len() || present.iter().any(Option::is_some) {
            return Err(crate::lang::tr("de tekening veranderde tijdens het tekenen van de weergaven", "the drawing changed while the views were drawn").into());
        }
    }
    let updating = carried(move || entity_batches(update, |batch| {
        let n = batch.len();
        match request(PluginRequest::UpdateEntities(batch))? {
            PluginResponse::Bools(done) if done.len() == n && done.iter().all(|applied| *applied) => Ok(()),
            _ => Err(crate::lang::tr("OCS kon niet alle weergaven bijwerken.", "OCS could not update all views.").into()),
        }
    }));
    let removing = carried(|| remove_view_parts(remove));
    let mut added = Vec::new();
    let adding = || entity_batches(add, |batch| {
        let restore: Vec<_> = batch.iter().map(|e| e.common().handle).filter(|h| !h.is_null()).collect();
        if !restore.is_empty() && entities(&restore)?.iter().any(Option::is_some) {
            return Err(crate::lang::tr("de tekening veranderde tijdens het tekenen van de weergaven", "the drawing changed while the views were drawn").into());
        }
        added.extend(confirmed_entities(send_entities(batch)?)?);
        Ok(())
    });
    let broken = || Err(crate::lang::tr("het bijwerken van de weergaven brak af", "updating the views broke off").to_string());
    std::thread::scope(|s| {
        let (updated, removed) = (s.spawn(updating), s.spawn(removing));
        let made = adding();
        updated.join().unwrap_or_else(|_| broken()).and(removed.join().unwrap_or_else(|_| broken())).and(made)
    })?;
    target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.sender.post(PluginRequest::SetDirty).map_err(|e| e.0)?;
    Ok(added)
}

fn remove_view_parts(remove: &[Handle]) -> Result<(), String> {
    for handles in remove.chunks(10_000) {
        if remove_each(handles).len() != handles.len() {
            return Err(crate::lang::tr("OCS kon niet alle oude weergaven verwijderen.", "OCS could not remove all previous views.").into());
        }
    }
    Ok(())
}

pub(crate) fn set_draw_order(handles: Vec<Handle>, placement: ocs_plugin_api::host::DrawOrderPlacement) -> Result<(), String> {
    match request(PluginRequest::SetDrawOrder { handles, placement })? {
        PluginResponse::SetDrawOrderResult(placed) => placed,
        other => Err(format!("SetDrawOrder: {other:?}")),
    }
}

pub(crate) fn replace_view_parts(label: &str, remove: &[Handle], add: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    if remove.is_empty() && add.is_empty() {
        return Ok(Vec::new());
    }
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        let result = remove_view_parts(remove).and_then(|_| layers.add_batches(add, Some(label)));
        if !remove.is_empty() || result.is_ok() {
            let _ = request(PluginRequest::SetDirty);
        }
        result
    })
}

pub(crate) fn remove_views(label: &str, handles: &[Handle]) -> Result<(), String> {
    if remove_entities_as(label, handles, false)? == handles.len() {
        return Ok(());
    }
    Err(crate::lang::tr("OCS kon niet alle oude weergaven verwijderen.", "OCS could not remove all previous views.").into())
}

fn remove_entities_as(label: &str, handles: &[Handle], retire: bool) -> Result<usize, String> {
    remove_listed(label, handles, retire).map(|removed| removed.len())
}

fn remove_listed(label: &str, handles: &[Handle], retire: bool) -> Result<Vec<Handle>, String> {
    if handles.is_empty() {
        return Ok(Vec::new());
    }
    with_import_undo(label, || {
        let retiring = crate::identity::Retiring::read(if retire { handles } else { &[] });
        let removed = remove_each(handles);
        retiring.done(removed.iter().copied());
        note_unsaved_changes();
        Ok(removed)
    })
}

pub fn update_entities(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    if entities.is_empty() {
        return Ok(0);
    }
    with_import_undo(label, || {
        let n = send_update(label, entities)?;
        note_unsaved_changes();
        Ok(n)
    })
}

fn send_update(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    let n = entities.len();
    match request(PluginRequest::UpdateEntitiesTransaction { label: label.into(), entities })? {
        PluginResponse::EntityTransactionResult(Ok(())) => Ok(n),
        PluginResponse::EntityTransactionResult(Err(e)) => Err(e),
        other => Err(crate::lang::tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
    }
}

pub fn nlcs_layers() -> Vec<crate::nlcs::LayerSpec> {
    let Some(tab) = target().map(|t| t.tab_id) else { return Vec::new() };
    shared().lock().unwrap().nlcs_layers.iter().filter(|(t, _)| *t == tab).map(|(_, s)| s.clone()).collect()
}

thread_local! {
    static CREDITS_DUE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    static CREDITED_WRITES: std::cell::RefCell<Vec<CreditedWrite>> = const { std::cell::RefCell::new(Vec::new()) };
    static STEP_DREW: std::cell::RefCell<HashSet<Handle>> = std::cell::RefCell::new(HashSet::new());
    static STEP_REMOVED_WHAT_STOOD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct CreditedWrite {
    credits: Vec<String>,
    drawn: HashSet<Handle>,
    held_by_import: bool,
}

fn each_drawn_set(mut change: impl FnMut(&mut HashSet<Handle>)) {
    STEP_DREW.with(|step| change(&mut step.borrow_mut()));
    CREDITED_WRITES.with(|writes| writes.borrow_mut().iter_mut().for_each(|write| change(&mut write.drawn)));
}

fn start_step_tally() {
    STEP_DREW.take();
    STEP_BACKDROP.take();
    STEP_REMOVED_WHAT_STOOD.set(false);
}

fn drew(handles: &[Handle]) {
    crate::read_back::stands(handles);
    each_drawn_set(|drawn| drawn.extend(handles.iter().filter(|handle| !handle.is_null())));
}

fn took_back(handles: &[Handle]) {
    each_drawn_set(|drawn| handles.iter().for_each(|handle| {
        drawn.remove(handle);
    }));
    STEP_BACKDROP.with(|backdrop| backdrop.borrow_mut().forget(handles));
    step_imports(|imports| imports.take_back(handles));
    crate::identity::taken_back(handles);
}

const CREDITS_RECORD: &str = "CREDITS";

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct OtherCredits {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    noted: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_behind: Vec<LeftBehind>,
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct LeftBehind {
    credits: Vec<String>,
    handles: String,
}

impl LeftBehind {
    fn holds_a_folder(&self) -> bool {
        self.credits.iter().any(|credit| names_a_folder(credit))
    }

    fn drop_folders(&mut self) {
        self.credits = by_file(&self.credits);
    }
}

fn by_file(credits: &[String]) -> Vec<String> {
    let mut named = Vec::new();
    add_credits(&mut named, credits.iter().map(|credit| without_folder(credit).to_owned()));
    named
}

impl OtherCredits {
    fn read() -> Self {
        json_record_read(CREDITS_RECORD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
    }

    fn write(&self) -> Result<(), String> {
        json_record_write(CREDITS_RECORD, &serde_json::to_string(self).map_err(|e| e.to_string())?)
    }

    fn holds_a_folder(&self) -> bool {
        self.noted.iter().any(|credit| names_a_folder(credit)) || self.left_behind.iter().any(LeftBehind::holds_a_folder)
    }

    fn change(edit: impl FnOnce(&mut Self)) {
        let before = Self::read();
        let mut after = before.clone();
        edit(&mut after);
        if after == before {
            return;
        }
        if let Err(error) = after.write() {
            push_info(&format!("{} {error}", crate::lang::tr(
                "Open Infra kon de bronvermelding niet vastleggen; vul haar zelf in op het tekenblad:",
                "Open Infra could not record the source credit; add it to the drawing sheet yourself:",
            )));
        }
    }

    fn still_due(self) -> Vec<String> {
        let mut credits = self.noted;
        for left in self.left_behind {
            let elements: Vec<(Handle, usize)> = handles_of(&left.handles).into_iter().map(|handle| (handle, UNKNOWN_SIZE)).collect();
            if entities_bounded(&elements).map_or(true, |found| found.iter().any(Option::is_some)) {
                add_credits(&mut credits, left.credits);
            }
        }
        credits
    }
}

fn add_credits(credits: &mut Vec<String>, more: impl IntoIterator<Item = String>) {
    for credit in more {
        if !credits.contains(&credit) {
            credits.push(credit);
        }
    }
}

pub(crate) fn credited<R>(label: &str, credits: impl IntoIterator<Item = String>, write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    with_import_undo(label, || crediting(credits, write))
}

fn crediting<R>(credits: impl IntoIterator<Item = String>, write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            CREDITED_WRITES.with(|writes| writes.borrow_mut().pop());
        }
    }
    CREDITED_WRITES.with(|writes| writes.borrow_mut().push(CreditedWrite { credits: credits.into_iter().collect(), drawn: HashSet::new(), held_by_import: false }));
    let _open = Open;
    let result = write();
    CREDITED_WRITES.with(|writes| {
        if let Some(write) = writes.borrow().last().filter(|write| !write.held_by_import && (result.is_ok() || !write.drawn.is_empty())) {
            let of_an_import: Vec<String> = if write.drawn.is_empty() { ImportRecord::all().into_iter().flat_map(|import| import.credits).collect() } else { Vec::new() };
            CREDITS_DUE.with(|due| add_credits(&mut due.borrow_mut(), write.credits.iter().filter(|credit| !of_an_import.contains(credit)).cloned()));
        }
    });
    result
}

pub fn note_source(source: &str) {
    CREDITS_DUE.with(|due| add_credits(&mut due.borrow_mut(), [source.to_owned()]));
    if COMMAND_CONTEXT.with(|c| c.borrow().is_none()) {
        record_credits_without_a_step();
    }
}

fn record_credits_without_a_step() {
    if IMPORT_UNDO_OPEN.get() || COMMAND_STEP.with(|step| step.borrow().is_some()) {
        return;
    }
    let due = CREDITS_DUE.take();
    if due.is_empty() {
        return;
    }
    let recorded = with_import_undo(crate::lang::tr("Bronvermelding", "Source credit"), || {
        CREDITS_DUE.set(due);
        Ok(())
    });
    if let Err(error) = recorded {
        push_info(&error);
    }
}

pub fn sources_in_sight(hidden: &dyn Fn(&str) -> bool) -> Vec<String> {
    let mut credits = Vec::new();
    let in_sight = |import: &ImportRecord| import.layers.is_empty() || !import.layers.keys().all(|layer| hidden(layer));
    add_credits(&mut credits, ImportRecord::all().into_iter().filter(in_sight).flat_map(ImportRecord::sources));
    add_credits(&mut credits, OtherCredits::read().still_due());
    STEP_IMPORTS.with(|step| {
        let step = step.borrow();
        let open = step.iter().flat_map(|step| step.sources.values()).filter(|write| !write.drawn.is_empty());
        add_credits(&mut credits, open.flat_map(|write| write.credits.iter().cloned()));
    });
    CREDITS_DUE.with(|due| add_credits(&mut credits, due.borrow().iter().cloned()));
    if let Err(e) = crate::survey::append_credits(&mut credits, |layer| !hidden(layer)) {
        push_info(&format!("{} · {e}", crate::lang::tr("Controleer de bronvermelding van de meetpunten", "Check the survey credits")));
    }
    by_file(&credits)
}

pub fn object_data<'a>(pairs: impl IntoIterator<Item = (&'a str, String)>) -> ExtendedDataRecord {
    object_data_of(XDATA_APP, pairs)
}

pub(crate) fn whole_object_data<'a>(pairs: impl IntoIterator<Item = (&'a str, String)>) -> Result<ExtendedDataRecord, String> {
    let (record, unstorable) = every_text(XDATA_APP, pairs);
    let bytes = object_data_bytes(&record) + unstorable.iter().map(|text| 2 * text.encode_utf16().count()).sum::<usize>();
    if unstorable.is_empty() && bytes <= ROOM_FOR_TEXTS { Ok(record) } else { Err(pieces::too_much(bytes, ROOM_FOR_TEXTS)) }
}

pub(crate) fn object_data_of<'a>(app: &str, pairs: impl IntoIterator<Item = (&'a str, String)>) -> ExtendedDataRecord {
    let (mut record, unstorable) = every_text(app, pairs);
    texts_left_out().extend(unstorable.iter().map(|text| key_of(text)));
    leave_out_what_does_not_fit(&mut record);
    record
}

fn key_of(text: &str) -> String {
    text.split_once('=').map_or(text, |(key, _)| key).to_owned()
}

fn every_text<'a>(app: &str, pairs: impl IntoIterator<Item = (&'a str, String)>) -> (ExtendedDataRecord, Vec<String>) {
    let mut r = ExtendedDataRecord::new(app);
    let mut unstorable = Vec::new();
    for (k, v) in pairs {
        let v = v.replace(['\n', '\r'], " ");
        if v.trim().is_empty() {
            continue;
        }
        let text = format!("{k}={}", v.trim());
        if pieces::can_be_stored(&text) {
            r.add_value(XDataValue::String(text));
        } else {
            unstorable.push(text);
        }
    }
    (r, unstorable)
}

const ROOM_FOR_WHAT_IS_ADDED_LATER: usize = 2_000;
const ROOM_FOR_TEXTS: usize = OBJECT_DATA_MAX_BYTES - ROOM_FOR_WHAT_IS_ADDED_LATER;

fn leave_out_what_does_not_fit(r: &mut ExtendedDataRecord) {
    while object_data_bytes(r) > ROOM_FOR_TEXTS {
        let length = |value: &XDataValue| if let XDataValue::String(text) = value { text.len() } else { 0 };
        let Some(longest) = (0..r.values.len()).max_by_key(|i| length(&r.values[*i])) else { return };
        if let XDataValue::String(text) = r.values.remove(longest) {
            texts_left_out().push(key_of(&text));
        }
    }
}

fn texts_left_out() -> std::sync::MutexGuard<'static, Vec<String>> {
    static LEFT_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());
    LEFT_OUT.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn told_of_texts_left_out() -> Option<String> {
    let mut left_out: Vec<String> = std::mem::take(&mut *texts_left_out());
    let times = left_out.len();
    left_out.sort();
    left_out.dedup();
    (times > 0).then(|| crate::lang::tr_format!(
        "{times} tekst(en) passen niet in de gegevens van hun object en zijn niet in de tekening gezet: {}.",
        "{times} text(s) do not fit in the data of their object and were not put in the drawing: {}.",
        left_out.join(", ")
    ))
}

pub(crate) const OBJECT_DATA_MAX_BYTES: usize = pieces::RECORD_BYTES;

pub(crate) fn object_data_bytes(record: &ExtendedDataRecord) -> usize {
    pieces::stored_bytes(record)
}

pub fn register_object_data(handle: Handle, record: ExtendedDataRecord) {
    let _ = in_step(|| request(PluginRequest::WriteRecord { handle, record }));
}

const BATCH_BYTES: usize = 12 * 1024 * 1024;

#[cfg(not(test))]
fn batch_bytes() -> usize {
    BATCH_BYTES
}

#[cfg(test)]
thread_local! {
    static BATCH_BYTES_IN_TEST: std::cell::Cell<usize> = const { std::cell::Cell::new(BATCH_BYTES) };
}

#[cfg(test)]
fn batch_bytes() -> usize {
    BATCH_BYTES_IN_TEST.get()
}

pub(crate) fn with_import_undo<R>(label: &str, write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    if IMPORT_UNDO_OPEN.get() {
        return write();
    }
    if COMMAND_CONTEXT.with(|c| c.borrow().is_none()) {
        let t = target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
        return with_command_context(t, site(), None, || with_import_undo(label, write));
    }
    if let Some(step) = COMMAND_STEP.with(|s| s.borrow().clone()) {
        open_command_step(&step)?;
        let result = write();
        forget_credits_of_nothing(&result);
        return result;
    }
    with_writes_held(|| {
        begin_layer_undo(label)?;
        start_step_tally();
        IMPORT_UNDO_OPEN.set(true);
        let _close = CloseUndo;
        STEP_IMPORTS.set(Some(StepImports::default()));
        let result = write();
        forget_credits_of_nothing(&result);
        let closed = finish_step();
        result.and_then(|value| closed.map(|()| value))
    })
}

struct CloseUndo;

impl Drop for CloseUndo {
    fn drop(&mut self) {
        STEP_IMPORTS.take();
        if IMPORT_UNDO_OPEN.replace(false) {
            let _ = request(PluginRequest::EndUndoGroup);
        }
    }
}

fn forget_credits_of_nothing<R>(result: &Result<R, String>) {
    if result.is_err() && STEP_DREW.with(|drawn| drawn.borrow().is_empty()) {
        CREDITS_DUE.take();
    }
}

fn note_unsaved_changes() {
    send_ahead(PluginRequest::SetDirty);
}

fn finish_step() -> Result<(), String> {
    SHEET.with(|s| {
        if s.borrow().as_ref().is_some_and(|sheet| sheet.chosen) {
            s.replace(Some(Sheet::default()));
        }
    });
    if let Some(imports) = STEP_IMPORTS.take() {
        imports.finish();
    }
    if IMPORTED.take() {
        crate::quantity_table::follow();
        crate::by_property::follow();
    }
    let due = CREDITS_DUE.take();
    if !due.is_empty() {
        OtherCredits::change(|other| add_credits(&mut other.noted, due));
    }
    flush_layer_groups(false);
    lay_the_backdrop();
    back_to_the_sheet_before_the_step_ends();
    let closed = request(PluginRequest::EndUndoGroup).and_then(|response| match response {
        PluginResponse::Ok => Ok(()),
        other => Err(format!("EndUndoGroup: {other:?}")),
    });
    IMPORT_UNDO_OPEN.set(false);
    closed
}

thread_local! {
    static DRAWN: std::cell::RefCell<Option<Vec<Handle>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn collect_drawn<R>(f: impl FnOnce() -> R) -> (R, Vec<Handle>) {
    struct Restore(Option<Option<Vec<Handle>>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let outer = self.0.take().flatten();
            DRAWN.with(|d| {
                let mine = d.replace(outer);
                if let (Some(outer), Some(mine)) = (d.borrow_mut().as_mut(), mine) {
                    outer.extend(mine);
                }
            });
        }
    }
    let restore = Restore(Some(DRAWN.with(|d| d.replace(Some(Vec::new())))));
    let r = f();
    let drawn = DRAWN.with(|d| d.borrow().clone().unwrap_or_default());
    drop(restore);
    (r, drawn)
}

thread_local! {
    static COMMAND_STEP: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static STEP_LOCK: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn open_step(label: &str) -> Result<(), String> {
    with_import_undo(label, || Ok(()))
}

pub fn as_one_step<R>(label: &str, f: impl FnOnce() -> R) -> R {
    if COMMAND_STEP.with(|s| s.borrow().is_some()) || IMPORT_UNDO_OPEN.get() {
        return f();
    }
    struct End;
    impl Drop for End {
        fn drop(&mut self) {
            COMMAND_STEP.take();
            close_command_step();
            CREDITS_DUE.take();
        }
    }
    COMMAND_STEP.set(Some(label.to_owned()));
    let _end = End;
    f()
}

fn open_command_step(label: &str) -> Result<(), String> {
    if !WRITES_HELD.get() {
        STEP_LOCK.set(Some(WRITING.lock().unwrap_or_else(|e| e.into_inner())));
        WRITES_HELD.set(true);
    }
    if let Err(e) = begin_layer_undo(label) {
        release_step_lock();
        return Err(e);
    }
    IMPORT_UNDO_OPEN.set(true);
    start_step_tally();
    STEP_IMPORTS.set(Some(StepImports::default()));
    Ok(())
}

fn close_command_step() {
    if IMPORT_UNDO_OPEN.get() {
        let _close = CloseUndo;
        let _ = finish_step();
    }
    release_step_lock();
}

fn release_step_lock() {
    if STEP_LOCK.take().is_some() {
        WRITES_HELD.set(false);
    }
}

pub(crate) fn with_writes_held<R>(f: impl FnOnce() -> R) -> R {
    if WRITES_HELD.get() {
        return f();
    }
    struct Release(Option<std::sync::MutexGuard<'static, ()>>);
    impl Drop for Release {
        fn drop(&mut self) {
            if IMPORT_UNDO_OPEN.get() && COMMAND_STEP.with(|s| s.borrow().is_some()) && STEP_LOCK.with(|l| l.borrow().is_none()) {
                STEP_LOCK.set(self.0.take());
                return;
            }
            WRITES_HELD.set(false);
        }
    }
    let _release = Release(Some(WRITING.lock().unwrap_or_else(|e| e.into_inner())));
    WRITES_HELD.set(true);
    f()
}

pub(crate) struct WritesHeld(Option<std::sync::MutexGuard<'static, ()>>);

impl Drop for WritesHeld {
    fn drop(&mut self) {
        if self.0.take().is_some() {
            WRITES_HELD.set(false);
        }
    }
}

pub(crate) fn hold_writes() -> WritesHeld {
    if WRITES_HELD.get() {
        return WritesHeld(None);
    }
    let held = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    if COMMAND_STEP.with(|s| s.borrow().is_some()) {
        STEP_LOCK.set(Some(held));
        WRITES_HELD.set(true);
        return WritesHeld(None);
    }
    WRITES_HELD.set(true);
    WritesHeld(Some(held))
}

fn sent_size(entity: &EntityType) -> usize {
    bincode::serialized_size(entity).map_or(UNKNOWN_SIZE, |size| size as usize)
}

pub fn add_entities(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    if entities.is_empty() {
        return Ok(0);
    }
    Ok(add_entities_handles(label, entities)?.len())
}

static WRITING: Mutex<()> = Mutex::new(());

pub fn add_entities_handles(label: &str, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    if entities.is_empty() {
        return Ok(Vec::new());
    }
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.write_entities_inner(entities, Some(label))
    })
}

fn on_a_locked_layer(refused: &str) -> bool {
    refused.ends_with("is on a locked layer")
}

pub(crate) fn update_drawn(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        let refused = match update_entities(label, entities.clone()) {
            Err(refused) if on_a_locked_layer(&refused) => refused,
            answered => return answered,
        };
        layers.unlock(entities.iter().map(|e| e.common().layer.clone()))?;
        if !layers.kept_locked.is_empty() {
            return Err(layers.locked_by_hand());
        }
        if layers.relock.is_empty() {
            return Err(refused);
        }
        update_entities(label, entities)
    })
}

enum Probe {
    Locked,
    Open,
    Unsure,
}

fn probe(witnesses: &[EntityType]) -> Result<Probe, String> {
    let Some(mut nowhere) = witnesses.first().cloned() else { return Ok(Probe::Open) };
    nowhere.common_mut().handle = Handle::NULL;
    let asked = witnesses.iter().cloned().chain([nowhere]).collect();
    match request(PluginRequest::UpdateEntitiesTransaction { label: "Open Infra".into(), entities: asked })? {
        PluginResponse::EntityTransactionResult(Err(refused)) if on_a_locked_layer(&refused) => Ok(Probe::Locked),
        PluginResponse::EntityTransactionResult(Err(refused)) if refused.starts_with("null or duplicate entity handle") => Ok(Probe::Open),
        PluginResponse::EntityTransactionResult(_) => Ok(Probe::Unsure),
        other => Err(format!("UpdateEntitiesTransaction: {other:?}")),
    }
}

pub(crate) fn witness_of(layer: &str) -> Result<Option<EntityType>, String> {
    if !layer_exists(layer) {
        return Ok(None);
    }
    Ok(query_page(&serde_json::json!({"layer": layer, "limit": 1}))?.entities.into_iter().find(|e| !matches!(e, EntityType::AttributeEntity(_))))
}

#[derive(Default)]
pub(crate) struct Probed {
    pub(crate) locked: Vec<EntityType>,
    pub(crate) unsure: Vec<String>,
}

pub(crate) fn hand_locked<'a>(there: impl IntoIterator<Item = &'a EntityType>) -> Result<Probed, String> {
    let mut on: BTreeMap<String, EntityType> = BTreeMap::new();
    for e in there.into_iter().filter(|e| !e.common().handle.is_null() && !matches!(e, EntityType::AttributeEntity(_))) {
        on.entry(normalize_name(&e.common().layer)).or_insert_with(|| e.clone());
    }
    let witnesses: Vec<EntityType> = on.into_values().collect();
    let mut probed = Probed::default();
    if matches!(probe(&witnesses)?, Probe::Open) {
        return Ok(probed);
    }
    let ours = locked_by_imports();
    for e in witnesses.into_iter().filter(|e| !ours.contains(&normalize_name(&e.common().layer))) {
        match probe(std::slice::from_ref(&e))? {
            Probe::Locked => probed.locked.push(e),
            Probe::Unsure => probed.unsure.push(e.common().layer.clone()),
            Probe::Open => {}
        }
    }
    Ok(probed)
}

pub(crate) fn layer_names(witnesses: &[EntityType]) -> String {
    witnesses.iter().map(|e| e.common().layer.as_str()).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ")
}

pub(crate) fn unlock_and_repeat(names: &str) -> String {
    crate::lang::tr_format!(
        "Laag {} is vergrendeld: ontgrendel hem en geef het commando opnieuw.",
        "Layer {} is locked: unlock it and give the command again.",
        names
    )
}

pub(crate) fn refuse_locked(label: &str, layers: &[String]) -> Result<(), String> {
    let locked = locked_by_hand(label, layers)?;
    if locked.is_empty() { Ok(()) } else { Err(unlock_and_repeat(&locked.join(", "))) }
}

pub(crate) fn locked_by_hand(label: &str, layers: &[String]) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let existing: Vec<String> = layers.iter().filter(|l| seen.insert(normalize_name(l))).filter(|l| layer_exists(l)).cloned().collect();
    if existing.is_empty() {
        return Ok(Vec::new());
    }
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.unlock(existing)?;
        Ok(layers.kept_locked.values().cloned().collect())
    })
}

pub(crate) fn remove_drawn(label: &str, entities: &[(Handle, String)]) -> Result<Vec<Handle>, String> {
    remove_drawn_as(label, entities, true, Locks::Imported)
}

pub(crate) fn remove_imported(label: &str, entities: &[(Handle, String)]) -> Result<HashSet<Handle>, String> {
    let removed: HashSet<Handle> = remove_drawn(label, entities)?.into_iter().collect();
    if !removed.is_empty() {
        IMPORTED.set(true);
    }
    Ok(removed)
}

pub(crate) fn take_back_drawn(label: &str, handles: &[Handle]) -> Result<(), String> {
    take_back_through(label, handles, Locks::Imported)
}

pub(crate) fn take_back_whole(label: &str, handles: &[Handle]) -> Result<(), String> {
    take_back_through(label, handles, Locks::Open)?;
    if entities(handles)?.iter().any(Option::is_some) {
        return Err(not_all_taken_back().into());
    }
    Ok(())
}

fn not_all_taken_back() -> &'static str {
    crate::lang::tr(
        "OCS kon de reeds geplaatste kopieën niet allemaal opruimen. Gebruik Ongedaan maken.",
        "OCS could not clean up all newly added copies. Use Undo.",
    )
}

fn take_back_through(label: &str, handles: &[Handle], locks: Locks) -> Result<(), String> {
    if handles.is_empty() {
        return Ok(());
    }
    let entities: Vec<(Handle, String)> = entities(handles)?.into_iter().flatten().map(|e| (e.common().handle, e.common().layer.clone())).collect();
    let removed = remove_drawn_as(label, &entities, false, locks)?;
    took_back(&removed);
    index_forget(&removed.into_iter().collect());
    Ok(())
}

fn remove_drawn_as(label: &str, entities: &[(Handle, String)], retire: bool, locks: Locks) -> Result<Vec<Handle>, String> {
    if entities.is_empty() {
        return Ok(Vec::new());
    }
    let handles: Vec<Handle> = entities.iter().map(|(h, _)| *h).collect();
    with_import_undo(label, || {
        let retiring = crate::identity::Retiring::read(if retire { &handles } else { &[] });
        let mut removed = remove_each(&handles);
        if removed.len() == handles.len() {
            retiring.done(removed.iter().copied());
        } else {
            let done: HashSet<Handle> = removed.iter().copied().collect();
            let refused: Vec<&(Handle, String)> = entities.iter().filter(|(h, _)| !done.contains(h)).collect();
            removed = with_layer_writes(label, false, locks, None, |layers| {
                layers.unlock(refused.iter().map(|(_, layer)| layer.clone()))?;
                let open: Vec<Handle> = refused.iter().filter(|(_, layer)| layers.writable.contains(&normalize_name(layer))).map(|(h, _)| *h).collect();
                removed.extend(remove_each(&open));
                retiring.done(removed.iter().copied());
                Ok(removed)
            })?;
        }
        note_unsaved_changes();
        Ok(removed)
    })
}

fn remove_each(handles: &[Handle]) -> Vec<Handle> {
    if handles.is_empty() {
        return Vec::new();
    }
    let removed: Vec<Handle> = match request(PluginRequest::RemoveEntities { handles: handles.to_vec() }) {
        Ok(PluginResponse::Bools(done)) => handles.iter().zip(done).filter(|(_, d)| *d).map(|(h, _)| *h).collect(),
        _ => Vec::new(),
    };
    if STEP_DREW.with(|drawn| removed.iter().any(|handle| !drawn.borrow().contains(handle))) {
        STEP_REMOVED_WHAT_STOOD.set(true);
    }
    crate::read_back::took_out(&removed);
    removed
}

pub(crate) fn entity_batches(
    entities: Vec<EntityType>,
    send: impl FnMut(Vec<EntityType>) -> Result<(), String>,
) -> Result<(), String> {
    batches(with_sizes(entities)).try_for_each(send)
}

fn with_sizes(entities: Vec<EntityType>) -> impl Iterator<Item = (usize, EntityType)> {
    entities.into_iter().map(|entity| (sent_size(&entity), entity))
}

fn batches(entities: impl IntoIterator<Item = (usize, EntityType)>) -> impl Iterator<Item = Vec<EntityType>> {
    let mut entities = entities.into_iter().peekable();
    std::iter::from_fn(move || {
        let (mut bytes, first) = entities.next()?;
        let mut batch = vec![first];
        while let Some((size, entity)) = entities.next_if(|(size, _)| batch.len() < HOST_ENTITY_BATCH && bytes + size <= batch_bytes()) {
            bytes += size;
            batch.push(entity);
        }
        Some(batch)
    })
}

fn change_layer_locks(names: impl IntoIterator<Item = String>, locked: bool) -> Result<(), String> {
    let names: Vec<String> = names.into_iter().collect();
    let changes = names.iter().map(|name| PluginRequest::ModifyLayer(LayerConfig { name: name.clone(), locked: Some(locked), ..Default::default() }));
    let errors: Vec<String> = names.iter().zip(requests_together(changes)?).filter_map(|(name, answer)| match answer {
        Ok(PluginResponse::Bool(true)) => None,
        Ok(other) => Some(format!("{} {name}: {other:?}", crate::lang::tr(
            "OCS kon het laagslot niet wijzigen voor", "OCS could not change the lock for layer",
        ))),
        Err(error) => Some(error),
    }).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Locks {
    Open,
    Imported,
}

const LOCKED_RECORD: &str = "VERGRENDELD";

fn locked_by_imports() -> HashSet<String> {
    json_record_read(LOCKED_RECORD)
        .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
        .unwrap_or_default()
        .iter()
        .map(|name| normalize_name(name))
        .collect()
}

fn record_locked_by_imports(layers: &[String]) -> Result<(), String> {
    if layers.is_empty() {
        return Ok(());
    }
    let mut all: Vec<String> = json_record_read(LOCKED_RECORD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
    let before = all.len();
    for layer in layers {
        if !all.iter().any(|name| normalize_name(name) == normalize_name(layer)) {
            all.push(layer.clone());
        }
    }
    if all.len() == before {
        return Ok(());
    }
    json_record_write(LOCKED_RECORD, &serde_json::to_string(&all).map_err(|e| e.to_string())?)
}

pub(crate) struct ImportLayers {
    writable: HashSet<String>,
    relock: BTreeMap<String, String>,
    auto_lock: bool,
    locks: Locks,
    imported: Option<HashSet<String>>,
    kept_locked: BTreeMap<String, String>,
    found_locked: HashSet<String>,
    pub(crate) group: Option<String>,
    label: String,
    origin: Origin,
}

impl ImportLayers {
    pub(crate) fn unlock(&mut self, layers: impl IntoIterator<Item = String>) -> Result<(), String> {
        use ocs_plugin_api::host::codec::Point;

        let mut seen = HashSet::new();
        let unknown: Vec<(String, String)> = layers.into_iter()
            .map(|name| (normalize_name(&name), name))
            .filter(|(key, _)| !self.writable.contains(key) && !self.kept_locked.contains_key(key) && seen.insert(key.clone()))
            .collect();
        if unknown.is_empty() {
            return Ok(());
        }
        let probes = unknown.iter().map(|(_, name)| {
            let mut point = Point::default();
            point.common.layer = name.clone();
            EntityType::Point(point)
        }).collect();
        let probed = match request(PluginRequest::AddEntities(probes))? {
            PluginResponse::Handles(handles) if handles.len() == unknown.len() => handles,
            other => return Err(format!("AddEntities: {other:?}")),
        };
        let placed: Vec<Handle> = probed.iter().copied().filter(|handle| !handle.is_null()).collect();
        if remove_each(&placed).len() != placed.len() {
            return Err(crate::lang::tr("OCS kon een proefpunt niet verwijderen", "OCS could not remove a probe point").into());
        }
        let mut locked = Vec::new();
        for ((key, name), handle) in unknown.into_iter().zip(probed) {
            if handle.is_null() {
                self.found_locked.insert(key.clone());
                if self.locks == Locks::Imported && !self.imported.get_or_insert_with(locked_by_imports).contains(&key) {
                    self.kept_locked.insert(key, name);
                    continue;
                }
                self.relock.insert(key.clone(), name.clone());
                locked.push(name);
            }
            self.writable.insert(key);
        }
        change_layer_locks(locked, false)
    }

    pub(crate) fn was_locked(&self, layer: &str) -> bool {
        self.relock.contains_key(&normalize_name(layer))
    }

    pub(crate) fn relock(&mut self, layer: &str) {
        self.relock.insert(normalize_name(layer), layer.to_owned());
    }

    pub(crate) fn mark_written(&mut self, layer: &str) {
        if self.auto_lock {
            self.relock.insert(normalize_name(layer), layer.to_owned());
        }
    }

    pub(crate) fn drew(&mut self, entity: &EntityType, handle: Handle) {
        let layer = &entity.common().layer;
        self.mark_written(layer);
        if Lies::of(entity) == Lies::Surface {
            STEP_BACKDROP.with(|backdrop| backdrop.borrow_mut().surfaces.push(handle));
        }
        if let Some(source) = &self.group {
            step_imports(|imports| imports.drew(source, &self.origin, &self.label, layer, handle, sent_size(entity), true));
        }
    }

    pub(crate) fn moved(&mut self, layer: &str, handle: Handle) {
        self.mark_written(layer);
        if let Some(source) = &self.group {
            step_imports(|imports| imports.drew(source, &self.origin, &self.label, layer, handle, 0, false));
        }
    }

    fn add(&mut self, chunk: Vec<EntityType>, added: &mut Vec<Handle>) -> Result<(), String> {
        let mut handles = send_entities(chunk.clone())?;
        let start = added.len();
        added.extend(handles.iter().copied().filter(|h| !h.is_null()));
        let skipped: Vec<_> = handles.iter().enumerate()
            .filter_map(|(i, h)| h.is_null().then_some(i)).collect();
        for (entity, handle) in chunk.iter().zip(&handles) {
            if !handle.is_null() {
                self.drew(entity, *handle);
                self.writable.insert(normalize_name(&entity.common().layer));
            }
        }
        if !skipped.is_empty() {
            let retry: Vec<_> = skipped.into_iter()
                .filter(|&i| !self.writable.contains(&normalize_name(&chunk[i].common().layer)))
                .collect();
            if !retry.is_empty() {
                self.unlock(retry.iter().map(|&i| chunk[i].common().layer.clone()))?;
                let entities = retry.iter().map(|&i| chunk[i].clone()).collect();
                for (i, handle) in retry.into_iter().zip(send_entities(entities)?) {
                    handles[i] = handle;
                    if !handle.is_null() {
                        self.drew(&chunk[i], handle);
                    }
                }
                added.truncate(start);
                added.extend(handles.iter().copied().filter(|h| !h.is_null()));
            }
        }
        if handles.iter().any(|h| h.is_null()) && !self.kept_locked.is_empty() {
            return Err(self.locked_by_hand());
        }
        confirmed_entities(handles).map(drop)
    }

    fn locked_by_hand(&self) -> String {
        let names: Vec<&str> = self.kept_locked.values().map(String::as_str).collect();
        unlock_and_repeat(&names.join(", "))
    }
}

pub(crate) fn with_import_layers<R>(
    label: &str,
    group: Option<&str>,
    write: impl FnOnce(&mut ImportLayers) -> Result<R, String>,
) -> Result<R, String> {
    with_import_undo(label, || {
        IMPORTED.set(true);
        with_layer_writes(label, crate::settings::lock_imported_layers(), Locks::Open, group, write)
    })
}

pub(crate) fn update_on_imported_layers(label: &str, entities: Vec<EntityType>) -> Result<(), String> {
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.unlock(entities.iter().map(|e| e.common().layer.clone()).collect::<BTreeSet<_>>())?;
        if !layers.kept_locked.is_empty() {
            return Err(layers.locked_by_hand());
        }
        entity_batches(entities, |some| update_entities(label, some).map(|_| ()))
    })
}

fn with_layer_writes<R>(
    label: &str,
    auto_lock: bool,
    locks: Locks,
    group: Option<&str>,
    write: impl FnOnce(&mut ImportLayers) -> Result<R, String>,
) -> Result<R, String> {
    with_import_undo(label, || {
        let mut layers = ImportLayers {
            writable: HashSet::new(),
            relock: BTreeMap::new(),
            auto_lock,
            locks,
            imported: None,
            kept_locked: BTreeMap::new(),
            found_locked: HashSet::new(),
            group: group.map(str::to_owned),
            label: label.to_owned(),
            origin: Origin::default(),
        };
        let result = write(&mut layers);
        let mut errors = Vec::new();
        if auto_lock {
            let locked: Vec<String> = layers.relock.iter().filter(|(key, _)| !layers.found_locked.contains(*key)).map(|(_, name)| name.clone()).collect();
            if let Err(error) = record_locked_by_imports(&locked) {
                errors.push(error);
            }
        }
        errors.extend(change_layer_locks(layers.relock.into_values(), true).err());
        if errors.is_empty() {
            return result;
        }
        if let Err(error) = result {
            errors.insert(0, error);
        }
        Err(errors.join("\n"))
    })
}

fn begin_layer_undo(label: &str) -> Result<(), String> {
    check_project_before_writing()?;
    undo_group_opened(request(PluginRequest::BeginUndoGroup { label: label.into() })?)
}

fn undo_group_opened(answer: PluginResponse) -> Result<(), String> {
    match answer {
        PluginResponse::Ok => Ok(()),
        other => Err(format!("BeginUndoGroup: {other:?}")),
    }
}

struct UndoGroup<'a>(&'a Target);

impl<'a> UndoGroup<'a> {
    fn open(t: &'a Target, label: &str) -> Result<Self, String> {
        Self::joining(t, label, None)
    }

    fn joining(t: &'a Target, label: &str, change: Option<asking::Change>) -> Result<Self, String> {
        check_project_before_writing()?;
        let label = label.into();
        undo_group_opened(request_on(t, match change {
            Some(asking::Change { tab, version }) => PluginRequest::BeginUndoGroupJoining { label, tab_id: tab, version },
            None => PluginRequest::BeginUndoGroup { label },
        })?)?;
        Ok(Self(t))
    }
}

impl Drop for UndoGroup<'_> {
    fn drop(&mut self) {
        let _ = request_on(self.0, PluginRequest::EndUndoGroup);
    }
}

struct WaitingGroup {
    drawing: usize,
    tab: u64,
    name: String,
    layers: Vec<(String, Handle)>,
    deferred: bool,
}

fn drawing_key(target: &Target) -> usize {
    Arc::as_ptr(&target.sender) as *const () as usize
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct GroupRecord {
    #[serde(default)]
    groups: BTreeMap<String, String>,
}

const GROUPS_RECORD: &str = "LAAGGROEPEN";

impl GroupRecord {
    fn read() -> Self {
        json_record_read(GROUPS_RECORD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
    }

    fn write(&self) -> Result<(), String> {
        json_record_write(GROUPS_RECORD, &serde_json::to_string(self).map_err(|e| e.to_string())?)
    }

    fn group_name(&mut self, source: &str, drawing: &mut Option<Option<Vec<String>>>) -> String {
        if let Some((name, _)) = self.groups.iter().find(|(_, other)| *other == source) {
            return name.clone();
        }
        let existing = drawing.get_or_insert_with(drawing_group_names);
        let name = {
            let taken = |name: &str| self.groups.keys().chain(existing.iter().flatten()).any(|group| group.eq_ignore_ascii_case(name));
            let plain = layer_group_name(source);
            if existing.is_some() && !taken(plain.as_str()) {
                plain
            } else {
                let text = crate::emit::clean_name(source);
                (0u32..)
                    .map(|n| coded(&text, &if n == 0 { source.to_owned() } else { format!("{source}\n{n}") }, GROUP_NAME_LEN))
                    .find(|name| !taken(name.as_str()))
                    .unwrap_or_default()
            }
        };
        self.groups.insert(name.clone(), source.to_owned());
        name
    }
}

fn drawing_group_names() -> Option<Vec<String>> {
    if view_entities(|_| false).is_some_and(|(_, _, size)| size >= SNAPSHOT_SAFE) {
        return None;
    }
    let doc = full_snapshot_within(GROUPS_WAIT).ok()?;
    Some(layer_groups(&doc).into_iter().map(|(name, _)| name).collect())
}

const GROUPS_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 10 });

pub(crate) fn layer_groups(doc: &ocs_plugin_api::host::codec::CadDocument) -> Vec<(String, Vec<Handle>)> {
    use ocs_plugin_api::host::codec::objects::ObjectType;

    let Some(extension) = doc.extension_dictionary_handle(doc.layers.handle()) else { return Vec::new() };
    let Some(ObjectType::Dictionary(extension)) = doc.objects.get(&extension) else { return Vec::new() };
    let Some(ObjectType::Dictionary(filters)) = extension.entries.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("ACLYDICTIONARY"))
        .and_then(|(_, handle)| doc.objects.get(handle))
    else {
        return Vec::new();
    };
    filters.entries.iter().filter_map(|(_, handle)| {
        let Some(ObjectType::XRecord(record)) = doc.objects.get(handle) else { return None };
        let mut entries = record.entries.iter();
        if !entries.next().is_some_and(|kind| kind.code == 1 && matches!(&kind.value, XRecordValue::String(s) if s == "AcLyLayerGroup")) {
            return None;
        }
        let (mut name, mut layers) = (String::new(), Vec::new());
        for entry in entries {
            match (entry.code, &entry.value) {
                (300, XRecordValue::String(text)) if name.is_empty() => name.clone_from(text),
                (330, XRecordValue::Handle(layer)) if !layer.is_null() => layers.push(*layer),
                _ => {}
            }
        }
        (!name.is_empty()).then_some((name, layers))
    }).collect()
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ImportRecord {
    #[serde(skip)]
    pub(crate) id: String,
    pub(crate) source: String,
    pub(crate) group: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    credits: Vec<String>,
    handles: String,
    #[serde(default)]
    prints: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    layers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    looks: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    asked: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shared: Vec<SharedElements>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notes_what_it_shares: bool,
    #[serde(skip)]
    unrecorded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct SharedElements {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    own_values: Vec<String>,
    handles: String,
}

impl SharedElements {
    fn grouped(elements: impl IntoIterator<Item = (Handle, Option<String>, Vec<String>)>) -> Vec<Self> {
        let mut groups: BTreeMap<(Option<String>, Vec<String>), BTreeSet<Handle>> = BTreeMap::new();
        for (handle, asked, own_values) in elements {
            groups.entry((asked, own_values)).or_default().insert(handle);
        }
        groups.into_iter().map(|((asked, own_values), handles)| Self { asked, own_values, handles: listed(handles.iter()) }).collect()
    }

    fn elements(&self) -> impl Iterator<Item = (Handle, Option<String>, Vec<String>)> + '_ {
        handles_of(&self.handles).into_iter().map(|handle| (handle, self.asked.clone(), self.own_values.clone()))
    }
}

const IMPORT_RECORD: &str = "IMPORT-";
const LOOKED_UP_TOGETHER: usize = 1000;
pub(crate) const KLIC_GROUP: &str = "KLIC";

fn handles_of(listed: &str) -> Vec<Handle> {
    listed.split_whitespace().filter_map(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from).collect()
}

fn listed<'a>(handles: impl Iterator<Item = &'a Handle>) -> String {
    handles.map(|handle| format!("{:X}", u64::from(*handle))).collect::<Vec<_>>().join(" ")
}

fn add_to_listing(listings: &mut BTreeMap<String, String>, what: &str, handles: &[Handle]) {
    if handles.is_empty() {
        return;
    }
    let listing = listings.entry(what.to_owned()).or_default();
    if !listing.is_empty() {
        listing.push(' ');
    }
    listing.push_str(&listed(handles.iter()));
}

pub(crate) fn drawn_by_an_import(doc: &ocs_plugin_api::host::codec::CadDocument) -> HashSet<Handle> {
    use ocs_plugin_api::host::codec::objects::ObjectType;

    let records = doc.objects.values().filter_map(|object| if let ObjectType::XRecord(record) = object { Some(record) } else { None });
    records.filter(|record| record.name.starts_with(IMPORT_RECORD))
        .filter_map(|record| serde_json::from_str::<ImportRecord>(&record_text(record.entries.clone())).ok())
        .flat_map(|import| import.handles())
        .collect()
}

impl ImportRecord {
    fn sources(self) -> Vec<String> {
        if !self.credits.is_empty() {
            return self.credits;
        }
        let service = self.source.split_once('-').filter(|(kind, _)| ["WMS", "XYZ", "WFS"].contains(kind));
        let named = self.source.strip_prefix(FILE_SOURCE).map(str::to_owned).or_else(|| service.map(|(kind, name)| format!("{name} ({kind})")));
        named.into_iter().collect()
    }

    pub(crate) fn name(&self) -> String {
        match self.label.strip_prefix("GIS ") {
            Some(source) => format!("GIS {}", without_folder(source)),
            None => self.label.clone(),
        }
    }

    fn holds_a_folder(&self) -> bool {
        self.name() != self.label || self.credits.iter().any(|credit| names_a_folder(credit))
    }

    fn follow(&mut self, renamed: &HashMap<Handle, Renamed>) {
        let mut elements = self.elements();
        for (handle, print) in &mut elements {
            if let (Some((expected, _)), Some(renamed)) = (*print, renamed.get(handle)) {
                *print = Some((if expected == renamed.old_print { renamed.print } else { expected }, renamed.size));
            }
        }
        self.set_elements(&elements);
    }

    fn drop_folders(&mut self) {
        self.label = self.name();
        self.credits = by_file(&self.credits);
    }

    pub(crate) fn handles(&self) -> Vec<Handle> {
        handles_of(&self.handles)
    }

    fn elements(&self) -> Vec<(Handle, Option<(u64, usize)>)> {
        let mut prints = self.prints.split_whitespace();
        self.handles().into_iter().map(|handle| {
            let print = prints.next().and_then(|entry| {
                let (print, size) = entry.split_once('.')?;
                Some((u64::from_str_radix(print, 16).ok()?, usize::from_str_radix(size, 16).ok()?))
            });
            (handle, print)
        }).collect()
    }

    pub(crate) fn without(&self, staying: &HashSet<Handle>) -> ImportRecord {
        let mut rest = self.clone();
        rest.set_elements(&self.elements().into_iter().filter(|(handle, _)| !staying.contains(handle)).collect::<Vec<_>>());
        rest
    }

    fn set_elements(&mut self, elements: &[(Handle, Option<(u64, usize)>)]) {
        self.handles = listed(elements.iter().map(|(handle, _)| handle));
        self.prints = elements.iter().map(|(_, print)| match print {
            Some((print, size)) => format!("{print:X}.{size:X}"),
            None => "-".to_owned(),
        }).collect::<Vec<_>>().join(" ");
    }

    fn service(&self) -> Option<&String> {
        self.service.as_ref().or((self.source == KLIC_GROUP).then_some(&self.label))
    }

    fn shared_handles(&self) -> impl Iterator<Item = Handle> + '_ {
        self.shared.iter().flat_map(|shared| handles_of(&shared.handles))
    }

    fn share(&mut self, elements: Vec<(Handle, Option<String>, Vec<String>)>) {
        let renewed: HashSet<Handle> = elements.iter().map(|(handle, ..)| *handle).collect();
        let before: Vec<_> = self.shared.iter().flat_map(SharedElements::elements).filter(|(handle, ..)| !renewed.contains(handle)).collect();
        self.shared = SharedElements::grouped(before.into_iter().chain(elements));
    }

    fn shares_all(&self, elements: &[(Handle, Option<String>, Vec<String>)]) -> bool {
        let shared: HashSet<_> = self.shared.iter().flat_map(SharedElements::elements).collect();
        elements.iter().all(|element| shared.contains(element))
    }

    fn no_longer_share(&mut self, handles: &HashSet<Handle>) {
        let rest: Vec<_> = self.shared.iter().flat_map(SharedElements::elements).filter(|(handle, ..)| !handles.contains(handle)).collect();
        self.shared = SharedElements::grouped(rest);
    }

    fn take_over(&mut self, from: &ImportRecord, handles: &HashSet<Handle>) {
        let mut elements = self.elements();
        elements.extend(from.elements().into_iter().filter(|(handle, _)| handles.contains(handle)));
        self.set_elements(&elements);
        let taken = |listing: &str| handles_of(listing).into_iter().filter(|handle| handles.contains(handle)).collect::<Vec<_>>();
        for (layer, listing) in &from.layers {
            add_to_listing(&mut self.layers, layer, &taken(listing));
        }
        for (look, listing) in &from.looks {
            add_to_listing(&mut self.looks, look, &taken(listing));
        }
        for shared in &self.shared {
            if let Some(asked) = &shared.asked {
                add_to_listing(&mut self.asked, asked, &taken(&shared.handles));
            }
        }
        self.no_longer_share(handles);
    }

    fn drop_elements(&mut self, gone: &HashSet<Handle>) {
        let rest: Vec<_> = self.elements().into_iter().filter(|(handle, _)| !gone.contains(handle)).collect();
        self.set_elements(&rest);
    }

    fn store(&self) -> Result<(), String> {
        if self.handles.is_empty() && self.shared.is_empty() { self.delete() } else { self.write() }
    }

    fn drawn_as(&mut self, looks: &HashMap<Handle, String>, gone: &HashSet<Handle>) {
        let elements = self.elements();
        let rest: Vec<_> = elements.iter().filter(|(handle, _)| !gone.contains(handle)).copied().collect();
        let changed: Vec<Handle> = rest.iter().map(|(handle, _)| *handle).filter(|handle| looks.contains_key(handle)).collect();
        if rest.len() == elements.len() && changed.is_empty() {
            return;
        }
        for listing in self.looks.values_mut() {
            *listing = listed(handles_of(listing).iter().filter(|handle| !looks.contains_key(handle)));
        }
        self.looks.retain(|_, handles| !handles.is_empty());
        for handle in changed {
            add_to_listing(&mut self.looks, &looks[&handle], &[handle]);
        }
        self.set_elements(&rest);
    }

    fn write(&self) -> Result<(), String> {
        json_record_write(&format!("{IMPORT_RECORD}{}", self.id), &serde_json::to_string(self).map_err(|e| e.to_string())?)
    }

    fn delete(&self) -> Result<(), String> {
        json_record_delete(&format!("{IMPORT_RECORD}{}", self.id))
    }

    pub(crate) fn id_without_record(entity: &EntityType) -> String {
        let read = |key| crate::object_data::value(entity, key).unwrap_or_default();
        let number = Some(read("meldnummer")).filter(|number| !number.is_empty()).unwrap_or(KLIC_GROUP).split_whitespace().collect::<Vec<_>>().join("-");
        match read("bron") {
            crate::klic_unrecorded::IN_MODEL => format!("{number}-3D"),
            _ => number,
        }
    }

    pub(crate) fn without_record() -> Result<Vec<ImportRecord>, String> {
        let of_klic = |entity: &EntityType| [crate::klic_unrecorded::IN_PLAN, crate::klic_unrecorded::IN_MODEL].contains(&crate::object_data::value(entity, "bron").unwrap_or_default());
        let mut imports: BTreeMap<String, Vec<EntityType>> = BTreeMap::new();
        for entity in without_record(elements_of_klic(of_klic)?)? {
            imports.entry(Self::id_without_record(&entity)).or_default().push(entity);
        }
        Ok(imports.into_iter().map(|(id, entities)| {
            let mut import = ImportRecord {
                source: KLIC_GROUP.to_owned(),
                label: match id.strip_suffix("-3D") {
                    Some(number) => format!("KLIC {number} in 3D"),
                    None => format!("KLIC {id}"),
                },
                id,
                unrecorded: true,
                ..Self::default()
            };
            let elements: Vec<_> = entities.iter().map(|entity| {
                let size = sent_size(entity);
                (entity.common().handle, Some((geometry_print(entity), size)))
            }).collect();
            import.set_elements(&elements);
            import
        }).collect())
    }

    pub(crate) fn all() -> Vec<ImportRecord> {
        Self::each().unwrap_or_default().into_iter().flatten().collect()
    }

    pub(crate) fn standing_klic() -> Result<BTreeMap<String, Vec<Handle>>, String> {
        let recorded = Self::all_readable()?.into_iter().filter(|import| import.source == KLIC_GROUP);
        let mut standing: BTreeMap<String, Vec<Handle>> = BTreeMap::new();
        for import in Self::without_record()?.into_iter().chain(recorded) {
            let Some(number) = import.klic_number() else { continue };
            let elements: Vec<Handle> = import.handles().into_iter().chain(import.shared_handles()).collect();
            if any_stands(&elements)? {
                standing.entry(number.to_owned()).or_default().extend(elements);
            }
        }
        Ok(standing)
    }

    fn klic_number(&self) -> Option<&str> {
        let of_the_delivery = self.label.strip_prefix("KLIC ")?;
        let number = of_the_delivery.strip_suffix(" in 3D").unwrap_or(of_the_delivery);
        Some(if self.unrecorded && number == KLIC_GROUP { "" } else { number })
    }

    fn all_readable() -> Result<Vec<ImportRecord>, String> {
        Self::each()?.into_iter().collect()
    }

    fn those_readable() -> Result<Vec<ImportRecord>, String> {
        let mut records: Vec<_> = Self::each()?.into_iter().flatten().collect();
        for record in records.iter_mut().filter(|r| r.source.starts_with("WFS-") && r.asked.len() == 1) {
            if let (Some(service), Some(layer)) = (&mut record.service, record.asked.keys().next()) {
                crate::gis::servers::original_wfs_service(service, layer);
            }
        }
        Ok(records)
    }

    fn id_beside(first: Handle) -> String {
        let taken: HashSet<String> = Self::all().into_iter().map(|import| import.id).collect();
        (2u32..).map(|n| format!("{:X}-{n}", u64::from(first))).find(|id| !taken.contains(id)).unwrap_or_default()
    }

    pub(crate) fn each() -> Result<Vec<Result<ImportRecord, String>>, String> {
        Ok(Self::ids()?.iter().map(|id| Self::read(id)).collect())
    }

    fn ids() -> Result<Vec<String>, String> {
        let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
        let unread = |why: String| crate::lang::tr_format!(
            "Open Infra kan niet lezen welke imports in deze tekening staan ({why}). Probeer het opnieuw.",
            "Open Infra cannot read which imports are in this drawing ({why}). Try again.",
        );
        let names = match request(PluginRequest::ListXRecords { dictionary_path: path }).map_err(|why| unread(why.to_string()))? {
            PluginResponse::XRecordNames(Ok(names)) => names,
            PluginResponse::XRecordNames(Err(why)) if why.contains(&format!("{:?} does not exist", SITE_DICT[0])) => Vec::new(),
            PluginResponse::XRecordNames(Err(why)) => return Err(unread(why)),
            other => return Err(unread(format!("{other:?}"))),
        };
        let mut ids: Vec<String> = names.iter().filter_map(|name| name.strip_prefix(IMPORT_RECORD)).map(str::to_owned).collect();
        ids.sort_by_key(|id| u64::from_str_radix(id, 16).unwrap_or(u64::MAX));
        Ok(ids)
    }

    fn read(id: &str) -> Result<ImportRecord, String> {
        let read: Result<ImportRecord, String> = json_record_asked(&format!("{IMPORT_RECORD}{id}")).and_then(|json| serde_json::from_str(&json).map_err(|e| e.to_string()));
        read.map(|record| ImportRecord { id: id.to_owned(), ..record }).map_err(|why| crate::lang::tr_format!(
            "Open Infra kan niet lezen wat in deze tekening over import {id} is vastgelegd ({why}). Probeer het opnieuw, of open een eerdere versie van de tekening.",
            "Open Infra cannot read what this drawing recorded about import {id} ({why}). Try again, or open an earlier version of the drawing.",
        ))
    }
}

fn any_stands(elements: &[Handle]) -> Result<bool, String> {
    for some in elements.chunks(LOOKED_UP_TOGETHER) {
        if entities(some)?.iter().any(Option::is_some) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Counted {
    pub(crate) elements: usize,
    pub(crate) of_another_too: usize,
}

pub(crate) fn counted(imports: &[ImportRecord]) -> Vec<Counted> {
    let own: Vec<HashSet<Handle>> = imports.iter().map(|import| import.handles().into_iter().collect()).collect();
    let owned: HashSet<Handle> = own.iter().flatten().copied().collect();
    let shared: Vec<HashSet<Handle>> = imports.iter().map(|import| import.shared_handles().filter(|handle| owned.contains(handle)).collect()).collect();
    let by_any: HashSet<Handle> = shared.iter().flatten().copied().collect();
    own.iter().zip(&shared).map(|(own, shared)| Counted {
        elements: own.len() + shared.len(),
        of_another_too: own.intersection(&by_any).count() + shared.len(),
    }).collect()
}

const CONTACT_DETAILS: &str = "contact";

struct HandedOver {
    to: BTreeMap<usize, HashSet<Handle>>,
    own_values: HashMap<Handle, Vec<String>>,
}

impl HandedOver {
    fn handles(&self) -> HashSet<Handle> {
        self.to.values().flatten().copied().collect()
    }

    fn without_contact_details(&self) -> usize {
        self.own_values.values().filter(|values| values.iter().any(|value| value == CONTACT_DETAILS)).count()
    }
}

fn hand_over(imports: &mut [ImportRecord], leaving: &HashSet<Handle>, may_have: impl Fn(usize) -> bool) -> HandedOver {
    let mut heirs: Vec<usize> = (0..imports.len()).filter(|&at| may_have(at)).collect();
    heirs.sort_by_key(|&at| std::cmp::Reverse((imports[at].at, at)));
    let mut handed = HandedOver { to: BTreeMap::new(), own_values: HashMap::new() };
    let mut settled: HashSet<Handle> = HashSet::new();
    for at in heirs {
        for (handle, _, own_values) in imports[at].shared.iter().flat_map(SharedElements::elements) {
            if leaving.contains(&handle) && settled.insert(handle) {
                handed.to.entry(at).or_default().insert(handle);
                handed.own_values.insert(handle, own_values);
            }
        }
    }
    if settled.is_empty() {
        return handed;
    }
    let before = imports.to_vec();
    for import in imports.iter_mut() {
        import.drop_elements(&settled);
    }
    for (&heir, handles) in &handed.to {
        for from in &before {
            imports[heir].take_over(from, handles);
        }
    }
    handed
}

fn values_of_its_own(standing: &EntityType, delivered: &EntityType) -> Vec<String> {
    let (now, own): (BTreeMap<&str, &str>, BTreeMap<&str, &str>) = (crate::object_data::fields(standing).collect(), crate::object_data::fields(delivered).collect());
    if own.is_empty() {
        return Vec::new();
    }
    let differing = own.iter().filter(|(key, value)| now.get(*key) != Some(*value)).map(|(key, value)| match *key {
        CONTACT_DETAILS => CONTACT_DETAILS.to_owned(),
        _ => format!("{key}={value}"),
    });
    differing.chain(now.keys().filter(|key| !own.contains_key(*key)).map(|key| format!("{key}="))).collect()
}

struct NewValues {
    before: EntityType,
    after: EntityType,
}

impl NewValues {
    fn beside(&self, own_values: &[String]) -> Vec<String> {
        let Some(delivered) = with_its_own_values(self.before.clone(), own_values) else { return own_values.to_vec() };
        let mut values = values_of_its_own(&self.after, &delivered);
        if own_values.iter().any(|value| value == CONTACT_DETAILS) {
            values.retain(|value| value.split('=').next() != Some(CONTACT_DETAILS));
            values.push(CONTACT_DETAILS.to_owned());
        }
        values
    }
}

fn keep_their_own_values<'a>(imports: impl IntoIterator<Item = &'a mut ImportRecord>, renewed: &[NewValues]) {
    let renewed: HashMap<Handle, &NewValues> = renewed.iter().map(|values| (values.before.common().handle, values)).collect();
    for import in imports {
        if import.shared_handles().any(|handle| renewed.contains_key(&handle)) {
            let elements: Vec<_> = import.shared.iter().flat_map(SharedElements::elements).map(|(handle, asked, own_values)| {
                let own_values = renewed.get(&handle).map(|values| values.beside(&own_values)).unwrap_or(own_values);
                (handle, asked, own_values)
            }).collect();
            import.shared = SharedElements::grouped(elements);
        }
    }
}

fn with_its_own_values(mut entity: EntityType, own_values: &[String]) -> Option<EntityType> {
    let data = &mut entity.common_mut().extended_data;
    let mut record = data.get_record(XDATA_APP)?.clone();
    for (key, value) in own_values.iter().map(|pair| pair.split_once('=').unwrap_or((pair, ""))) {
        let at = record.values.iter().position(|had| matches!(had, XDataValue::String(pair) if pair.split_once('=').is_some_and(|(had, _)| had == key)));
        match (at, value.is_empty()) {
            (Some(at), true) => drop(record.values.remove(at)),
            (Some(at), false) => record.values[at] = XDataValue::String(format!("{key}={value}")),
            (None, true) => {}
            (None, false) => record.add_value(XDataValue::String(format!("{key}={value}"))),
        }
    }
    data.upsert_record(record);
    Some(entity)
}

fn give_their_new_values(layers: &mut ImportLayers, label: &str, handed: &HandedOver, imports: &mut [ImportRecord]) -> Result<(), String> {
    let changing: Vec<(Handle, usize)> = handed.own_values.iter().filter(|(_, values)| !values.is_empty()).map(|(handle, _)| (*handle, UNKNOWN_SIZE)).collect();
    if changing.is_empty() {
        return Ok(());
    }
    let renewed: Vec<NewValues> = entities_bounded(&changing)?.into_iter().flatten()
        .filter_map(|before| {
            let after = with_its_own_values(before.clone(), &handed.own_values[&before.common().handle])?;
            Some(NewValues { before, after })
        }).collect();
    keep_their_own_values(imports, &renewed);
    layers.unlock(renewed.iter().map(|values| values.after.common().layer.clone()))?;
    entity_batches(renewed.into_iter().map(|values| values.after).collect(), |batch| update_entities(label, batch).map(drop))
}

pub(crate) fn told_of_missing_contact_details(elements: usize) -> String {
    match elements {
        0 => String::new(),
        n => crate::lang::tr_format!(
            " Bij {n} daarvan geeft de andere import andere contactgegevens. Die zijn nu leeg; importeer die levering opnieuw om ze te vullen.",
            " For {n} of these the other import gives other contact details. They are empty now; import that delivery again to fill them in.",
        ),
    }
}

fn store_all<'a>(imports: impl IntoIterator<Item = &'a ImportRecord>) {
    let failed: Vec<String> = imports.into_iter().filter_map(|import| import.store().err()).collect();
    if let Some(error) = failed.first() {
        tell_of_an_unwritten_record(error);
    }
}

fn tell_of_an_unwritten_record(error: &str) {
    push_info(&format!("{} {error}", crate::lang::tr(
        "Open Infra kon deze import niet vastleggen; GIS_IMPORT_REMOVE kan hem niet verwijderen:",
        "Open Infra could not record this import; GIS_IMPORT_REMOVE cannot remove it:",
    )));
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Removal {
    pub(crate) removed: usize,
    pub(crate) handed_over: BTreeMap<String, usize>,
    pub(crate) without_contact_details: usize,
    pub(crate) may_have_been_shared: bool,
    pub(crate) unreadable_imports: Vec<String>,
    pub(crate) layers: Vec<String>,
    pub(crate) changed: Vec<Handle>,
    pub(crate) linked: Vec<Handle>,
    pub(crate) refused: Vec<Handle>,
}

pub(crate) fn picture_captions(doc: &ocs_plugin_api::host::codec::CadDocument) -> HashSet<Handle> {
    let mut placed: HashMap<String, Vec<&EntityType>> = HashMap::new();
    for import in ImportRecord::all() {
        let elements = import.handles().into_iter().filter_map(|handle| doc.get_entity(handle));
        placed.entry(import.source.clone()).or_default().extend(elements);
    }
    placed.into_values().flat_map(|elements| {
        let pictured: HashSet<&str> = elements.iter().filter(|e| matches!(e, EntityType::RasterImage(_))).map(|e| e.common().layer.as_str()).collect();
        elements.into_iter()
            .filter(|e| matches!(e, EntityType::Text(_) | EntityType::MText(_)) && pictured.contains(e.common().layer.as_str()))
            .map(|e| e.common().handle)
            .collect::<Vec<_>>()
    }).collect()
}

pub(crate) fn folders_still_inside() -> Option<String> {
    let imports = ImportRecord::all();
    let first: Vec<(Handle, usize)> = imports.iter().filter_map(|import| import.elements().first().map(|(handle, print)| (*handle, print.map_or(UNKNOWN_SIZE, |(_, size)| size)))).collect();
    let showing: HashSet<Handle> = entities_bounded(&first).unwrap_or_default().into_iter().flatten().filter(shows_a_folder).map(|entity| entity.common().handle).collect();
    let mut places: Vec<String> = imports.iter()
        .filter(|import| import.holds_a_folder() || import.handles().first().is_some_and(|handle| showing.contains(handle)))
        .map(|import| format!("{} ({})", import.name(), import.id))
        .collect();
    let mut lines = 0;
    let _ = visit_query_pages(serde_json::json!({ "type": "TEXT", "layer": format!("*{TITLE_BLOCK}*") }), 10_000, |text| {
        lines += usize::from(shows_a_folder(&text));
        Ok(())
    });
    if lines > 0 {
        places.push(crate::lang::tr_format!("bronregels op tekenbladen: {lines}", "source lines on sheets: {lines}"));
    }
    if OtherCredits::read().holds_a_folder() {
        places.push(crate::lang::tr("de bronvermelding", "the source credits").into());
    }
    let named = places.join(", ");
    (!places.is_empty()).then(|| crate::lang::tr_format!(
        "In deze tekening staat nog in welke map op de pc een bestand stond: {named}. GIS_IMPORT_REMOVE MAPPEN haalt alleen die mapnamen weg; de rest van de tekening blijft zoals hij is.",
        "This drawing still says in which folder on the PC a file was: {named}. GIS_IMPORT_REMOVE FOLDERS takes out only those folder names; the rest of the drawing stays as it is.",
    ))
}

pub(crate) fn take_folders_out() -> Result<usize, String> {
    let label = crate::lang::tr("Mapnamen weghalen", "Take out folder names");
    with_import_undo(label, || {
        let unread = || crate::lang::tr("Open CAD Studio gaf de tekening niet; er is niets gewijzigd.", "Open CAD Studio did not give the drawing; nothing was changed.");
        let reader = document_reader().ok_or_else(unread)?;
        let written: Vec<&[u8]> = reader.payload().ok_or_else(unread)?.entities.iter().map(|entity| entity.data.as_slice()).collect();
        let marks = [format!("{}=", crate::plannen::SOURCE), crate::plannen::PART.to_owned(), TITLE_BLOCK.to_owned()];
        let ours = |bytes: &[u8]| marks.iter().any(|mark| bytes.windows(mark.len()).any(|window| window == mark.as_bytes()));
        let found = printed_where(&written, ours).into_iter().map(|(entity, _)| entity).filter(shows_a_folder).collect();
        let renamed = name_by_file(label, found)?;
        let mut places = renamed.len();
        for before in ImportRecord::all() {
            let mut import = before.clone();
            import.follow(&renamed);
            import.drop_folders();
            if import != before {
                import.write()?;
                places += usize::from(before.holds_a_folder());
            }
        }
        let mut credits = OtherCredits::read();
        if credits.holds_a_folder() {
            credits.noted = by_file(&credits.noted);
            credits.left_behind.iter_mut().for_each(LeftBehind::drop_folders);
            credits.write()?;
            places += 1;
        }
        Ok(places)
    })
}

struct Renamed {
    old_print: u64,
    print: u64,
    size: usize,
}

fn name_by_file(label: &str, found: Vec<EntityType>) -> Result<HashMap<Handle, Renamed>, String> {
    let mut renamed = HashMap::new();
    if found.is_empty() {
        return Ok(renamed);
    }
    let sized: Vec<(usize, EntityType)> = found.iter().map(|old| {
        let new = named_by_file(old);
        let size = sent_size(&new);
        renamed.insert(old.common().handle, Renamed { old_print: geometry_print(old), print: geometry_print(&new), size });
        (size, new)
    }).collect();
    with_layer_writes(label, false, Locks::Open, None, |layers| {
        layers.unlock(found.iter().map(|entity| entity.common().layer.clone()))?;
        batches(sized).try_for_each(|batch| update_entities(label, batch).map(drop))
    })?;
    Ok(renamed)
}

pub(crate) fn remove_import(import: &ImportRecord) -> Result<Removal, String> {
    let label = crate::lang::tr_format!("Import {} verwijderen", "Remove import {}", import.name());
    let yours = crate::by_property::labels_of_yours(import, &label)?;
    let mut import = import.without(&yours);
    import.drop_folders();
    let (mut imports, mut unreadable) = (Vec::new(), Vec::new());
    for id in ImportRecord::ids()?.into_iter().filter(|id| *id != import.id) {
        match ImportRecord::read(&id) {
            Ok(other) => imports.push(other),
            Err(_) => unreadable.push(id),
        }
    }
    let of_the_same_source = imports.iter().any(|other| other.source == import.source);
    let others = imports.len();
    imports.push(import.clone());
    let before = imports.clone();
    let handed = hand_over(&mut imports, &import.handles().into_iter().collect(), |at| at < others);
    let elements = imports[others].elements();
    with_import_undo(&label, || {
        IMPORTED.set(true);
        let erased = with_layer_writes(&label, false, Locks::Open, None, |layers| {
            let erased = erase_unchanged(Some(layers), &elements)?;
            give_their_new_values(layers, &label, &handed, &mut imports[..others])?;
            Ok(erased)
        })?;
        for (other, _) in imports[..others].iter().zip(&before).filter(|(now, before)| now != before) {
            other.store()?;
        }
        let mut removal = Removal {
            removed: erased.removed.len(),
            changed: erased.changed.into_iter().chain(yours).collect(),
            linked: erased.linked.iter().map(|(handle, _)| *handle).collect(),
            refused: erased.refused.iter().map(|(handle, _)| *handle).collect(),
            handed_over: handed.to.iter().map(|(heir, handles)| (format!("{} ({})", imports[*heir].name(), imports[*heir].id), handles.len())).collect(),
            without_contact_details: handed.without_contact_details(),
            may_have_been_shared: !import.unrecorded && !import.notes_what_it_shares && handed.to.is_empty() && !erased.removed.is_empty() && (of_the_same_source || import.service().is_some()),
            unreadable_imports: if erased.removed.is_empty() { Vec::new() } else { unreadable },
            ..Removal::default()
        };
        let mut seen = HashSet::new();
        let emptied: Vec<String> = erased.removed.iter().filter(|(_, layer)| seen.insert(normalize_name(layer))).map(|(_, layer)| layer.clone()).collect();
        let deletes = emptied.iter().map(|name| PluginRequest::TableOperation { operation: TableOperation::LayerDelete { name: name.clone(), erase_objects: false } });
        let deleted = requests_together(deletes)?;
        removal.layers = emptied.into_iter().zip(deleted).filter(|(_, answer)| matches!(answer, Ok(PluginResponse::TableResult(Ok(_))))).map(|(name, _)| name).collect();
        if !removal.changed.is_empty() && !import.credits.is_empty() {
            let left = LeftBehind { credits: import.credits.clone(), handles: listed(removal.changed.iter()) };
            OtherCredits::change(|other| other.left_behind.push(left));
        }
        let mut credits = OtherCredits::read();
        let left_before = credits.left_behind.iter().filter(|left| left.holds_a_folder()).flat_map(|left| handles_of(&left.handles));
        let staying: Vec<(Handle, usize)> = removal.changed.iter().chain(&removal.linked).chain(&removal.refused).copied().chain(left_before).collect::<BTreeSet<_>>().into_iter().map(|handle| (handle, UNKNOWN_SIZE)).collect();
        let renamed = name_by_file(&label, entities_bounded(&staying)?.into_iter().flatten().filter(shows_a_folder).collect())?;
        if credits.left_behind.iter().any(LeftBehind::holds_a_folder) {
            credits.left_behind.iter_mut().for_each(LeftBehind::drop_folders);
            credits.write()?;
        }
        let left: Vec<(Handle, Option<(u64, usize)>)> = erased.linked.into_iter().chain(erased.refused).collect();
        let kept: HashSet<Handle> = left.iter().map(|(handle, _)| *handle).collect();
        index_drop("codes", &elements.iter().map(|(handle, _)| *handle).filter(|handle| !kept.contains(handle)).collect());
        if import.unrecorded {
            return Ok(removal);
        }
        if left.is_empty() {
            import.delete()?;
        } else {
            let mut rest = ImportRecord { shared: Vec::new(), ..import.clone() };
            rest.set_elements(&left);
            rest.follow(&renamed);
            rest.write()?;
        }
        Ok(removal)
    })
}

#[derive(Debug, Default)]
struct Erased {
    removed: Vec<(Handle, String)>,
    changed: Vec<Handle>,
    linked: Vec<(Handle, Option<(u64, usize)>)>,
    refused: Vec<(Handle, Option<(u64, usize)>)>,
}

const HELD_AT_ONCE: usize = 20_000;

type Recorded = (Handle, (u64, usize));

enum Compared<T> {
    Gone,
    Same(T),
    Changed,
}

fn compared<T: Send>(elements: &[Recorded], keep: impl Fn(&EntityType) -> T + Sync) -> Result<Vec<Compared<T>>, String> {
    let mut out = Vec::with_capacity(elements.len());
    for group in elements.chunks(HELD_AT_ONCE) {
        let sized: Vec<(Handle, usize)> = group.iter().map(|(handle, (_, size))| (*handle, *size)).collect();
        let now: Vec<(&Recorded, Option<EntityType>)> = group.iter().zip(entities_bounded(&sized)?).collect();
        out.extend(crate::parallel::map(&now, |((_, (print, _)), entity)| match entity {
            None => Compared::Gone,
            Some(entity) if geometry_print(entity) == *print => Compared::Same(keep(entity)),
            Some(_) => Compared::Changed,
        }));
    }
    Ok(out)
}

struct Links {
    layer: String,
    reactors: Vec<Handle>,
    annotation: Option<Handle>,
}

impl Links {
    fn of(entity: &EntityType) -> Self {
        let annotation = match entity {
            EntityType::Leader(leader) if !leader.annotation_handle.is_null() => Some(leader.annotation_handle),
            _ => None,
        };
        let common = entity.common();
        Links { layer: common.layer.clone(), reactors: common.reactors.iter().copied().filter(|r| !r.is_null()).collect(), annotation }
    }
}

fn erase_unchanged(layers: Option<&mut ImportLayers>, elements: &[(Handle, Option<(u64, usize)>)]) -> Result<Erased, String> {
    let recorded: Vec<Recorded> = elements.iter().filter_map(|(handle, print)| Some((*handle, (*print)?))).collect();
    let read = compared(&recorded, Links::of).map_err(|error| crate::lang::tr_format!(
        "OCS gaf de elementen niet terug ({error}); er is niets verwijderd.",
        "OCS did not give back the elements ({error}); nothing was removed.",
    ))?;
    let mut read = read.into_iter();
    let mut erased = Erased::default();
    let mut found: Vec<(Recorded, Links)> = Vec::new();
    for (handle, print) in elements {
        let Some(print) = print else {
            erased.changed.push(*handle);
            continue;
        };
        match read.next().unwrap_or(Compared::Gone) {
            Compared::Gone => {}
            Compared::Same(links) => found.push(((*handle, *print), links)),
            Compared::Changed => erased.changed.push(*handle),
        }
    }
    let linked = linked_elements(&found)?;
    let (linked, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|((handle, _), _)| linked.contains(handle));
    erased.linked = linked.into_iter().map(|((handle, print), _)| (handle, Some(print))).collect();
    if let Some(layers) = layers {
        layers.unlock(found.iter().map(|(_, links)| links.layer.clone()))?;
    }
    let found: Vec<Recorded> = found.into_iter().map(|(element, _)| element).collect();
    let mut doomed: Vec<(Handle, Option<(u64, usize)>, String)> = Vec::new();
    match compared(&found, |entity| entity.common().layer.clone()) {
        Ok(now) => {
            for ((handle, print), now) in found.into_iter().zip(now) {
                match now {
                    Compared::Gone => {}
                    Compared::Same(layer) => doomed.push((handle, Some(print), layer)),
                    Compared::Changed => erased.changed.push(handle),
                }
            }
        }
        Err(_) => erased.refused.extend(found.into_iter().map(|(handle, print)| (handle, Some(print)))),
    }
    let handles: Vec<Handle> = doomed.iter().map(|(handle, ..)| *handle).collect();
    let retiring = crate::identity::Retiring::read(&handles);
    let removed: HashSet<Handle> = remove_each(&handles).into_iter().collect();
    let left: Vec<Handle> = handles.into_iter().filter(|handle| !removed.contains(handle)).collect();
    let gone_anyway: HashSet<Handle> = match left.is_empty() {
        true => HashSet::new(),
        false => entities(&left).map_or_else(|_| HashSet::new(), |now| left.iter().zip(now).filter(|(_, now)| now.is_none()).map(|(handle, _)| *handle).collect()),
    };
    for (handle, print, layer) in doomed {
        if removed.contains(&handle) {
            erased.removed.push((handle, layer));
        } else if !gone_anyway.contains(&handle) {
            erased.refused.push((handle, print));
        }
    }
    retiring.done(erased.removed.iter().map(|(handle, _)| *handle));
    if !erased.removed.is_empty() {
        note_unsaved_changes();
    }
    Ok(erased)
}

const UNKNOWN_SIZE: usize = 20_000;

#[derive(Debug, Default)]
pub(crate) struct Replaced {
    pub(crate) removed: usize,
    pub(crate) changed: Vec<Handle>,
    pub(crate) unsure: Vec<Handle>,
    pub(crate) kept: Vec<Handle>,
}

pub(crate) fn remove_recorded(label: &str, handles: &[Handle], as_drawn: impl FnOnce(&[EntityType]) -> HashSet<Handle>) -> Result<Replaced, String> {
    with_import_undo(label, || {
        let wanted: HashSet<Handle> = handles.iter().copied().collect();
        let imports = ImportRecord::all();
        let mut prints: HashMap<Handle, Option<(u64, usize)>> = HashMap::new();
        for import in &imports {
            for (handle, print) in import.elements() {
                if wanted.contains(&handle) {
                    prints.insert(handle, print);
                }
            }
        }
        let mut seen = HashSet::new();
        let unique: Vec<Handle> = handles.iter().copied().filter(|handle| seen.insert(*handle)).collect();
        let unrecorded: Vec<(Handle, usize)> = unique.iter().filter(|handle| !prints.contains_key(handle)).map(|handle| (*handle, UNKNOWN_SIZE)).collect();
        let mut unsure = Vec::new();
        if !unrecorded.is_empty() {
            let found: Vec<EntityType> = entities_bounded(&unrecorded)?.into_iter().flatten().collect();
            let as_drawn = as_drawn(&found);
            for entity in &found {
                let handle = entity.common().handle;
                if as_drawn.contains(&handle) {
                    let size = bincode::serialized_size(entity).map_or(0, |size| size as usize);
                    prints.insert(handle, Some((geometry_print(entity), size)));
                } else {
                    unsure.push(handle);
                }
            }
        }
        let elements: Vec<(Handle, Option<(u64, usize)>)> = unique.iter().filter_map(|handle| Some((*handle, *prints.get(handle)?))).collect();
        let erased = erase_unchanged(None, &elements)?;
        let gone: HashSet<Handle> = erased.removed.iter().map(|(handle, _)| *handle).collect();
        forget_removed(imports, &gone);
        Ok(Replaced {
            removed: erased.removed.len(),
            changed: erased.changed,
            unsure,
            kept: erased.linked.into_iter().chain(erased.refused).map(|(handle, _)| handle).collect(),
        })
    })
}

fn forget_removed(imports: Vec<ImportRecord>, gone: &HashSet<Handle>) {
    for mut import in imports {
        if import.handles().iter().any(|handle| gone.contains(handle)) {
            import.drop_elements(gone);
            let _ = import.store();
        }
    }
}

fn linked_elements(elements: &[(Recorded, Links)]) -> Result<HashSet<Handle>, String> {
    let ours: HashSet<Handle> = elements.iter().map(|((handle, _), _)| *handle).collect();
    let mut linked = HashSet::new();
    let reactors: std::collections::BTreeSet<String> = elements.iter()
        .flat_map(|(_, links)| links.reactors.iter().filter(|r| !ours.contains(r)))
        .map(|r| format!("{:X}", u64::from(*r)))
        .collect();
    if !reactors.is_empty() {
        for viewport in query(serde_json::json!({ "type": "VIEWPORT", "handles": reactors }))? {
            if let EntityType::Viewport(viewport) = viewport {
                if ours.contains(&viewport.clip_boundary_handle) && !ours.contains(&viewport.common.handle) {
                    linked.insert(viewport.clip_boundary_handle);
                }
            }
        }
    }
    linked.extend(elements.iter().filter(|(_, links)| links.annotation.is_some_and(|a| !ours.contains(&a))).map(|((handle, _), _)| *handle));
    if !elements.is_empty() {
        for leader in query(serde_json::json!({ "type": "LEADER" }))? {
            if let EntityType::Leader(leader) = leader {
                if ours.contains(&leader.annotation_handle) && !ours.contains(&leader.common.handle) {
                    linked.insert(leader.annotation_handle);
                }
            }
        }
    }
    Ok(linked)
}

const UNKNOWN_TO_STORED_PRINTS: [&str; 6] = ["subentity", "seqend_data", "seqend_line_weight", "stored_class", "empty_style_type", "empty_base_style_type"];

pub(crate) fn geometry_print(entity: &EntityType) -> u64 {
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    fn feed(value: &serde_json::Value, hash: &mut u64) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let vertex_pen = key == "line_weight" && map.contains_key("subentity");
                    if key == "common" || key == "reactors" || key == "layer" || key.contains("handle") || key.starts_with("dwg_") || key.starts_with("raw_") || vertex_pen || UNKNOWN_TO_STORED_PRINTS.contains(&key.as_str()) {
                        continue;
                    }
                    mix(hash, key.as_bytes());
                    feed(value, hash);
                }
            }
            serde_json::Value::Array(values) => {
                mix(hash, &(values.len() as u64).to_le_bytes());
                for value in values {
                    feed(value, hash);
                }
            }
            serde_json::Value::Number(number) => {
                let micro = number.as_f64().map_or(0, |n| (n * 1e6).round() as i64);
                mix(hash, &micro.to_le_bytes());
            }
            serde_json::Value::String(text) => {
                mix(hash, text.as_bytes());
                mix(hash, &[0]);
            }
            serde_json::Value::Bool(b) => mix(hash, &[u8::from(*b) + 2]),
            serde_json::Value::Null => mix(hash, &[4]),
        }
    }
    let mut hash = 0xcbf2_9ce4_8422_2325;
    feed(&serde_json::to_value(as_placed(entity).as_ref()).unwrap_or_default(), &mut hash);
    hash
}

pub(crate) fn entities_together(handles: &[Handle]) -> Result<Vec<Option<EntityType>>, String> {
    entities_bounded(&handles.iter().map(|h| (*h, 2000)).collect::<Vec<_>>())
}

fn as_placed(entity: &EntityType) -> std::borrow::Cow<'_, EntityType> {
    use std::borrow::Cow;

    if let EntityType::Insert(i) = entity {
        if !i.attributes.is_empty() && i.attributes.iter().all(|a| a.value.is_empty()) && crate::nlcs::is_official_symbol(&i.block_name) {
            let mut symbol = i.clone();
            symbol.attributes.clear();
            return Cow::Owned(EntityType::Insert(symbol));
        }
    }
    let EntityType::Text(text) = entity else { return Cow::Borrowed(entity) };
    let anchor = crate::emit::text_anchor(text);
    if anchor == text.insertion_point {
        return Cow::Borrowed(entity);
    }
    let mut text = text.clone();
    text.insertion_point.x = anchor.x;
    text.insertion_point.y = anchor.y;
    Cow::Owned(EntityType::Text(text))
}

fn entities_bounded(elements: &[(Handle, usize)]) -> Result<Vec<Option<EntityType>>, String> {
    let mut chunks: Vec<Vec<Handle>> = Vec::new();
    let mut bytes = 0;
    for &(handle, size) in elements {
        match chunks.last_mut() {
            Some(chunk) if bytes + size <= batch_bytes() && chunk.len() < 500 => chunk.push(handle),
            _ => {
                chunks.push(vec![handle]);
                bytes = 0;
            }
        }
        bytes += size;
    }
    let reads = chunks.iter().map(|chunk| PluginRequest::GetEntitiesBatch { handles: chunk.clone() });
    let mut out = Vec::with_capacity(elements.len());
    for (chunk, answer) in chunks.iter().zip(requests_together(reads)?) {
        match answer? {
            PluginResponse::GetEntitiesBatchResult(got) => {
                let got = got?;
                if got.len() != chunk.len() {
                    return Err(format!("{} / {}", got.len(), chunk.len()));
                }
                out.extend(got);
            }
            other => return Err(format!("GetEntitiesBatch: {other:?}")),
        }
    }
    Ok(out)
}

fn step_imports<R>(f: impl FnOnce(&mut StepImports) -> R) -> R {
    STEP_IMPORTS.with(|step| match step.borrow_mut().as_mut() {
        Some(imports) => f(imports),
        None => f(&mut StepImports::default()),
    })
}

#[derive(Default)]
struct StepImports {
    sources: BTreeMap<(String, Option<String>), SourceWrite>,
}

#[derive(Default)]
struct SourceWrite {
    label: String,
    layers: BTreeMap<String, (String, Handle)>,
    drawn: Vec<(Handle, usize)>,
    drawn_on: BTreeMap<String, Vec<Handle>>,
    asked: BTreeMap<String, Vec<Handle>>,
    credits: Vec<String>,
    shared: Vec<(Handle, Option<String>, Vec<String>)>,
}

impl SourceWrite {
    fn take_credits(&mut self) {
        CREDITED_WRITES.with(|open| for credited in open.borrow_mut().iter_mut() {
            credited.held_by_import = true;
            if !credited.credits.iter().all(|credit| self.credits.contains(credit)) {
                add_credits(&mut self.credits, credited.credits.iter().cloned());
            }
        });
    }
}

impl StepImports {
    #[allow(clippy::too_many_arguments)]
    fn drew(&mut self, source: &str, origin: &Origin, label: &str, layer: &str, handle: Handle, size: usize, new: bool) {
        let write = self.sources.entry((source.trim().to_owned(), origin.service.clone())).or_default();
        if write.label.is_empty() {
            label.clone_into(&mut write.label);
        }
        write.layers.entry(normalize_name(layer)).or_insert_with(|| (layer.to_owned(), handle));
        if new {
            write.drawn.push((handle, size));
            write.drawn_on.entry(layer.to_owned()).or_default().push(handle);
            if let Some(asked) = &origin.asked {
                write.asked.entry(asked.clone()).or_default().push(handle);
            }
            write.take_credits();
        }
    }

    fn shares(&mut self, source: &str, origin: &Origin, label: &str, elements: Vec<(Handle, Option<String>, Vec<String>)>) {
        if elements.is_empty() {
            return;
        }
        let write = self.sources.entry((source.trim().to_owned(), origin.service.clone())).or_default();
        if write.label.is_empty() {
            label.clone_into(&mut write.label);
        }
        write.shared.extend(elements);
        write.take_credits();
    }

    fn take_back(&mut self, handles: &[Handle]) {
        let gone: HashSet<Handle> = handles.iter().copied().collect();
        for write in self.sources.values_mut() {
            write.drawn.retain(|(h, _)| !gone.contains(h));
            write.layers.retain(|_, (_, h)| !gone.contains(h));
        }
    }

    fn finish(self) {
        use crate::lang::tr;

        if self.sources.is_empty() {
            return;
        }
        let drew = |sheet: bool| self.sources.iter().any(|((source, _), write)| (source == SHEET_GROUP) == sheet && !write.drawn.is_empty());
        let (new_sheet, new_data) = (drew(true), drew(false));
        let mut record = GroupRecord::read();
        let before = record.clone();
        let mut drawing = None;
        let at = chrono::Utc::now().timestamp();
        for ((source, service), write) in self.sources {
            if write.layers.is_empty() && write.drawn.is_empty() && write.shared.is_empty() {
                continue;
            }
            let group = record.group_name(&source, &mut drawing);
            let id = match (write.drawn.first(), write.shared.first()) {
                (Some((first, _)), _) => Some(format!("{:X}", u64::from(*first))),
                (None, Some((first, ..))) => Some(ImportRecord::id_beside(*first)),
                (None, None) => None,
            };
            if let Some(id) = id {
                let mut import = ImportRecord {
                    id,
                    source,
                    group: group.clone(),
                    label: write.label,
                    at,
                    credits: write.credits,
                    layers: listings(write.drawn_on),
                    asked: listings(write.asked),
                    service,
                    shared: SharedElements::grouped(write.shared),
                    notes_what_it_shares: true,
                    ..ImportRecord::default()
                };
                let (elements, looks) = drawn_as_read(&write.drawn);
                import.set_elements(&elements);
                import.looks = listings(looks);
                if let Err(error) = import.write() {
                    CREDITS_DUE.with(|due| add_credits(&mut due.borrow_mut(), import.credits));
                    tell_of_an_unwritten_record(&error);
                }
            }
            queue_layer_group(&group, write.layers.into_values());
        }
        if record != before {
            if let Err(error) = record.write() {
                push_info(&format!("{} {error}", tr(
                    "Open Infra kon zijn laaggroepen niet vastleggen:",
                    "Open Infra could not record its layer groups:",
                )));
            }
        }
        if new_sheet {
            sheets_were_made_again();
        } else if new_data {
            tell_once_that_the_sheets_stay();
        }
    }
}

pub(crate) const SHEET_GROUP: &str = "Tekenblad";

fn this_drawing() -> usize {
    target().as_ref().map_or(0, drawing_key)
}

pub(crate) fn sheets_were_made_again() {
    shared().lock().unwrap().told_that_the_sheet_stays.remove(&this_drawing());
}

pub(crate) fn sheet_around(area: [f64; 4]) -> Vec<EntityType> {
    let all = sheets_that(|sheet| sheet.service.as_deref().and_then(corners_read).is_none_or(|of| are_around_each_other(of, area)));
    let within = |inner: [f64; 4], outer: [f64; 4]| inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3];
    let frames = |layer: &str| all.iter().filter(|part| part.common().layer.contains(layer)).map(boxed).collect::<Vec<_>>();
    let maps: Vec<_> = frames("TEKENBLAD_DEELKADER").into_iter().filter(|map| are_around_each_other(*map, area)).collect();
    let sheets: Vec<_> = frames("TEKENBLAD_KADER").into_iter().filter(|sheet| maps.iter().any(|map| within(*map, *sheet))).collect();
    all.iter().filter(|part| sheets.iter().any(|sheet| within(boxed(part), *sheet))).cloned().collect()
}

fn boxed(part: &EntityType) -> [f64; 4] {
    let around = part.as_entity().bounding_box();
    [around.min.x, around.min.y, around.max.x, around.max.y]
}

pub(crate) fn layers_of_the_sheets_beside(area: [f64; 4]) -> Result<HashSet<String>, String> {
    let sheets = sheets();
    let is_a_map_beside = |part: &EntityType| {
        let map = boxed(part);
        part.common().layer.contains("TEKENBLAD_DEELKADER") && map[0] < map[2] && map[1] < map[3] && !are_around_each_other(map, area)
    };
    if !sheets.iter().any(is_a_map_beside) {
        return Ok(HashSet::new());
    }
    let parts: HashSet<Handle> = sheets.iter().map(|part| part.common().handle).collect();
    let mut layers: HashSet<String> = sheets.into_iter().map(|part| part.common().layer.to_uppercase()).collect();
    for layer in layers.clone().iter().filter(|layer| !layer.contains("TEKENBLAD_")) {
        visit_query(serde_json::json!({"layer": layer, "layout": "Model"}), |e| {
            if !parts.contains(&e.common().handle) {
                layers.remove(layer);
            }
            Ok(())
        })?;
    }
    Ok(layers)
}

fn sheets() -> Vec<EntityType> {
    sheets_that(|_| true)
}

fn sheets_that(is_one: impl Fn(&ImportRecord) -> bool) -> Vec<EntityType> {
    let handles = ImportRecord::all().iter().filter(|import| import.source == SHEET_GROUP && is_one(import)).flat_map(ImportRecord::handles).collect::<Vec<_>>();
    let elements: Vec<(Handle, usize)> = handles.into_iter().map(|handle| (handle, UNKNOWN_SIZE)).collect();
    entities_bounded(&elements).unwrap_or_default().into_iter().flatten().collect()
}

fn no_sheet_holds(sheets: &[EntityType], area: [f64; 4]) -> bool {
    let frames = sheets.iter().filter(|part| part.common().layer.contains("TEKENBLAD_DEELKADER")).map(|frame| frame.as_entity().bounding_box());
    !frames.into_iter().any(|frame| frame.min.x <= area[0] && frame.min.y <= area[1] && frame.max.x >= area[2] && frame.max.y >= area[3])
}

fn tell_once_that_the_sheets_stay() {
    if shared().lock().unwrap().told_that_the_sheet_stays.contains(&this_drawing()) {
        return;
    }
    let standing = [("GIS_SHEET", !sheets().is_empty() || !crate::tekenblad::standing::in_the_drawing().is_empty()), ("CIV_SHEETS", crate::civiel::bladen::any())];
    let commands: Vec<&str> = standing.into_iter().filter(|(_, stands)| *stands).map(|(command, _)| command).collect();
    if commands.is_empty() {
        return;
    }
    shared().lock().unwrap().told_that_the_sheet_stays.insert(this_drawing());
    let again = commands.join(" / ");
    push_info(&crate::lang::tr_format!(
        "De tekenbladen gaan niet mee met wat nu in de tekening komt: hun legenda en bronnen blijven zoals ze waren. {again} maakt ze opnieuw.",
        "The drawing sheets do not follow what comes into the drawing now: their legend and sources stay as they were. {again} makes them again."
    ));
}

fn listings(handles: BTreeMap<String, Vec<Handle>>) -> BTreeMap<String, String> {
    handles.into_iter().map(|(what, handles)| (what, listed(handles.iter()))).collect()
}

type Element = (Handle, Option<(u64, usize)>);

fn drawn_as_read(drawn: &[(Handle, usize)]) -> (Vec<Element>, BTreeMap<String, Vec<Handle>>) {
    let mut elements = Vec::with_capacity(drawn.len());
    let mut looks: BTreeMap<String, Vec<Handle>> = BTreeMap::new();
    for group in drawn.chunks(HELD_AT_ONCE) {
        let read = entities_bounded(group).unwrap_or_default();
        let seen = crate::parallel::map(&read, |entity| {
            let entity = entity.as_ref()?;
            Some(((refresh::print_as_placed(entity), bincode::serialized_size(entity).map_or(0, |size| size as usize)), Look::of(entity).written()))
        });
        for ((handle, _), seen) in group.iter().zip(seen.into_iter().chain(std::iter::repeat(None))) {
            elements.push((*handle, seen.as_ref().map(|(print, _)| *print)));
            if let Some((_, look)) = seen {
                looks.entry(look).or_default().push(*handle);
            }
        }
    }
    (elements, looks)
}

const GROUP_NAME_LEN: usize = 60;

pub(crate) const CODE_LEN: usize = "-FFFFFF".len();

pub(crate) fn coded(text: &str, key: &str, max: usize) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.trim().bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    let code = format!("-{:06X}", hash & 0xFF_FFFF);
    let mut head = text.to_owned();
    head.truncate(head.floor_char_boundary(max - code.len()));
    format!("{}{code}", head.trim_end())
}

#[derive(Default)]
struct Claims {
    own: BTreeSet<String>,
    other: HashSet<String>,
}

impl Claims {
    fn record(&mut self, name: &str, same: bool) {
        if same {
            self.own.insert(name.to_owned());
        } else {
            self.other.insert(normalize_name(name));
        }
    }

    fn taken(&self, name: &str) -> bool {
        self.other.contains(&normalize_name(name))
    }

    fn known(&self, plain: &str) -> Option<&String> {
        self.own.get(plain).or_else(|| self.own.first().filter(|_| self.own.len() == 1))
    }

    fn resolve(&self, plain: &str, key: &str) -> Result<String, String> {
        let occupied = self.taken(plain);
        if self.own.contains(plain) || !occupied && self.own.is_empty() {
            return Ok(plain.to_owned());
        }
        let mut available = (!occupied).then(|| plain.to_owned());
        for i in 0..32 {
            let name = coded(plain, &format!("{key}/{plain}/{i}"), 60);
            if self.taken(&name) {
                continue;
            }
            if self.own.is_empty() || self.own.contains(&name) {
                return Ok(name);
            }
            available.get_or_insert(name);
        }
        available.ok_or_else(ambiguous_import)
    }
}

fn ambiguous_import() -> String {
    crate::lang::tr("Geen eenduidige laag voor deze import. Controleer de bestaande importen.",
        "Cannot identify a unique layer for this import. Check the existing imports.").into()
}

#[derive(Default)]
pub(crate) struct ImportNames {
    layers: Claims,
    sources: Claims,
    key: String,
}

impl ImportNames {
    pub(crate) fn read(source: &str, web: Option<(&str, &str)>) -> Result<Self, String> {
        let source = source.trim();
        let mut names = Self {
            key: match web {
                Some((service, topic)) => format!("{source}\n{service}\n{topic}"),
                None => source.to_owned(),
            },
            ..Self::default()
        };
        let matches = |group: &str, service: Option<&str>, asked: bool| match web {
            Some((server, _)) => asked && service == Some(server) && group.split('-').next() == source.split('-').next(),
            None => group == source,
        };
        let topic = web.map(|(_, topic)| topic).unwrap_or_default();
        for record in ImportRecord::those_readable()? {
            let same = matches(&record.source, record.service.as_deref(), record.asked.contains_key(topic));
            names.include(&record.source, same, record.layers.keys());
        }
        STEP_IMPORTS.with(|step| {
            for ((group, service), write) in step.borrow().iter().flat_map(|step| &step.sources) {
                let same = matches(group, service.as_deref(), write.asked.contains_key(topic));
                names.include(group, same, write.drawn_on.keys());
            }
        });
        Ok(names)
    }

    fn include<'a>(&mut self, source: &str, same: bool, layers: impl Iterator<Item = &'a String>) {
        self.sources.record(source, same);
        for layer in layers {
            self.layers.record(layer, same);
        }
    }

    pub(crate) fn layer(&self, name: &str) -> Result<String, String> {
        if name.contains(char::is_whitespace) && !self.layers.own.contains(name) && self.layers.taken(name) {
            return self.layers.resolve(&crate::emit::clean_name(name), &self.key);
        }
        self.layers.resolve(name, &self.key)
    }

    pub(crate) fn can_adopt(&self, layer: &str) -> bool {
        self.layers.own.is_empty() && !self.layers.taken(layer)
    }

    pub(crate) fn web(&self, layer: &str, source: &str) -> Result<(String, String), String> {
        let layer = self.layers.known(layer).map_or_else(|| self.layer(layer), |known| Ok(known.clone()))?;
        let source = source.trim();
        let group = self.sources.known(source).map_or_else(|| self.sources.resolve(source, &self.key), |known| Ok(known.clone()))?;
        Ok((layer, group))
    }
}

pub(crate) fn gis_layer(prefix: &str, raw: &str) -> String {
    import_layer(&crate::emit::layer_name(prefix, raw), &crate::emit::spaced_layer_name(prefix, raw))
}

pub(crate) fn file_layer(source: &str, raw: &str) -> Result<String, String> {
    ImportNames::read(source, None)?.layer(&gis_layer("GIS", raw))
}

pub(crate) fn map_layer(prefix: &str, raw: &str) -> (String, Option<String>) {
    (gis_layer(prefix, raw), crate::emit::layer_name_before_160(prefix, raw))
}

pub(crate) fn import_layer(name: &str, old: &str) -> String {
    let old = old.trim();
    if old != name && layer_exists(old) { old.into() } else { name.into() }
}

const VALUE_LAYERS_RECORD: &str = "WAARDELAGEN";

pub(crate) fn combination_layer(suggestion: &str, owner: &str, reserve: bool) -> Result<String, String> {
    const RECORD: &str = "WMS_LAYER_HANDLES_V1";
    let mut layers: BTreeMap<String, u64> = match json_record_read(RECORD) {
        Some(data) => serde_json::from_str(&data).map_err(|e| e.to_string())?,
        None => BTreeMap::new(),
    };
    let occupied = {
        let reader = document_reader();
        let view = reader.as_ref().and_then(|r| r.payload())
            .ok_or_else(|| crate::lang::tr("Kan de lagen van de tekening niet lezen.", "Cannot read the drawing layers."))?;
        if let Some(&handle) = layers.get(owner) {
            if let Some(layer) = view.layers.iter().find(|l| l.handle == handle) {
                return Ok(layer.name.as_str().to_owned());
            }
        }
        view.layers.iter().map(|l| normalize_name(l.name.as_str())).collect::<HashSet<_>>()
    };
    let name = std::iter::once(suggestion.to_owned())
        .chain((1..=occupied.len() + 32).map(|i| coded(suggestion, &format!("{owner}/{i}"), 60)))
        .find(|name| !occupied.contains(&normalize_name(name)))
        .ok_or_else(|| crate::lang::tr("Geen vrije laagnaam voor de kaart.", "No free layer name for the map."))?;
    if reserve {
        let operation = TableOperation::LayerCreate { config: LayerConfig {
            name: name.clone(), color: Some(Color::from_index(8)), ..Default::default()
        } };
        let PluginResponse::TableResult(created) = request(PluginRequest::TableOperation { operation })? else {
            return Err(crate::lang::tr("Kan de kaartlaag niet maken.", "Could not create the map layer.").into());
        };
        layers.insert(owner.into(), created?.value());
        json_record_write(RECORD, &serde_json::to_string(&layers).map_err(|e| e.to_string())?)?;
    }
    Ok(name)
}

#[derive(Default)]
pub(crate) struct ValueLayers {
    owners: Option<BTreeMap<String, String>>,
    new: BTreeMap<String, String>,
}

impl ValueLayers {
    fn stored() -> BTreeMap<String, String> {
        json_record_read(VALUE_LAYERS_RECORD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
    }

    pub(crate) fn choose(&mut self, wanted: impl IntoIterator<Item = (String, String, bool)>) -> HashMap<String, String> {
        let mut wanted: Vec<(String, String, bool)> = wanted.into_iter().collect();
        if wanted.is_empty() {
            return HashMap::new();
        }
        wanted.sort_by(|a, b| (a.2, &a.1).cmp(&(b.2, &b.1)));
        wanted.dedup_by(|a, b| a.1 == b.1);
        let owners = self.owners.get_or_insert_with(Self::stored);
        let mut layers = HashMap::new();
        for (name, old, spaced) in wanted {
            if old != name && layer_exists(&old) {
                layers.insert(old.clone(), old);
                continue;
            }
            let key = name.to_uppercase();
            let layer = match owners.get(&key) {
                Some(owner) if owner.eq_ignore_ascii_case(&old) => name,
                Some(_) => coded(&name, &old, 60),
                None if spaced && layer_exists(&name) => coded(&name, &old, 60),
                None => {
                    owners.insert(key.clone(), old.clone());
                    self.new.insert(key, old.clone());
                    name
                }
            };
            layers.insert(old, layer);
        }
        layers
    }

    pub(crate) fn remember(self) -> Result<(), String> {
        if self.new.is_empty() {
            return Ok(());
        }
        let mut owners = Self::stored();
        for (name, owner) in self.new {
            owners.entry(name).or_insert(owner);
        }
        json_record_write(VALUE_LAYERS_RECORD, &serde_json::to_string(&owners).map_err(|e| e.to_string())?)
    }
}

pub(crate) fn layer_exists(name: &str) -> bool {
    let rename = TableOperation::LayerRename { from: name.into(), to: name.into() };
    matches!(request(PluginRequest::TableOperation { operation: rename }), Ok(PluginResponse::TableResult(Err(e))) if e != format!("layer {name:?} does not exist"))
}

pub(crate) fn layer_group_name(raw: &str) -> String {
    let raw = raw.trim();
    let name = crate::emit::clean_name(raw);
    if name.chars().count() <= GROUP_NAME_LEN { name } else { coded(&name, raw, GROUP_NAME_LEN) }
}

pub(crate) fn file_name(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

const FILE_SOURCE: &str = "Bestand-";

pub(crate) fn file_source(path: &std::path::Path) -> String {
    format!("{FILE_SOURCE}{}", file_name(path))
}

fn names_a_folder(source: &str) -> bool {
    without_folder(source) != source
}

const TITLE_BLOCK: &str = "TEKENBLAD_TITELBLOK";

fn source_line(entity: &EntityType) -> Option<&str> {
    use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment::Left, TextVerticalAlignment::Middle};
    match entity {
        EntityType::Text(text) if text.common.layer.contains(TITLE_BLOCK) && (text.horizontal_alignment, text.vertical_alignment) == (Left, Middle) => Some(&text.value),
        _ => None,
    }
}

fn line_by_file(line: &str) -> String {
    line.split(" · ").map(|source| match without_folder(source) {
        named if named != source && source.ends_with('…') => "…",
        named => named,
    }).collect::<Vec<_>>().join(" · ")
}

fn shows_a_folder(entity: &EntityType) -> bool {
    source_line(entity).is_some_and(|line| line_by_file(line) != line)
        || entity.common().extended_data.get_record(XDATA_APP).is_some_and(|record| crate::plannen::sources(&record.values).iter().any(|source| names_a_folder(source)))
}

fn named_by_file(entity: &EntityType) -> EntityType {
    let mut named = entity.clone();
    let line = source_line(entity).map(line_by_file);
    if let (EntityType::Text(text), Some(line)) = (&mut named, line) {
        text.value = line;
    }
    if let Some(mut record) = entity.common().extended_data.get_record(XDATA_APP).cloned() {
        crate::plannen::rename_source(&mut record.values, without_folder);
        named.common_mut().extended_data.upsert_record(record);
    }
    named
}

fn without_folder(source: &str) -> &str {
    let on_windows = source.starts_with(r"\\") || source.chars().nth(1) == Some(':') && source.chars().nth(2).is_some_and(|c| c == '\\' || c == '/');
    if on_windows {
        source.rsplit(['\\', '/']).next().unwrap_or(source)
    } else if source.starts_with('/') {
        source.rsplit('/').next().unwrap_or(source)
    } else {
        source
    }
}

fn queue_layer_group(name: &str, layers: impl IntoIterator<Item = (String, Handle)>) {
    let Some(target) = target() else { return };
    let layers: Vec<(String, Handle)> = layers.into_iter().collect();
    if name.is_empty() || layers.is_empty() {
        return;
    }
    let drawing = drawing_key(&target);
    let mut s = shared().lock().unwrap();
    match s.layer_groups.iter_mut().find(|g| g.drawing == drawing && !g.deferred && g.name.eq_ignore_ascii_case(name)) {
        Some(waiting) => {
            for (layer, handle) in layers {
                if !waiting.layers.iter().any(|(w, _)| normalize_name(w) == normalize_name(&layer)) {
                    waiting.layers.push((layer, handle));
                }
            }
        }
        None => s.layer_groups.push(WaitingGroup { drawing, tab: target.tab_id, name: name.to_owned(), layers, deferred: false }),
    }
}

fn layer_group_lines(group: &str, layers: &[String]) -> Vec<String> {
    let names: Vec<&str> = layers.iter().map(String::as_str).filter(|l| !l.contains(char::is_whitespace)).collect();
    if names.is_empty() {
        return Vec::new();
    }
    let names = names.join(" ");
    vec![format!("LAYERGROUP ADD {group} {names}"), format!("LAYERGROUP NEW {group} {names}")]
}

const GROUP_RETRY: std::time::Duration = std::time::Duration::from_millis(if cfg!(test) { 20 } else { 2000 });

fn flush_layer_groups(deferred: bool) {
    use crate::lang::{tr, tr_format};

    let Some(target) = target() else { return };
    let drawing = drawing_key(&target);
    let waiting: Vec<WaitingGroup> = {
        let mut s = shared().lock().unwrap();
        let (mine, rest) = std::mem::take(&mut s.layer_groups).into_iter().partition(|g| g.drawing == drawing && (deferred || !g.deferred));
        s.layer_groups = rest;
        mine
    };
    let mut again = Vec::new();
    for mut group in waiting {
        let name = group.name.clone();
        if group.deferred && !still_drawn(&group.layers) {
            push_info(&tr_format!(
                "Laaggroep {name} vervalt: de import staat niet meer in de tekening.",
                "Layer group {name} lapses: the import is no longer in the drawing.",
            ));
            continue;
        }
        let layers: Vec<String> = group.layers.iter().map(|(l, _)| l.clone()).collect();
        let skipped = layers.iter().filter(|l| l.contains(char::is_whitespace)).count();
        match layer_group_lines(&name, &layers).into_iter().try_for_each(run_quiet) {
            Ok(()) if skipped > 0 => push_info(&tr_format!(
                "{skipped} laag/lagen met een spatie in de naam staan niet in laaggroep {name}.",
                "{skipped} layer(s) with a space in the name are not in layer group {name}.",
            )),
            Ok(()) => {}
            Err(e) if e.contains("already active") || e.contains("active document") => {
                if !group.deferred {
                    push_info(&tr_format!(
                        "Laaggroep {name} volgt zodra deze tekening actief is en er geen opdracht loopt.",
                        "Layer group {name} follows once this drawing is active and no command runs.",
                    ));
                }
                group.deferred = true;
                again.push(group);
            }
            Err(e) => push_info(&format!("{} {name}: {e}", tr("Laaggroep niet gemaakt:", "Layer group not made:"))),
        }
    }
    if again.is_empty() {
        return;
    }
    let mut s = shared().lock().unwrap();
    s.layer_groups.extend(again);
    if s.group_retries.insert(drawing) {
        drop(s);
        std::thread::spawn(move || with_command_context(target, None, None, retry_layer_groups));
    }
}

fn retry_layer_groups() {
    let Some(drawing) = target().as_ref().map(drawing_key) else { return };
    loop {
        std::thread::sleep(GROUP_RETRY);
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut s = shared().lock().unwrap();
            if !s.layer_groups.iter().any(|g| g.drawing == drawing) {
                s.group_retries.remove(&drawing);
                return;
            }
        }
        flush_layer_groups(true);
    }
}

fn still_drawn(layers: &[(String, Handle)]) -> bool {
    let handles: Vec<Handle> = layers.iter().map(|(_, h)| *h).collect();
    entities(&handles).map_or(true, |found| found.iter().any(Option::is_some))
}

pub(crate) fn run_quiet(line: String) -> Result<(), String> {
    use ocs_plugin_api::host::CommandRequest;
    match request(PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } }) {
        Ok(PluginResponse::CommandResult(Ok(outcome))) if outcome.error.is_none() && outcome.status == "completed" => Ok(()),
        Ok(PluginResponse::CommandResult(Ok(outcome))) => Err(outcome.error.unwrap_or(outcome.status)),
        Ok(PluginResponse::CommandResult(Err(error))) | Err(error) => Err(error),
        Ok(other) => Err(format!("{other:?}")),
    }
}

pub(crate) fn add_imported_entities(label: &str, group: &str, entities: Vec<EntityType>, position: Position) -> Result<Refreshed, String> {
    if entities.is_empty() {
        return Ok(Refreshed::default());
    }
    with_import_layers(label, Some(group), |layers| layers.write_entities(entities, position))
}

pub(crate) fn note_as_shared(label: &str, group: &str, standing: Vec<Handle>) {
    let elements = standing.into_iter().map(|handle| (handle, None, Vec::new())).collect();
    step_imports(|imports| imports.shares(group, &Origin::default(), label, elements));
}

pub(crate) fn append_entities(label: &str, group: Option<&str>, entities: Vec<EntityType>, originals: &[(Handle, String)]) -> Result<Vec<Handle>, String> {
    with_layer_writes(label, false, Locks::Open, group, |layers| {
        layers.replace_originals(originals, |layers| layers.write_entities_inner(entities, Some(label)))
    })
}

pub(crate) struct Placed {
    pub handles: Vec<Handle>,
    pub originals_removed: Result<(), String>,
}

pub(crate) fn replace_in(label: &str, new: Vec<EntityType>, originals: &[(Handle, String)], space: Handle, elsewhere: &str, before_removal: impl FnOnce(&[Handle]) -> Result<(), String>) -> Result<Placed, String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| {
        let mut placed = None;
        let replaced = layers.replace_originals(originals, |layers| {
            let handles = layers.write_entities_inner(new, Some(label))?;
            let owned = match handles.first() {
                Some(&first) => owner(first).and_then(|owner| if owner == space { Ok(()) } else { Err(elsewhere.into()) }),
                None => Ok(()),
            };
            owned.map_err(|error| take_back(label, &handles, error))?;
            before_removal(&handles)?;
            placed = Some(handles);
            Ok(())
        });
        match placed {
            Some(handles) => Ok(Placed { handles, originals_removed: replaced }),
            None => Err(replaced.err().unwrap_or_default()),
        }
    })
}

pub(crate) fn remove_replaced(label: &str, originals: &[(Handle, String)]) -> Result<(), String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| layers.remove_originals(originals))
}

pub(crate) fn owner(handle: Handle) -> Result<Handle, String> {
    entities(&[handle])?.into_iter().flatten().next().map(|e| e.common().owner_handle).ok_or_else(|| format!("{handle:?}?"))
}

fn take_back(label: &str, handles: &[Handle], error: String) -> String {
    let removed = remove_listed(label, handles, false).unwrap_or_default();
    took_back(&removed);
    match removed.len() == handles.len() {
        true => error,
        false => format!("{error}\n{}", not_all_taken_back()),
    }
}

pub(crate) fn write_records(label: &str, records: &[(Handle, String, ExtendedDataRecord)]) -> Result<Vec<bool>, String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| {
        layers.unlock(records.iter().map(|(_, layer, _)| layer.clone()))?;
        let writes = records.iter().map(|(handle, _, record)| PluginRequest::WriteRecord { handle: *handle, record: record.clone() });
        Ok(requests_together(writes)?.iter().map(|answer| matches!(answer, Ok(PluginResponse::Bool(true)))).collect())
    })
}

fn send_entities(entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    let count = entities.len();
    match request(PluginRequest::AddEntities(entities))? {
        PluginResponse::Handles(handles) if handles.len() == count => {
            drew(&handles);
            DRAWN.with(|d| {
                if let Some(drawn) = d.borrow_mut().as_mut() {
                    drawn.extend(handles.iter().filter(|h| !h.is_null()));
                }
            });
            Ok(handles)
        }
        _ => Err(crate::lang::tr("OCS bevestigde de toegevoegde elementen niet", "OCS did not confirm the added entities").into()),
    }
}

fn confirmed_entities(handles: Vec<Handle>) -> Result<Vec<Handle>, String> {
    if handles.iter().any(|h| h.is_null()) {
        return Err(crate::lang::tr(
            "OCS weigerde elementen. Controleer of de doellaag vergrendeld is.",
            "OCS rejected entities. Check whether the target layer is locked.",
        ).into());
    }
    Ok(handles)
}

impl ImportLayers {
    pub(crate) fn remove_originals(&mut self, originals: &[(Handle, String)]) -> Result<(), String> {
        self.replace_originals(originals, |_| Ok(()))
    }

    fn replace_originals<R>(&mut self, originals: &[(Handle, String)], add: impl FnOnce(&mut Self) -> Result<R, String>) -> Result<R, String> {
        let handles: Vec<Handle> = originals.iter().map(|(handle, _)| *handle).collect();
        let retiring = crate::identity::Retiring::read(&handles);
        retiring.announce();
        let mut removed = Vec::new();
        let result = (|| -> Result<R, String> {
            let added = add(self)?;
            self.unlock(originals.iter().map(|(_, layer)| layer.clone()))?;
            removed = remove_each(&handles);
            let gone: HashSet<Handle> = removed.iter().copied().collect();
            let left: Vec<Handle> = handles.iter().copied().filter(|h| !gone.contains(h)).collect();
            if !left.is_empty() {
                let remaining = entities(&left)?;
                removed.extend(left.iter().zip(&remaining).filter(|(_, e)| e.is_none()).map(|(&h, _)| h));
                if remaining.iter().any(Option::is_some) {
                    return Err(crate::lang::tr(
                        "OCS kon een origineel object niet verwijderen.",
                        "OCS could not remove an original entity.",
                    ).into());
                }
            }
            Ok(added)
        })();
        retiring.done(removed);
        let added = result?;
        if !originals.is_empty() {
            note_unsaved_changes();
        }
        Ok(added)
    }

    pub(crate) fn write_entities(&mut self, entities: Vec<EntityType>, position: Position) -> Result<Refreshed, String> {
        Ok(Refreshed { drawn: self.write_entities_inner(entities, None)?, position, ..Refreshed::default() })
    }

    fn write_entities_inner(&mut self, mut entities: Vec<EntityType>, rollback_label: Option<&str>) -> Result<Vec<Handle>, String> {
        let stamped = crate::identity::stamp_new(&mut entities);
        let written = self.add_batches(entities, rollback_label);
        note_unsaved_changes();
        let handles = written?;
        stamped.written(&handles);
        Ok(handles)
    }

    fn add_batches(&mut self, entities: Vec<EntityType>, rollback_label: Option<&str>) -> Result<Vec<Handle>, String> {
        let mut handles = Vec::with_capacity(entities.len());
        if let Err(error) = entity_batches(entities, |chunk| self.add(chunk, &mut handles)) {
            return Err(match rollback_label {
                Some(label) => take_back(label, &handles, error),
                None => error,
            });
        }
        Ok(handles)
    }
}

pub(crate) const COMMAND_ACTIVE: &str = "a command is already active; cancel it first";
#[derive(Default)]
struct Backdrop {
    surfaces: Vec<Handle>,
    pictures: Vec<Handle>,
}

impl Backdrop {
    fn forget(&mut self, gone: &[Handle]) {
        for lying in [&mut self.surfaces, &mut self.pictures] {
            lying.retain(|handle| !gone.contains(handle));
        }
    }
}

thread_local! {
    static STEP_BACKDROP: std::cell::RefCell<Backdrop> = std::cell::RefCell::default();
}

pub(crate) fn image_to_back(new: &[Handle]) {
    STEP_BACKDROP.with(|backdrop| backdrop.borrow_mut().pictures.extend_from_slice(new));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lies {
    Surface,
    Picture,
    Above,
}

impl Lies {
    fn of(entity: &EntityType) -> Self {
        match entity {
            EntityType::Mesh(_) if crate::object_data::fields(entity).next().is_some() || crate::identity::stored_id(entity).is_some() => Self::Surface,
            EntityType::RasterImage(_) => Self::Picture,
            _ => Self::Above,
        }
    }
}

struct Stacked {
    handle: Handle,
    key: Option<u64>,
    lies: Lies,
}

#[derive(Debug, PartialEq, Eq)]
struct Move {
    handles: Vec<Handle>,
    placement: DrawOrderPlacement,
}

fn lay_the_backdrop() {
    let Backdrop { surfaces, pictures } = STEP_BACKDROP.take();
    if surfaces.is_empty() && pictures.is_empty() {
        return;
    }
    let moves = match stack_around(&[surfaces.as_slice(), pictures.as_slice()].concat()) {
        Some(stack) => Ok(backdrop_moves(stack, !pictures.is_empty())),
        None => moves_without_the_stack(surfaces, pictures),
    };
    let laid = moves.and_then(|moves| moves.into_iter().try_for_each(|Move { handles, placement }| match request(PluginRequest::SetDrawOrder { handles, placement })? {
        PluginResponse::SetDrawOrderResult(result) => result,
        other => Err(format!("SetDrawOrder: {other:?}")),
    }));
    if let Err(why) = laid {
        push_info(&crate::lang::tr_format!("Getekend, maar niet achter de lijnen gelegd: {why}", "Drawn, but not put behind the lines: {why}"));
    }
}

fn moves_without_the_stack(drawn_surfaces: Vec<Handle>, new_pictures: Vec<Handle>) -> Result<Vec<Move>, String> {
    let to_back = |handles| Move { handles, placement: DrawOrderPlacement::Back };
    if new_pictures.is_empty() {
        return Ok(vec![to_back(drawn_surfaces)]);
    }
    let pictures = query(serde_json::json!({"type": "RASTERIMAGE"}))?;
    let space = pictures.iter().map(EntityType::common).find(|c| new_pictures.contains(&c.handle)).map(|c| c.owner_handle)
        .ok_or(crate::lang::tr("OCS gaf de geplaatste kaartbeelden niet terug", "OCS did not return the placed map images"))?;
    let mut surfaces = Vec::new();
    visit_query_pages(serde_json::json!({"type": "MESH", "xdata_app": XDATA_APP}), 4, |mesh| {
        if Lies::of(&mesh) == Lies::Surface && mesh.common().owner_handle == space {
            surfaces.push(mesh.common().handle);
        }
        Ok(())
    })?;
    let older = pictures.iter().map(EntityType::common).filter(|c| c.owner_handle == space && !new_pictures.contains(&c.handle)).map(|c| c.handle);
    let backdrop = surfaces.iter().copied().chain(older).chain(new_pictures.iter().copied()).collect();
    Ok([backdrop, surfaces].into_iter().filter(|handles: &Vec<Handle>| !handles.is_empty()).map(to_back).collect())
}

fn backdrop_moves(mut stack: Vec<Stacked>, with_pictures: bool) -> Vec<Move> {
    if !with_pictures {
        stack.iter_mut().filter(|one| one.lies == Lies::Picture).for_each(|picture| picture.lies = Lies::Above);
    }
    let lying = |lies: Lies| stack.iter().filter(move |one| one.lies == lies);
    let handles = |lies| lying(lies).map(|one| one.handle).collect::<Vec<_>>();
    let (surfaces, pictures, above) = (handles(Lies::Surface), handles(Lies::Picture), handles(Lies::Above));
    let keyed = stack.iter().all(|one| one.key.is_some());
    if keyed && stack.iter().map(|one| one.handle).eq(surfaces.iter().chain(&pictures).chain(&above).copied()) {
        return Vec::new();
    }
    let lowest = |lies| lying(lies).filter_map(|one| one.key).min().unwrap_or(u64::MAX);
    let under = |group: &[Handle], lowest_above: u64, above: &[Handle]| {
        let room_below = keyed && lowest_above > group.len() as u64;
        let references = if keyed { &above[..1] } else { above };
        Move { handles: group.to_vec(), placement: if room_below { DrawOrderPlacement::Back } else { DrawOrderPlacement::Under(references.to_vec()) } }
    };
    let mut moves = Vec::new();
    let mut lowest_above = lowest(Lies::Above);
    if !pictures.is_empty() && !above.is_empty() {
        moves.push(under(&pictures, lowest_above, &above));
        lowest_above = lowest_above.min(lowest(Lies::Surface)).saturating_sub(pictures.len() as u64);
    } else {
        lowest_above = lowest_above.min(lowest(Lies::Picture));
    }
    let above_surfaces = [pictures, above].concat();
    if !surfaces.is_empty() && !above_surfaces.is_empty() {
        moves.push(under(&surfaces, lowest_above, &above_surfaces));
    }
    moves
}

fn stack_around(new: &[Handle]) -> Option<Vec<Stacked>> {
    use ocs_plugin_api::host::codec::objects::ObjectType;
    let whole = |size| size >= SNAPSHOT_SAFE;
    let (seen, _, size) = view_entities(whole)?;
    let snapshot = if whole(size) { None } else { Some(full_snapshot().ok()?) };
    let entities: Vec<&EntityType> = match &snapshot {
        Some(drawing) => drawing.entities().collect(),
        None => seen.iter().collect(),
    };
    let new: HashSet<Handle> = new.iter().copied().collect();
    let space = entities.iter().map(|entity| entity.common()).find(|c| new.contains(&c.handle))?.owner_handle;
    let lifted: Option<HashMap<Handle, u64>> = snapshot.as_ref().map(|drawing| {
        drawing.objects.values().find_map(|object| match object {
            ObjectType::SortEntitiesTable(table) if table.block_owner_handle == space => {
                Some(table.entries().map(|entry| (entry.entity_handle, entry.sort_handle.value())).collect())
            }
            _ => None,
        }).unwrap_or_default()
    });
    let mut stack: Vec<Stacked> = entities.into_iter().filter(|entity| {
        let owner = entity.common().owner_handle;
        owner == space || owner.is_null()
    }).map(|entity| {
        let handle = entity.common().handle;
        Stacked { handle, key: lifted.as_ref().map(|keys| keys.get(&handle).copied().unwrap_or(handle.value())), lies: Lies::of(entity) }
    }).collect();
    stack.sort_unstable_by_key(|one| (one.key, one.handle.value()));
    Some(stack)
}

fn run_on_target(line: &str) -> Result<(), String> {
    run_whole(line, CommandRequest::Run { line: line.into() })
}

pub(crate) fn run_unseen(line: &str) -> Result<(), String> {
    run_whole(line, CommandRequest::RunQuiet { line: line.into() })
}

fn run_whole(line: &str, step: CommandRequest) -> Result<(), String> {
    match command_step(step)?.as_str() {
        "completed" => Ok(()),
        _ => Err(crate::lang::tr_format!("Open CAD Studio heeft '{line}' niet voltooid", "Open CAD Studio did not finish '{line}'")),
    }
}

pub(crate) fn command_step(step: CommandRequest) -> Result<String, String> {
    if matches!(step, CommandRequest::Start { .. }) {
        model_for_point(&target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?)?;
    }
    match request(PluginRequest::RunCommand { request: step.clone() })? {
        PluginResponse::CommandResult(result) => {
            let result = result?;
            match result.error {
                Some(error) => Err(error),
                None => Ok(result.status),
            }
        }
        other => Err(crate::lang::tr_format!("onverwacht antwoord op {step:?}: {other:?}", "unexpected answer to {step:?}: {other:?}")),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportError {
    pub message: String,
    pub left_output: bool,
}

impl From<String> for ImportError {
    fn from(message: String) -> Self {
        Self { message, left_output: false }
    }
}

impl From<&str> for ImportError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<ImportError> for String {
    fn from(e: ImportError) -> Self {
        e.message
    }
}

pub(crate) struct ImportedCloud<'a> {
    pub path: &'a str,
    pub layer: &'a str,
    pub group: &'a str,
    pub credit: Option<String>,
    pub position: Position,
    pub data: Vec<(&'static str, String)>,
    pub replaces: Option<Handle>,
}

pub(crate) fn attach_imported_cloud(path: &str, layer: &str, group: &str, credit: Option<String>, position: Position) -> Result<Refreshed, ImportError> {
    attach_cloud(ImportedCloud { path, layer, group, credit, position, data: Vec::new(), replaces: None })
}

pub(crate) fn attach_cloud(ImportedCloud { path, layer, group, credit, position, data, replaces }: ImportedCloud) -> Result<Refreshed, ImportError> {
    use ocs_plugin_api::host::HostSettingValue;
    use crate::lang::tr;

    if path.contains('"') {
        return Err(format!("{}: {path}", tr("Het pad bevat een aanhalingsteken: koppel het bestand met POINTCLOUDATTACH", "The path holds a quote: attach the file with POINTCLOUDATTACH")).into());
    }
    let label = tr("Puntenwolk importeren", "Import point cloud");
    with_writes_held(|| {
        let before: HashSet<Handle> = point_clouds(layer)?.iter().map(|e| e.common().handle).collect();
        let originals: Vec<(Handle, String)> = entities(&replaces.into_iter().collect::<Vec<_>>())?.into_iter().flatten().map(|e| (e.common().handle, e.common().layer.clone())).collect();
        with_import_layers(label, Some(group), |layers| crediting(credit, || layers.replace_originals(&originals, |layers| {
            ensure_layer(layer, Color::from_index(7));
            layers.unlock([layer.to_owned()])?;
            let get = PluginRequest::GetSystemVariable { name: "CLAYER".into() };
            let PluginResponse::SystemVariable(Some(HostSettingValue::Text(previous))) = request(get)? else {
                return Err(tr("OCS gaf de huidige laag niet terug", "OCS did not return the current layer").into());
            };
            let current = |name: &str| {
                match request(PluginRequest::SetSystemVariable {
                    name: "CLAYER".into(), value: HostSettingValue::Text(name.into()),
                })? {
                    PluginResponse::SystemVariableResult(Ok(_)) => Ok(()),
                    PluginResponse::SystemVariableResult(Err(error)) => Err(error),
                    other => Err(format!("CLAYER: {other:?}")),
                }
            };
            current(layer)?;
            drawing_in_model_space()?;
            let result = request(PluginRequest::RunCommand {
                request: CommandRequest::RunQuiet { line: format!("-POINTCLOUDATTACH \"{path}\" 0,0,0 1 0") },
            });
            let restore = current(&previous);
            match result? {
                PluginResponse::CommandResult(Ok(outcome)) if outcome.added == 1 && outcome.error.is_none() => {
                    drew_in_model_space();
                }
                PluginResponse::CommandResult(Ok(outcome)) => {
                    restore?;
                    return Err(outcome.error.unwrap_or_else(|| tr("OCS heeft de puntenwolk niet gekoppeld", "OCS did not attach the point cloud").into()));
                }
                PluginResponse::CommandResult(Err(error)) => {
                    restore?;
                    return Err(error);
                }
                other => {
                    restore?;
                    return Err(format!("POINTCLOUDATTACH: {other:?}"));
                }
            }
            let attached = point_clouds(layer).map(|now| now.into_iter().find(|e| !before.contains(&e.common().handle)));
            if let Ok(Some(cloud)) = &attached {
                drew(&[cloud.common().handle]);
            }
            restore?;
            let Some(mut cloud) = attached? else {
                return Err(tr("OCS gaf de gekoppelde puntenwolk niet terug", "OCS did not return the attached point cloud").into());
            };
            let stands = at_world_origin(&mut cloud);
            if !data.is_empty() {
                cloud.common_mut().extended_data.add_record(object_data(data));
            }
            if !stands || cloud.common().extended_data.get_record(XDATA_APP).is_some() {
                if let Err(error) = update_entities(label, vec![cloud.clone()]) {
                    let removed = matches!(request(PluginRequest::RemoveEntity { handle: cloud.common().handle }), Ok(PluginResponse::Bool(true)));
                    if removed {
                        took_back(&[cloud.common().handle]);
                        return Err(error);
                    }
                    return Err(format!("{error}. {}", tr(
                        "De puntenwolk is vergrendeld gekoppeld (POINTCLOUDLOCK 1) en staat in de huidige UCS, niet op zijn coördinaten. Ontgrendel en verplaats hem, of verwijder hem en importeer opnieuw met UCS Wereld",
                        "The point cloud was attached locked (POINTCLOUDLOCK 1) and sits in the current UCS, not at its coordinates. Unlock and move it, or erase it and import again in the World UCS",
                    )));
                }
            }
            layers.drew(&cloud, cloud.common().handle);
            Ok(Refreshed { drawn: vec![cloud.common().handle], position, ..Refreshed::default() })
        })))
        .map_err(|message| {
            let left_output = point_clouds(layer).map(|now| now.iter().any(|e| !before.contains(&e.common().handle))).unwrap_or(true);
            ImportError { message, left_output }
        })
    })
}

fn point_clouds(layer: &str) -> Result<Vec<EntityType>, String> {
    use ocs_plugin_api::host::codec::entities::ExtendedEntityData;

    let found = query(serde_json::json!({"layer": layer}))?;
    Ok(found
        .into_iter()
        .filter(|e| matches!(e, EntityType::Extended(x) if matches!(x.data, ExtendedEntityData::PointCloudEx(_))))
        .collect())
}

fn at_world_origin(cloud: &mut EntityType) -> bool {
    use ocs_plugin_api::host::codec::{entities::ExtendedEntityData, Vector3};

    let EntityType::Extended(extended) = cloud else { return true };
    let ExtendedEntityData::PointCloudEx(data) = &mut extended.data else { return true };
    let world = [Vector3::ZERO, Vector3::UNIT_X, Vector3::UNIT_Y, Vector3::UNIT_Z];
    let placed = [data.ucs_origin, data.ucs_x_direction, data.ucs_y_direction, data.ucs_z_direction];
    if placed == world {
        return true;
    }
    data.ucs_origin = Vector3::ZERO;
    data.ucs_x_direction = Vector3::UNIT_X;
    data.ucs_y_direction = Vector3::UNIT_Y;
    data.ucs_z_direction = Vector3::UNIT_Z;
    false
}

pub fn execute(command: &str) -> Result<(), String> {
    match request(PluginRequest::ExecuteCommand(command.into()))? {
        PluginResponse::Bool(false) => Err(crate::lang::tr_format!("Open CAD Studio voerde '{}' niet uit", "Open CAD Studio did not run '{}'", command.split_whitespace().next().unwrap_or(""))),
        _ => Ok(()),
    }
}

pub(crate) fn panel_updated(panel: &str, values: HashMap<String, ocs_plugin_api::dialog::DialogValue>) -> bool {
    matches!(request(PluginRequest::UpdatePanel { panel_id: panel.into(), values }), Ok(PluginResponse::PanelUpdated(true)))
}

pub fn zoom_extents() {
    let _ = zoom_keeping_selection("ZOOMEXTENTS");
}

fn project_area() -> Option<[f64; 4]> {
    site().zip(target()).map(|(site, target)| site.drawing_rect(target.unit_factor))
}

fn overlap(a: Rect, b: Rect) -> bool {
    a[2] >= b[0] && a[0] <= b[2] && a[3] >= b[1] && a[1] <= b[3]
}

fn model_space_is_in_front() -> bool {
    target().and_then(|t| system_variable(&t, "CTAB")).is_none_or(|tab| matches!(tab, HostSettingValue::Text(tab) if tab.eq_ignore_ascii_case("Model")))
}

pub(crate) fn handles_of_every_import() -> HashSet<Handle> {
    let just_drawn = STEP_DREW.with(|drawn| drawn.borrow().clone());
    ImportRecord::all().iter().flat_map(ImportRecord::handles).chain(just_drawn).collect()
}

pub(crate) fn handles_on_the_sheets() -> HashSet<Handle> {
    ImportRecord::all().iter().filter(|import| import.source == SHEET_GROUP).flat_map(ImportRecord::handles).collect()
}

fn drawing_was_empty_before_this_step() -> bool {
    if STEP_REMOVED_WHAT_STOOD.get() {
        return false;
    }
    let drawn = STEP_DREW.with(|drawn| drawn.borrow().len() as u64);
    query_page(&serde_json::json!({"layout": "Model", "limit": 1})).is_ok_and(|page| page.count <= drawn)
}

pub(crate) struct Sight {
    area: Option<Rect>,
    in_view: bool,
}

impl Sight {
    fn of_project_area() -> Self {
        let area = project_area();
        Self { area, in_view: area.zip(view_rect()).is_some_and(|(area, view)| overlap(area, view)) }
    }

    pub(crate) fn of_placed(placed: &[EntityType]) -> Self {
        let any_reaches = |area: Rect| placed.iter().any(|entity| reaches(entity, area));
        if project_area().is_none_or(any_reaches) {
            return Self::of_project_area();
        }
        Self { area: placed.iter().filter_map(extent).reduce(union), in_view: view_rect().is_some_and(any_reaches) }
    }
}

pub(crate) fn show(sight: &Sight) {
    if !model_space_is_in_front() {
        return;
    }
    match sight.area {
        Some(_) if sight.in_view && !drawing_was_empty_before_this_step() => {}
        Some([w, s, e, n]) => drop(zoom_window([w, s], [e, n])),
        None => zoom_extents(),
    }
}

pub(crate) fn show_paper([wide, high]: [f64; 2]) {
    let beside = wide.max(high) / 50.0;
    let _ = zoom_keeping_selection(&format!("ZOOM W {},{} {},{}", -beside, -beside, wide + beside, high + beside));
}

pub(crate) fn show_whole_sheet() {
    let _ = zoom_keeping_selection("ZOOMEXTENTS");
}

pub(crate) fn show_project_area() {
    show(&Sight::of_project_area());
}

pub fn zoom_window(min: [f64; 2], max: [f64; 2]) -> Result<(), String> {
    zoom_keeping_selection(&format!("ZOOM W {},{} {},{}", min[0], min[1], max[0], max[1]))
}

fn zoom_keeping_selection(line: &str) -> Result<(), String> {
    let kept = selection_now().unwrap_or_default();
    run_on_target(line)?;
    if !kept.is_empty() {
        let _ = select(&kept);
    }
    Ok(())
}

pub fn view_rect() -> Option<[f64; 4]> {
    let get = |name: &str| match request(PluginRequest::GetSystemVariable { name: name.into() }) {
        Ok(PluginResponse::SystemVariable(value)) => value,
        _ => None,
    };
    let numbers = |value: Option<ocs_plugin_api::host::HostSettingValue>| -> Vec<f64> {
        match value {
            Some(ocs_plugin_api::host::HostSettingValue::Text(t)) => t.split(',').filter_map(|p| p.trim().parse().ok()).collect(),
            Some(ocs_plugin_api::host::HostSettingValue::Number(n)) => vec![n],
            _ => Vec::new(),
        }
    };
    let [height] = numbers(get("VIEWSIZE"))[..] else { return None };
    let [x, y, ..] = numbers(get("VIEWCTR"))[..] else { return None };
    let [w, h] = numbers(get("SCREENSIZE"))[..] else { return None };
    let width = height * w / h;
    (height > 0.0 && width.is_finite() && width > 0.0).then(|| [x - width / 2.0, y - height / 2.0, x + width / 2.0, y + height / 2.0])
}

pub fn beside_drawing(suffix: &str) -> PathBuf {
    let target = target();
    let tab = target.as_ref().map_or(0, |t| t.tab_id);
    file_beside(target.and_then(|t| t.doc_path), tab, suffix)
}

fn session_started() -> &'static str {
    static STARTED: OnceLock<String> = OnceLock::new();
    STARTED.get_or_init(|| chrono::Local::now().format("%Y%m%d-%H%M%S").to_string())
}

fn file_beside(doc: Option<PathBuf>, tab: u64, suffix: &str) -> PathBuf {
    let suffix: String = suffix.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let suffix = suffix.as_str();
    match doc {
        Some(p) => {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("tekening").to_string();
            p.parent().map(|d| d.join(format!("{stem}_{suffix}"))).unwrap_or_else(|| crate::gis::servers::config_dir().join(suffix))
        }
        None => crate::gis::servers::config_dir().join(format!("{}-{}-{tab}_{suffix}", crate::lang::tr("tekening", "drawing"), session_started())),
    }
}

pub fn drawing_name() -> String {
    target().and_then(|t| t.doc_path).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| crate::lang::tr("(niet opgeslagen tekening)", "(unsaved drawing)").into())
}

const PICTURE_FOLDERS: &str = "OCS_OWN_FOLDERS";
const PICTURES: &str = "OPEN_INFRA";

fn waiting_pictures() -> PathBuf {
    crate::gis::servers::config_dir().join("GIS")
}

fn recorded_folder() -> Option<String> {
    let (_, entries) = xrecords_read(&[PICTURE_FOLDERS.into()], &[PICTURES]).ok()?.into_iter().next()?;
    Some(record_text(entries))
}

pub fn image_dir() -> PathBuf {
    let Some(t) = target() else { return waiting_pictures() };
    let path = match request_on(&t, PluginRequest::DocumentPath { tab_id: t.tab_id }) {
        Ok(PluginResponse::DocumentPath(path)) => path.map(PathBuf::from).map(in_its_folder),
        _ => t.doc_path,
    };
    let Some(path) = path else { return waiting_pictures() };
    if let Some(name) = recorded_folder().filter(|n| n.ends_with("_GIS") && file_name(std::path::Path::new(n)) == *n) {
        if let Some(parent) = path.parent() {
            return parent.join(name);
        }
    }
    file_beside(Some(path), t.tab_id, "GIS")
}

fn register_pictures(entities: &[EntityType]) -> Result<(), String> {
    let Some(dir) = entities.iter().find_map(|e| match e {
        EntityType::RasterImage(image) => std::path::Path::new(&image.file_path).parent().filter(|dir| dir.is_absolute()),
        _ => None,
    }) else { return Ok(()) };
    if dir != image_dir() {
        return Err(crate::lang::tr("De tekening is tijdens het ophalen opgeslagen op een andere plek. Haal het beeld opnieuw op.", "The drawing was saved to a different location during the import. Fetch the picture again.").into());
    }
    let name = if dir == waiting_pictures() { dir.to_string_lossy().into_owned() } else { file_name(dir) };
    if recorded_folder().as_ref() == Some(&name) {
        return Ok(());
    }
    xrecords_write(&[PICTURE_FOLDERS.into()], vec![(PICTURES.into(), vec![XRecordEntry::string(1, name)])])
}

pub fn picture_folder_notice(image: &std::path::Path) -> String {
    let Some(dir) = image.parent() else { return String::new() };
    if dir == waiting_pictures() {
        crate::lang::tr("Bij het opslaan komt het beeld in de map <tekening>_GIS naast de tekening. Stuur die map mee.", "Saving places the picture in <drawing>_GIS next to the drawing. Send that folder too.").into()
    } else {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        crate::lang::tr_format!("Stuur de map {name} mee met de tekening.", "Send the {name} folder with the drawing.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_lie_under_pictures_and_pictures_under_the_rest() {
        use Lies::{Above, Picture, Surface};
        const BACK: DrawOrderPlacement = DrawOrderPlacement::Back;
        let handles = |values: &[u64]| values.iter().copied().map(Handle::new).collect::<Vec<_>>();
        let under = |values: &[u64]| DrawOrderPlacement::Under(handles(values));
        let moves = |stack: &[(u64, Option<u64>, Lies)], with_pictures| {
            let stack = stack.iter().map(|&(handle, key, lies)| Stacked { handle: Handle::new(handle), key, lies }).collect();
            backdrop_moves(stack, with_pictures).into_iter().map(|one| (one.handles, one.placement)).collect::<Vec<_>>()
        };

        let photo_over_an_older_terrain = [(12, Some(12), Above), (20, Some(20), Surface), (30, Some(30), Picture)];
        assert_eq!(moves(&photo_over_an_older_terrain, true), [(handles(&[30]), BACK), (handles(&[20]), BACK)]);
        assert_eq!(moves(&photo_over_an_older_terrain, false), [(handles(&[20]), BACK)]);

        let terrain_after_the_photo = [(30, Some(11), Picture), (12, Some(12), Above), (40, Some(40), Surface)];
        assert_eq!(moves(&terrain_after_the_photo, false), [(handles(&[40]), BACK)]);

        let no_room_below = [(40, Some(1), Surface), (30, Some(2), Picture), (12, Some(3), Above), (50, Some(50), Surface), (60, Some(60), Picture)];
        assert_eq!(moves(&no_room_below, false), [(handles(&[40, 50]), under(&[30]))]);
        assert_eq!(moves(&no_room_below, true), [(handles(&[30, 60]), BACK), (handles(&[40, 50]), under(&[30]))]);

        let order_unknown = [(12, None, Above), (13, None, Above), (20, None, Surface), (30, None, Picture)];
        assert_eq!(moves(&order_unknown, true), [(handles(&[30]), under(&[12, 13])), (handles(&[20]), under(&[30, 12, 13]))]);

        let in_order = [(40, Some(9), Surface), (30, Some(10), Picture), (12, Some(12), Above)];
        assert!(moves(&in_order, true).is_empty() && moves(&in_order, false).is_empty());
    }

    pub(super) fn cloud(handle: u64, origin: ocs_plugin_api::host::codec::Vector3) -> EntityType {
        use ocs_plugin_api::host::codec::entities::{EntityCommon, ExtendedEntity, ExtendedEntityData, PointCloudExData};
        use ocs_plugin_api::host::codec::Vector3;

        let mut common = EntityCommon::new();
        common.handle = Handle::new(handle);
        common.layer = "GIS-AHN5 PUNTENWOLK".into();
        EntityType::Extended(Box::new(ExtendedEntity {
            common,
            data: ExtendedEntityData::PointCloudEx(PointCloudExData {
                class_version: 1,
                extents_min: Vector3::ZERO,
                extents_max: Vector3::new(883.0, 294.0, 30.0),
                ucs_origin: origin,
                ucs_x_direction: Vector3::UNIT_X,
                ucs_y_direction: Vector3::UNIT_Y,
                ucs_z_direction: Vector3::UNIT_Z,
                locked: false,
                definition_handle: Handle::NULL,
                reactor_handle: Handle::NULL,
                name: "ahn5".into(),
                show_intensity: false,
                show_cropping: true,
                hidden_scans: Vec::new(),
                hidden_regions: Vec::new(),
                stylization_type: 1,
                intensity_color_scheme: String::new(),
                current_color_scheme: String::new(),
                classification_color_scheme: String::new(),
                elevation_min: 0.0,
                elevation_max: 0.0,
                intensity_min: 0,
                intensity_max: 100,
                intensity_out_of_range_behavior: 1,
                elevation_out_of_range_behavior: 1,
                elevation_apply_to_fixed_range: false,
                intensity_as_gradient: true,
                elevation_as_gradient: false,
                croppings: Vec::new(),
            }),
        }))
    }

    #[test]
    fn an_attached_cloud_is_put_on_its_layer_at_the_origin() {
        use ocs_plugin_api::host::codec::entities::ExtendedEntityData;
        use ocs_plugin_api::host::codec::Vector3;
        use ocs_plugin_api::host::{CommandOutcome, EntityPage, HostSettingValue};

        #[derive(Default)]
        struct Host {
            clouds: Mutex<Vec<EntityType>>,
            lines: Mutex<Vec<String>>,
            updated: Mutex<Vec<EntityType>>,
            layers: Mutex<Vec<String>>,
            removed: Mutex<Vec<Handle>>,
            refuse: bool,
            locked: bool,
        }
        impl PluginRequestSender for Host {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                if let PluginRequest::RemoveEntities { handles } = req {
                    return Ok(PluginResponse::Bools(handles.into_iter().map(|handle| matches!(self.request(PluginRequest::RemoveEntity { handle }), Ok(PluginResponse::Bool(true)))).collect()));
                }
                Ok(match req {
                    PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } } => {
                        self.lines.lock().unwrap().push(line);
                        self.clouds.lock().unwrap().push(cloud(0xE13, Vector3::new(-18.8, -10.66, 0.0)));
                        PluginResponse::CommandResult(Ok(CommandOutcome { status: "completed".into(), added: 1, ..Default::default() }))
                    }
                    PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::Error("no shared view in the test host".into()),
                    PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
                    PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
                    PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
                    PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::new(1))),
                    PluginRequest::QueryEntities { query } => {
                        assert!(query.contains(r#""layer":"GIS-AHN5 PUNTENWOLK""#), "{query}");
                        let entities = self.clouds.lock().unwrap().clone();
                        PluginResponse::EntityPage(Ok(EntityPage { count: entities.len() as u64, entities, next_offset: None }))
                    }
                    PluginRequest::GetEntitiesBatch { handles } => {
                        let clouds = self.clouds.lock().unwrap();
                        PluginResponse::GetEntitiesBatchResult(Ok(handles.iter().map(|h| clouds.iter().find(|c| c.common().handle == *h).cloned()).collect()))
                    }
                    PluginRequest::UpdateEntitiesTransaction { entities, .. } => {
                        self.updated.lock().unwrap().extend(entities);
                        PluginResponse::EntityTransactionResult(if self.refuse { Err("refused".into()) } else { Ok(()) })
                    }
                    PluginRequest::GetSystemVariable { .. } => PluginResponse::SystemVariable(Some(HostSettingValue::Text("0".into()))),
                    PluginRequest::SetSystemVariable { value: HostSettingValue::Text(layer), .. } => {
                        self.layers.lock().unwrap().push(layer.clone());
                        PluginResponse::SystemVariableResult(Ok(HostSettingValue::Text(layer)))
                    }
                    PluginRequest::AddLayer(_) => PluginResponse::OptHandle(None),
                    PluginRequest::AddEntities(probes) => PluginResponse::Handles(vec![Handle::new(0xF00); probes.len()]),
                    PluginRequest::RemoveEntity { handle } => {
                        let refused = self.locked && handle == Handle::new(0xE13);
                        if !refused {
                            self.removed.lock().unwrap().push(handle);
                            self.clouds.lock().unwrap().retain(|c| c.common().handle != handle);
                        }
                        PluginResponse::Bool(!refused)
                    }
                    PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                    PluginRequest::ListXRecords { .. } => PluginResponse::XRecordNames(Ok(Vec::new())),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::SetDirty => PluginResponse::Ok,
                    PluginRequest::PushInfo(_) => PluginResponse::Ok,
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        let run = |refuse: bool, locked: bool| {
            let host = Arc::new(Host { refuse, locked, ..Host::default() });
            host.clouds.lock().unwrap().push(cloud(0xA0, Vector3::new(5.0, 5.0, 0.0)));
            let target = Target { sender: host.clone(), tab_id: 158, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
            let result = with_command_context(target, None, None, || attach_imported_cloud("/home/x/OIS leerproject_GIS/ahn5.rcs", "GIS-AHN5 PUNTENWOLK", "AHN", None, Position::made_in_the_drawing()));
            (host, result)
        };

        let (host, result) = run(false, false);
        result.unwrap();
        assert_eq!(*host.lines.lock().unwrap(), [r#"-POINTCLOUDATTACH "/home/x/OIS leerproject_GIS/ahn5.rcs" 0,0,0 1 0"#]);
        assert_eq!(*host.layers.lock().unwrap(), ["GIS-AHN5 PUNTENWOLK", "0"]);
        let updated = host.updated.lock().unwrap();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].common().handle, Handle::new(0xE13));
        assert_eq!(updated[0].common().layer, "GIS-AHN5 PUNTENWOLK");
        let EntityType::Extended(extended) = &updated[0] else { panic!("not a point cloud") };
        let ExtendedEntityData::PointCloudEx(data) = &extended.data else { panic!("not a point cloud") };
        assert_eq!(data.ucs_origin, Vector3::ZERO);
        assert!(host.removed.lock().unwrap().iter().all(|h| *h == Handle::new(0xF00)));
        drop(updated);

        let (host, result) = run(true, false);
        let error = result.unwrap_err();
        assert!(!error.message.contains("POINTCLOUDLOCK") && !error.left_output);
        assert!(host.removed.lock().unwrap().contains(&Handle::new(0xE13)));

        let (host, result) = run(true, true);
        let error = result.unwrap_err();
        assert!(error.message.contains("POINTCLOUDLOCK 1") && error.left_output);
        assert!(!host.removed.lock().unwrap().contains(&Handle::new(0xE13)));

        let refused = Target { sender: Arc::new(Host::default()), tab_id: 158, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let quoted = with_command_context(refused, None, None, || attach_imported_cloud("/home/x/a\"b.rcs", "GIS-X", "AHN", None, Position::made_in_the_drawing()));
        let error = quoted.unwrap_err();
        assert!(error.message.contains("POINTCLOUDATTACH") && !error.left_output);
    }

    #[test]
    fn overlapping_cloud_imports_each_handle_their_own_cloud() {
        use ocs_plugin_api::host::codec::entities::ExtendedEntityData;
        use ocs_plugin_api::host::codec::Vector3;
        use ocs_plugin_api::host::{CommandOutcome, EntityPage, HostSettingValue};
        use std::sync::mpsc;
        use std::time::Duration;

        const SHIFTED: Vector3 = Vector3::new(-18.8, -10.66, 0.0);
        let handle_of = |path: &str| Handle::new(if path.contains("a.rcs") { 0xA1 } else { 0xB1 });

        struct Host {
            clouds: Mutex<Vec<EntityType>>,
            updated: Mutex<Vec<(String, Handle)>>,
            refuse: Option<Handle>,
            pause_at: usize,
            answer_after: bool,
            queries: Mutex<usize>,
            paused: Mutex<Option<mpsc::Sender<()>>>,
            resume: Mutex<Option<mpsc::Receiver<()>>>,
        }
        impl Host {
            fn page(&self) -> PluginResponse {
                let entities = self.clouds.lock().unwrap().clone();
                PluginResponse::EntityPage(Ok(EntityPage { count: entities.len() as u64, entities, next_offset: None }))
            }
        }
        impl PluginRequestSender for Host {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                if let PluginRequest::RemoveEntities { handles } = req {
                    return Ok(PluginResponse::Bools(handles.into_iter().map(|handle| matches!(self.request(PluginRequest::RemoveEntity { handle }), Ok(PluginResponse::Bool(true)))).collect()));
                }
                let me = std::thread::current().name().unwrap_or_default().to_string();
                Ok(match req {
                    PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } } => {
                        let handle = if line.contains("a.rcs") { 0xA1 } else { 0xB1 };
                        self.clouds.lock().unwrap().push(cloud(handle, SHIFTED));
                        PluginResponse::CommandResult(Ok(CommandOutcome { status: "completed".into(), added: 1, ..Default::default() }))
                    }
                    PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::Error("no shared view in the test host".into()),
                    PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
                    PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
                    PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
                    PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::new(1))),
                    PluginRequest::QueryEntities { .. } if me == "a" => {
                        let n = { let mut q = self.queries.lock().unwrap(); *q += 1; *q };
                        if n != self.pause_at {
                            return Ok(self.page());
                        }
                        let before = self.page();
                        self.paused.lock().unwrap().take().unwrap().send(()).unwrap();
                        let _ = self.resume.lock().unwrap().take().unwrap().recv_timeout(Duration::from_millis(500));
                        if self.answer_after { self.page() } else { before }
                    }
                    PluginRequest::QueryEntities { .. } => self.page(),
                    PluginRequest::GetEntitiesBatch { handles } => {
                        let clouds = self.clouds.lock().unwrap();
                        PluginResponse::GetEntitiesBatchResult(Ok(handles.iter().map(|h| clouds.iter().find(|c| c.common().handle == *h).cloned()).collect()))
                    }
                    PluginRequest::UpdateEntitiesTransaction { entities, .. } => {
                        let mut clouds = self.clouds.lock().unwrap();
                        for e in entities {
                            let handle = e.common().handle;
                            self.updated.lock().unwrap().push((me.clone(), handle));
                            if self.refuse == Some(handle) {
                                return Ok(PluginResponse::EntityTransactionResult(Err("refused".into())));
                            }
                            for c in clouds.iter_mut().filter(|c| c.common().handle == handle) {
                                *c = e.clone();
                            }
                        }
                        PluginResponse::EntityTransactionResult(Ok(()))
                    }
                    PluginRequest::GetSystemVariable { .. } => PluginResponse::SystemVariable(Some(HostSettingValue::Text("0".into()))),
                    PluginRequest::SetSystemVariable { value, .. } => PluginResponse::SystemVariableResult(Ok(value)),
                    PluginRequest::AddLayer(_) => PluginResponse::OptHandle(None),
                    PluginRequest::AddEntities(probes) => PluginResponse::Handles(vec![Handle::new(0xF00); probes.len()]),
                    PluginRequest::RemoveEntity { handle } => {
                        self.clouds.lock().unwrap().retain(|c| c.common().handle != handle);
                        PluginResponse::Bool(true)
                    }
                    PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                    PluginRequest::ListXRecords { .. } => PluginResponse::XRecordNames(Ok(Vec::new())),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::SetDirty => PluginResponse::Ok,
                    PluginRequest::PushInfo(_) => PluginResponse::Ok,
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        let run = |refuse: Option<Handle>, pause_at: usize, answer_after: bool| {
            let (paused_tx, paused_rx) = mpsc::channel();
            let (resume_tx, resume_rx) = mpsc::channel();
            let host = Arc::new(Host {
                clouds: Mutex::new(vec![cloud(0xA0, Vector3::new(5.0, 5.0, 0.0))]),
                updated: Mutex::default(),
                refuse,
                pause_at,
                answer_after,
                queries: Mutex::new(0),
                paused: Mutex::new(Some(paused_tx)),
                resume: Mutex::new(Some(resume_rx)),
            });
            let import = |name: &str, host: &Arc<Host>| {
                let target = Target { sender: host.clone(), tab_id: 177, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
                let path = format!("/home/x/{name}.rcs");
                std::thread::Builder::new().name(name.into()).spawn(move || {
                    with_command_context(target, None, None, || attach_imported_cloud(&path, "GIS-AHN5 PUNTENWOLK", "AHN", None, Position::made_in_the_drawing()))
                }).unwrap()
            };
            let a = import("a", &host);
            paused_rx.recv_timeout(Duration::from_secs(10)).expect("import a reached its pause");
            let b = import("b", &host);
            let b = std::thread::spawn(move || {
                let result = b.join().unwrap();
                let _ = resume_tx.send(());
                result
            });
            let (a, b) = (a.join().unwrap(), b.join().unwrap());
            (host, a, b)
        };
        let origin = |host: &Host, handle: Handle| {
            let clouds = host.clouds.lock().unwrap();
            let c = clouds.iter().find(|c| c.common().handle == handle).expect("cloud in the drawing");
            let EntityType::Extended(x) = c else { panic!("not a point cloud") };
            let ExtendedEntityData::PointCloudEx(data) = &x.data else { panic!("not a point cloud") };
            data.ucs_origin
        };

        let (host, a, b) = run(None, 1, false);
        a.unwrap();
        b.unwrap();
        assert_eq!(origin(&host, handle_of("a.rcs")), Vector3::ZERO, "a's cloud left in the UCS: {:?}", host.updated.lock().unwrap());
        assert_eq!(origin(&host, handle_of("b.rcs")), Vector3::ZERO);
        let mut updated = host.updated.lock().unwrap().clone();
        updated.sort();
        assert_eq!(updated, [("a".to_string(), handle_of("a.rcs")), ("b".to_string(), handle_of("b.rcs"))]);

        let (host, a, b) = run(Some(handle_of("a.rcs")), 3, true);
        let error = a.unwrap_err();
        assert!(!error.left_output, "b's cloud counted as a's leftover: {}", error.message);
        b.unwrap();
        assert_eq!(origin(&host, handle_of("b.rcs")), Vector3::ZERO);
    }

    #[test]
    fn adopt_layer_reports_only_a_real_refusal() {
        struct Sender(&'static str);
        impl PluginRequestSender for Sender {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                let PluginRequest::TableOperation { operation: TableOperation::LayerRename { from, to } } = req else {
                    panic!("unexpected request: {req:?}");
                };
                assert_eq!((from.as_str(), to.as_str()), ("GIS-WMS-DTM 0-5M", "GIS-WMS-DTM 0.5M"));
                Ok(PluginResponse::TableResult(if self.0.is_empty() { Ok(Handle::new(7)) } else { Err(self.0.into()) }))
            }
        }
        let adopt = |answer| {
            let target = Target { sender: Arc::new(Sender(answer)), tab_id: 160, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
            with_command_context(target, None, None, || adopt_layer("GIS-WMS-DTM 0-5M", "GIS-WMS-DTM 0.5M"))
        };
        assert_eq!(adopt(""), Ok(()));
        assert_eq!(adopt(r#"layer "GIS-WMS-DTM 0-5M" does not exist"#), Ok(()));
        assert_eq!(adopt(r#"layer "GIS-WMS-DTM 0.5M" already exists"#), Ok(()));
        assert!(adopt("the layer could not be renamed").is_err());
    }

    #[test]
    fn entity_chunks_share_one_undo_group() {
        use ocs_plugin_api::host::codec::entities::Point;
        use ocs_plugin_api::host::PluginRequestError;

        #[derive(Default)]
        struct Sender(Mutex<Vec<&'static str>>);
        impl PluginRequestSender for Sender {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                let (name, response) = match req {
                    PluginRequest::BeginUndoGroup { .. } => ("begin", PluginResponse::Ok),
                    PluginRequest::EndUndoGroup => ("end", PluginResponse::Ok),
                    PluginRequest::PushUndo { .. } => ("push", PluginResponse::Ok),
                    PluginRequest::AddEntities(ents) => {
                        let name = if ents.len() == 2 { "first chunk" } else { "second chunk" };
                        (name, PluginResponse::Handles(vec![Handle::new(1); ents.len()]))
                    }
                    PluginRequest::SetDirty => return Ok(PluginResponse::Ok),
                    PluginRequest::ReadXRecord { .. } => return Ok(PluginResponse::XRecordEntries(Ok(Vec::new()))),
                    PluginRequest::GetSystemVariable { .. } => return Ok(PluginResponse::SystemVariable(None)),
                    other => panic!("unexpected request: {other:?}"),
                };
                self.0.lock().unwrap().push(name);
                Ok(response)
            }
        }

        let sender = Arc::new(Sender::default());
        let drawing = Target { sender: sender.clone(), tab_id: 141, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let point = EntityType::Point(Point::from_coords(1.0, 2.0, 0.0));
        BATCH_BYTES_IN_TEST.set(2 * sent_size(&point));
        let points = vec![point; 3];
        let count = with_command_context(drawing, None, None, || add_entities("Import", points)).unwrap();
        assert_eq!(count, 3);
        assert_eq!(*sender.0.lock().unwrap(), ["begin", "first chunk", "second chunk", "end"]);
    }

    #[test]
    fn a_name_stays_one_file_beside_the_drawing() {
        let doc = PathBuf::from("/werkmap/tekening.dwg");
        assert_eq!(file_beside(Some(doc.clone()), 1, "punten.csv"), PathBuf::from("/werkmap/tekening_punten.csv"));
        let out = file_beside(Some(doc.clone()), 1, "corridor_a/../../../outside/overwrite.csv");
        assert_eq!(out, PathBuf::from("/werkmap/tekening_corridor_a_.._.._.._outside_overwrite.csv"));
        assert_eq!(out.parent(), Some(std::path::Path::new("/werkmap")));
        assert_eq!(file_beside(Some(doc), 1, "a\\..\\b\nc.csv"), PathBuf::from("/werkmap/tekening_a_.._b_c.csv"));
    }
}

#[cfg(test)]
pub(crate) static COMMAND_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) mod replacement_test_host {
    use super::*;
    use ocs_plugin_api::host::codec::{tables::Layer, CadDocument};

    pub(crate) struct Drawing {
        pub doc: Mutex<CadDocument>,
        reject_batch: bool,
        pub reject_profile: bool,
        pub index: Mutex<Vec<XRecordEntry>>,
        pub records: Mutex<BTreeMap<String, Vec<XRecordEntry>>>,
        pub groups: Mutex<Vec<(String, Vec<String>)>>,
        pub blocks: Mutex<HashMap<String, (String, bool)>>,
        pub busy: Mutex<u32>,
        pub log: Mutex<Vec<String>>,
        pub info: Mutex<Vec<String>>,
        clayer: Mutex<String>,
        pub layout: Mutex<String>,
        pub outside: Mutex<Vec<Handle>>,
        pub block_edit: bool,
        pub clean_block_edit: Mutex<bool>,
        open: Mutex<bool>,
        pub meet: Option<(Mutex<u32>, std::sync::Condvar)>,
        pub refuse: Mutex<Vec<Handle>>,
        pub hold_sheet: bool,
        switched: std::sync::Condvar,
        pub reads: Mutex<Vec<u64>>,
        pub unreadable: Mutex<bool>,
        pub after_read: Mutex<Option<Box<dyn FnOnce(&mut CadDocument) + Send>>>,
    }

    impl Drawing {
        pub(crate) fn new(doc: CadDocument, reject_batch: bool) -> Self {
            Self {
                doc: Mutex::new(doc), reject_batch, reject_profile: false, index: Mutex::new(Vec::new()), records: Mutex::new(BTreeMap::new()),
                groups: Mutex::new(Vec::new()), blocks: Mutex::new(HashMap::new()), busy: Mutex::new(0), log: Mutex::new(Vec::new()), info: Mutex::new(Vec::new()),
                clayer: Mutex::new("0".into()), layout: Mutex::new("Model".into()), outside: Mutex::new(Vec::new()), block_edit: false,
                meet: None, refuse: Mutex::new(Vec::new()), hold_sheet: false, switched: std::sync::Condvar::new(),
                clean_block_edit: Mutex::new(false), open: Mutex::new(false), reads: Mutex::new(Vec::new()), unreadable: Mutex::new(false),
                after_read: Mutex::new(None),
            }
        }

        fn layer_group(&self, doc: &CadDocument, line: &str) {
            let mut words = line.split_whitespace().skip(1);
            let (verb, name) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            let layers = words.filter(|l| doc.layers.contains(l)).map(str::to_string);
            let mut groups = self.groups.lock().unwrap();
            let group = groups.iter_mut().find(|(g, _)| g.eq_ignore_ascii_case(name));
            match (verb, group) {
                ("ADD", Some((_, members))) => {
                    for layer in layers {
                        if !members.contains(&layer) {
                            members.push(layer);
                        }
                    }
                }
                ("REMOVE", Some((_, members))) => {
                    let leaving: Vec<String> = layers.collect();
                    members.retain(|member| !leaving.iter().any(|l| l.eq_ignore_ascii_case(member)));
                }
                ("NEW", None) => groups.push((name.to_string(), layers.collect())),
                _ => {}
            }
        }

        fn snapshot(&self, doc: &CadDocument) -> CadDocument {
            use ocs_plugin_api::host::codec::objects::{Dictionary, ObjectType, XRecord};
            let mut doc = doc.clone();
            let table = doc.layers.handle();
            let extension = doc.allocate_handle();
            let filters = doc.allocate_handle();
            let mut dictionary = Dictionary::new();
            dictionary.handle = extension;
            dictionary.owner = table;
            dictionary.entries.push(("ACLYDICTIONARY".into(), filters));
            doc.objects.insert(extension, ObjectType::Dictionary(dictionary));
            let mut groups = Dictionary::new();
            groups.handle = filters;
            groups.owner = extension;
            for (n, (name, layers)) in self.groups.lock().unwrap().iter().enumerate() {
                let handle = doc.allocate_handle();
                let mut record = XRecord::new();
                record.handle = handle;
                record.owner = filters;
                record.entries = vec![XRecordEntry::string(1, "AcLyLayerGroup"), XRecordEntry::new(90, XRecordValue::Int32(1)), XRecordEntry::string(300, name.as_str())];
                record.entries.extend(layers.iter().filter_map(|l| doc.layers.get(l)).map(|l| XRecordEntry::new(330, XRecordValue::Handle(l.handle))));
                doc.objects.insert(handle, ObjectType::XRecord(record));
                groups.entries.push((format!("*A{}", n + 1), handle));
            }
            doc.objects.insert(filters, ObjectType::Dictionary(groups));
            doc
        }

        fn add(&self, doc: &mut CadDocument, mut entity: EntityType) -> Handle {
            let outside = self.block_edit || *self.clean_block_edit.lock().unwrap() || *self.layout.lock().unwrap() != "Model";
            if outside {
                entity.common_mut().owner_handle = doc.header.paper_space_block_handle;
            }
            let handle = doc.add_entity(entity).unwrap();
            if outside {
                self.outside.lock().unwrap().push(handle);
            }
            handle
        }

        fn meet(&self) {
            if let Some((count, met)) = &self.meet {
                let mut n = count.lock().unwrap();
                *n += 1;
                met.notify_all();
                let _ = met.wait_timeout_while(n, std::time::Duration::from_millis(300), |n| *n < 2).unwrap();
            }
        }
    }

    impl PluginRequestSender for Drawing {
        fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            use PluginRequest as Q;
            use PluginResponse as A;

            fn open_infra(name: &str) -> bool {
                [GROUPS_RECORD, VALUE_LAYERS_RECORD, LOCKED_RECORD, crate::civiel::STYLE_RECORD].contains(&name) || name.starts_with(IMPORT_RECORD)
            }
            if matches!(&req, Q::ReadXRecord { name, .. } if !open_infra(name)) {
                self.meet();
            }
            if let Q::TableOperation { operation: TableOperation::LayoutSetCurrent { name } } = &req {
                let mut clean = self.clean_block_edit.lock().unwrap();
                if (self.block_edit || *clean) && std::mem::take(&mut *self.open.lock().unwrap()) {
                    self.log.lock().unwrap().push("end".into());
                }
                *clean = false;
                drop(clean);
                if !self.block_edit {
                    let mut layout = self.layout.lock().unwrap();
                    layout.clone_from(name);
                    self.switched.notify_all();
                    if self.hold_sheet && name != "Model" {
                        let _ = self.switched.wait_timeout_while(layout, std::time::Duration::from_millis(300), |now| now == name).unwrap();
                    }
                }
                return Ok(A::TableResult(Ok(Handle::NULL)));
            }
            if let Q::RemoveEntities { handles } = req {
                return Ok(A::Bools(handles.into_iter().map(|handle| matches!(self.request(Q::RemoveEntity { handle }), Ok(A::Bool(true)))).collect()));
            }
            let mut doc = self.doc.lock().unwrap();
            let locked = |doc: &CadDocument, entity: &EntityType| {
                doc.layers.get(&entity.common().layer).is_some_and(|layer| layer.is_locked())
            };
            Ok(match req {
                Q::AddLayer(config) if doc.layers.contains(&config.name) => A::OptHandle(None),
                Q::AddLayer(config) => {
                    let mut layer = Layer::new(&config.name);
                    layer.handle = doc.allocate_handle();
                    let handle = layer.handle;
                    doc.layers.add(layer).unwrap();
                    A::OptHandle(Some(handle))
                }
                Q::ModifyLayer(config) => {
                    doc.layers.get_mut(&config.name).unwrap().flags.locked = config.locked.unwrap();
                    A::Bool(true)
                }
                Q::AddEntity(entity) => A::Handle(if locked(&doc, &entity) {
                    Handle::NULL
                } else {
                    self.add(&mut doc, entity)
                }),
                Q::AddEntities(entities) => A::Handles(entities.into_iter().map(|entity| {
                    if self.reject_batch || locked(&doc, &entity)
                        || (self.reject_profile && crate::civiel::data_value(&entity, "rioolprofiel").is_some()) {
                        Handle::NULL
                    } else {
                        self.add(&mut doc, entity)
                    }
                }).collect()),
Q::UpdateEntitiesTransaction { entities, .. } => {
                    for entity in entities {
                        if let Some(slot) = doc.get_entity_mut(entity.common().handle) {
                            *slot = entity;
                        }
                    }
                    A::EntityTransactionResult(Ok(()))
                }
                Q::RemoveEntity { handle } => {
                    let writable = doc.get_entity(handle).is_some_and(|e| !locked(&doc, e)) && !self.refuse.lock().unwrap().contains(&handle);
                    let mut with = Vec::new();
                    if let Some(entity) = doc.get_entity(handle).filter(|_| writable) {
                        if let EntityType::Leader(leader) = entity {
                            with.push(leader.annotation_handle);
                        }
                        with.extend(entity.common().reactors.iter().copied().filter(|r| {
                            matches!(doc.get_entity(*r), Some(EntityType::Viewport(viewport)) if viewport.clip_boundary_handle == handle)
                        }));
                        with.extend(doc.entities().filter_map(|e| match e {
                            EntityType::Leader(leader) if leader.annotation_handle == handle => Some(leader.common.handle),
                            _ => None,
                        }));
                    }
                    let removed = writable && doc.remove_entity(handle).is_some();
                    if removed {
                        for other in with {
                            doc.remove_entity(other);
                        }
                    }
                    A::Bool(removed)
                }
                Q::WriteRecord { handle, .. } => A::Bool(doc.get_entity(handle).is_some_and(|e| !locked(&doc, e))),
                Q::ReadRecord { handle, app_name } => A::Record(doc.get_entity(handle).and_then(|e| e.common().extended_data.get_record(&app_name).cloned())),
                Q::TableOperation { operation: TableOperation::LayerRename { from, to } } => A::TableResult(if !doc.layers.contains(&from) {
                    Err(format!("layer {from:?} does not exist"))
                } else if from == to {
                    Err("the new layer name is the same as the current one".into())
                } else if doc.layers.contains(&to) {
                    Err(format!("layer {to:?} already exists"))
                } else {
                    doc.rename_layer(&from, &to).map_err(|e| e.to_string())
                }),
                Q::TableOperation { operation: TableOperation::BlockModify { name, description, explodable, scale_uniformly } } => {
                    A::TableResult(match self.blocks.lock().unwrap().get_mut(&name) {
                        None => Err(format!("block {name:?} does not exist")),
                        Some(_) if description.is_none() && explodable.is_none() && scale_uniformly.is_none() => Err("no block properties to change".into()),
                        Some(block) => {
                            if let Some(text) = description {
                                block.0 = text;
                            }
                            if let Some(value) = explodable {
                                block.1 = value;
                            }
                            Ok(Handle::new(1003))
                        }
                    })
                }
                Q::TableOperation { operation: TableOperation::BlockCreate { name, entities, erase_originals, description, .. } } => {
                    if erase_originals {
                        for handle in entities {
                            doc.remove_entity(handle);
                        }
                    }
                    self.blocks.lock().unwrap().insert(name, (description.unwrap_or_default(), true));
                    A::TableResult(Ok(Handle::new(1003)))
                }
                Q::TableOperation { operation: TableOperation::LayerDelete { name, erase_objects: false } } => A::TableResult(
                    if doc.entities().any(|e| e.common().layer.eq_ignore_ascii_case(&name)) {
                        Err(format!("layer {name:?} still holds objects"))
                    } else {
                        doc.layers.remove(&name).map(|_| Handle::new(1005)).ok_or_else(|| format!("layer {name:?} does not exist"))
                    },
                ),
                Q::TableOperation { .. } => A::TableResult(Ok(Handle::new(1001))),
                Q::OpenDocumentViewV4 { .. } => A::Error("no shared view in the test host".into()),
                Q::OpInvoke { request } => super::operations::answer_of_a_test_drawing(&request, &doc),
                Q::GetSelection => A::Selection(doc.model_space_entities().map(|e| e.common().handle).collect()),
                Q::SetSelection { .. } => A::SelectionResult(Ok(())),
                Q::GetEntitiesBatch { .. } if *self.unreadable.lock().unwrap() => A::GetEntitiesBatchResult(Err("the answer is too large".into())),
                Q::GetEntitiesBatch { handles } => {
                    let answer: Vec<Option<EntityType>> = handles.iter().map(|h| doc.get_entity(*h).cloned()).collect();
                    self.reads.lock().unwrap().push(bincode::serialized_size(&answer).unwrap());
                    if let Some(edit) = self.after_read.lock().unwrap().take() {
                        edit(&mut *doc);
                    }
                    A::GetEntitiesBatchResult(Ok(answer))
                }
                Q::ReadXRecord { name, .. } if open_infra(&name) => A::XRecordEntries(self.records.lock().unwrap().get(&name).cloned().ok_or_else(|| format!("{name} does not exist"))),
                Q::UpdateXRecord { name, entries, .. } | Q::CreateXRecord { name, entries, .. } if open_infra(&name) => {
                    self.records.lock().unwrap().insert(name, entries);
                    A::XRecordUpdateResult(Ok(Handle::new(1004)))
                }
                Q::DeleteXRecord { name, .. } => A::XRecordDeleteResult(match self.records.lock().unwrap().remove(&name) {
                    Some(_) => Ok(ocs_plugin_api::host::codec::objects::XRecord::new()),
                    None => Err(format!("{name} does not exist")),
                }),
                Q::ReadXRecords { reads } => {
                    let records = self.records.lock().unwrap();
                    A::ReadXRecordsResult(Ok(reads.into_iter().map(|read| {
                        records.get(&read.name).cloned().ok_or_else(|| format!("{} does not exist", read.name))
                    }).collect()))
                }
                Q::ListXRecords { .. } => A::XRecordNames(Ok(self.records.lock().unwrap().keys().cloned().chain(["INDEX".to_string()]).collect())),
                Q::DocumentSnapshot => A::Document(Box::new(self.snapshot(&doc).into())),
                Q::ReadXRecord { .. } => A::XRecordEntries(Ok(self.index.lock().unwrap().clone())),
                Q::UpdateXRecord { entries, .. } => {
                    self.log.lock().unwrap().push("record".into());
                    *self.index.lock().unwrap() = entries;
                    A::XRecordUpdateResult(Ok(Handle::new(1002)))
                }
                Q::RunCommand { request: ocs_plugin_api::host::CommandRequest::Run { line } } if line == "ZOOMEXTENTS" => {
                    A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
                }
                Q::RunCommand { request: ocs_plugin_api::host::CommandRequest::RunQuiet { line } } => {
                    let mut busy = self.busy.lock().unwrap();
                    if *busy > 0 {
                        *busy -= 1;
                        return Ok(A::CommandResult(Err("a command is already active; cancel it first".into())));
                    }
                    self.log.lock().unwrap().push(line.clone());
                    let mut added = 0;
                    if line.starts_with("LAYERGROUP ") {
                        self.layer_group(&doc, &line);
                    } else if line.starts_with("-POINTCLOUDATTACH ") {
                        let mut cloud = super::tests::cloud(0, ocs_plugin_api::host::codec::Vector3::ZERO);
                        cloud.common_mut().handle = Handle::new(0);
                        cloud.common_mut().layer = self.clayer.lock().unwrap().clone();
                        doc.add_entity(cloud).unwrap();
                        added = 1;
                    }
                    A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), added, ..Default::default() }))
                }
                Q::GetSystemVariable { name } if name == "CTAB" => A::SystemVariable(Some(HostSettingValue::Text(self.layout.lock().unwrap().clone()))),
                Q::GetSystemVariable { name } if name == "CVPORT" => A::SystemVariable(Some(HostSettingValue::Number(if *self.layout.lock().unwrap() == "Model" { 2.0 } else { 1.0 }))),
                Q::GetSystemVariable { name } if matches!(name.as_str(), "VIEWCTR" | "VIEWSIZE" | "SCREENSIZE") => A::SystemVariable(None),
                Q::GetSystemVariable { name } if name == "CLAYER" => {
                    A::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Text(self.clayer.lock().unwrap().clone())))
                }
                Q::SetSystemVariable { name, value: ocs_plugin_api::host::HostSettingValue::Text(layer) } if name == "CLAYER" => {
                    *self.clayer.lock().unwrap() = layer.clone();
                    A::SystemVariableResult(Ok(ocs_plugin_api::host::HostSettingValue::Text(layer)))
                }
                Q::QueryEntities { query } => {
                    let query: serde_json::Value = serde_json::from_str(&query).unwrap();
                    let handles: Option<Vec<Handle>> = query["handles"].as_array().map(|handles| {
                        handles.iter().map(|h| Handle::new(u64::from_str_radix(h.as_str().unwrap(), 16).unwrap())).collect()
                    });
                    let entities: Vec<EntityType> = match (query["layer"].as_str(), query["type"].as_str()) {
                        (Some(layer), _) => doc.model_space_entities().filter(|e| e.common().layer == layer).cloned().collect(),
                        (None, Some("VIEWPORT")) => doc.entities().filter(|e| matches!(e, EntityType::Viewport(_))).cloned().collect(),
                        (None, Some("LEADER")) => doc.entities().filter(|e| matches!(e, EntityType::Leader(_))).cloned().collect(),
                        (None, Some("POINT")) => doc.entities().filter(|e| matches!(e, EntityType::Point(_))).cloned().collect(),
                        _ => panic!("unexpected query: {query}"),
                    };
                    let entities = entities.into_iter().filter(|e| handles.as_ref().is_none_or(|h| h.contains(&e.common().handle))).collect::<Vec<_>>();
                    A::EntityPage(Ok(ocs_plugin_api::host::EntityPage { count: entities.len() as u64, entities, next_offset: None }))
                }
                Q::BeginUndoGroup { .. } => {
                    *self.open.lock().unwrap() = true;
                    self.log.lock().unwrap().push("begin".into());
                    A::Ok
                }
                Q::EndUndoGroup => {
                    if std::mem::take(&mut *self.open.lock().unwrap()) {
                        self.log.lock().unwrap().push("end".into());
                    }
                    A::Ok
                }
                Q::SetDrawOrder { .. } => {
                    self.log.lock().unwrap().push("draw order".into());
                    A::SetDrawOrderResult(Ok(()))
                }
                Q::PushInfo(message) => {
                    self.info.lock().unwrap().push(message);
                    A::Ok
                }
                Q::CloseDocumentViewV4 { .. } | Q::SetDirty | Q::PushUndo { .. } => A::Ok,
                other => panic!("unexpected host request: {other:?}"),
            })
        }
    }
}

#[cfg(test)]
mod layer_table_tests {
    use super::*;
    use ocs_plugin_api::host::codec::{tables::Layer, CadDocument, Color, Point};
    use ocs_plugin_api::shm::{DocumentSnapshotStore, DocumentViewDataV4, EntityViewV4};

    struct Host {
        view: DocumentSnapshotStore<DocumentViewDataV4>,
        doc: CadDocument,
        answers: bool,
    }

    impl Host {
        fn new(tab_id: u64, answers: bool) -> Arc<Host> {
            let mut doc = CadDocument::new();
            let mut layer = Layer::new("B-XX-VH-GESLOTENVERHARDING_ASFALT-G");
            layer.color = Color::Index(5);
            let _ = doc.layers.add(layer);
            let point = EntityType::Point(Point::default());
            let mut view = DocumentSnapshotStore::new(tab_id, 1 << 20).unwrap();
            view.publish(&DocumentViewDataV4 { layers: Vec::new(), app_ids: Vec::new(), entities: vec![EntityViewV4::from(&point)] }).unwrap();
            Arc::new(Host { view, doc, answers })
        }
    }

    impl PluginRequestSender for Host {
        fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            Ok(match req {
                PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::DocumentViewV4 { path: self.view.path().display().to_string(), version: 1 },
                PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
                PluginRequest::DocumentSnapshot if self.answers => PluginResponse::Document(Box::new(self.doc.clone().into())),
                PluginRequest::DocumentSnapshot => loop {
                    std::thread::park();
                },
                other => panic!("unexpected host request: {other:?}"),
            })
        }
    }

    fn on(host: Arc<Host>, tab_id: u64, f: impl FnOnce()) {
        with_command_context(Target { sender: host, tab_id, unit_factor: 1.0, doc_path: None, writes: Writes::Replace }, None, None, f);
    }

    #[test]
    fn the_layer_table_has_the_pens_of_the_drawing() {
        on(Host::new(142_001, true), 142_001, || {
            let doc = small_drawing().expect("a small drawing comes whole");
            assert_eq!(doc.layers.get("B-XX-VH-GESLOTENVERHARDING_ASFALT-G").unwrap().color, Color::Index(5));
        });
    }

    #[test]
    fn a_drawing_too_large_for_one_message_is_not_read_whole_without_waiting() {
        let (tx, rx) = std::sync::mpsc::channel();
        let host = Host::new(142_002, false);
        std::thread::spawn(move || {
            on(host, 142_002, || {
                let _ = tx.send((small_drawing().is_none(), snapshot().is_err()));
            })
        });
        let read = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the read waits for an answer that never comes");
        assert_eq!(read, (true, true));
    }
}

#[cfg(test)]
mod command_worker_tests {
    use super::*;

    struct ActiveDocument(Option<Target>, u64, Option<SiteGuards>);

    impl ActiveDocument {
        fn replace(target: Target, site: Site) -> Self {
            let mut state = shared().lock().unwrap();
            let tab = target.tab_id;
            let previous = state.site_guards.insert(tab, SiteGuards { site: Some(site), ..Default::default() });
            Self(state.target.replace(target), tab, previous)
        }
    }

    impl Drop for ActiveDocument {
        fn drop(&mut self) {
            let mut state = shared().lock().unwrap_or_else(|e| e.into_inner());
            state.target = self.0.take();
            state.site_guards.remove(&self.1);
            if let Some(previous) = self.2.take() { state.site_guards.insert(self.1, previous); }
        }
    }

    #[test]
    fn workbench_without_a_drawing_cannot_use_a_later_global_target() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Answers;
        impl PluginRequestSender for Answers {
            fn request(&self, _: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                Ok(PluginResponse::Ok)
            }
        }
        let _restore = ActiveDocument::replace(Target {
            sender: Arc::new(Answers),
            tab_id: 130046,
            unit_factor: 1.0,
            doc_path: None,
            writes: Default::default(),
        }, Site::default());
        std::thread::spawn(|| with_workbench_document(None, None, || {
            assert!(target().is_none());
            assert!(site().is_none());
            let (target, site) = workbench_document();
            assert!(target.is_none() && site.is_none());
            assert!(request(PluginRequest::PushInfo("probe".into())).is_err());
        })).join().unwrap();
        assert_eq!(target().unwrap().tab_id, 130046);
    }

    #[test]
    fn command_worker_keeps_the_originating_drawing_and_site() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::mpsc;
        use std::time::Duration;
        struct Sender;
        impl PluginRequestSender for Sender {
            fn request(&self, _: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
                Ok(PluginResponse::Ok)
            }
        }
        let drawing = |tab_id, name: &str| Target {
            sender: Arc::new(Sender), tab_id, unit_factor: 1.0,
            doc_path: Some(PathBuf::from(name)),
            writes: Default::default(),
        };
        let mut first_site = Site::default();
        first_site.label = "Oorspronkelijk project".into();
        let mut other_site = Site::default();
        other_site.label = "Ander project".into();
        let (resume, paused) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        with_command_context(drawing(120001, "/werkmap/a.dwg"), Some(first_site), None, || {
            spawn_command(move || {
                paused.recv_timeout(Duration::from_secs(30)).unwrap();
                done.send((target().unwrap().tab_id, site().unwrap().label, beside_drawing("export.csv"))).unwrap();
            });
        });
        with_command_context(drawing(120002, "/buiten/b.dwg"), Some(other_site), None, || {
            resume.send(()).unwrap();
            let (tab, label, path) = finished.recv_timeout(Duration::from_secs(30)).unwrap();
            assert_eq!(tab, 120001);
            assert_eq!(label, "Oorspronkelijk project");
            assert_eq!(path, PathBuf::from("/werkmap/a_export.csv"));
            assert_eq!(target().unwrap().tab_id, 120002);
        });
    }
    #[test]
    fn a_site_worker_does_not_change_a_later_empty_drawing() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::mpsc;
        use std::time::Duration;
        struct Writer(Arc<Mutex<Vec<String>>>);
        impl PluginRequestSender for Writer {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
                match req {
                    PluginRequest::UpdateXRecord { name, entries, .. } => {
                        assert_eq!(name, "SITE");
                        for e in entries {
                            if let XRecordValue::String(value) = e.value { self.0.lock().unwrap().push(value); }
                        }
                        Ok(PluginResponse::XRecordUpdateResult(Ok(Handle::from(1u64))))
                    }
                    PluginRequest::ReadXRecords { reads } => Ok(PluginResponse::ReadXRecordsResult(Ok(reads.iter().map(|r| Err(format!("XRecord {:?} does not exist", r.name))).collect()))),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup => Ok(PluginResponse::Ok),
                    PluginRequest::SetGeoLocation { .. } => Ok(PluginResponse::GeoLocationSet(Ok(Handle::from(2u64)))),
                    PluginRequest::RemoveGeoLocation => Ok(PluginResponse::GeoLocationRemoved(Ok(false))),
                    PluginRequest::GetSystemVariable { name } if name == "INSUNITS" => Ok(PluginResponse::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Number(6.0)))),
                    other => Ok(PluginResponse::Error(format!("onverwacht verzoek: {other:?}"))),
                }
            }
        }
        let writes = Arc::new(Mutex::new(Vec::new()));
        let sender = Arc::new(Writer(writes.clone()));
        let drawing = |tab_id| Target { sender: sender.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let _restore = ActiveDocument::replace(drawing(120004), Site::default());
        let (resume, paused) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        spawn_command(move || {
            paused.recv_timeout(Duration::from_secs(30)).unwrap();
            let mut updated = Site::default();
            updated.label = "Alleen project A".into();
            save_site(&updated).unwrap();
            done.send(site().unwrap().label).unwrap();
        });
        {
            let mut s = shared().lock().unwrap();
            s.target = Some(drawing(120005));
        }
        resume.send(()).unwrap();
        let worker_site = finished.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(writes.lock().unwrap().len(), 1, "A is opgeslagen");
        let (active_tab, active_site) = {
            let s = shared().lock().unwrap();
            (s.target.as_ref().unwrap().tab_id, s.current_site())
        };
        assert_eq!(active_tab, 120005);
        assert!(active_site.is_none(), "lege tekening B kreeg A's projectlocatie");
        assert_eq!(worker_site, "Alleen project A", "de worker ziet zijn opgeslagen locatie");
    }

    #[test]
    fn an_earlier_adoption_cannot_replace_a_completed_explicit_site() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        use std::sync::mpsc;
        use std::time::Duration;
        struct Writer(Arc<Mutex<Vec<Site>>>);
        impl PluginRequestSender for Writer {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
                match req {
                    PluginRequest::UpdateXRecord { entries, .. } => {
                        for e in entries {
                            if let XRecordValue::String(value) = e.value { self.0.lock().unwrap().push(serde_json::from_str(&value).unwrap()); }
                        }
                        Ok(PluginResponse::XRecordUpdateResult(Ok(Handle::from(1u64))))
                    }
                    PluginRequest::ReadXRecords { reads } => Ok(PluginResponse::ReadXRecordsResult(Ok(reads.iter().map(|r| Err(format!("XRecord {:?} does not exist", r.name))).collect()))),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup => Ok(PluginResponse::Ok),
                    PluginRequest::SetGeoLocation { .. } => Ok(PluginResponse::GeoLocationSet(Ok(Handle::from(2u64)))),
                    PluginRequest::RemoveGeoLocation => Ok(PluginResponse::GeoLocationRemoved(Ok(false))),
                    PluginRequest::GetSystemVariable { name } if name == "INSUNITS" => Ok(PluginResponse::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Number(6.0)))),
                    other => panic!("onverwacht verzoek: {other:?}"),
                }
            }
        }
        let writes = Arc::new(Mutex::new(Vec::new()));
        let target = Target { sender: Arc::new(Writer(writes.clone())), tab_id: 120006, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let adoption_target = target.clone();
        let (started, entered) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let worker = std::thread::spawn(move || with_command_context(adoption_target, None, None, || {
            let mut old = Site::default();
            old.label = "Oud GEODATA-project".into();
            started.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(30)).unwrap();
            adopt_site(&old).unwrap()
        }));
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        with_command_context(target.clone(), None, None, || {
            let mut requested = Site::default();
            requested.label = "Expliciet gekozen project".into();
            save_site(&requested).unwrap();
        });
        resume.send(()).unwrap();
        assert!(!worker.join().unwrap(), "late GEODATA-adoptie had de expliciete keuze moeten behouden");
        {
            let values = writes.lock().unwrap();
            assert_eq!(values.len(), 1);
            assert_eq!(values[0].label, "Expliciet gekozen project");
        }
        let mut fresh = target;
        fresh.tab_id = 120007;
        with_command_context(fresh, None, None, || {
            let mut automatic = Site::default();
            automatic.label = "Eerste automatische locatie".into();
            assert!(adopt_site(&automatic).unwrap(), "een nieuwe tekening mag GEODATA overnemen");
            assert!(!adopt_site(&automatic).unwrap(), "adoptie initialiseert een tekening maar eenmaal");
            let mut explicit = Site::default();
            explicit.label = "Nieuwe expliciete locatie".into();
            save_site(&explicit).unwrap();
            assert_eq!(site().unwrap().label, explicit.label);
        });
        assert_eq!(writes.lock().unwrap().len(), 3);
    }


    struct Drawing { unit_scale: f64, geodata: Option<(ocs_plugin_api::host::GeoLocation, f64)>, site: Option<Site> }
    struct Recorder { seen: Arc<Mutex<Vec<PluginRequest>>>, drawing: Arc<Mutex<Drawing>> }
    impl PluginRequestSender for Recorder {
        fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            let mut d = self.drawing.lock().unwrap();
            let answer = match &req {
                PluginRequest::UpdateXRecord { dictionary_path, name, entries } => {
                    assert_eq!(dictionary_path, &["OPENINFRA"]);
                    assert_eq!(name, "SITE");
                    let XRecordValue::String(json) = &entries[0].value else { panic!("SITE is JSON") };
                    d.site = Some(serde_json::from_str(json).unwrap());
                    PluginResponse::XRecordUpdateResult(Ok(Handle::from(1u64)))
                }
                PluginRequest::SetGeoLocation { location } if location.coordinate_system != "EPSG:28992" => {
                    PluginResponse::GeoLocationSet(Err(format!("{} is not in the embedded CRS registry", location.coordinate_system)))
                }
                PluginRequest::SetGeoLocation { location } => {
                    let scale = d.geodata.as_ref().map(|(_, s)| *s).unwrap_or(d.unit_scale);
                    d.geodata = Some((location.clone(), scale));
                    PluginResponse::GeoLocationSet(Ok(Handle::from(7u64)))
                }
                PluginRequest::RemoveGeoLocation => PluginResponse::GeoLocationRemoved(Ok(d.geodata.take().is_some())),
                PluginRequest::GetSystemVariable { name } if name == "INSUNITS" => {
                    let insunits = if d.unit_scale == 0.001 { 4.0 } else { 6.0 };
                    PluginResponse::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Number(insunits)))
                }
                PluginRequest::ReadXRecords { reads } => PluginResponse::ReadXRecordsResult(Ok(reads.iter().map(|r| Err(format!("XRecord {:?} does not exist", r.name))).collect())),
                PluginRequest::QueryEntities { .. } => PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: Vec::new(), count: 0, next_offset: None })),
                PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::PushError(_) => PluginResponse::Ok,
                other => panic!("onverwacht verzoek: {other:?}"),
            };
            self.seen.lock().unwrap().push(req);
            Ok(answer)
        }
    }

    fn rd_site(absolute: bool) -> Site {
        let mut site = Site::default();
        site.crs = "EPSG:28992".into();
        site.set_origin(104885.0, 425330.0).unwrap();
        site.absolute = absolute;
        site
    }

    fn save_in(drawing: &Arc<Mutex<Drawing>>, tab_id: u64, unit_factor: f64, site: &Site) -> Vec<PluginRequest> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sender = Arc::new(Recorder { seen: seen.clone(), drawing: drawing.clone() });
        with_command_context(Target { sender, tab_id, unit_factor, doc_path: None, writes: Writes::Replace }, None, None, || {
            save_site(site).expect("de projectlocatie blijft opgeslagen");
            assert_eq!(super::site().as_ref(), Some(site));
            assert_eq!(target().unwrap().unit_factor, 1.0 / drawing.lock().unwrap().unit_scale, "vervolgwerk gebruikt de actuele eenheden");
        });
        let requests = std::mem::take(&mut *seen.lock().unwrap());
        requests
    }

    #[test]
    fn a_saved_site_is_also_the_drawings_geodata() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for (tab_id, absolute, unit_factor) in [(120020, true, 1000.0), (120021, false, 1.0)] {
            let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 1.0 / unit_factor, geodata: None, site: None }));
            let seen = save_in(&drawing, tab_id, unit_factor, &rd_site(absolute));
            let kinds: Vec<String> = seen.iter().map(kind).filter(|kind| kind != "QueryEntities").collect();
            assert_eq!(kinds, ["BeginUndoGroup", "ReadXRecords", "UpdateXRecord", "GetSystemVariable", "RemoveGeoLocation", "SetGeoLocation", "EndUndoGroup"], "één ongedaanmaakstap voor record en GEODATA");
            let design = if absolute { [104885.0 * unit_factor, 425330.0 * unit_factor, 0.0] } else { [0.0; 3] };
            let expected = ocs_plugin_api::host::GeoLocation { coordinate_system: "EPSG:28992".into(), design_point: design, reference_point: [104885.0, 425330.0, 0.0], north_direction: [0.0, 1.0] };
            assert_eq!(drawing.lock().unwrap().geodata, Some((expected, 1.0 / unit_factor)));
        }
    }

    struct BesideAnotherPlugin { drawing: Recorder, refusals_left: Mutex<usize>, ours_is_open: Arc<Mutex<bool>> }
    impl PluginRequestSender for BesideAnotherPlugin {
        fn request(&self, req: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            let mut ours_is_open = self.ours_is_open.lock().unwrap();
            match req {
                PluginRequest::BeginUndoGroup { .. } => {
                    let mut left = self.refusals_left.lock().unwrap();
                    if *left > 0 {
                        *left -= 1;
                        return Ok(PluginResponse::Error("another plugin owns the open undo group".into()));
                    }
                    *ours_is_open = true;
                }
                PluginRequest::EndUndoGroup => *ours_is_open = false,
                PluginRequest::UpdateXRecords { .. } => return Ok(PluginResponse::UpdateXRecordsResult(Ok(Vec::new()))),
                PluginRequest::UpdateXRecord { .. } | PluginRequest::SetGeoLocation { .. } => assert!(*ours_is_open, "written outside the undo step: {req:?}"),
                _ => {}
            }
            self.drawing.request(req)
        }
    }

    #[test]
    fn a_site_waits_for_the_undo_step_of_another_plugin_and_closes_its_own() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 1.0, geodata: None, site: None }));
        let ours_is_open = Arc::new(Mutex::new(false));
        let host = BesideAnotherPlugin { drawing: Recorder { seen: Arc::default(), drawing: drawing.clone() }, refusals_left: Mutex::new(3), ours_is_open: ours_is_open.clone() };
        let sender = Arc::new(DrawingSender::new(Box::new(host), 120025));
        with_command_context(Target { sender, tab_id: 120025, unit_factor: 1.0, doc_path: None, writes: Writes::Replace }, None, None, || save_site(&rd_site(false)))
            .expect("the site is stored once the other plugin is done");
        assert_eq!(drawing.lock().unwrap().site.as_ref(), Some(&rd_site(false)));
        assert!(!*ours_is_open.lock().unwrap(), "an undo step stayed open and shuts the other plugin out");
    }

    #[test]
    fn geodata_follows_a_change_of_drawing_units() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 0.001, geodata: None, site: None }));
        save_in(&drawing, 120023, 1000.0, &rd_site(false));
        drawing.lock().unwrap().unit_scale = 1.0;
        save_in(&drawing, 120023, 1.0, &rd_site(false));
        let scale = drawing.lock().unwrap().geodata.as_ref().map(|(_, s)| *s);
        assert_eq!(scale, Some(1.0), "GEODATA hield de schaal van millimeters");
    }

    #[test]
    fn an_absolute_site_uses_current_units_even_with_a_stale_target() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 0.001, geodata: None, site: None }));
        let site = rd_site(true);
        save_in(&drawing, 120024, 1000.0, &site);
        drawing.lock().unwrap().unit_scale = 1.0;
        save_in(&drawing, 120024, 1000.0, &site);
        let d = drawing.lock().unwrap();
        let (location, scale) = d.geodata.as_ref().unwrap();
        assert_eq!(location.design_point, [104885.0, 425330.0, 0.0], "het basispunt gebruikt de verouderde cache");
        assert_eq!(*scale, 1.0);
        assert_eq!(d.site.as_ref(), Some(&site));
    }

    #[test]
    fn a_refused_geodata_keeps_the_site_and_leaves_no_old_location() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 1.0, geodata: None, site: None }));
        save_in(&drawing, 120022, 1.0, &rd_site(true));
        assert!(drawing.lock().unwrap().geodata.is_some(), "locatie A staat in GEODATA");
        let mut b = rd_site(true);
        b.crs = "EPSG:9999".into();
        b.label = "Weigering".into();
        let seen = save_in(&drawing, 120022, 1.0, &b);
        assert!(drawing.lock().unwrap().geodata.is_none(), "GEODATA van locatie A bleef staan naast SITE B");
        assert_eq!(drawing.lock().unwrap().site.as_ref(), Some(&b), "SITE B blijft volledig bewaard");
        let kinds: Vec<String> = seen.iter().map(kind).collect();
        assert_eq!(kinds, ["BeginUndoGroup", "ReadXRecords", "UpdateXRecord", "GetSystemVariable", "RemoveGeoLocation", "SetGeoLocation", "PushError", "EndUndoGroup"]);
        let Some(PluginRequest::UpdateXRecord { entries, .. }) = seen.get(2) else { unreachable!() };
        assert!(matches!(&entries[0].value, XRecordValue::String(v) if v.contains("Weigering")), "SITE B is geschreven");
        let Some(PluginRequest::PushError(warning)) = seen.get(6) else { unreachable!() };
        assert!(warning.contains("EPSG:9999") && warning.contains("GEODATA"), "{warning}");
    }
}

#[cfg(test)]
mod layer_group_tests {
    use super::replacement_test_host::Drawing;
    use super::*;
    use ocs_plugin_api::host::codec::{CadDocument, Point};

    fn add_imported_entities(label: &str, group: &str, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
        super::add_imported_entities(label, group, entities, Position::made_in_the_drawing()).map(|written| written.drawn)
    }

    fn on(layer: &str) -> EntityType {
        let mut point = Point::default();
        point.common.layer = layer.into();
        EntityType::Point(point)
    }

    fn in_drawing(tab_id: u64, test: impl FnOnce(&Arc<Drawing>)) {
        crate::settings::with_test_file(|| {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            with_command_context(target, None, None, || test(&drawing));
        });
    }

    fn retries_done(drawing: &Arc<Drawing>) {
        let key = Arc::as_ptr(drawing) as *const () as usize;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while shared().lock().unwrap().group_retries.contains(&key) {
            assert!(std::time::Instant::now() < until, "layer group retries did not end");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn waiting(drawing: &Arc<Drawing>, tab: u64, name: &str, layer: &str) -> WaitingGroup {
        let key = Arc::as_ptr(drawing) as *const () as usize;
        WaitingGroup { drawing: key, tab, name: name.into(), layers: vec![(layer.into(), Handle::new(1))], deferred: true }
    }

    fn groups(drawing: &Drawing) -> Vec<(String, Vec<String>)> {
        drawing.groups.lock().unwrap().clone()
    }

    fn group(name: &str, layers: &[&str]) -> (String, Vec<String>) {
        (name.into(), layers.iter().map(|l| l.to_string()).collect())
    }

    fn layers_of(drawing: &Drawing) -> Vec<String> {
        drawing.doc.lock().unwrap().model_space_entities().map(|e| e.common().layer.clone()).collect()
    }

    #[test]
    fn a_write_taken_back_makes_no_layer_group() {
        crate::settings::with_test_file(|| {
            let mut drawing = Drawing::new(CadDocument::new(), false);
            drawing.reject_profile = true;
            let drawing = Arc::new(drawing);
            let target = Target { sender: drawing.clone(), tab_id: 143_009, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            with_command_context(target, None, None, || {
                ensure_layer("B-XX-AL-TEKENBLADGRENS-G", Color::from_index(7));
                let mut refused = on("B-XX-AL-TEKENBLADGRENS-G");
                refused.common_mut().extended_data.add_record(object_data([("rioolprofiel", "x".to_string())]));
                assert!(append_entities("Tekenblad", Some("Tekenblad"), vec![on("B-XX-AL-TEKENBLADGRENS-G"), refused], &[]).is_err());
                assert!(ImportRecord::all().is_empty());
            });
            assert!(groups(&drawing).is_empty(), "{:?}", groups(&drawing));
        });
    }

    #[test]
    fn an_import_fills_its_own_layer_group_and_a_reimport_the_same_one() {
        in_drawing(143_001, |drawing| {
            for layer in ["B-XX-WE-RIJBAAN-G", "B-XX-WE-RIJBAAN-T", "B-XX-WE-FIETSPAD-G", "B-XX-KG-PERCEEL-G"] {
                ensure_layer(layer, Color::from_index(7));
            }
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-T"), on("B-XX-WE-RIJBAAN-G")]).unwrap();
            assert_eq!(drawing.log.lock().unwrap()[..4], [
                "begin",
                "LAYERGROUP ADD BGT B-XX-WE-RIJBAAN-G B-XX-WE-RIJBAAN-T",
                "LAYERGROUP NEW BGT B-XX-WE-RIJBAAN-G B-XX-WE-RIJBAAN-T",
                "end",
            ]);
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G"), on("B-XX-WE-FIETSPAD-G")]).unwrap();
            add_imported_entities("Kadastrale kaart (NLCS)", "Kadaster", vec![on("B-XX-KG-PERCEEL-G")]).unwrap();
            assert_eq!(groups(drawing), [
                group("BGT", &["B-XX-WE-RIJBAAN-G", "B-XX-WE-RIJBAAN-T", "B-XX-WE-FIETSPAD-G"]),
                group("Kadaster", &["B-XX-KG-PERCEEL-G"]),
            ]);
            assert!(drawing.info.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn an_import_never_extends_a_group_made_by_hand() {
        in_drawing(143_017, |drawing| {
            for layer in ["Ontwerp_wegen", "B-XX-WE-RIJBAAN-G", "B-XX-WE-FIETSPAD-G"] {
                ensure_layer(layer, Color::from_index(7));
            }
            drawing.groups.lock().unwrap().push(group("bgt", &["Ontwerp_wegen"]));
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G")]).unwrap();
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-FIETSPAD-G")]).unwrap();
            let made = groups(drawing);
            assert_eq!(made.len(), 2, "{made:?}");
            assert_eq!(made[0], group("bgt", &["Ontwerp_wegen"]));
            assert!(made[1].0.starts_with("BGT-") && made[1].1 == ["B-XX-WE-RIJBAAN-G", "B-XX-WE-FIETSPAD-G"], "{made:?}");
            let log = drawing.log.lock().unwrap();
            assert!(log.iter().all(|line| !line.starts_with("LAYERGROUP ADD BGT ")), "{log:?}");
        });
    }

    #[test]
    fn a_group_name_is_always_a_free_one() {
        let mut record = GroupRecord::default();
        let long = format!("Bestand-{}.csv", "a".repeat(70));
        let plain = layer_group_name(&long);
        record.groups.insert(plain.clone(), "another source".into());
        let mut drawing = Some(Some(Vec::new()));
        let name = record.group_name(&long, &mut drawing);
        assert_ne!(name, plain);
        assert!(name.len() <= 60 && name.starts_with("Bestand-aaaa"), "{name}");
        assert_eq!(record.group_name(&long, &mut drawing), name, "recorded");
        let mut drawing = Some(Some(vec![name.to_lowercase()]));
        let other = GroupRecord { groups: BTreeMap::from([(plain.clone(), "another source".to_string())]) }.group_name(&long, &mut drawing);
        assert!(![plain.as_str(), name.as_str()].contains(&other.as_str()), "{other}");
        let mut unreadable = Some(None);
        let coded = GroupRecord::default().group_name("BGT", &mut unreadable);
        assert!(coded.starts_with("BGT-") && coded.len() == "BGT".len() + 7, "{coded}");
    }

    #[test]
    fn a_waiting_layer_group_follows_once_the_drawing_is_free() {
        in_drawing(143_002, |drawing| {
            ensure_layer("GIS-WMS-LUCHTFOTO", Color::from_index(7));
            *drawing.busy.lock().unwrap() = 3;
            add_imported_entities("GIS WMS Luchtfoto", "Luchtfoto", vec![on("GIS-WMS-LUCHTFOTO")]).unwrap();
            retries_done(drawing);
            assert_eq!(groups(drawing), [group("Luchtfoto", &["GIS-WMS-LUCHTFOTO"])]);
            let info = drawing.info.lock().unwrap();
            assert_eq!(info.len(), 1, "one note, not one per attempt: {info:?}");
            assert!(info[0].contains("Luchtfoto"), "{info:?}");
        });
    }

    #[test]
    fn a_waiting_layer_group_stays_out_of_the_next_import_step() {
        in_drawing(143_010, |drawing| {
            for layer in ["B-XX-KG-PERCEEL-G", "B-XX-WE-RIJBAAN-G"] {
                ensure_layer(layer, Color::from_index(7));
            }
            shared().lock().unwrap().layer_groups.push(waiting(drawing, 143_010, "Kadaster", "B-XX-KG-PERCEEL-G"));
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G")]).unwrap();
            let log = drawing.log.lock().unwrap().clone();
            assert!(log.iter().all(|line| !line.contains("Kadaster")), "{log:?}");
            assert_eq!(groups(drawing), [group("BGT", &["B-XX-WE-RIJBAAN-G"])]);
            let mut s = shared().lock().unwrap();
            assert!(s.layer_groups.iter().any(|g| g.tab == 143_010 && g.name == "Kadaster"), "the worker still makes it");
            s.layer_groups.retain(|g| g.tab != 143_010);
        });
    }

    #[test]
    fn a_reimport_leaves_the_waiting_group_of_the_same_source_alone() {
        in_drawing(143_011, |drawing| {
            for layer in ["B-XX-WE-RIJBAAN-G", "B-XX-WE-FIETSPAD-G"] {
                ensure_layer(layer, Color::from_index(7));
            }
            shared().lock().unwrap().layer_groups.push(waiting(drawing, 143_011, "BGT", "B-XX-WE-RIJBAAN-G"));
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-FIETSPAD-G")]).unwrap();
            let log = drawing.log.lock().unwrap().clone();
            assert!(log.iter().all(|line| !line.contains("RIJBAAN")), "{log:?}");
            assert_eq!(groups(drawing), [group("BGT", &["B-XX-WE-FIETSPAD-G"])]);
            let mut s = shared().lock().unwrap();
            assert!(s.layer_groups.iter().any(|g| g.tab == 143_011 && g.deferred && g.layers[0].0 == "B-XX-WE-RIJBAAN-G"), "the worker still makes it");
            s.layer_groups.retain(|g| g.tab != 143_011);
        });
    }

    #[test]
    fn a_drawing_opened_again_in_its_tab_keeps_its_own_waiting_groups() {
        crate::settings::with_test_file(|| {
            let tab = 143_018;
            let old = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = Target { sender: old.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            with_command_context(target, None, None, || {
                ensure_layer("GIS-OUD", Color::from_index(7));
                *old.busy.lock().unwrap() = u32::MAX;
                add_imported_entities("GIS oud.csv", "Bestand-oud.csv", vec![on("GIS-OUD")]).unwrap();
            });
            drawing_closed(tab);
            *old.busy.lock().unwrap() = 0;
            let new = Arc::new(Drawing::new(CadDocument::new(), false));
            let target = Target { sender: new.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            with_command_context(target, None, None, || {
                ensure_layer("GIS-NIEUW", Color::from_index(7));
                *new.busy.lock().unwrap() = 2;
                add_imported_entities("GIS nieuw.csv", "Bestand-nieuw.csv", vec![on("GIS-NIEUW")]).unwrap();
            });
            retries_done(&new);
            retries_done(&old);
            assert_eq!(groups(&new), [group("Bestand-nieuw.csv", &["GIS-NIEUW"])]);
        });
    }

    #[test]
    fn a_waiting_layer_group_lapses_when_its_import_is_undone() {
        in_drawing(143_003, |drawing| {
            for layer in ["GIS-TABWISSEL", "GIS-ONVERWANT"] {
                ensure_layer(layer, Color::from_index(7));
            }
            *drawing.busy.lock().unwrap() = u32::MAX;
            let drawn = add_imported_entities("GIS tabwissel.csv", "tabwissel", vec![on("GIS-TABWISSEL")]).unwrap();
            drawing.doc.lock().unwrap().remove_entity(drawn[0]);
            *drawing.busy.lock().unwrap() = 0;
            retries_done(drawing);
            assert!(groups(drawing).is_empty(), "{:?}", groups(drawing));
            add_imported_entities("GIS onverwant.csv", "onverwant", vec![on("GIS-ONVERWANT")]).unwrap();
            assert_eq!(groups(drawing), [group("onverwant", &["GIS-ONVERWANT"])]);
            let info = drawing.info.lock().unwrap();
            assert!(info.iter().any(|m| m.contains("tabwissel") && (m.contains("vervalt") || m.contains("lapses"))), "{info:?}");
        });
    }

    #[test]
    fn a_reimport_into_a_waiting_group_keeps_it() {
        in_drawing(143_006, |drawing| {
            ensure_layer("GIS-OPNIEUW", Color::from_index(7));
            *drawing.busy.lock().unwrap() = u32::MAX;
            let first = add_imported_entities("GIS opnieuw.csv", "opnieuw", vec![on("GIS-OPNIEUW")]).unwrap();
            add_imported_entities("GIS opnieuw.csv", "opnieuw", vec![on("GIS-OPNIEUW")]).unwrap();
            drawing.doc.lock().unwrap().remove_entity(first[0]);
            *drawing.busy.lock().unwrap() = 0;
            retries_done(drawing);
            assert_eq!(groups(drawing), [group("opnieuw", &["GIS-OPNIEUW"])]);
        });
    }

    #[test]
    fn the_datasets_of_one_import_fill_their_groups_in_its_one_undo_step() {
        in_drawing(143_007, |drawing| {
            for layer in ["GIS-WMS-LUCHTFOTO", "GIS-OSM_WEGEN"] {
                ensure_layer(layer, Color::from_index(7));
            }
            with_import_layers("PDOK", None, |layers| {
                layers.group = Some("Luchtfoto".into());
                layers.write_entities(vec![on("GIS-WMS-LUCHTFOTO")], Position::made_in_the_drawing())?;
                layers.group = None;
                add_imported_entities("GIS OSM wegen", "OSM", vec![on("GIS-OSM_WEGEN")])
            })
            .unwrap();
            let log = drawing.log.lock().unwrap().clone();
            assert_eq!((log.first().map(String::as_str), log.last().map(String::as_str)), (Some("begin"), Some("end")), "{log:?}");
            assert!(log.len() > 2 && log[1..log.len() - 1].iter().all(|line| line.starts_with("LAYERGROUP ")), "{log:?}");
            let mut made = groups(drawing);
            made.sort();
            assert_eq!(made, [group("Luchtfoto", &["GIS-WMS-LUCHTFOTO"]), group("OSM", &["GIS-OSM_WEGEN"])]);
            let sources: Vec<String> = ImportRecord::all().into_iter().map(|import| import.source).collect();
            assert_eq!(sources, ["Luchtfoto", "OSM"]);
        });
    }

    #[test]
    fn a_point_cloud_fills_its_layer_group() {
        in_drawing(143_008, |drawing| {
            attach_imported_cloud("/tmp/ahn5.laz", "GIS-AHN5_PUNTENWOLK", "AHN", None, Position::made_in_the_drawing()).unwrap();
            assert_eq!(groups(drawing), [group("AHN", &["GIS-AHN5_PUNTENWOLK"])]);
            assert_eq!(ImportRecord::all().len(), 1);
        });
    }

    #[test]
    fn a_sheet_names_what_is_in_sight_and_says_once_that_it_does_not_follow() {
        in_drawing(143_009, |drawing| {
            for layer in ["GIS-MAP", "GIS-SURVEY", "GIS-KERBS", "GIS-TREES", "B-XX-AL-TEKENBLAD_KADER-G"] {
                ensure_layer(layer, Color::from_index(7));
            }
            let imported = |credit: Option<&str>, group: &str, layer: &str| {
                credited(group, credit.map(str::to_owned), || add_imported_entities(group, group, vec![on(layer)])).unwrap();
            };
            imported(Some("© Map makers"), "XYZ-Map", "GIS-MAP");
            imported(None, "Bestand-survey.csv", "GIS-SURVEY");
            append_entities("NLCS-tekenblad", Some(SHEET_GROUP), vec![on("B-XX-AL-TEKENBLAD_KADER-G")], &[]).unwrap();
            let mut layers = drawing.doc.lock().unwrap().layers.clone();
            let in_sight = |layers: &ocs_plugin_api::host::codec::tables::Table<ocs_plugin_api::host::codec::tables::Layer>| sources_in_sight(&|layer| layers.get(layer).is_some_and(|layer| !layer.is_visible()));
            assert_eq!(in_sight(&layers), ["© Map makers", "survey.csv"]);
            credited("again", ["© Map makers".to_owned()], || Ok(())).unwrap();
            layers.get_mut("GIS-MAP").unwrap().turn_off();
            assert_eq!(in_sight(&layers), ["survey.csv"]);
            let told = || drawing.info.lock().unwrap().iter().filter(|line| line.contains("GIS_SHEET")).count();
            assert_eq!(told(), 0);
            imported(None, "Bestand-kerbs.csv", "GIS-KERBS");
            imported(None, "Bestand-trees.csv", "GIS-TREES");
            assert_eq!(told(), 1);
        });
    }

    #[test]
    fn a_reimport_draws_on_a_layer_with_spaces_from_before() {
        in_drawing(143_004, |drawing| {
            let source = "Bestand-legacy punt.csv";
            assert_eq!(gis_layer("GIS", "legacy punt"), "GIS-LEGACY_PUNT");
            ensure_layer("GIS-LEGACY PUNT", Color::from_index(7));
            let layer = gis_layer("GIS", "legacy punt");
            assert_eq!(layer, "GIS-LEGACY PUNT");
            add_imported_entities("GIS legacy punt.csv", source, vec![on(&layer)]).unwrap();
            assert!(groups(drawing).is_empty());
            assert!(drawing.info.lock().unwrap().iter().any(|line| line.contains("legacy_punt")), "{:?}", drawing.info.lock().unwrap());
            ensure_layer("GIS-LEGACY_PUNT", Color::from_index(7));
            assert_eq!(gis_layer("GIS", "legacy punt"), "GIS-LEGACY PUNT");
            assert!(drawing.doc.lock().unwrap().layers.contains("GIS-LEGACY PUNT"));
        });
    }

    #[test]
    fn removing_an_import_keeps_the_work_on_its_layers() {
        const SURFACE: &str = "N-CI-OG-TRIANGULATIE-G";
        const POINTS: &str = "N-CI-OG-MEETPUNT-G";
        in_drawing(143_019, |drawing| {
            for layer in [SURFACE, POINTS] {
                ensure_layer(layer, Color::from_index(7));
            }
            let by_hand = drawing.doc.lock().unwrap().add_entity(on(SURFACE)).unwrap();
            add_imported_entities("LandXML terrein.xml", "LandXML", vec![on(POINTS), on(SURFACE)]).unwrap();
            change_layer_locks([SURFACE.to_owned()], false).unwrap();
            let corridor = add_entities_handles("Corridor", vec![on(SURFACE)]).unwrap();
            assert_eq!(groups(drawing), [group("LandXML", &[POINTS, SURFACE])]);
            let imports = ImportRecord::all();
            assert_eq!(imports.len(), 1);
            assert_eq!((imports[0].source.as_str(), imports[0].group.as_str(), imports[0].handles().len()), ("LandXML", "LandXML", 2));
            drawing.log.lock().unwrap().clear();
            assert_eq!(remove_import(&imports[0]).unwrap(), Removal { removed: 2, layers: vec![POINTS.to_string()], ..Removal::default() });
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "end"], "one undo step");
            let doc = drawing.doc.lock().unwrap();
            assert!(doc.get_entity(by_hand).is_some() && doc.get_entity(corridor[0]).is_some());
            assert_eq!(doc.model_space_entities().count(), 2);
            assert!(doc.layers.contains(SURFACE) && !doc.layers.contains(POINTS));
            drop(doc);
            assert!(ImportRecord::all().is_empty());
        });
    }

    #[test]
    fn two_files_with_one_name_are_two_sources() {
        in_drawing(143_013, |drawing| {
            let (csv, gpkg) = (file_source(std::path::Path::new("/a/wegen.csv")), file_source(std::path::Path::new("wegen.gpkg")));
            assert_eq!((csv.as_str(), gpkg.as_str()), ("Bestand-wegen.csv", "Bestand-wegen.gpkg"));
            let layer = gis_layer("GIS", "wegen");
            ensure_layer(&layer, Color::from_index(7));
            add_imported_entities("GIS wegen.csv", &csv, vec![on(&layer)]).unwrap();
            let kept = add_imported_entities("GIS wegen.gpkg", &gpkg, vec![on(&layer), on(&layer)]).unwrap();
            assert_eq!(groups(drawing), [group("Bestand-wegen.csv", &["GIS-WEGEN"]), group("Bestand-wegen.gpkg", &["GIS-WEGEN"])]);
            let first = ImportRecord::all().into_iter().find(|import| import.source == csv).unwrap();
            assert_eq!(remove_import(&first).unwrap().removed, 1);
            let left: Vec<Handle> = drawing.doc.lock().unwrap().model_space_entities().map(|e| e.common().handle).collect();
            assert_eq!(left, kept);
            let second = ImportRecord::all().pop().unwrap();
            assert_eq!(second.source, gpkg);
            assert_eq!(remove_import(&second).unwrap(), Removal { removed: 2, layers: vec![layer.clone()], ..Removal::default() });
            assert!(layers_of(drawing).is_empty());
        });
    }

    #[test]
    fn a_reimport_is_removed_on_its_own() {
        in_drawing(143_020, |drawing| {
            ensure_layer("B-XX-WE-RIJBAAN-G", Color::from_index(7));
            let first = add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G"), on("B-XX-WE-RIJBAAN-G")]).unwrap();
            let second = add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G")]).unwrap();
            let imports = ImportRecord::all();
            assert_eq!(imports.iter().map(|import| import.handles()).collect::<Vec<_>>(), [first.clone(), second.clone()]);
            assert_eq!(remove_import(&imports[1]).unwrap(), Removal { removed: 1, ..Removal::default() });
            assert_eq!(layers_of(drawing).len(), 2);
            drawing.doc.lock().unwrap().remove_entity(first[0]);
            assert_eq!(remove_import(&imports[0]).unwrap(), Removal { removed: 1, layers: vec!["B-XX-WE-RIJBAAN-G".to_string()], ..Removal::default() });
            assert!(ImportRecord::all().is_empty() && layers_of(drawing).is_empty());
            assert_eq!(groups(drawing), [group("BGT", &["B-XX-WE-RIJBAAN-G"])], "the group stays; its layer is gone");
        });
    }

    fn polyline(layer: &str, closed: bool) -> EntityType {
        use ocs_plugin_api::host::codec::{LwPolyline, Vector2};
        let mut line = LwPolyline::from_points(vec![Vector2::new(0.0, 0.0), Vector2::new(10.0, 0.0), Vector2::new(10.0, 10.0)]);
        line.is_closed = closed;
        line.common.layer = layer.into();
        EntityType::LwPolyline(line)
    }

    #[test]
    fn removing_an_import_keeps_an_element_joined_with_other_work() {
        use ocs_plugin_api::host::codec::Vector2;
        in_drawing(149_401, |drawing| {
            for layer in ["GIS-WEGEN", "ONTWERP", "GIS-ANDER"] {
                ensure_layer(layer, Color::from_index(7));
            }
            let drawn = add_imported_entities("GIS wegen.csv", "Bestand-wegen.csv", vec![polyline("GIS-WEGEN", false), polyline("GIS-WEGEN", false), on("GIS-WEGEN")]).unwrap();
            let by_hand = drawing.doc.lock().unwrap().add_entity(polyline("ONTWERP", false)).unwrap();
            {
                let mut doc = drawing.doc.lock().unwrap();
                let Some(EntityType::LwPolyline(joined)) = doc.get_entity_mut(drawn[0]) else { panic!("no polyline") };
                joined.add_point(Vector2::new(20.0, 10.0));
                doc.remove_entity(by_hand);
                doc.get_entity_mut(drawn[1]).unwrap().common_mut().layer = "GIS-ANDER".into();
            }
            let import = ImportRecord::all().pop().unwrap();
            let removal = remove_import(&import).unwrap();
            assert_eq!(removal, Removal { removed: 2, layers: vec!["GIS-ANDER".into()], changed: vec![drawn[0]], ..Removal::default() });
            let doc = drawing.doc.lock().unwrap();
            assert!(doc.get_entity(drawn[0]).is_some(), "the joined polyline and its hand-drawn part stay");
            assert!(doc.get_entity(drawn[1]).is_none() && doc.get_entity(drawn[2]).is_none());
            drop(doc);
            assert!(ImportRecord::all().is_empty());
        });
    }

    #[test]
    fn removing_an_import_keeps_an_element_joined_after_the_first_read() {
        use ocs_plugin_api::host::codec::Vector2;
        in_drawing(149_501, |drawing| {
            for layer in ["GIS-WEGEN", "ONTWERP"] {
                ensure_layer(layer, Color::from_index(7));
            }
            let drawn = add_imported_entities("GIS wegen.csv", "Bestand-wegen.csv", vec![polyline("GIS-WEGEN", false), polyline("GIS-WEGEN", false), on("GIS-WEGEN")]).unwrap();
            let by_hand = drawing.doc.lock().unwrap().add_entity(polyline("ONTWERP", false)).unwrap();
            let joined = drawn[0];
            *drawing.after_read.lock().unwrap() = Some(Box::new(move |doc: &mut CadDocument| {
                let Some(EntityType::LwPolyline(line)) = doc.get_entity_mut(joined) else { panic!("no polyline") };
                line.add_point(Vector2::new(20.0, 10.0));
                doc.remove_entity(by_hand);
            }));
            let import = ImportRecord::all().pop().unwrap();
            drawing.log.lock().unwrap().clear();
            let removal = remove_import(&import).unwrap();
            assert!(drawing.after_read.lock().unwrap().is_none(), "the edit came after a read");
            assert_eq!(removal, Removal { removed: 2, changed: vec![joined], ..Removal::default() });
            assert_eq!(*drawing.log.lock().unwrap(), ["begin", "end"], "one undo step");
            let doc = drawing.doc.lock().unwrap();
            assert!(matches!(doc.get_entity(joined), Some(EntityType::LwPolyline(line)) if line.vertices.len() == 4), "the joined polyline and its hand-drawn part stay");
            assert!(doc.get_entity(drawn[1]).is_none() && doc.get_entity(drawn[2]).is_none());
            assert!(doc.layers.contains("GIS-WEGEN"));
            drop(doc);
            assert!(ImportRecord::all().is_empty());
        });
    }

    #[test]
    fn removing_an_import_keeps_a_clip_boundary_and_its_viewport() {
        use ocs_plugin_api::host::codec::entities::{Leader, Viewport};
        in_drawing(149_402, |drawing| {
            ensure_layer("GIS-KADER", Color::from_index(7));
            let drawn = add_imported_entities("GIS kader.csv", "Bestand-kader.csv", vec![polyline("GIS-KADER", true), on("GIS-KADER"), on("GIS-KADER")]).unwrap();
            let (viewport, leader) = {
                let mut doc = drawing.doc.lock().unwrap();
                let mut clipped = Viewport::default();
                clipped.clip_boundary_handle = drawn[0];
                let viewport = doc.add_entity(EntityType::Viewport(Box::new(clipped))).unwrap();
                doc.get_entity_mut(drawn[0]).unwrap().common_mut().reactors.push(viewport);
                let mut pointer = Leader::default();
                pointer.annotation_handle = drawn[1];
                (viewport, doc.add_entity(EntityType::Leader(pointer.into())).unwrap())
            };
            let import = ImportRecord::all().pop().unwrap();
            let removal = remove_import(&import).unwrap();
            assert_eq!(removal, Removal { removed: 1, linked: vec![drawn[0], drawn[1]], ..Removal::default() });
            {
                let doc = drawing.doc.lock().unwrap();
                for kept in [drawn[0], drawn[1], viewport, leader] {
                    assert!(doc.get_entity(kept).is_some(), "{kept:?}");
                }
                assert!(doc.get_entity(drawn[2]).is_none());
            }
            let left = ImportRecord::all();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].handles(), [drawn[0], drawn[1]]);
            {
                let mut doc = drawing.doc.lock().unwrap();
                doc.remove_entity(viewport);
                doc.remove_entity(leader);
                doc.get_entity_mut(drawn[0]).unwrap().common_mut().reactors.clear();
            }
            assert_eq!(remove_import(&left[0]).unwrap(), Removal { removed: 2, layers: vec!["GIS-KADER".into()], ..Removal::default() });
            assert!(ImportRecord::all().is_empty());
        });
    }

    #[test]
    fn an_import_of_large_meshes_is_read_in_bounded_parts() {
        use ocs_plugin_api::host::codec::{entities::Mesh, Vector3};
        BATCH_BYTES_IN_TEST.set(BATCH_BYTES / 100);
        in_drawing(149_403, |drawing| {
            ensure_layer("GIS-3D", Color::from_index(7));
            let mesh = |n: usize| {
                let mut mesh = Mesh::default();
                mesh.common.layer = "GIS-3D".into();
                mesh.vertices = (0..500).map(|i| Vector3::new(i as f64, n as f64, 0.0)).collect();
                EntityType::Mesh(mesh.into())
            };
            let drawn = add_imported_entities("CityGML", "CityGML", (0..12).map(mesh).collect()).unwrap();
            let import = ImportRecord::all().pop().unwrap();
            let reads = std::mem::take(&mut *drawing.reads.lock().unwrap());
            assert!(reads.len() > 1 && reads.iter().all(|size| *size <= batch_bytes() as u64), "{reads:?}");
            *drawing.unreadable.lock().unwrap() = true;
            let error = remove_import(&import).unwrap_err();
            assert!(error.contains("nothing was removed") || error.contains("niets verwijderd"), "{error}");
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 12);
            *drawing.unreadable.lock().unwrap() = false;
            assert_eq!(remove_import(&import).unwrap().removed, drawn.len());
            let reads = drawing.reads.lock().unwrap();
            assert!(reads.len() > 1 && reads.iter().all(|size| *size <= batch_bytes() as u64), "{reads:?}");
        });
    }

    #[test]
    fn an_import_drawn_by_an_earlier_version_keeps_its_prints() {
        use ocs_plugin_api::host::codec::{entities::{Insert, Mesh, Polyline2D, Polyline3D, RasterImage, Vertex2D}, Circle, Text, Vector3};
        let photo = RasterImage::with_size("map.png", Vector3::new(155_000.0, 463_000.0, 0.0), 800.0, 600.0, 200.0, 150.0);
        let kerb = Polyline3D::from_points(vec![Vector3::new(105_000.0, 425_000.0, 1.0), Vector3::new(105_010.0, 425_000.0, 1.25)]);
        let mut old_line = Polyline2D::new();
        old_line.vertices = [[0.0, 0.0], [12.5, 7.25]].map(|[x, y]| Vertex2D::new(Vector3::new(x, y, 0.0))).into();
        let mut text = Text::default();
        text.value = "Kerkstraat".into();
        let mut circle = Circle::default();
        circle.radius = 0.25;
        let mut mesh = Mesh::default();
        mesh.vertices = vec![Vector3::new(0.0, 0.0, 1.0), Vector3::new(1.0, 0.0, 1.5), Vector3::new(0.0, 1.0, 2.0)];
        let ring = vec![[0.0, 0.0], [12.5, 0.0], [12.5, 7.25], [0.0, 7.25]];
        let drawn = [
            EntityType::RasterImage(photo.into()),
            EntityType::Polyline3D(kerb.into()),
            EntityType::Polyline2D(old_line.into()),
            EntityType::Insert(Insert::new("boom", Vector3::new(1.0, 2.0, 0.0)).into()),
            EntityType::Text(text.into()),
            EntityType::Circle(circle),
            EntityType::Mesh(mesh.into()),
            polyline("0", true),
            EntityType::Hatch(Box::new(crate::plannen::hatch(std::slice::from_ref(&ring), false, 1.0))),
        ];
        let in_v2026_52_5 = [
            314079189889090699, 5585681741216672627, 15618725505501301260, 12666737119750700713, 344080676443408045,
            12440664123693410787, 15458813012852724973, 2037249312229668229, 9529754525977326251,
        ];
        assert_eq!(drawn.each_ref().map(geometry_print), in_v2026_52_5);
    }

    #[test]
    fn a_geometry_print_survives_a_dwg_save_and_reopen() {
        use ocs_plugin_api::host::codec::{entities::{Mesh, Polyline3D}, CadDocument, Circle, DwgReader, DwgWriter, MText, Text, Vector3};
        let mut doc = CadDocument::new();
        let mut text = Text::default();
        text.value = "Kerkstraat".into();
        text.height = 2.5;
        let mut mtext = MText::default();
        mtext.value = "dicht asfalt".into();
        let mut circle = Circle::default();
        circle.center = Vector3::new(155_000.123, 463_000.456, 0.0);
        circle.radius = 0.25;
        let mut mesh = Mesh::default();
        mesh.vertices = vec![Vector3::new(0.0, 0.0, 1.0), Vector3::new(1.0, 0.0, 1.5), Vector3::new(0.0, 1.0, 2.0)];
        let mut kerb = Polyline3D::from_points(vec![Vector3::new(105_000.0, 425_000.0, 1.0), Vector3::new(105_010.0, 425_000.0, 1.25)]);
        kerb.common.layer = "B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G".into();
        doc.layers.add(ocs_plugin_api::host::codec::Layer::new("B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G")).unwrap();
        let kinds = vec![polyline("0", false), polyline("0", true), on("0"), EntityType::Text(text.into()), EntityType::MText(Box::new(mtext)), EntityType::Circle(circle), EntityType::Mesh(mesh.into()), EntityType::Polyline3D(kerb.into())];
        let ring = vec![[0.0, 0.0], [12.5, 0.0], [12.5, 7.25], [0.0, 7.25]];
        let kinds = kinds.into_iter().chain([true, false].map(|patterned| EntityType::Hatch(Box::new(crate::plannen::hatch(std::slice::from_ref(&ring), patterned, 1.0))))).collect::<Vec<_>>();
        let handles: Vec<Handle> = kinds.into_iter().map(|e| doc.add_entity(e).unwrap()).collect();
        let before: Vec<u64> = handles.iter().map(|h| geometry_print(doc.get_entity(*h).unwrap())).collect();
        let path = std::env::temp_dir().join(format!("openinfra-print-{}.dwg", std::process::id()));
        DwgWriter::write_to_file(&path, &doc).unwrap();
        let back = DwgReader::from_file(&path).unwrap().read().unwrap();
        let _ = std::fs::remove_file(&path);
        for (handle, print) in handles.iter().zip(before) {
            let entity = back.get_entity(*handle).unwrap_or_else(|| panic!("{handle:?} not read back"));
            assert_eq!(geometry_print(entity), print, "{entity:?}");
        }
    }

    #[test]
    fn a_centred_text_the_host_realigned_on_saving_leaves_with_its_import() {
        in_drawing(143_017, |drawing| {
            ensure_layer("GIS-PERCEEL", Color::from_index(3));
            let parcel = |at| crate::emit::text(at, "1032", 1.0, 0.3, "GIS-PERCEEL", None);
            let handles = add_imported_entities("Percelen", "WFS-Perceel", vec![parcel([10.0, 20.0]), parcel([30.0, 20.0])]).unwrap();
            {
                let mut doc = drawing.doc.lock().unwrap();
                for (handle, moved) in handles.iter().zip([0.0, 4.0]) {
                    let Some(EntityType::Text(text)) = doc.get_entity_mut(*handle) else { panic!("{handle:?}") };
                    let at = text.alignment_point.as_mut().unwrap();
                    at.x += moved;
                    let at = *at;
                    text.insertion_point.x = at.x - 1.1;
                    text.insertion_point.y = at.y - 0.5;
                }
            }
            let removal = remove_import(&ImportRecord::all()[0]).unwrap();
            assert_eq!((removal.removed, removal.changed), (1, vec![handles[1]]));
        });
    }

    #[test]
    fn a_source_placed_again_replaces_its_own_work_and_keeps_yours() {
        in_drawing(143_018, |drawing| {
            let site = |x: f64| -> Rect { [x, 0.0, x + 100.0, 100.0] };
            let line = |x: f64, layer: &str| crate::emit::polyline(&[[x, 10.0], [x + 5.0, 10.0]], false, false, layer, 1.0, None);
            for layer in ["GIS-PAND", "MINE"] {
                ensure_layer(layer, Color::from_index(7));
            }
            let place = |xs: &[f64], area, complete| {
                let delivery = Delivery { area: Some(area), complete, ..Delivery::placed(Position::made_in_the_drawing()) };
                refresh_import("Panden", "WFS-pand", xs.iter().map(|x| line(*x, "GIS-PAND")).collect(), &delivery).unwrap()
            };
            let first = place(&[10.0, 20.0, 30.0, 40.0, 50.0], site(0.0), true).drawn;
            let elsewhere = place(&[210.0], site(200.0), true).drawn;
            {
                let mut doc = drawing.doc.lock().unwrap();
                let Some(EntityType::LwPolyline(moved)) = doc.get_entity_mut(first[1]) else { panic!() };
                moved.vertices[1].location.y = 14.0;
                doc.get_entity_mut(first[2]).unwrap().common_mut().layer = "MINE".into();
            }
            let cut_off = place(&[10.0, 20.0, 30.0], site(0.0), false);
            assert!(cut_off.drawn.is_empty() && cut_off.incomplete);
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 6);

            let again = place(&[10.0, 20.0, 30.0, 40.0, 55.0], site(0.0), true);
            assert_eq!((again.drawn.len(), again.unchanged, again.gone, again.yours), (1, 2, 1, 2));
            let doc = drawing.doc.lock().unwrap();
            assert_eq!(doc.model_space_entities().count(), 6);
            assert!(doc.get_entity(first[4]).is_none());
            assert!(first[..4].iter().chain(&elsewhere).all(|handle| doc.get_entity(*handle).is_some()));
        });
    }

    #[test]
    fn a_source_with_ids_brings_its_new_values_and_leaves_your_version_single() {
        in_drawing(143_019, |drawing| {
            ensure_layer("GIS-PAND", Color::from_index(7));
            let building = |id: &str, year: &str, y: f64| {
                let data = object_data([("identificatie", id.to_owned()), ("bouwjaar", year.to_owned())]);
                crate::emit::polyline(&[[10.0, y], [15.0, y]], false, false, "GIS-PAND", 1.0, Some(&data))
            };
            let place = |buildings| refresh_import("Panden", "WFS-pand", buildings, &Delivery { area: Some([0.0, 0.0, 100.0, 100.0]), ..Delivery::placed(Position::made_in_the_drawing()) }).unwrap();
            let first = place(vec![building("a", "1976", 10.0), building("b", "1980", 20.0)]).drawn;
            {
                let mut doc = drawing.doc.lock().unwrap();
                let Some(EntityType::LwPolyline(mine)) = doc.get_entity_mut(first[1]) else { panic!() };
                mine.vertices[1].location.y = 24.0;
            }
            let again = place(vec![building("a", "1977", 10.0), building("b", "1980", 21.0)]);
            assert_eq!((again.drawn.len(), again.updated, again.replaced, again.yours), (0, 1, 0, 1));
            let doc = drawing.doc.lock().unwrap();
            assert_eq!(doc.model_space_entities().count(), 2);
            let data = doc.get_entity(first[0]).unwrap().common().extended_data.get_record(XDATA_APP).unwrap();
            assert!(data.values.contains(&XDataValue::String("bouwjaar=1977".into())), "{data:?}");
        });
    }

    fn data(pairs: &[(&'static str, &str)]) -> ExtendedDataRecord {
        object_data(pairs.iter().map(|(key, value)| (*key, value.to_string())))
    }

    fn drawn_text(drawing: &Drawing) -> Vec<(String, f64)> {
        let mut texts: Vec<(String, f64)> = drawing.doc.lock().unwrap().model_space_entities()
            .filter_map(|entity| match entity { EntityType::Text(text) => Some((text.value.clone(), text.height)), _ => None })
            .collect();
        texts.sort_by(|a, b| a.0.cmp(&b.0));
        texts
    }

    #[test]
    fn a_moved_label_stands_for_itself_and_never_for_another_piece_of_its_object() {
        in_drawing(143_020, |drawing| {
            ensure_layer("GIS-PAND", Color::from_index(7));
            let building = data(&[("objecttype", "pand"), ("lokaal_id", "a")]);
            let pieces = |height: f64, wide: f64| vec![
                crate::emit::polyline(&[[10.0, 10.0], [10.0 + wide, 10.0], [15.0, 15.0]], true, false, "GIS-PAND", 1.0, Some(&building)),
                crate::emit::text([12.0, 12.0], "12", height, 0.0, "GIS-PAND", Some(&building)),
                crate::emit::text([14.0, 12.0], "14", height, 0.0, "GIS-PAND", Some(&building)),
            ];
            let place = |pieces| refresh_import("BGT", "BGT", pieces, &Delivery { asked: vec!["pand".into()], area: Some([0.0, 0.0, 100.0, 100.0]), ..Delivery::placed(Position::made_in_the_drawing()) }).unwrap();
            let first = place(pieces(1.0, 5.0)).drawn;
            {
                let mut doc = drawing.doc.lock().unwrap();
                let Some(EntityType::Text(mine)) = doc.get_entity_mut(first[2]) else { panic!() };
                mine.insertion_point.x += 3.0;
                if let Some(at) = mine.alignment_point.as_mut() {
                    at.x += 3.0;
                }
            }
            let again = place(pieces(2.0, 6.0));
            assert_eq!((again.drawn.len(), again.replaced, again.yours, again.uncertain.len()), (2, 2, 1, 0));
            assert_eq!(drawn_text(drawing), [("12".to_owned(), 2.0), ("14".to_owned(), 1.0)]);
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 3);
        });
    }

    #[test]
    fn a_road_through_two_neighbouring_areas_keeps_both_its_halves() {
        for (number, areas) in [(143_021, [0.0, 100.0]), (143_022, [100.0, 0.0])] {
            in_drawing(number, |drawing| {
                ensure_layer("GIS-WEG", Color::from_index(7));
                let road = data(&[("identificatie", "road")]);
                let place = |x: f64, y: f64| {
                    let half = crate::emit::polyline(&[[x, y], [x + 100.0, y]], false, false, "GIS-WEG", 1.0, Some(&road));
                    refresh_import("Wegen", "WFS-weg", vec![half], &Delivery { area: Some([x, 0.0, x + 100.0, 100.0]), clipped: true, ..Delivery::placed(Position::made_in_the_drawing()) }).unwrap()
                };
                let first = place(areas[0], 50.0);
                let second = place(areas[1], 50.0);
                assert_eq!((second.drawn.len(), second.replaced + second.gone), (1, 0));
                let moved = place(areas[1], 60.0);
                assert_eq!((moved.drawn.len(), moved.replaced), (1, 1));
                let doc = drawing.doc.lock().unwrap();
                assert!(doc.get_entity(first.drawn[0]).is_some());
                assert_eq!(doc.model_space_entities().count(), 2);
            });
        }
    }

    #[test]
    fn nothing_of_another_or_an_unknown_service_is_erased() {
        in_drawing(143_023, |drawing| {
            ensure_layer("GIS-PAND", Color::from_index(7));
            let building = |x: f64| crate::emit::polyline(&[[x, 10.0], [x + 5.0, 10.0]], false, false, "GIS-PAND", 1.0, None);
            let place = |service: &str, xs: &[f64]| {
                let delivery = Delivery { service: Service::Named(service.into()), asked: vec!["pand".into()], area: Some([0.0, 0.0, 100.0, 100.0]), ..Delivery::placed(Position::made_in_the_drawing()) };
                refresh_import("Panden", "WFS-pand", xs.iter().map(|x| building(*x)).collect(), &delivery).unwrap()
            };
            add_imported_entities("Panden", "WFS-pand", vec![building(10.0), building(20.0)]).unwrap();
            let one = place("one/wfs", &[10.0, 30.0]);
            assert_eq!((one.drawn.len(), one.unchanged, one.uncertain.values().sum::<usize>(), one.replaced + one.gone), (1, 1, 1, 0));
            let two = place("two/wfs", &[40.0]);
            assert_eq!((two.drawn.len(), two.replaced + two.gone), (1, 0));
            assert_eq!(place("one/wfs", &[50.0]).gone, 1);
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 4);
        });
    }

    #[test]
    fn removing_an_import_leaves_what_another_import_delivers_too() {
        in_drawing(143_025, |drawing| {
            ensure_layer("GIS-KABEL", Color::from_index(7));
            let place = |number: &str, contact: &str, about: &str, xs: &[f64]| {
                let cable = |x: &f64| crate::emit::polyline(&[[*x, 10.0], [x + 5.0, 10.0]], false, false, "GIS-KABEL", 1.0, Some(&data(&[("gmlId", &format!("cable{x}")), ("meldnummer", number), ("contact", contact), ("omschrijving", about)])));
                let label = format!("KLIC {number}");
                let delivery = Delivery { service: Service::Named(label.clone()), asked: vec![refresh::EVERYTHING.into()], ..Delivery::placed(Position::made_in_the_drawing()) };
                refresh_import(&label, KLIC_GROUP, xs.iter().map(cable).collect(), &delivery).unwrap()
            };
            let standing = || {
                let doc = drawing.doc.lock().unwrap();
                let mut cables: Vec<String> = doc.model_space_entities().map(|cable| ["gmlId", "meldnummer", "contact", "omschrijving"].map(|key| crate::object_data::value(cable, key).unwrap_or("-").to_owned()).join(" ")).collect();
                cables.sort();
                cables
            };
            let remove = |number: &str| {
                let removal = remove_import(ImportRecord::all().iter().find(|import| import.label == format!("KLIC {number}")).unwrap()).unwrap();
                (removal.removed, removal.without_contact_details)
            };
            place("A", "x", "old", &[10.0, 20.0, 30.0]);
            place("B", "x", "old", &[20.0, 30.0, 40.0]);
            assert!(place("C", "y", "other", &[30.0]).drawn.is_empty());
            assert_eq!(counted(&ImportRecord::all()).iter().map(|import| import.elements).sum::<usize>(), 7);
            assert_eq!(place("A", "x", "new", &[10.0, 20.0, 30.0]).updated, 3);

            assert_eq!(remove("A"), (1, 1));
            assert_eq!(standing(), ["cable20 B x old", "cable30 C - other", "cable40 B x old"]);
            assert_eq!(remove("C"), (0, 1));
            assert_eq!(standing(), ["cable20 B x old", "cable30 B - old", "cable40 B x old"]);
            assert_eq!(remove("B"), (3, 0));
            assert!(standing().is_empty() && ImportRecord::all().is_empty());
        });
    }

    #[test]
    fn an_area_imported_again_stays_when_an_earlier_area_is_removed() {
        in_drawing(143_026, |drawing| {
            ensure_layer("GIS-PAND", Color::from_index(7));
            let status = std::cell::Cell::new("planned");
            let place = |west: f64, east: f64| {
                let building = |x: f64| crate::emit::polyline(&[[x, 10.0], [x + 5.0, 10.0]], false, false, "GIS-PAND", 1.0, Some(&data(&[("lokaal_id", &format!("building{x}")), ("status", status.get())])));
                let buildings = [10.0, 110.0, 120.0, 210.0].into_iter().filter(|x| (west..east).contains(x)).map(building).collect();
                refresh_import("BGT", "BGT", buildings, &Delivery { service: Service::Named("BGT".into()), asked: vec!["pand".into()], area: Some([west, 0.0, east, 100.0]), clipped: true, ..Delivery::placed(Position::made_in_the_drawing()) }).unwrap()
            };
            let as_an_earlier_version_wrote_them = || ImportRecord::all().into_iter().for_each(|import| ImportRecord { shared: Vec::new(), notes_what_it_shares: false, ..import }.store().unwrap());
            let remove_the_first = || {
                let mut imports = ImportRecord::all();
                imports.sort_by_key(|import| std::cmp::Reverse(import.handles().len()));
                remove_import(&imports[0]).unwrap();
                drawing.doc.lock().unwrap().model_space_entities().count()
            };

            place(0.0, 200.0);
            place(100.0, 300.0);
            as_an_earlier_version_wrote_them();
            assert!(place(100.0, 300.0).drawn.is_empty());
            assert_eq!(remove_the_first(), 3);

            place(0.0, 300.0);
            assert_eq!(ImportRecord::all().len(), 2);
            assert!(place(100.0, 200.0).has_its_own_record);
            let recorded = ImportRecord::all();
            assert_eq!(recorded.len(), 3);
            place(100.0, 200.0);
            place(0.0, 300.0);
            assert!(ImportRecord::all() == recorded);

            status.set("built");
            assert_eq!(place(100.0, 200.0).updated, 2);
            assert_eq!(remove_the_first(), 4);
            let doc = drawing.doc.lock().unwrap();
            assert_eq!(doc.model_space_entities().filter(|building| crate::object_data::value(building, "status") == Some("built")).count(), 2);
        });
    }

    #[test]
    fn a_file_brings_its_changes_and_another_file_of_that_name_stays_apart() {
        in_drawing(143_024, |drawing| {
            ensure_layer("GIS-WEGEN", Color::from_index(7));
            let place = |xs: &[f64]| {
                let lines = xs.iter().map(|x| crate::emit::polyline(&[[*x, 10.0], [x + 5.0, 10.0]], false, false, "GIS-WEGEN", 1.0, None)).collect();
                refresh_import("GIS wegen", "Bestand-wegen.geojson", lines, &Delivery { service: Service::File, ..Delivery::placed(Position::made_in_the_drawing()) }).unwrap()
            };
            place(&[10.0, 20.0, 30.0]);
            let changed = place(&[10.0, 20.0, 31.0]);
            assert_eq!((changed.drawn.len(), changed.unchanged, changed.gone), (1, 2, 1));
            let changed = place(&[10.0, 20.0, 32.0]);
            assert_eq!((changed.drawn.len(), changed.unchanged, changed.gone), (1, 2, 1));
            let other = place(&[310.0, 320.0, 330.0]);
            assert_eq!((other.drawn.len(), other.gone, other.uncertain.values().sum::<usize>()), (3, 0, 3));
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 6);
        });
    }

    #[test]
    fn long_file_names_keep_their_own_layer_groups() {
        let stem = "a".repeat(52);
        let (first, second) = (format!("Bestand-{stem}x"), format!("Bestand-{stem}y"));
        let (one, two) = (crate::emit::layer_name("GIS", &format!("{stem}x")), crate::emit::layer_name("GIS", &format!("{stem}y")));
        assert_ne!(one, two);
        assert_ne!(layer_group_name(&first), layer_group_name(&second));
        assert_eq!(layer_group_name(&first), layer_group_name(&format!(" {first} ")), "stable");
        assert!(layer_group_name(&first).len() <= 60 && layer_group_name(&first).starts_with("Bestand-aaaa"));
        in_drawing(143_016, |drawing| {
            for (source, layer) in [(&first, &one), (&second, &two)] {
                ensure_layer(layer, Color::from_index(7));
                add_imported_entities("GIS", source, vec![on(layer)]).unwrap();
            }
            assert_eq!(groups(drawing), [(layer_group_name(&first), vec![one.clone()]), (layer_group_name(&second), vec![two.clone()])]);
        });
    }

    #[test]
    fn an_appended_write_groups_its_layers_without_locking_them() {
        in_drawing(143_005, |drawing| {
            assert!(crate::settings::lock_imported_layers());
            ensure_layer("B-XX-AL-TEKENBLAD_KADER-G", Color::from_index(7));
            append_entities("NLCS-tekenblad", Some("Tekenblad"), vec![on("B-XX-AL-TEKENBLAD_KADER-G")], &[]).unwrap();
            assert!(!drawing.doc.lock().unwrap().layers.get("B-XX-AL-TEKENBLAD_KADER-G").unwrap().is_locked());
            assert_eq!(groups(drawing), [group("Tekenblad", &["B-XX-AL-TEKENBLAD_KADER-G"])]);
        });
    }

    #[test]
    fn layer_groups_are_named_like_the_layers_of_their_source() {
        assert_eq!(layer_group_name("weg,west"), "weg-west");
        assert_eq!(layer_group_name("weg_west"), "weg_west");
        assert_eq!(crate::emit::layer_name("GIS", "weg,west"), "GIS-WEG-WEST");
        assert_eq!(layer_group_name(" Luchtfoto 2025 (8 cm) "), "Luchtfoto_2025_(8_cm)");
        assert_eq!(layer_group_name(&"x".repeat(80)).len(), 60);
        let lines = layer_group_lines("G", &["A".into(), "Mijn wegen".into(), "B".into()]);
        assert_eq!(lines, ["LAYERGROUP ADD G A B", "LAYERGROUP NEW G A B"]);
        assert!(layer_group_lines("G", &["Mijn wegen".into()]).is_empty());
    }
}
