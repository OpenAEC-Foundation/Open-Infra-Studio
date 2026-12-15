//! Talking to Open CAD Studio from worker and window threads.
//!
//! `dispatch` (the host's call into the plugin) hands us a
//! `PluginRequestSender` for the active document tab; the workbench window and
//! import workers use it to add layers and entities while the host stays
//! responsive.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use ocs_plugin_api::host::{
    codec::{Color, EntityType, Handle, LineWeight},
    CommandRequest, CommandStep, ExtendedDataRecord, HostApi, HostNotification, InteractiveCommand, LayerConfig, PluginRequestError, PluginRequestSender, PreviewWire, TableOperation, XDataValue, XRecordEntry, XRecordValue,
};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::shm::{DocumentViewDataV4, SharedDocumentReader};
use ocs_plugin_api::host::codec::tables::normalize_name;

use crate::civiel::api::Reply;
use crate::gis::site::{unit_factor_for_insunits, Site};

/// The document the workbench currently works on.
#[derive(Clone)]
pub struct Target {
    pub sender: Arc<dyn PluginRequestSender>,
    pub tab_id: u64,
    pub unit_factor: f64,
    pub doc_path: Option<PathBuf>,
    /// How the command bound to this target writes its files. Workers take
    /// the target along, and with it this choice.
    pub writes: Writes,
}

/// How a command writes the files it exports (see `output`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Writes {
    /// Where asked, replacing a file of that name: typed commands, scripts
    /// and the AI tools outside managed mode.
    #[default]
    Replace,
    /// A job of the AI tools in managed mode: only in the work folder, and
    /// only under a name that is still free.
    Fresh,
}

thread_local! { static CALL_WRITES: std::cell::Cell<Writes> = const { std::cell::Cell::new(Writes::Replace) }; }

/// Dispatch one command line of the AI tools: the command, and every worker
/// that takes its target, writes by `writes`.
pub fn with_call_writes<R>(writes: Writes, f: impl FnOnce() -> R) -> R {
    struct Restore(Writes);
    impl Drop for Restore { fn drop(&mut self) { CALL_WRITES.with(|c| c.set(self.0)); } }
    let _restore = Restore(CALL_WRITES.with(|c| c.replace(writes)));
    f()
}

struct DrawingSender {
    sender: Box<dyn PluginRequestSender>,
    closed: AtomicBool,
}

impl PluginRequestSender for DrawingSender {
    fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(PluginRequestError(crate::lang::tr(
                "de doeltekening is gesloten",
                "the target drawing is closed",
            ).into()));
        }
        self.sender.request(req)
    }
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

    let closed = AtomicBool::new(true);
    let sender = DrawingSender { sender: Box::new(NeverSend), closed };
    assert!(sender.request(PluginRequest::PushInfo("probe".into())).is_err());
}

struct CommandContext { target: Option<Target>, site: Option<Site>, reply: Option<Reply> }
thread_local! { static COMMAND_CONTEXT: std::cell::RefCell<Option<CommandContext>> = const { std::cell::RefCell::new(None) }; }
thread_local! { static IMPORT_UNDO_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! { static WRITES_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
thread_local! {
    /// What the open import undo step drew, for its layer groups and import
    /// records (#143): every write inside one step shares it, also a write
    /// nested in another.
    static STEP_IMPORTS: std::cell::RefCell<Option<StepImports>> = const { std::cell::RefCell::new(None) };
}

/// Bind a queued worker to its originating document and result ID, even if the active tab changes.
pub fn with_command_context<R>(target: Target, site: Option<Site>, reply: Option<Reply>, f: impl FnOnce() -> R) -> R {
    with_context(Some(target), site, reply, f)
}

/// Keep a frame or worker bound to its snapshot even when there was no drawing.
pub(crate) fn with_workbench_document<R>(target: Option<Target>, site: Option<Site>, f: impl FnOnce() -> R) -> R {
    with_context(target, site, None, f)
}

fn with_context<R>(target: Option<Target>, site: Option<Site>, reply: Option<Reply>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<CommandContext>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let current = COMMAND_CONTEXT.with(|c| std::mem::replace(&mut *c.borrow_mut(), self.0.take()));
            // A command that panics still answers: its script or job would
            // wait for ever.
            if std::thread::panicking() {
                if let Some(reply) = current.and_then(|c| c.reply) {
                    crate::civiel::api::write(&reply, false, crate::lang::tr("de opdracht brak af door een interne fout", "the command stopped on an internal error"), Default::default());
                }
            }
        }
    }
    let old = COMMAND_CONTEXT.with(|c| c.replace(Some(CommandContext { target, site, reply })));
    let _restore = Restore(old);
    // What the command removes can hand its identity to what it draws.
    crate::identity::in_command(f)
}

/// Start command work with the originating drawing, site and script reply.
/// A worker without an originating drawing must not attach to a later one.
pub fn spawn_command(f: impl FnOnce() + Send + 'static) {
    let Some(target) = target() else {
        return reply(false, crate::lang::tr("geen tekening actief", "no active drawing"));
    };
    let site = site();
    let reply = take_reply_id();
    std::thread::spawn(move || with_command_context(target, site, reply, f));
}

pub fn take_reply_id() -> Option<Reply> {
    let bound = COMMAND_CONTEXT.with(|c| c.borrow_mut().as_mut().map(|v| v.reply.take()));
    bound.unwrap_or_else(|| pending_reply().lock().unwrap().take())
}

/// The host keeps interactive commands per tab without dispatching again
/// on their later clicks. Keep that command's context until its final worker.
pub fn start_interactive(host: &mut dyn HostApi, command: Box<dyn InteractiveCommand>) {
    let Some(target) = target() else { return };
    let context = CommandContext { target: Some(target), site: site(), reply: take_reply_id() };
    host.start_interactive(Box::new(BoundInteractive { command, context }));
}

struct BoundInteractive {
    command: Box<dyn InteractiveCommand>,
    context: CommandContext,
}

impl BoundInteractive {
    fn call<R>(&mut self, f: impl FnOnce(&mut dyn InteractiveCommand) -> R) -> R {
        with_context(self.context.target.clone(), self.context.site.clone(), self.context.reply.take(), || {
            let out = f(self.command.as_mut());
            COMMAND_CONTEXT.with(|c| {
                let mut c = c.borrow_mut();
                let active = c.as_mut().unwrap();
                self.context.site = active.site.clone();
                self.context.reply = active.reply.take();
            });
            out
        })
    }
}

impl InteractiveCommand for BoundInteractive {
    fn prompt(&self) -> String { self.command.prompt() }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep { self.call(|c| c.on_point(pt)) }
    fn on_enter(&mut self) -> CommandStep { self.call(|c| c.on_enter()) }
    fn needs_object_pick(&self) -> bool { self.command.needs_object_pick() }
    fn on_object_pick(&mut self, h: Handle, pt: [f64; 3]) -> CommandStep { self.call(|c| c.on_object_pick(h, pt)) }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> { self.call(|c| c.on_cursor_move(pt)) }
    fn is_selection_gathering(&self) -> bool { self.command.is_selection_gathering() }
    fn accepts_drag_selection(&self) -> bool { self.command.accepts_drag_selection() }
    fn on_selection_complete(&mut self, handles: Vec<Handle>) -> CommandStep { self.call(|c| c.on_selection_complete(handles)) }
    fn selection_rejects_locked_layers(&self) -> bool { self.command.selection_rejects_locked_layers() }
    fn modal_dialog(&self) -> Option<ocs_plugin_api::dialog::DialogDef> { self.command.modal_dialog() }
    fn on_dialog_response(&mut self, response: ocs_plugin_api::dialog::DialogResponse) -> CommandStep { self.call(|c| c.on_dialog_response(response)) }
    fn take_pending_panel_updates(&mut self) -> Vec<(String, std::collections::HashMap<String, ocs_plugin_api::dialog::DialogValue>)> {
        self.call(|c| c.take_pending_panel_updates())
    }
}

#[derive(Default)]
struct Shared {
    target: Option<Target>,
    site: Option<Site>,
    drawing_senders: HashMap<u64, Arc<DrawingSender>>,
    /// OCS opens and closes shared views by tab ID, even across a reload.
    tab_views: HashMap<u64, Arc<Mutex<()>>>,
    /// The NLCS layers imports drew on, per tab, for the legend.
    nlcs_layers: Vec<(u64, crate::nlcs::LayerSpec)>,
    /// Data sources of the imports, per tab, for the title block.
    sources: Vec<(u64, String)>,
    /// Layer groups imports still have to make (#143).
    layer_groups: Vec<WaitingGroup>,
    /// Drawings ([`drawing_key`]) with a worker that asks OCS again for
    /// their layer groups.
    group_retries: HashSet<usize>,
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(Default::default)
}

const SITE_DICT: &[&str] = &["OPENINFRA"];
const SITE_RECORD: &str = "SITE";

/// Called from `dispatch`: remember the active tab and read its site.
pub fn attach(host: &mut dyn HostApi) {
    let Some(sender) = host.plugin_request_sender() else { return };
    let tab_id = host.tab_id();
    let stored = host
        .read_xrecord(SITE_DICT, SITE_RECORD)
        .ok()
        .and_then(|entries| {
            entries.into_iter().find_map(|e| match e.value {
                XRecordValue::String(s) if e.code == 1 => serde_json::from_str::<Site>(&s).ok(),
                _ => None,
            })
        });
    let doc_path = host.document_path(tab_id);
    // The V4 runner can wake for dispatch with earlier notifications still
    // queued separately. Apply drawing changes before registering this
    // sender, since DocumentOpened can replace the contents of the same tab.
    while let Some((_, notification)) = host.try_recv_notification() {
        handle_document_notification(notification);
    }
    {
        let mut s = shared().lock().unwrap();
        let same_tab = s.target.as_ref().is_some_and(|t| t.tab_id == tab_id);
        let unit_factor = s.target.as_ref().filter(|_| same_tab).map(|t| t.unit_factor).unwrap_or(1.0);
        // Requests from this runner to one CAD tab use the same connection.
        // Keep the sender's identity stable until the drawing is closed.
        let sender = s.drawing_senders.entry(tab_id).or_insert_with(|| {
            Arc::new(DrawingSender { sender, closed: AtomicBool::new(false) })
        }).clone();
        s.target = Some(Target { sender, tab_id, unit_factor, doc_path, writes: Writes::Replace });
        match stored {
            Some(site) => {
                site.register_crs();
                s.site = Some(site);
            }
            // A new drawing without a site keeps nothing from another drawing.
            None if !same_tab => s.site = None,
            None => {}
        }
    }
    // Unit discovery can write the UNITS record. Refuse an outside target
    // before that write; dispatch reports the same refusal to its caller.
    if require_work_folder().is_err() { return; }
    // With the target in place the units can be asked for without the drawing.
    let f = units(host, tab_id);
    if let Some(t) = shared().lock().unwrap().target.as_mut() {
        t.unit_factor = f;
    }
}

/// Handle drawing lifecycle notifications for both the GIS and Civiel runners.
pub fn handle_document_notification(notification: HostNotification) {
    if let HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } = notification {
        drawing_closed(tab_id);
    }
}

/// Invalidate the previous drawing's senders and clear the workbench's
/// active target if it closed or was replaced in its tab.
pub fn drawing_closed(tab_id: u64) {
    let mut state = shared().lock().unwrap();
    if let Some(sender) = state.drawing_senders.remove(&tab_id) {
        sender.closed.store(true, Ordering::Release);
    }
    // An old CloseDocumentViewV4 may already be on its way. Every reader
    // holds a clone until close returns and can acquire one only under this
    // same state lock. Keep those locks for the replacement drawing.
    state.tab_views.retain(|_, view| Arc::strong_count(view) > 1);
    state.layer_groups.retain(|group| group.tab != tab_id);
    if state.target.as_ref().is_some_and(|target| target.tab_id == tab_id) {
        state.target = None;
        state.site = None;
    }
    drop(state);
    crate::ui::send(crate::ui::UiMsg::DrawingClosed(tab_id));
}

/// Capture a bound command's drawing or read the current target and saved
/// location together when there is no command context.
pub(crate) fn workbench_document() -> (Option<Target>, Option<Site>) {
    if let Some(document) = COMMAND_CONTEXT.with(|ctx| {
        ctx.borrow().as_ref().map(|ctx| (ctx.target.clone(), ctx.site.clone()))
    }) {
        return document;
    }
    let state = shared().lock().unwrap();
    (state.target.clone(), state.site.clone())
}

pub(crate) fn workbench_target_is_open(target: &Target) -> bool {
    shared().lock().unwrap().drawing_senders.get(&target.tab_id).is_some_and(|sender| {
        std::ptr::addr_eq(Arc::as_ptr(sender), Arc::as_ptr(&target.sender))
    })
}

#[cfg(test)]
pub(crate) fn workbench_test_target(tab_id: u64, sender: Box<dyn PluginRequestSender>) -> Target {
    let sender = Arc::new(DrawingSender { sender, closed: AtomicBool::new(false) });
    shared().lock().unwrap().drawing_senders.insert(tab_id, sender.clone());
    Target { sender, tab_id, unit_factor: 1.0, doc_path: None, writes: Writes::Replace }
}

/// Drawing units per metre for the tab: INSUNITS as the host gives it;
/// only when the host does not, the tab cache, a small drawing's header or
/// the `OPENINFRA/UNITS` record older versions wrote. Reading never writes
/// to the drawing: a write here, outside any command, was an undo step of
/// its own before the command's step.
pub fn units(host: &mut dyn HostApi, tab_id: u64) -> f64 {
    static CACHE: OnceLock<Mutex<std::collections::HashMap<u64, f64>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(f) = host.system_variable("INSUNITS").and_then(unit_factor_from_variable) {
        cache.lock().unwrap().insert(tab_id, f);
        return f;
    }
    if let Some(f) = cache.lock().unwrap().get(&tab_id) {
        return *f;
    }
    let recorded = || -> Option<f64> {
        host.read_xrecord(SITE_DICT, UNITS_RECORD).ok()?.into_iter().find_map(|e| match e.value {
            XRecordValue::String(s) => s.trim().parse::<f64>().ok().filter(|f| *f > 0.0),
            _ => None,
        })
    };
    // The header, but only from a drawing small enough to send whole.
    let f = match view_entities(|_| false) {
        Some((_, _, size)) if size < SNAPSHOT_SAFE => unit_factor_for_insunits(host.document().header.insertion_units as i64),
        _ => recorded().unwrap_or(1.0),
    };
    cache.lock().unwrap().insert(tab_id, f);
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

/// The unit factor older versions kept in the drawing; read, never written.
const UNITS_RECORD: &str = "UNITS";

pub fn target() -> Option<Target> {
    if let Some(t) = COMMAND_CONTEXT.with(|c| c.borrow().as_ref().map(|v| v.target.clone())) { return t; }
    let writes = CALL_WRITES.with(|c| c.get());
    shared().lock().unwrap().target.clone().map(|t| Target { writes, ..t })
}

pub fn site() -> Option<Site> {
    if let Some(s) = COMMAND_CONTEXT.with(|c| c.borrow().as_ref().map(|v| v.site.clone())) { return s; }
    shared().lock().unwrap().site.clone()
}

/// Check the path captured from the host at dispatch, before any worker starts.
/// A native Save As can change that path without changing the tab number.
pub fn require_work_folder() -> Result<(), String> {
    if std::env::var("OPENAEC_BEHEERD").as_deref() != Ok("1") { return Ok(()) }
    let root = std::env::var_os("OPENAEC_MAP").map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .and_then(|p| p.canonicalize().ok())
        .ok_or("beheerde modus zonder bestaande absolute werkmap")?;
    let drawing = target().and_then(|t| t.doc_path).ok_or("sla de tekening eerst op in de werkmap")?;
    let path = drawing.canonicalize().map_err(|_| "de tekening staat niet in de werkmap")?;
    let parent = drawing.parent().and_then(|p| p.canonicalize().ok()).ok_or("de tekening staat niet in de werkmap")?;
    if !path.starts_with(&root) || !parent.starts_with(&root) {
        return Err("de tekening staat niet in de werkmap".into());
    }
    Ok(())
}

/// Store the site in memory and in the drawing: the NOD XRecord (leading,
/// round-trips DWG) and the drawing's GEODATA object, in one undo step, so
/// other CAD programs open the saved drawing georeferenced. GEODATA is made
/// anew each time: the host keeps an existing object's unit scale, which a
/// change of INSUNITS would make wrong, and a refused CRS must not leave the
/// previous location behind. A refusal keeps the stored site and says so once.
pub fn save_site(site: &Site) -> Result<(), String> {
    let t = target().ok_or("geen tekening actief")?;
    let tab = t.tab_id;
    let mut written = site_writes().lock().unwrap();
    let sender = t.sender.clone();
    let label = crate::lang::tr("Projectlocatie", "Project location").to_string();
    let grouped = matches!(sender.request(PluginRequest::BeginUndoGroup { label }), Ok(PluginResponse::Ok));
    let stored = store_site(site, t.clone());
    let geodata = stored.is_ok().then(|| {
        let ask = |req: PluginRequest| traced(trace_on().then(|| kind(&req)), || sender.request(req)).map_err(|e| e.to_string());
        // Window and retained command targets can predate an INSUNITS change.
        // Ask this drawing's sender rather than reusing their cached factor.
        let f = match ask(PluginRequest::GetSystemVariable { name: "INSUNITS".into() })? {
            PluginResponse::SystemVariable(value) => value.and_then(unit_factor_from_variable).ok_or("INSUNITS niet beschikbaar")?,
            PluginResponse::Error(e) => return Err(e),
            other => return Err(format!("onverwacht antwoord: {other:?}")),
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
            other => Err(format!("onverwacht antwoord: {other:?}")),
        }?;
        match ask(PluginRequest::SetGeoLocation { location: crate::gis::geodata::location_for(site, f) })? {
            PluginResponse::GeoLocationSet(r) => r.map(|_| ()),
            PluginResponse::Error(e) => Err(e),
            other => Err(format!("onverwacht antwoord: {other:?}")),
        }
    });
    if grouped {
        let _ = sender.request(PluginRequest::EndUndoGroup);
    }
    stored?;
    written.insert(tab);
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
    Ok(())
}

fn site_writes() -> &'static Mutex<HashSet<u64>> {
    static WRITTEN: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    WRITTEN.get_or_init(Default::default)
}

fn store_site(site: &Site, t: Target) -> Result<(), String> {
    let json = serde_json::to_string(site).map_err(|e| e.to_string())?;
    let entries = vec![XRecordEntry::string(1, json)];
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: SITE_RECORD.into(), entries: entries.clone() };
    if !matches!(traced(trace_on().then(|| "UpdateXRecord SITE".into()), || t.sender.request(update)), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        // Not there yet: create it (and the OPENINFRA dictionary).
        match traced(trace_on().then(|| "CreateXRecord SITE".into()), || t.sender.request(PluginRequest::CreateXRecord { dictionary_path: path, name: SITE_RECORD.into(), entries })) {
            Ok(PluginResponse::XRecordCreateResult(Ok(_))) => Ok(()),
            Ok(PluginResponse::XRecordCreateResult(Err(e))) | Ok(PluginResponse::Error(e)) => Err(e),
            Ok(other) => Err(format!("onverwacht antwoord: {other:?}")),
            Err(e) => Err(e.to_string()),
        }?;
    }
    COMMAND_CONTEXT.with(|c| {
        if let Some(c) = c.borrow_mut().as_mut() { c.site = Some(site.clone()); }
    });
    let mut s = shared().lock().unwrap();
    if s.target.as_ref().is_some_and(|current| current.tab_id == t.tab_id) {
        s.site = Some(site.clone());
    }
    Ok(())
}

/// Store a location found in GEODATA. The caller has no explicit command reply.
pub fn adopt_site(site: &Site) -> Result<bool, String> {
    let t = target().ok_or("geen tekening actief")?;
    let tab = t.tab_id;
    // Check and store under the same lock as explicit saves. Adoption only
    // initializes a tab; it may never replace a location already saved here.
    let mut written = site_writes().lock().unwrap();
    if written.contains(&tab) { return Ok(false); }
    store_site(site, t)?;
    written.insert(tab);
    Ok(true)
}

/// Request tracing for diagnosis: on with `OI_BRIDGE_TRACE` or a file
/// `<config>/OpenCADStudio/open-infra/bridge-trace`; every host request is
/// written before and after, with its thread, to `bridge-trace.log` beside it.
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

/// The variant name of a request (its Debug output up to the first field).
fn kind(req: &PluginRequest) -> String {
    let d = format!("{req:?}");
    d[..d.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(d.len())].to_string()
}

pub(crate) fn request(req: PluginRequest) -> Result<PluginResponse, String> {
    let t = target().ok_or("geen tekening actief — klik eerst in Open CAD Studio op het GIS-tabblad")?;
    request_on(&t, req)
}

fn request_on(t: &Target, req: PluginRequest) -> Result<PluginResponse, String> {
    match traced(trace_on().then(|| kind(&req)), || t.sender.request(req)) {
        Ok(PluginResponse::Error(e)) => Err(e),
        Ok(r) => Ok(r),
        Err(e) => Err(e.to_string()),
    }
}

pub fn info(msg: &str) {
    push_info(msg);
    reply(true, msg);
}

/// A line on the host's command line, without answering a waiting script.
pub(crate) fn push_info(msg: &str) {
    let _ = request(PluginRequest::PushInfo(format!("[Open Infra] {msg}")));
}

pub fn error(msg: &str) {
    let _ = request(PluginRequest::PushError(format!("[Open Infra] {msg}")));
    reply(false, msg);
}

fn pending_reply() -> &'static Mutex<Option<Reply>> {
    static R: OnceLock<Mutex<Option<Reply>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// The command waits to answer: a script's that carried `ID=<name>` (the
/// command's final message, the next `info` or `error`, is also written to
/// `<config>/api/<name>.json`) or a job of the AI tools. One command at a
/// time, as a script runs them.
pub fn expect_reply(reply: Option<Reply>) {
    *pending_reply().lock().unwrap() = reply;
}

/// A script waits for this command's answer (it carried `ID=`).
pub fn scripted() -> bool {
    COMMAND_CONTEXT.with(|c| c.borrow().as_ref().is_some_and(|v| v.reply.is_some())) || pending_reply().lock().unwrap().is_some()
}

/// Answer the waiting script now (argument errors, commands that finish at once).
pub fn reply(ok: bool, msg: &str) {
    // The command's data goes with its answer, or goes: none is left on
    // this thread for the next command.
    let data = crate::civiel::api::take();
    let bound = COMMAND_CONTEXT.with(|c| c.borrow_mut().as_mut().map(|v| v.reply.take()));
    if let Some(reply) = bound.unwrap_or_else(|| pending_reply().lock().unwrap().take()) {
        crate::civiel::api::write(&reply, ok, msg, data);
    }
}

/// `ID=<name>` out of a command line: the command without it, and the name.
pub fn split_id(cmd: &str) -> (String, Option<String>) {
    let mut id = None;
    let rest: Vec<&str> = cmd
        .split_whitespace()
        .filter(|w| match w.split_once('=') {
            Some((k, v)) if k.eq_ignore_ascii_case("ID") => {
                id = crate::civiel::api::Args::parse(&format!("ID={v}")).id();
                false
            }
            _ => true,
        })
        .collect();
    (rest.join(" "), id)
}

/// Create layer `name` in `color`. False when the host made no layer (it
/// had one by that name).
pub fn ensure_layer(name: &str, color: Color) -> bool {
    matches!(request(PluginRequest::AddLayer(LayerConfig { name: name.into(), color: Some(color), ..Default::default() })), Ok(PluginResponse::OptHandle(Some(_))))
}

/// Rename the layer an earlier import made under the name from before #160
/// to `new`, with its entities, so a re-import keeps one layer. Without that
/// layer, or with `new` already there, nothing changes.
pub(crate) fn adopt_layer(old: &str, new: &str) -> Result<(), String> {
    let operation = TableOperation::LayerRename { from: old.into(), to: new.into() };
    match request(PluginRequest::TableOperation { operation })? {
        PluginResponse::TableResult(Ok(_)) => Ok(()),
        PluginResponse::TableResult(Err(e)) if e.contains("does not exist") || e.contains("already exists") => Ok(()),
        PluginResponse::TableResult(Err(e)) => Err(format!("{old} → {new}: {e}")),
        other => Err(format!("LayerRename: {other:?}")),
    }
}

/// Application name of the object data (XDATA) on imported entities.
pub const XDATA_APP: &str = "OPENINFRA";

/// Create an NLCS layer with its colour, lineweight and linetype. The NLCS
/// linetype is defined in paper millimetres when the drawing lacks it (shape
/// and text elements left out); an undefinable one leaves the layer
/// Continuous. False when the host made no layer (it had one by that name).
pub fn ensure_nlcs_layer(spec: &crate::nlcs::LayerSpec) -> bool {
    let Some(tab) = target().map(|t| t.tab_id) else { return false };
    {
        let mut s = shared().lock().unwrap();
        if !s.nlcs_layers.iter().any(|(t, layer)| *t == tab && layer.name == spec.name) {
            s.nlcs_layers.push((tab, spec.clone()));
        }
    }
    ensure_styled_layer(spec)
}

/// Create a layer with the colour, lineweight and linetype of `spec`, which
/// need not be an NLCS layer (`object_id` 0): an NLCS linetype is defined
/// when the drawing lacks it, another name is used as the drawing has it,
/// and a linetype the drawing cannot give leaves the layer Continuous.
/// False when the host made no layer (it had one by that name).
pub fn ensure_styled_layer(spec: &crate::nlcs::LayerSpec) -> bool {
    // Undo can remove a layer or linetype while the plugin stays loaded.
    let linetype = ensure_linetype(&spec.linetype)
        .or_else(|| (!spec.linetype.is_empty() && !spec.linetype.eq_ignore_ascii_case("CONTINUOUS")).then(|| spec.linetype.clone()));
    let config = |linetype: Option<String>| LayerConfig {
        name: spec.name.clone(),
        color: Some(nlcs_color(spec)),
        linetype,
        lineweight: spec.lineweight.map(LineWeight::from_value),
        description: (spec.object_id != 0).then(|| format!("NLCS object {}", spec.object_id)),
        ..Default::default()
    };
    let made = matches!(request(PluginRequest::AddLayer(config(linetype.clone()))), Ok(PluginResponse::OptHandle(Some(_))));
    if !made && linetype.is_some() {
        return matches!(request(PluginRequest::AddLayer(config(None))), Ok(PluginResponse::OptHandle(Some(_))));
    }
    made
}

/// Define a simple linetype (`pattern` in drawing units: dash positive,
/// gap negative, dot zero). Ok(true) when it made it, Ok(false) when the
/// drawing had one by that name already (which it keeps, whatever its
/// pattern); else why the host refused it.
pub fn define_linetype(name: &str, description: &str, pattern: Vec<f64>) -> Result<bool, String> {
    let op = TableOperation::LinetypeCreate { name: name.to_string(), description: description.to_string(), pattern };
    match request(PluginRequest::TableOperation { operation: op })? {
        PluginResponse::TableResult(Ok(_)) => Ok(true),
        PluginResponse::TableResult(Err(e)) if e.contains("already exists") => Ok(false),
        PluginResponse::TableResult(Err(e)) => Err(e),
        other => Err(format!("LinetypeCreate: {other:?}")),
    }
}

/// Whether the active drawing defines block `name`. Asked as an empty
/// change, which the host refuses without changing anything, but only
/// after it found the block.
pub fn block_exists(name: &str) -> bool {
    let op = TableOperation::BlockModify { name: name.to_string(), description: None, explodable: None, scale_uniformly: None };
    match request(PluginRequest::TableOperation { operation: op }) {
        Ok(PluginResponse::TableResult(Err(e))) => !e.contains("does not exist"),
        Ok(PluginResponse::TableResult(Ok(_))) => true,
        _ => false,
    }
}

/// The colour of an NLCS layer: its true colour, else its NLCS colour.
pub fn nlcs_color(spec: &crate::nlcs::LayerSpec) -> Color {
    match spec.true_color {
        Some((r, g, b)) => Color::Rgb { r, g, b },
        None => Color::Index(spec.color.max(1)),
    }
}

/// Define an NLCS linetype in the drawing when it lacks it (shape and text
/// elements left out). `None` for CONTINUOUS and names that cannot be made.
pub(crate) fn ensure_linetype(name: &str) -> Option<String> {
    let pattern = crate::nlcs::linetype_pattern(name)?;
    let description = if crate::nlcs::linetype_is_complex(name) { format!("NLCS {name} (vereenvoudigd, zonder symbolen)") } else { format!("NLCS {name}") };
    let op = TableOperation::LinetypeCreate { name: name.to_string(), description, pattern };
    match request(PluginRequest::TableOperation { operation: op }) {
        Ok(PluginResponse::TableResult(Ok(_))) => Some(name.to_string()),
        // Already in the drawing (an NLCS template, an earlier import).
        Ok(PluginResponse::TableResult(Err(e))) if e.contains("already exists") => Some(name.to_string()),
        _ => None,
    }
}

/// Below this a full snapshot is safe: it travels in one message, and the
/// host's messages may not exceed 64 MB.
const SNAPSHOT_SAFE: usize = 40 * 1024 * 1024;

/// The host's shared-memory view, including the actual DWG layer handles.
fn document_reader() -> Option<SharedDocumentReader<DocumentViewDataV4>> {
    let t = target()?;
    {
        // A close removes the file for every reader of this tab. Serialize
        // open, private copy and close. Never wait while holding shared().
        let tab = shared().lock().unwrap().tab_views.entry(t.tab_id).or_default().clone();
        let _guard = tab.lock().unwrap_or_else(|e| e.into_inner());
        let view = match request_on(&t, PluginRequest::OpenDocumentViewV4 { tab_id: t.tab_id }) {
            Ok(PluginResponse::DocumentViewV4 { path, .. }) => {
                SharedDocumentReader::<DocumentViewDataV4>::open(std::path::Path::new(&path)).ok()
            }
            _ => None,
        };
        // Also close a store that failed to publish. Otherwise the host
        // keeps trying on every change. The reader owns a private copy.
        let _ = request_on(&t, PluginRequest::CloseDocumentViewV4 { tab_id: t.tab_id });
        view
    }
}

/// OCS sizes the view to the drawing. A failure can be temporary, even
/// on a small drawing. Decode entities only when the caller needs them.
fn view_entities(decode: impl FnOnce(usize) -> bool) -> Option<(Vec<EntityType>, Vec<String>, usize)> {
    let reader = document_reader()?;
    let p = reader.payload()?;
    let size: usize = p.entities.iter().map(|e| e.data.len()).sum();
    if !decode(size) {
        return Some((Vec::new(), Vec::new(), size));
    }
    let layers = p.layers.iter().map(|l| l.name.as_str().to_string()).collect();
    let entities = p.entities.iter().filter_map(|e| bincode::deserialize::<EntityType>(e.data.as_slice()).ok()).collect();
    Some((entities, layers, size))
}

/// A document of these entities (their own handles, in model space) and layers.
fn document_of(entities: Vec<EntityType>, layers: &[String]) -> ocs_plugin_api::host::codec::CadDocument {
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

/// An entity of the host into a document of the plugin's own: in its model
/// space, on a layer of that name, and still with the owner it has in the
/// host. A change sent back must keep that owner, or the host refuses it;
/// a drawing AutoCAD saved has another model space than a new one.
pub(crate) fn adopt(doc: &mut ocs_plugin_api::host::codec::CadDocument, mut e: EntityType) {
    let owner = std::mem::replace(&mut e.common_mut().owner_handle, Handle::NULL);
    if !doc.layers.iter().any(|l| l.name == e.common().layer) {
        let _ = doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(e.common().layer.as_str()));
    }
    if let Ok(handle) = doc.add_entity(e) {
        if let Some(e) = doc.get_entity_mut(handle).filter(|_| !owner.is_null()) {
            e.common_mut().owner_handle = owner;
        }
    }
}

/// The whole drawing, if the host can share it (any size up to its view
/// segment); layers carry names only.
pub fn view() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    let (entities, layers, _) = view_entities(|_| true)?;
    Some(document_of(entities, &layers))
}

/// How long a full snapshot may take. OCS sends no answer at all to one
/// that does not fit in a message (64 MB), and the drawing's tables and
/// records do not count in the size of the shared view: without a limit,
/// such a request would wait forever.
const SNAPSHOT_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 60 });

/// The full snapshot of the active tab, or an error when the host does not
/// send it within [`SNAPSHOT_WAIT`]. Ask it only for a drawing whose shared
/// view is below [`SNAPSHOT_SAFE`].
fn full_snapshot() -> Result<Box<ocs_plugin_api::host::Document>, String> {
    full_snapshot_within(SNAPSHOT_WAIT)
}

/// [`full_snapshot`], waiting at most `wait`.
fn full_snapshot_within(wait: std::time::Duration) -> Result<Box<ocs_plugin_api::host::Document>, String> {
    let t = target().ok_or("geen tekening actief — klik eerst in Open CAD Studio op het GIS-tabblad")?;
    let (tx, rx) = std::sync::mpsc::channel();
    // A request that never gets its answer keeps this thread, not the command.
    std::thread::spawn(move || {
        let _ = tx.send(with_command_context(t, None, None, || request(PluginRequest::DocumentSnapshot)));
    });
    match rx.recv_timeout(wait) {
        Ok(Ok(PluginResponse::Document(doc))) => Ok(doc),
        Ok(Ok(other)) => Err(format!("onverwacht antwoord op de tekeningopvraag: {other:?}")),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(crate::lang::tr(
            "Open CAD Studio stuurde de tekening niet: ze is waarschijnlijk te groot voor één bericht (64 MB)",
            "Open CAD Studio did not send the drawing: it is probably too large for one message (64 MB)",
        )
        .into()),
    }
}

/// The whole drawing from a full snapshot, with its tables and block
/// definitions: `None` for a drawing too large for that. The shared view is
/// only measured, not decoded.
pub fn small_drawing() -> Option<ocs_plugin_api::host::codec::CadDocument> {
    view_entities(|_| false).filter(|(_, _, size)| *size < SNAPSHOT_SAFE)?;
    Some((*full_snapshot().ok()?).into())
}

/// The drawing's layer and linetype tables, from [`small_drawing`].
#[allow(clippy::type_complexity)]
pub fn style_tables() -> Option<(
    ocs_plugin_api::host::codec::tables::Table<ocs_plugin_api::host::codec::tables::Layer>,
    ocs_plugin_api::host::codec::tables::Table<ocs_plugin_api::host::codec::tables::LineType>,
)> {
    small_drawing().map(|doc| (doc.layers, doc.line_types))
}

/// The whole drawing of the active tab, read from a worker or window thread.
/// A small drawing comes as a full snapshot (with the layer table); a large
/// one from the shared view, whose layers have names only (see
/// [`snapshot_with_partial`]). A drawing too large for both gives an error,
/// never a stalled request.
pub fn snapshot() -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    snapshot_with_partial().map(|(doc, _)| doc)
}

/// [`snapshot`], and whether this drawing came from the shared view (a
/// large drawing): its layers then have names only, no colours,
/// lineweights or linetypes. The answer belongs to this document, whatever
/// other tabs read meanwhile.
pub fn snapshot_with_partial() -> Result<(ocs_plugin_api::host::codec::CadDocument, bool), String> {
    match view_entities(|size| size >= SNAPSHOT_SAFE) {
        Some((_, _, size)) if size < SNAPSHOT_SAFE => full_snapshot().map(|doc| ((*doc).into(), false)),
        Some((entities, layers, _)) => Ok((document_of(entities, &layers), true)),
        None => Err(crate::lang::tr(
            "De gedeelde weergave van de tekening is niet beschikbaar. Probeer het opnieuw.",
            "The shared drawing view is unavailable. Try again.",
        ).into()),
    }
}

/// A document of just these entities, fetched by handle (`per_request` at a
/// time: few for meshes, many for lines), for drawings of any size.
pub fn partial_document(handles: &[Handle], per_request: usize) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let mut all = Vec::new();
    for chunk in handles.chunks(per_request.max(1)) {
        all.extend(entities(chunk)?.into_iter().flatten());
    }
    Ok(document_of(all, &[]))
}

/// The entities matching a host query (the JSON of the control API's
/// `query` operation, API v14), all pages, for drawings of any size.
pub fn query(query: serde_json::Value) -> Result<Vec<EntityType>, String> {
    let mut out = Vec::new();
    visit_query(query, |e| {
        out.push(e);
        Ok(())
    })?;
    Ok(out)
}

/// Read a page at a time when only a few fields of each entity are needed.
pub(crate) fn visit_query(query: serde_json::Value, visit: impl FnMut(EntityType) -> Result<(), String>) -> Result<(), String> {
    visit_query_pages(query, 500, visit)
}

/// [`visit_query`] `page` entities at a time: a few for large entities
/// such as terrain meshes.
pub(crate) fn visit_query_pages(mut query: serde_json::Value, page: u64, mut visit: impl FnMut(EntityType) -> Result<(), String>) -> Result<(), String> {
    let mut offset = 0u64;
    loop {
        // Pages well under the 1 GiB limit of one host message.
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

/// One page of a host query (see [`query`]).
fn query_page(query: &serde_json::Value) -> Result<ocs_plugin_api::host::EntityPage, String> {
    match request(PluginRequest::QueryEntities { query: query.to_string() })? {
        PluginResponse::EntityPage(page) => page,
        other => Err(format!("onverwacht antwoord op de opvraag: {other:?}")),
    }
}

/// Whether an element on layer `name` (ignoring case) whose extents touch
/// `area` (drawing units, `[x0, y0, x1, y1]`) is one `keep` accepts: one
/// host query that sends back one element at most, for drawings of any
/// size; past an element `keep` turns down, the rest come in pages.
pub fn layer_touches(name: &str, area: [f64; 4], keep: &dyn Fn(&EntityType) -> bool) -> Result<bool, String> {
    let mut query = serde_json::json!({"layer": name, "bounds": area, "limit": 1});
    let mut offset = 0u64;
    loop {
        let page = query_page(&query)?;
        if page.entities.iter().any(|e| keep(e)) {
            return Ok(true);
        }
        match page.next_offset {
            Some(next) if next > offset => offset = next,
            _ => return Ok(false),
        }
        query["offset"] = offset.into();
        query["limit"] = 500.into();
    }
}

/// The layers `layers_of` gives the elements that match host query
/// `filter` (a layer pattern, a type) and whose extents touch `area`: the
/// elements come in pages and only those layers are kept.
pub fn layers_touching(filter: serde_json::Value, area: [f64; 4], layers_of: &dyn Fn(&EntityType) -> Vec<String>) -> Result<Vec<String>, String> {
    let mut query = filter;
    query["bounds"] = serde_json::json!(area);
    query["limit"] = 1000.into();
    let mut layers: Vec<String> = Vec::new();
    let mut offset = 0u64;
    loop {
        query["offset"] = offset.into();
        let page = query_page(&query)?;
        for layer in page.entities.iter().flat_map(|e| layers_of(e)) {
            if !layers.contains(&layer) {
                layers.push(layer);
            }
        }
        match page.next_offset {
            Some(next) if next > offset => offset = next,
            _ => return Ok(layers),
        }
    }
}

// ── Layout of generated views ───────────────────────────────────────────────

/// A free place for a view of `size` (width, height): "onder" stacks views
/// below `area`, "rechts" puts them side by side to the right of it. The
/// cursor is kept in the drawing (NOD OPENINFRA/LAYOUT), so views of later
/// commands never overlap. Returns the lower-left corner ("onder") or the
/// upper-left corner ("rechts").
pub fn layout_spot(side: &str, size: [f64; 2], area: [f64; 4], gap: f64) -> [f64; 2] {
    // The cursor is written in the command's step, not in one of its own.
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

// ── Object index ────────────────────────────────────────────────────────────

const INDEX_RECORD: &str = "INDEX";

fn index_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

/// The Open Infra objects of the drawing by kind and key (axis name,
/// terrain status, …), kept in the drawing (NOD OPENINFRA/INDEX), so the
/// civil commands fetch what they need by handle and never depend on the
/// whole drawing, which may be too large to send.
/// A JSON document kept in the drawing (NOD XRecord `OPENINFRA/<name>`), in
/// pieces of at most 2000 characters; `None` when there is none.
pub fn json_record_read(name: &str) -> Option<String> {
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let Ok(PluginResponse::XRecordEntries(Ok(entries))) = request(PluginRequest::ReadXRecord { dictionary_path: path, name: name.into() }) else {
        return None;
    };
    let text: String = entries.into_iter().filter_map(|e| match e.value {
        XRecordValue::String(s) => Some(s),
        _ => None,
    }).collect();
    (!text.is_empty()).then_some(text)
}

/// Writes a JSON document into the drawing (see [`json_record_read`]).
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

/// Removes a JSON document from the drawing (see [`json_record_read`]).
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
    for e in entries {
        let XRecordValue::String(s) = e.value else { continue };
        let mut parts = s.splitn(3, '\t');
        let (Some(kind), Some(key), Some(list)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let hs: Vec<Handle> = list.split(' ').filter_map(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from).collect();
        match out.iter_mut().find(|(k, n, _)| k == kind && n == key) {
            Some((_, _, v)) => v.extend(hs),
            None => out.push((kind.to_string(), key.to_string(), hs)),
        }
    }
    out
}

/// Add handles to the index under kind and key (`replace` drops the old ones).
pub fn index_add(kind: &str, key: &str, handles: &[Handle], replace: bool) {
    if handles.is_empty() {
        return;
    }
    let _ = in_step(|| {
        index_add_held(kind, key, handles, replace);
        Ok(())
    });
}

/// The label of a write of the object index alone, outside a command.
const INDEX_STEP: (&str, &str) = ("Objectindex", "Object index");

/// A write of the drawing's records (index, XRecords, object data): inside
/// a command that is one undo step ([`as_one_step`]), or while an undo group
/// is open, it joins that step, opening it when it is the first write.
/// Elsewhere it is written as it is, beside the step the command's own
/// entities make.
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
    // Lines of at most ~2000 characters.
    let mut entries = Vec::new();
    for (k, n, hs) in &all {
        let mut seen = HashSet::new();
        let list: Vec<String> = hs.iter().filter(|h| seen.insert(**h)).map(|h| format!("{:X}", u64::from(*h))).collect();
        for chunk in list.chunks(200) {
            entries.push(XRecordEntry::string(1, format!("{k}\t{n}\t{}", chunk.join(" "))));
        }
    }
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: INDEX_RECORD.into(), entries: entries.clone() };
    if !matches!(request(update), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        let _ = request(PluginRequest::CreateXRecord { dictionary_path: path, name: INDEX_RECORD.into(), entries });
    }
}

/// Set many keys of one kind in a single write: each key gets exactly these
/// handles, and a key with none is dropped from the index (labels that
/// follow their source, `civiel::labels`).
pub fn index_set_many(kind: &str, keys: &[(String, Vec<Handle>)]) {
    if keys.is_empty() {
        return;
    }
    let _ = in_step(|| {
        let _one = index_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut all = index_read();
        for (key, handles) in keys {
            all.retain(|(k, n, _)| !(k == kind && n == key));
            if !handles.is_empty() {
                all.push((kind.to_string(), key.clone(), handles.clone()));
            }
        }
        index_store(&all);
        Ok(())
    });
}

/// Drop `handles` from every kind of the index: what a command removed.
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

/// Drop `handles` from the index under `kind` (#143): `GIS_IMPORT_REMOVE`
/// took them from the import whose output they were.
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

/// Write the whole index, in lines of at most ~2000 characters.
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
        // An XRecord keeps at least one entry.
        entries.push(XRecordEntry::string(1, "-\t-\t".to_string()));
    }
    let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
    let update = PluginRequest::UpdateXRecord { dictionary_path: path.clone(), name: INDEX_RECORD.into(), entries: entries.clone() };
    if !matches!(request(update), Ok(PluginResponse::XRecordUpdateResult(Ok(_)))) {
        let _ = request(PluginRequest::CreateXRecord { dictionary_path: path, name: INDEX_RECORD.into(), entries });
    }
}

/// Entities by handle, without fetching the drawing (API 12).
pub fn entities(handles: &[Handle]) -> Result<Vec<Option<EntityType>>, String> {
    match request(PluginRequest::GetEntitiesBatch { handles: handles.to_vec() })? {
        PluginResponse::GetEntitiesBatchResult(r) => r,
        other => Err(format!("onverwacht antwoord: {other:?}")),
    }
}

/// The handles selected in the drawing.
pub fn selection() -> Result<Vec<Handle>, String> {
    match request(PluginRequest::GetSelection)? {
        PluginResponse::Selection(h) => Ok(h),
        other => Err(format!("onverwacht antwoord op de selectie: {other:?}")),
    }
}

/// Select elements in the drawing (an empty list clears the selection).
pub fn select(handles: &[Handle]) -> Result<(), String> {
    request(PluginRequest::SetSelection { handles: handles.to_vec() }).map(|_| ())?;
    let _ = request(PluginRequest::BumpGeometry);
    Ok(())
}

/// Give an existing layer the NLCS colour, lineweight and linetype.
pub fn restyle_layer(spec: &crate::nlcs::LayerSpec) -> Result<(), String> {
    let linetype = ensure_linetype(&spec.linetype).or_else(|| Some("Continuous".into()));
    let config = LayerConfig {
        name: spec.name.clone(),
        color: Some(Color::Index(spec.color.max(1))),
        lineweight: spec.lineweight.map(LineWeight::from_value),
        linetype,
        ..Default::default()
    };
    request(PluginRequest::ModifyLayer(config)).map(|_| ())
}

/// Remove elements, as one undo step. An object removed hands its
/// identity to what the command draws in its place ([`crate::identity`]).
pub fn remove_entities(label: &str, handles: &[Handle]) -> Result<usize, String> {
    remove_entities_as(label, handles, true)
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
        let _ = request(PluginRequest::SetDirty);
        let _ = request(PluginRequest::BumpGeometry);
        Ok(removed)
    })
}

/// Replace elements in one undo step (an atomic transaction in the host).
pub fn update_entities(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    let n = entities.len();
    if n == 0 {
        return Ok(0);
    }
    match request(PluginRequest::UpdateEntitiesTransaction { label: label.into(), entities })? {
        PluginResponse::EntityTransactionResult(Ok(())) => {
            let _ = request(PluginRequest::SetDirty);
            let _ = request(PluginRequest::BumpGeometry);
            Ok(n)
        }
        PluginResponse::EntityTransactionResult(Err(e)) => Err(e),
        other => Err(format!("onverwacht antwoord: {other:?}")),
    }
}

/// The NLCS layers set up in the active drawing during this session.
pub fn nlcs_layers() -> Vec<crate::nlcs::LayerSpec> {
    let Some(tab) = target().map(|t| t.tab_id) else { return Vec::new() };
    shared().lock().unwrap().nlcs_layers.iter().filter(|(t, _)| *t == tab).map(|(_, s)| s.clone()).collect()
}

/// Record a data source of an import into the active drawing.
pub fn note_source(source: &str) {
    let Some(tab) = target().map(|t| t.tab_id) else { return };
    let mut s = shared().lock().unwrap();
    if !s.sources.iter().any(|(t, v)| *t == tab && v == source) {
        s.sources.push((tab, source.to_string()));
    }
}

pub fn sources() -> Vec<String> {
    let Some(tab) = target().map(|t| t.tab_id) else { return Vec::new() };
    let mut credits = shared().lock().unwrap().sources.iter().filter(|(t, _)| *t == tab).map(|(_, v)| v.clone()).collect();
    if let Err(e) = crate::survey::append_credits(&mut credits) {
        push_info(&format!("{} · {e}", crate::lang::tr("Controleer de bronvermelding van de meetpunten", "Check the survey credits")));
    }
    credits
}

/// An XDATA record with `key=value` strings (each at most 255 characters).
pub fn object_data<'a>(pairs: impl IntoIterator<Item = (&'a str, String)>) -> ExtendedDataRecord {
    let mut r = ExtendedDataRecord::new(XDATA_APP);
    for (k, v) in pairs {
        let v = v.replace(['\n', '\r'], " ");
        if v.trim().is_empty() {
            continue;
        }
        let mut s = format!("{k}={}", v.trim());
        if s.len() > 255 {
            let mut cut = 255;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s.truncate(cut);
        }
        r.add_value(XDataValue::String(s));
    }
    r
}

/// A DWG frames one application's XDATA on an entity with a signed 16-bit
/// size. Open CAD Studio refuses to save a DWG with a larger record.
pub(crate) const OBJECT_DATA_MAX_BYTES: usize = i16::MAX as usize;

/// The bytes a record of [`object_data`] takes in a DWG (2007 and later:
/// UTF-16 strings), counted as Open CAD Studio counts them.
pub(crate) fn object_data_bytes(record: &ExtendedDataRecord) -> usize {
    record.values.iter().map(|v| match v {
        XDataValue::String(s) => 4 + 2 * s.encode_utf16().count(),
        // Not made by `object_data`; at most a 3D point.
        _ => 25,
    }).sum()
}

/// The host registers an XDATA application name only through WriteRecord:
/// rewrite one entity's record so the drawing carries the APPID.
pub fn register_object_data(handle: Handle, record: ExtendedDataRecord) {
    let _ = in_step(|| request(PluginRequest::WriteRecord { handle, record }));
}

const BATCH_BYTES: usize = 12 * 1024 * 1024;

/// Hold API 23's history step across worker requests. Nested placement
/// functions join the outer import. Keep fetches outside this scope. Inside
/// a command that is one step ([`as_one_step`]) the first write opens that
/// step and every later write joins it.
pub(crate) fn with_import_undo<R>(label: &str, write: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    if IMPORT_UNDO_OPEN.get() {
        return write();
    }
    if COMMAND_CONTEXT.with(|c| c.borrow().is_none()) {
        let t = target().ok_or("geen tekening actief")?;
        return with_command_context(t, site(), None, || with_import_undo(label, write));
    }
    if let Some(step) = COMMAND_STEP.with(|s| s.borrow().clone()) {
        open_command_step(&step)?;
        return write();
    }
    with_writes_held(|| {
        begin_layer_undo(label)?;
        struct CloseUndo;
        impl Drop for CloseUndo {
            fn drop(&mut self) {
                STEP_IMPORTS.take();
                if IMPORT_UNDO_OPEN.replace(false) {
                    let _ = request(PluginRequest::EndUndoGroup);
                }
            }
        }
        IMPORT_UNDO_OPEN.set(true);
        let _close = CloseUndo;
        STEP_IMPORTS.set(Some(StepImports::default()));
        let result = write();
        let closed = finish_step();
        result.and_then(|value| closed.map(|()| value))
    })
}

/// Close the open undo step: what it drew becomes its imports, layer groups
/// follow, then the group ends.
fn finish_step() -> Result<(), String> {
    // Also after a failed write: what it drew stays in the drawing.
    if let Some(imports) = STEP_IMPORTS.take() {
        imports.finish();
    }
    // Since OCS v2026.48 a command the plug-in runs inside its held undo
    // group joins that group: the import's layer groups are part of its
    // one undo step (#143).
    flush_layer_groups(false);
    let closed = request(PluginRequest::EndUndoGroup).and_then(|response| match response {
        PluginResponse::Ok => Ok(()),
        other => Err(format!("EndUndoGroup: {other:?}")),
    });
    IMPORT_UNDO_OPEN.set(false);
    closed
}

thread_local! {
    /// What [`collect_drawn`] collects: every entity added in its scope.
    static DRAWN: std::cell::RefCell<Option<Vec<Handle>>> = const { std::cell::RefCell::new(None) };
}

/// Run `f` and return the handles of every entity it added to the drawing,
/// in the order added. An outer collection sees them too.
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
    /// The label of the command that runs as one undo step ([`as_one_step`]).
    static COMMAND_STEP: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The write lock that command holds from its first write to its end.
    static STEP_LOCK: std::cell::RefCell<Option<std::sync::MutexGuard<'static, ()>>> = const { std::cell::RefCell::new(None) };
}

/// Run a command as one undo step: everything it writes, the drawing and
/// the records that say what it drew, from its first write to its end. A
/// command that writes nothing leaves no step. One `U` takes it all back.
/// The write lock is held from the first write to the end, so the command
/// computes before it writes. Nested calls join the outer step.
pub fn as_one_step<R>(label: &str, f: impl FnOnce() -> R) -> R {
    if COMMAND_STEP.with(|s| s.borrow().is_some()) || IMPORT_UNDO_OPEN.get() {
        return f();
    }
    struct End;
    impl Drop for End {
        fn drop(&mut self) {
            COMMAND_STEP.take();
            close_command_step();
        }
    }
    COMMAND_STEP.set(Some(label.to_owned()));
    let _end = End;
    f()
}

/// Open the command's undo step at its first write.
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
    STEP_IMPORTS.set(Some(StepImports::default()));
    Ok(())
}

fn close_command_step() {
    if IMPORT_UNDO_OPEN.get() {
        let _ = finish_step();
    }
    release_step_lock();
}

fn release_step_lock() {
    if STEP_LOCK.take().is_some() {
        WRITES_HELD.set(false);
    }
}

/// Hold the write lock that serialises plug-in writes, without an undo
/// step: for what must happen together with a write but outside its undo
/// group, such as switching to the layout it writes in (a switch with the
/// block editor open closes an open undo group). Nested calls, and
/// [`with_import_undo`] inside it, join the lock.
pub(crate) fn with_writes_held<R>(f: impl FnOnce() -> R) -> R {
    if WRITES_HELD.get() {
        return f();
    }
    struct Release(Option<std::sync::MutexGuard<'static, ()>>);
    impl Drop for Release {
        fn drop(&mut self) {
            // A command's step that opened inside keeps the lock to its end.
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

/// The write lock, held until this is dropped: [`with_writes_held`] for the
/// rest of a scope.
pub(crate) struct WritesHeld(Option<std::sync::MutexGuard<'static, ()>>);

impl Drop for WritesHeld {
    fn drop(&mut self) {
        if self.0.take().is_some() {
            WRITES_HELD.set(false);
        }
    }
}

/// Hold the write lock from here until the value is dropped, so what is
/// decided from the drawing before a write still holds when it is written:
/// two imports at once each see the other. Inside a command that is one
/// step ([`as_one_step`]) it is held to the end of that step.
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

/// A generous guess of an entity's size on the wire.
fn estimated_size(e: &EntityType) -> usize {
    match e {
        EntityType::Mesh(m) => 40 * m.vertices.len() + 48 * m.faces.len() + 2000,
        EntityType::PolyfaceMesh(m) => 400 * (m.vertices.len() + m.faces.len()) + 2000,
        EntityType::Polyline3D(p) => 300 * p.vertices.len() + 2000,
        EntityType::LwPolyline(p) => 64 * p.vertices.len() + 2000,
        EntityType::Hatch(_) => 20_000,
        _ => 2000,
    }
}

/// Add entities as one undo step, in chunks that stay well under the IPC
/// frame limit.
pub fn add_entities(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    if entities.is_empty() {
        return Ok(0);
    }
    Ok(add_entities_handles(label, entities)?.len())
}

// Serialize worker writes so one import cannot relock a layer while another
// is still writing to it, or close another operation's undo group.
static WRITING: Mutex<()> = Mutex::new(());

/// Like [`add_entities`], returning the new handles.
pub fn add_entities_handles(label: &str, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    if entities.is_empty() {
        return Ok(Vec::new());
    }
    // On a layer an import locked too, which is locked again after it. A
    // write refused on a layer the designer locked takes back what it drew.
    // Layers are only probed for what OCS refuses, and the object data's
    // application is registered by the caller that needs it, as before.
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.registered = true;
        layers.write_entities_inner(entities, Some(label))
    })
}

/// Change entities a tool drew before, as one undo step, also on a layer
/// an import locked, which is locked again after it ([`Locks::Imported`]).
/// On a layer the designer locked nothing changes: the change is refused
/// and names the layer.
pub(crate) fn update_drawn(label: &str, entities: Vec<EntityType>) -> Result<usize, String> {
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.unlock(entities.iter().map(|e| e.common().layer.clone()))?;
        if !layers.kept_locked.is_empty() {
            return Err(layers.locked_by_hand());
        }
        update_entities(label, entities)
    })
}

pub(crate) fn refuse_locked(label: &str, layers: &[String]) -> Result<(), String> {
    let mut seen = HashSet::new();
    let existing: Vec<String> = layers.iter().filter(|l| seen.insert(normalize_name(l))).filter(|l| layer_exists(l)).cloned().collect();
    if existing.is_empty() {
        return Ok(());
    }
    with_layer_writes(label, false, Locks::Imported, None, |layers| {
        layers.unlock(existing)?;
        if layers.kept_locked.is_empty() { Ok(()) } else { Err(layers.locked_by_hand()) }
    })
}

/// Remove `entities` (handle, layer) that a tool drew before, as one undo
/// step, also from a layer an import locked, which is locked again after
/// it ([`Locks::Imported`]). Returns the handles OCS removed; one on a
/// layer the designer locked stays. Each hands its identity to what the
/// command draws in its place.
pub(crate) fn remove_drawn(label: &str, entities: &[(Handle, String)]) -> Result<Vec<Handle>, String> {
    remove_drawn_as(label, entities, true)
}

/// Take back what a command drew before it failed ([`remove_drawn`]): it
/// hands no identity on.
pub(crate) fn take_back_drawn(label: &str, handles: &[Handle]) -> Result<(), String> {
    if handles.is_empty() {
        return Ok(());
    }
    let entities: Vec<(Handle, String)> = entities(handles)?.into_iter().flatten().map(|e| (e.common().handle, e.common().layer.clone())).collect();
    let removed = remove_drawn_as(label, &entities, false)?;
    step_imports(|imports| imports.take_back(&removed));
    index_forget(&removed.into_iter().collect());
    Ok(())
}

fn remove_drawn_as(label: &str, entities: &[(Handle, String)], retire: bool) -> Result<Vec<Handle>, String> {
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
            // What OCS refused: on a layer an import locked, the layer opens
            // for it and is locked again after; on one the designer locked,
            // it stays. The identities are handed on while it is open: what
            // the command drew in its place lies there too.
            let done: HashSet<Handle> = removed.iter().copied().collect();
            let refused: Vec<&(Handle, String)> = entities.iter().filter(|(h, _)| !done.contains(h)).collect();
            removed = with_layer_writes(label, false, Locks::Imported, None, |layers| {
                layers.unlock(refused.iter().map(|(_, layer)| layer.clone()))?;
                let open: Vec<Handle> = refused.iter().filter(|(_, layer)| layers.writable.contains(&normalize_name(layer))).map(|(h, _)| *h).collect();
                removed.extend(remove_each(&open));
                retiring.done(removed.iter().copied());
                Ok(removed)
            })?;
        }
        let _ = request(PluginRequest::SetDirty);
        let _ = request(PluginRequest::BumpGeometry);
        Ok(removed)
    })
}

/// Remove each of `handles`; the ones OCS removed.
fn remove_each(handles: &[Handle]) -> Vec<Handle> {
    handles.iter().copied().filter(|h| matches!(request(PluginRequest::RemoveEntity { handle: *h }), Ok(PluginResponse::Bool(true)))).collect()
}

fn entity_batches(
    entities: Vec<EntityType>,
    mut send: impl FnMut(Vec<EntityType>) -> Result<(), String>,
) -> Result<(), String> {
    let mut chunk = Vec::new();
    let mut bytes = 0;
    for entity in entities {
        let size = estimated_size(&entity);
        if !chunk.is_empty() && (bytes + size > BATCH_BYTES || chunk.len() >= 2000) {
            send(std::mem::take(&mut chunk))?;
            bytes = 0;
        }
        bytes += size;
        chunk.push(entity);
    }
    if !chunk.is_empty() {
        send(chunk)?;
    }
    Ok(())
}

fn change_layer_lock(name: &str, locked: bool) -> Result<(), String> {
    let config = LayerConfig { name: name.into(), locked: Some(locked), ..Default::default() };
    match request(PluginRequest::ModifyLayer(config))? {
        PluginResponse::Bool(true) => Ok(()),
        other => Err(format!("{} {name}: {other:?}", crate::lang::tr(
            "OCS kon het laagslot niet wijzigen voor", "OCS could not change the lock for layer",
        ))),
    }
}

/// Which locked layers a write opens (and locks again after it).
///
/// An import locks the layers it draws on (`lock_imported_layers`), to keep
/// what it brought in from being edited by accident; the drawing records
/// them ([`LOCKED_RECORD`]). Such a layer may be shared with the program's
/// own work: an axis read from a file lies on the layer where
/// `CIV_ALIGNMENT` draws axes, and where a corridor draws its 3D axis. The
/// tools draw there, and lock it again. A layer the designer locked is the
/// designer's: a tool does not draw there and says so.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Locks {
    /// Every locked layer: an import, or a change to what one drew.
    Open,
    /// Only a layer an import locked: what a tool draws, or removes of
    /// what it drew before.
    Imported,
}

/// The layers an import locked, kept in the drawing (`OPENINFRA/VERGRENDELD`)
/// as a JSON list of layer names.
const LOCKED_RECORD: &str = "VERGRENDELD";

fn locked_by_imports() -> HashSet<String> {
    json_record_read(LOCKED_RECORD)
        .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
        .unwrap_or_default()
        .iter()
        .map(|name| normalize_name(name))
        .collect()
}

/// Add `layers` to the layers imports locked.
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

/// Track only layers touched by this write. The host is the source of truth:
/// users can change locks in OCS between imports, including after reopening.
pub(crate) struct ImportLayers {
    writable: HashSet<String>,
    relock: BTreeMap<String, String>,
    auto_lock: bool,
    locks: Locks,
    /// The layers imports locked ([`LOCKED_RECORD`]), read when needed.
    imported: Option<HashSet<String>>,
    /// Locked layers this write found and left locked (`Locks::Imported`).
    kept_locked: BTreeMap<String, String>,
    /// Layers this write found locked.
    found_locked: HashSet<String>,
    registered: bool,
    /// The source of what this write draws next (#143): its layers join
    /// that source's layer group, its elements form an import of it.
    pub(crate) group: Option<String>,
    label: String,
}

impl ImportLayers {
    pub(crate) fn unlock(&mut self, layers: impl IntoIterator<Item = String>) -> Result<(), String> {
        use ocs_plugin_api::host::codec::Point;

        for name in layers {
            let key = normalize_name(&name);
            if self.writable.contains(&key) || self.kept_locked.contains_key(&key) {
                continue;
            }
            // API 23 has no layer-state read. A valid point probes just this
            // layer. OCS refuses it on a locked layer. Remove an accepted point
            // inside the same undo group before proceeding with the import.
            let mut point = Point::default();
            point.common.layer = name.clone();
            match request(PluginRequest::AddEntity(EntityType::Point(point)))? {
                PluginResponse::Handle(handle) if handle.is_null() => {
                    self.found_locked.insert(key.clone());
                    if self.locks == Locks::Imported && !self.imported.get_or_insert_with(locked_by_imports).contains(&key) {
                        self.kept_locked.insert(key, name);
                        continue;
                    }
                    self.relock.insert(key.clone(), name.clone());
                    change_layer_lock(&name, false)?;
                }
                PluginResponse::Handle(handle) => match request(PluginRequest::RemoveEntity { handle })? {
                    PluginResponse::Bool(true) => {}
                    other => return Err(format!("RemoveEntity: {other:?}")),
                },
                other => return Err(format!("AddEntity: {other:?}")),
            }
            self.writable.insert(key);
        }
        Ok(())
    }

    /// Whether [`unlock`](Self::unlock) found `layer` locked: it is
    /// locked again when the write ends.
    pub(crate) fn was_locked(&self, layer: &str) -> bool {
        self.relock.contains_key(&normalize_name(layer))
    }

    /// Lock `layer` again when the write ends, whatever it was before.
    pub(crate) fn relock(&mut self, layer: &str) {
        self.relock.insert(normalize_name(layer), layer.to_owned());
    }

    pub(crate) fn mark_written(&mut self, layer: &str) {
        if self.auto_lock {
            self.relock.insert(normalize_name(layer), layer.to_owned());
        }
    }

    /// This write drew `entity` as `handle`: part of its import.
    pub(crate) fn drew(&mut self, entity: &EntityType, handle: Handle) {
        let layer = &entity.common().layer;
        self.mark_written(layer);
        if let Some(source) = &self.group {
            step_imports(|imports| imports.drew(source, &self.label, layer, handle, estimated_size(entity), true));
        }
    }

    /// This write moved `handle`, an element of an earlier import, onto
    /// `layer`: the layer joins the group, the element stays that import's.
    pub(crate) fn moved(&mut self, layer: &str, handle: Handle) {
        self.mark_written(layer);
        if let Some(source) = &self.group {
            step_imports(|imports| imports.drew(source, &self.label, layer, handle, 0, false));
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
                // Keep the original input order, including the successful retries.
                added.truncate(start);
                added.extend(handles.iter().copied().filter(|h| !h.is_null()));
            }
        }
        // WriteRecord is refused on a locked layer as well. Register the
        // drawing's APPID while an accepted entity is still writable.
        if !self.registered {
            let data = chunk.iter().zip(&handles).filter(|(_, handle)| !handle.is_null())
                .find_map(|(entity, &handle)| {
                    entity.common().extended_data.get_record(XDATA_APP).cloned().map(|record| (handle, record))
                });
            if let Some((handle, record)) = data {
                match request(PluginRequest::WriteRecord { handle, record })? {
                    PluginResponse::Bool(true) => self.registered = true,
                    _ => return Err(crate::lang::tr(
                        "OCS kon de geïmporteerde objectgegevens niet registreren",
                        "OCS could not register the imported object data",
                    ).into()),
                }
            }
        }
        if handles.iter().any(|h| h.is_null()) && !self.kept_locked.is_empty() {
            return Err(self.locked_by_hand());
        }
        confirmed_entities(handles).map(drop)
    }

    /// Why this write stopped: the locked layers it left as they were.
    /// Who locked them is not said: in a drawing from before the record of
    /// what imports locked, an import may have.
    fn locked_by_hand(&self) -> String {
        let names: Vec<&str> = self.kept_locked.values().map(String::as_str).collect();
        crate::lang::tr_format!(
            "Laag {} is vergrendeld: ontgrendel hem en geef het commando opnieuw.",
            "Layer {} is locked: unlock it and give the command again.",
            names.join(", ")
        )
    }
}

/// Write an import as one undo step. `group` is its source: the layers it
/// draws on go into that source's layer group ([`GroupRecord::group_name`]),
/// and what it draws is recorded as an import of it ([`ImportRecord`]);
/// `None` for a write that only removes what an earlier import drew.
pub(crate) fn with_import_layers<R>(
    label: &str,
    group: Option<&str>,
    write: impl FnOnce(&mut ImportLayers) -> Result<R, String>,
) -> Result<R, String> {
    with_layer_writes(label, crate::settings::lock_imported_layers(), Locks::Open, group, write)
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
            registered: false,
            group: group.map(str::to_owned),
            label: label.to_owned(),
        };
        let result = write(&mut layers);
        let mut errors = Vec::new();
        // What an import locks for what it drew, not what was locked
        // already: that stays whoever locked it.
        if auto_lock {
            let locked: Vec<String> = layers.relock.iter().filter(|(key, _)| !layers.found_locked.contains(*key)).map(|(_, name)| name.clone()).collect();
            if let Err(error) = record_locked_by_imports(&locked) {
                errors.push(error);
            }
        }
        for name in layers.relock.into_values() {
            if let Err(error) = change_layer_lock(&name, true) {
                errors.push(error);
            }
        }
        // Its layer groups follow at the end of the import's undo step
        // (`with_import_undo`).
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
    match request(PluginRequest::BeginUndoGroup { label: label.into() })? {
        PluginResponse::Ok => Ok(()),
        other => Err(format!("BeginUndoGroup: {other:?}")),
    }
}

// ── Layer groups and import records (#143) ──────────────────────────────────
//
// A layer group is for overview: the layers one source drew on, to turn on
// or off, freeze or lock together. A layer can be in the groups of several
// sources, and can hold other work too; a group is never a way to remove an
// import. That is `GIS_IMPORT_REMOVE`, which removes only the elements an
// import's record names ([`ImportRecord`]).

/// A change to a layer group that an import still has to make.
struct WaitingGroup {
    /// The drawing ([`drawing_key`]); a drawing opened again in the same tab
    /// is another drawing.
    drawing: usize,
    tab: u64,
    name: String,
    /// The layers, each with one element the import drew there: while one
    /// of them is in the drawing, so is the import.
    layers: Vec<(String, Handle)>,
    /// OCS refused it before: the drawing was not active, or busy.
    deferred: bool,
}

/// Which drawing `target` writes to, for as long as it is open: the identity
/// of its sender. A drawing opened again in the same tab has another one.
fn drawing_key(target: &Target) -> usize {
    Arc::as_ptr(&target.sender) as *const () as usize
}

/// The layer groups Open Infra made in the drawing, kept in the drawing
/// (`OPENINFRA/LAAGGROEPEN`) so that it holds after saving and reopening:
/// per group name, the source it stands for. An import extends only a group
/// of this record; a group someone made by hand is left alone, also when it
/// has the source's name.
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

    /// The name of `source`'s layer group: the one recorded for it, else the
    /// first free one of [`layer_group_name`] and that name with a code
    /// ([`coded`]), which is then recorded. A name is free when neither this
    /// record nor the drawing has a group of that name (OCS compares group
    /// names without case). `drawing` holds the drawing's group names once
    /// read; when they cannot be read (a drawing too large to send whole),
    /// the plain name is passed over, as it may be someone's own group.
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

/// The names of the drawing's layer groups, from a full snapshot; `None`
/// for a drawing too large to send whole, or when OCS does not send it.
fn drawing_group_names() -> Option<Vec<String>> {
    if view_entities(|_| false).is_some_and(|(_, _, size)| size >= SNAPSHOT_SAFE) {
        return None;
    }
    let doc = full_snapshot_within(GROUPS_WAIT).ok()?;
    Some(layer_groups(&doc).into_iter().map(|(name, _)| name).collect())
}

/// How long [`drawing_group_names`] waits for the drawing.
const GROUPS_WAIT: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// The drawing's layer groups as OCS keeps them, so other programs read
/// them too: one `AcLyLayerGroup` XRECORD per group (`300` its name, a `330`
/// reference per layer) in the `ACLYDICTIONARY` of the layer table's
/// extension dictionary.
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

/// One import in the drawing: what one undo step drew for one source. It is
/// what `GIS_IMPORT_REMOVE` removes, and all it removes: work drawn by hand
/// on the same layers, a copy of an imported element and other imports on
/// those layers stay. So does an element that is no longer as the import
/// drew it (a native JOIN keeps the handle of its source and adds the
/// joined work to it): each element has the fingerprint of what it drew
/// ([`geometry_print`]). Kept in the drawing as `OPENINFRA/IMPORT-<id>`,
/// where `id` is the handle of its first element: unique in the drawing.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ImportRecord {
    #[serde(skip)]
    pub(crate) id: String,
    /// The source, as the import names it (`BGT`, `Bestand-wegen.csv`).
    pub(crate) source: String,
    /// Its layer group.
    pub(crate) group: String,
    /// The import's name, as its undo step has it.
    pub(crate) label: String,
    /// When, in seconds since 1970 (UTC).
    #[serde(default)]
    pub(crate) at: i64,
    /// Its elements: hexadecimal handles, separated by spaces.
    handles: String,
    /// Per element, in the order of `handles`: the fingerprint of what it
    /// drew ([`geometry_print`]) and its size on the wire, hexadecimal, as
    /// `print.size`; `-` for one OCS did not give back. An element without
    /// one is never removed: nothing shows it is still the import's.
    #[serde(default)]
    prints: String,
}

const IMPORT_RECORD: &str = "IMPORT-";

impl ImportRecord {
    pub(crate) fn handles(&self) -> Vec<Handle> {
        self.handles.split_whitespace().filter_map(|h| u64::from_str_radix(h, 16).ok()).map(Handle::from).collect()
    }

    /// Its elements, each with its fingerprint and size when recorded.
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

    /// Record `elements` as its elements.
    fn set_elements(&mut self, elements: &[(Handle, Option<(u64, usize)>)]) {
        let hex = |handle: &Handle| format!("{:X}", u64::from(*handle));
        self.handles = elements.iter().map(|(handle, _)| hex(handle)).collect::<Vec<_>>().join(" ");
        self.prints = elements.iter().map(|(_, print)| match print {
            Some((print, size)) => format!("{print:X}.{size:X}"),
            None => "-".to_owned(),
        }).collect::<Vec<_>>().join(" ");
    }

    fn write(&self) -> Result<(), String> {
        json_record_write(&format!("{IMPORT_RECORD}{}", self.id), &serde_json::to_string(self).map_err(|e| e.to_string())?)
    }

    fn delete(&self) -> Result<(), String> {
        json_record_delete(&format!("{IMPORT_RECORD}{}", self.id))
    }

    /// The imports recorded in the target drawing, oldest first.
    pub(crate) fn all() -> Vec<ImportRecord> {
        let path: Vec<String> = SITE_DICT.iter().map(|s| s.to_string()).collect();
        let Ok(PluginResponse::XRecordNames(Ok(names))) = request(PluginRequest::ListXRecords { dictionary_path: path }) else {
            return Vec::new();
        };
        let mut all: Vec<ImportRecord> = names.iter().filter_map(|name| {
            let id = name.strip_prefix(IMPORT_RECORD)?;
            let mut record: ImportRecord = serde_json::from_str(&json_record_read(name)?).ok()?;
            record.id = id.to_owned();
            Some(record)
        }).collect();
        all.sort_by_key(|record| u64::from_str_radix(&record.id, 16).unwrap_or(u64::MAX));
        all
    }
}

/// What [`remove_import`] did.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Removal {
    /// Elements removed.
    pub(crate) removed: usize,
    /// Layers removed, as they held nothing any more.
    pub(crate) layers: Vec<String>,
    /// Elements kept as they are no longer as the import drew them (a
    /// native JOIN added work to one), or nothing shows they are. They are
    /// no longer part of the import.
    pub(crate) changed: Vec<Handle>,
    /// Elements kept as OCS would erase other work with them: the clip
    /// boundary of a viewport (VPCLIP), the annotation of a leader, a
    /// leader with its annotation. They stay part of the import, to remove
    /// once that link is gone.
    pub(crate) linked: Vec<Handle>,
    /// Elements kept as OCS refused to erase them, or did not give them
    /// back right before. They stay part of the import, to remove again.
    pub(crate) refused: Vec<Handle>,
}

/// Remove `import` as one undo step: the elements of its record that are
/// still in the drawing as the import drew them, also from a locked layer,
/// then each of their layers that holds nothing any more, then the record.
/// Elements are taken by the record alone, never by layer. An element that
/// changed stays ([`Removal::changed`]), and so does one that OCS would
/// erase together with other work ([`Removal::linked`]): OCS 2026.48 has no
/// erase of exactly the given elements. The checks run inside the undo
/// step and the plug-in's write lock, each element checked again right
/// before it is erased ([`erase_unchanged`]).
pub(crate) fn remove_import(import: &ImportRecord) -> Result<Removal, String> {
    let elements = import.elements();
    let label = crate::lang::tr_format!("Import {} verwijderen", "Remove import {}", import.label);
    with_import_undo(&label, || {
        let erased = with_layer_writes(&label, false, Locks::Open, None, |layers| erase_unchanged(Some(layers), &elements))?;
        let mut removal = Removal {
            removed: erased.removed.len(),
            changed: erased.changed,
            linked: erased.linked.iter().map(|(handle, _)| *handle).collect(),
            refused: erased.refused.iter().map(|(handle, _)| *handle).collect(),
            ..Removal::default()
        };
        let mut seen = HashSet::new();
        for (_, layer) in &erased.removed {
            if !seen.insert(normalize_name(layer)) {
                continue;
            }
            // OCS refuses a layer that still holds something, the current
            // layer and layer 0.
            let delete = TableOperation::LayerDelete { name: layer.clone(), erase_objects: false };
            if matches!(request(PluginRequest::TableOperation { operation: delete }), Ok(PluginResponse::TableResult(Ok(_)))) {
                removal.layers.push(layer.clone());
            }
        }
        // What stays as the import drew it stays the import's, to remove
        // once that is possible.
        let left: Vec<(Handle, Option<(u64, usize)>)> = erased.linked.into_iter().chain(erased.refused).collect();
        // What is no longer the import's is no longer survey-code output
        // either: `CIV_CODES_APPLY` must not take it for output from before
        // #143 ([`remove_recorded`]).
        let kept: HashSet<Handle> = left.iter().map(|(handle, _)| *handle).collect();
        index_drop("codes", &elements.iter().map(|(handle, _)| *handle).filter(|handle| !kept.contains(handle)).collect());
        if left.is_empty() {
            import.delete()?;
        } else {
            let mut rest = import.clone();
            rest.set_elements(&left);
            rest.write()?;
        }
        Ok(removal)
    })
}

/// What [`erase_unchanged`] did with the elements it was given.
#[derive(Debug, Default)]
struct Erased {
    /// Erased, each with its layer.
    removed: Vec<(Handle, String)>,
    /// Kept: no longer as recorded (a native JOIN added work to it), or
    /// nothing shows it is.
    changed: Vec<Handle>,
    /// Kept as recorded: OCS would erase other work with it.
    linked: Vec<(Handle, Option<(u64, usize)>)>,
    /// Kept as recorded: OCS refused to erase it (a locked layer that was
    /// not opened), or did not give it back right before.
    refused: Vec<(Handle, Option<(u64, usize)>)>,
}

/// Erase of `elements` (each with the fingerprint and size recorded when it
/// was drawn, [`geometry_print`]) those still in the drawing as recorded.
/// Called inside an undo step, and so inside the plug-in's write lock: no
/// other import writes between the checks and the erase. With `layers`, a
/// locked layer is opened for it (`GIS_IMPORT_REMOVE`); without, OCS refuses
/// an element on a locked layer and it stays (`CIV_CODES_APPLY`, as before
/// #143).
///
/// The lock does not hold off a native edit (JOIN). So each element is read
/// again right before it is erased, after every other check and after its
/// layer is opened: one changed since the first read stays. OCS 2026.48 has
/// no erase on a condition; between that read and the erase is one request.
/// A first read that fails erases nothing.
fn erase_unchanged(layers: Option<&mut ImportLayers>, elements: &[(Handle, Option<(u64, usize)>)]) -> Result<Erased, String> {
    // OCS 2026.48 reads elements whole only: in bounded parts, by the size
    // each had when it was drawn.
    let recorded: Vec<(Handle, usize)> = elements.iter().filter_map(|(handle, print)| print.map(|(_, size)| (*handle, size))).collect();
    let read = entities_bounded(&recorded).map_err(|error| crate::lang::tr_format!(
        "OCS gaf de elementen niet terug ({error}); er is niets verwijderd.",
        "OCS did not give back the elements ({error}); nothing was removed.",
    ))?;
    let mut read = read.into_iter();
    let mut erased = Erased::default();
    let mut found: Vec<(Handle, Option<(u64, usize)>, EntityType)> = Vec::new();
    for (handle, print) in elements {
        let Some((expected, _)) = print else {
            erased.changed.push(*handle);
            continue;
        };
        match read.next().flatten() {
            // Gone already (erased by hand): nothing to remove.
            None => {}
            Some(entity) if geometry_print(&entity) == *expected => found.push((*handle, *print, entity)),
            Some(_) => erased.changed.push(*handle),
        }
    }
    let linked = linked_elements(&found)?;
    let (linked, found): (Vec<_>, Vec<_>) = found.into_iter().partition(|(handle, ..)| linked.contains(handle));
    erased.linked = linked.into_iter().map(|(handle, print, _)| (handle, print)).collect();
    if let Some(layers) = layers {
        layers.unlock(found.iter().map(|(_, _, entity)| entity.common().layer.clone()))?;
    }
    let retiring = crate::identity::Retiring::read(&found.iter().map(|(handle, ..)| *handle).collect::<Vec<_>>());
    for (handle, print, _) in found {
        let Some((expected, _)) = print else { continue };
        // Again, right before the erase: a native edit may have come since.
        let layer = match entities(&[handle]).map(|mut now| now.pop().flatten()) {
            Ok(None) => continue,
            Ok(Some(now)) if geometry_print(&now) != expected => {
                erased.changed.push(handle);
                continue;
            }
            Ok(Some(now)) => now.common().layer.clone(),
            Err(_) => {
                erased.refused.push((handle, print));
                continue;
            }
        };
        match request(PluginRequest::RemoveEntity { handle })? {
            PluginResponse::Bool(true) => erased.removed.push((handle, layer)),
            // Gone already (a user erased it meanwhile): nothing to remove.
            _ if entities(&[handle]).is_ok_and(|now| now.first().is_some_and(Option::is_none)) => {}
            _ => erased.refused.push((handle, print)),
        }
    }
    retiring.done(erased.removed.iter().map(|(handle, _)| *handle));
    if !erased.removed.is_empty() {
        let _ = request(PluginRequest::SetDirty);
        let _ = request(PluginRequest::BumpGeometry);
    }
    Ok(erased)
}

/// What [`remove_recorded`] did.
#[derive(Debug, Default)]
pub(crate) struct Replaced {
    /// Elements erased.
    pub(crate) removed: usize,
    /// Kept: changed since they were drawn, or no import record shows they
    /// are as drawn (OCS did not give them back when they were). No longer
    /// the output they were.
    pub(crate) changed: Vec<Handle>,
    /// Kept as drawn: on a locked layer, or OCS would erase other work
    /// with them. Still the output they were.
    pub(crate) kept: Vec<Handle>,
}

/// Erase `handles`, the earlier output of a command that replaces it
/// (`CIV_CODES_APPLY`), with the checks of `GIS_IMPORT_REMOVE`: only what
/// an import record shows is still as it was drawn, nothing OCS would
/// erase other work with, and nothing from a locked layer, which OCS
/// refuses, as before #143 (review round 5 of #149). One undo step with
/// what the caller writes in it.
///
/// Output in no import record is from before #143 (a drawing saved by an
/// earlier version): it is replaced as it is now, as before #143. What
/// `GIS_IMPORT_REMOVE` took from an import has left the index already
/// ([`remove_import`]). The records lose what is erased.
pub(crate) fn remove_recorded(label: &str, handles: &[Handle]) -> Result<Replaced, String> {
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
        // From before #143: its fingerprint as it is now; gone already, nothing.
        let older: Vec<(Handle, usize)> = unique.iter().filter(|handle| !prints.contains_key(handle)).map(|handle| (*handle, 20_000)).collect();
        let now = entities_bounded(&older)?;
        for ((handle, _), entity) in older.iter().zip(now) {
            if let Some(entity) = entity {
                let size = bincode::serialized_size(&entity).map_or(0, |size| size as usize);
                prints.insert(*handle, Some((geometry_print(&entity), size)));
            }
        }
        let elements: Vec<(Handle, Option<(u64, usize)>)> = unique.iter().filter_map(|handle| Some((*handle, *prints.get(handle)?))).collect();
        let erased = erase_unchanged(None, &elements)?;
        let gone: HashSet<Handle> = erased.removed.iter().map(|(handle, _)| *handle).collect();
        for mut import in imports {
            let elements = import.elements();
            if elements.iter().any(|(handle, _)| gone.contains(handle)) {
                let rest: Vec<_> = elements.into_iter().filter(|(handle, _)| !gone.contains(handle)).collect();
                import.set_elements(&rest);
                let _ = if rest.is_empty() { import.delete() } else { import.write() };
            }
        }
        Ok(Replaced {
            removed: erased.removed.len(),
            changed: erased.changed,
            kept: erased.linked.into_iter().chain(erased.refused).map(|(handle, _)| handle).collect(),
        })
    })
}

/// Of `elements`, those OCS would erase together with other work: OCS
/// 2026.48 erases a viewport with its clip boundary (VPCLIP keeps the
/// viewport in the boundary's reactors), a leader with its annotation and
/// the annotation with the leader (`handles_expanded_for_leader_annotations`).
fn linked_elements(elements: &[(Handle, Option<(u64, usize)>, EntityType)]) -> Result<HashSet<Handle>, String> {
    let ours: HashSet<Handle> = elements.iter().map(|(handle, ..)| *handle).collect();
    let mut linked = HashSet::new();
    let reactors: std::collections::BTreeSet<String> = elements.iter()
        .flat_map(|(_, _, entity)| entity.common().reactors.iter().filter(|r| !r.is_null() && !ours.contains(r)))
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
    for (handle, _, entity) in elements {
        if let EntityType::Leader(leader) = entity {
            if !leader.annotation_handle.is_null() && !ours.contains(&leader.annotation_handle) {
                linked.insert(*handle);
            }
        }
    }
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

/// A fingerprint of what an element draws: its kind and everything of its
/// own (numbers to the millionth, texts, counts), without what it shares
/// with every element (`common`: layer, colour, object data, reactors; also
/// a vertex's layer) and without references to other objects (handles) or what a DWG read keeps
/// of the file (`dwg_…`, `raw_…`). A native edit of its
/// shape (JOIN, STRETCH, a vertex moved) changes it; moving it to another
/// layer does not, nor does saving and opening the drawing again.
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
                    // `dwg_…` and `raw_…`: what a DWG read keeps to write
                    // the element back as it was (a text's direction).
                    // `layer`: a 3D polyline's vertices have a layer of
                    // their own, which a DWG read sets to the polyline's.
                    if key == "common" || key == "reactors" || key == "layer" || key.contains("handle") || key.starts_with("dwg_") || key.starts_with("raw_") {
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
    feed(&serde_json::to_value(entity).unwrap_or_default(), &mut hash);
    hash
}

/// Elements by handle, each with its size on the wire (a guess, or as
/// recorded), in reads well under the host's 64 MiB message limit: an
/// import of large meshes (CityGML) is read in several parts (#149).
fn entities_bounded(elements: &[(Handle, usize)]) -> Result<Vec<Option<EntityType>>, String> {
    let mut out = Vec::with_capacity(elements.len());
    let mut read = |chunk: &[Handle]| -> Result<(), String> {
        let got = entities(chunk)?;
        if got.len() != chunk.len() {
            return Err(format!("{} / {}", got.len(), chunk.len()));
        }
        out.extend(got);
        Ok(())
    };
    let (mut chunk, mut bytes) = (Vec::new(), 0);
    for &(handle, size) in elements {
        if !chunk.is_empty() && (bytes + size > BATCH_BYTES || chunk.len() >= 500) {
            read(&chunk)?;
            chunk.clear();
            bytes = 0;
        }
        chunk.push(handle);
        bytes += size;
    }
    if !chunk.is_empty() {
        read(&chunk)?;
    }
    Ok(out)
}

/// Run `f` on what the open import undo step drew; outside a step (which no
/// write is), on a throwaway.
fn step_imports<R>(f: impl FnOnce(&mut StepImports) -> R) -> R {
    STEP_IMPORTS.with(|step| match step.borrow_mut().as_mut() {
        Some(imports) => f(imports),
        None => f(&mut StepImports::default()),
    })
}

/// What one import undo step drew, per source: the layers for the source's
/// layer group and the elements for its import record.
#[derive(Default)]
struct StepImports {
    sources: BTreeMap<String, SourceWrite>,
}

#[derive(Default)]
struct SourceWrite {
    label: String,
    /// Per layer ([`normalize_name`]), its name and one element drawn there.
    layers: BTreeMap<String, (String, Handle)>,
    /// The elements drawn for the source, in order, each with a guess of
    /// its size on the wire.
    drawn: Vec<(Handle, usize)>,
}

impl StepImports {
    /// The step drew `handle` on `layer` for `source`; `new` false for an
    /// element of an earlier import that it moved there, which stays that
    /// import's.
    fn drew(&mut self, source: &str, label: &str, layer: &str, handle: Handle, size: usize, new: bool) {
        let write = self.sources.entry(source.trim().to_owned()).or_default();
        if write.label.is_empty() {
            label.clone_into(&mut write.label);
        }
        write.layers.entry(normalize_name(layer)).or_insert_with(|| (layer.to_owned(), handle));
        if new {
            write.drawn.push((handle, size));
        }
    }

    /// What the step drew is taken back: no part of an import, no proof of
    /// a layer group.
    fn take_back(&mut self, handles: &[Handle]) {
        let gone: HashSet<Handle> = handles.iter().copied().collect();
        for write in self.sources.values_mut() {
            write.drawn.retain(|(h, _)| !gone.contains(h));
            write.layers.retain(|_, (_, h)| !gone.contains(h));
        }
    }

    /// Record the step's imports in the drawing and queue their layer
    /// groups, inside the step's undo group.
    fn finish(self) {
        use crate::lang::tr;

        if self.sources.is_empty() {
            return;
        }
        let mut record = GroupRecord::read();
        let before = record.clone();
        let mut drawing = None;
        let at = chrono::Utc::now().timestamp();
        for (source, write) in self.sources {
            if write.layers.is_empty() && write.drawn.is_empty() {
                continue;
            }
            let group = record.group_name(&source, &mut drawing);
            if let Some((first, _)) = write.drawn.first() {
                let mut import = ImportRecord {
                    id: format!("{:X}", u64::from(*first)),
                    source,
                    group: group.clone(),
                    label: write.label,
                    at,
                    ..ImportRecord::default()
                };
                import.set_elements(&drawn_prints(&write.drawn));
                if let Err(error) = import.write() {
                    push_info(&format!("{} {error}", tr(
                        "Open Infra kon deze import niet vastleggen; GIS_IMPORT_REMOVE kan hem niet verwijderen:",
                        "Open Infra could not record this import; GIS_IMPORT_REMOVE cannot remove it:",
                    )));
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
    }
}

/// The fingerprints of what an import drew ([`geometry_print`]), as OCS
/// gives its elements back: OCS may set an element up as it adds it. An
/// element OCS does not give back has none, and so stays at a removal.
fn drawn_prints(drawn: &[(Handle, usize)]) -> Vec<(Handle, Option<(u64, usize)>)> {
    let read = entities_bounded(drawn).unwrap_or_default();
    drawn.iter().enumerate().map(|(i, (handle, _))| {
        let print = read.get(i).cloned().flatten().map(|entity| {
            let size = bincode::serialized_size(&entity).map_or(0, |size| size as usize);
            (geometry_print(&entity), size)
        });
        (*handle, print)
    }).collect()
}

/// The most characters of a layer group's name.
const GROUP_NAME_LEN: usize = 60;

/// `text` cut to fit `max` bytes with `-` and six hex digits of a hash of
/// `key` after it: the same for one key, different for two (#143).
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

/// The layer of a GIS import named after `raw` ([`emit::layer_name`]), see
/// [`import_layer`].
pub(crate) fn gis_layer(prefix: &str, raw: &str) -> String {
    import_layer(&crate::emit::layer_name(prefix, raw), &crate::emit::spaced_layer_name(prefix, raw))
}

/// The layer of a map ([`gis_layer`]) and its name from before #160
/// (`former`), which writing the map renames to that layer inside the
/// import's undo step (`import::ensure_map_layer`): one layer again.
pub(crate) fn map_layer(prefix: &str, raw: &str) -> (String, Option<String>) {
    (gis_layer(prefix, raw), crate::emit::layer_name_before_160(prefix, raw))
}

/// The layer an import draws on: `name`, its default layer without spaces
/// (#143), or `old`, the name an import gave it before #143 with the spaces
/// of the source's name, when the drawing has that one: drawn on as it is,
/// as on main. `LAYERGROUP` cannot name it, so it stays out of the group; no
/// import renames a layer.
pub(crate) fn import_layer(name: &str, old: &str) -> String {
    let old = old.trim();
    if old != name && layer_exists(old) { old.into() } else { name.into() }
}

/// Drawing record (`OPENINFRA/WAARDELAGEN`): per layer name without spaces
/// that two values of an attribute can share (`dicht asfalt` and
/// `dicht_asfalt` both give `…-DICHT_ASFALT`), the value's layer from before
/// #143 (`…-DICHT ASFALT`) that draws on it (#143).
const VALUE_LAYERS_RECORD: &str = "WAARDELAGEN";

/// A selection follows the DWG layer through a rename. A deleted layer
/// frees its name, while any new layer with that name belongs to someone
/// else. The preview and the locked import read the same layer table.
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

/// The layer without spaces of each value whose name two values can share:
/// `(name, old, spaced)` per value, its layer without spaces, its layer from
/// before #143 and whether the value has a space. Answers by `old`.
///
/// The name goes to the value that first drew on it, as the drawing records
/// it ([`VALUE_LAYERS_RECORD`]); another value takes the name with a code of
/// its own layer from before #143 ([`coded`]). So each value keeps its layer
/// in every later import, whatever else that import holds (#143, review
/// round 5 of #149). A value with a space does not take a name the drawing
/// already has unrecorded: an import from before #143 made it for the value
/// without a space, or someone made it by hand. In one import, the value
/// without a space goes first, as it had that name before #143. A value
/// whose layer from before #143 is in the drawing answers with that layer.
pub(crate) fn value_layers(wanted: impl IntoIterator<Item = (String, String, bool)>) -> HashMap<String, String> {
    let mut wanted: Vec<(String, String, bool)> = wanted.into_iter().collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    wanted.sort_by(|a, b| (a.2, &a.1).cmp(&(b.2, &b.1)));
    wanted.dedup_by(|a, b| a.1 == b.1);
    with_writes_held(|| {
        let mut owners: BTreeMap<String, String> = json_record_read(VALUE_LAYERS_RECORD).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        let before = owners.clone();
        let mut layers = HashMap::new();
        for (name, old, spaced) in wanted {
            // A value whose layer from before #143 is in the drawing draws
            // on that one ([`import_layer`]) and claims no name.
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
                    owners.insert(key, old.clone());
                    name
                }
            };
            layers.insert(old, layer);
        }
        // Unrecorded, the next import decides again, as before this record.
        if owners != before {
            if let Ok(json) = serde_json::to_string(&owners) {
                let _ = json_record_write(VALUE_LAYERS_RECORD, &json);
            }
        }
        layers
    })
}

/// Whether the drawing has layer `name`: OCS refuses to rename one to its
/// own name, without a change, and says so only for a layer it has.
fn layer_exists(name: &str) -> bool {
    let rename = TableOperation::LayerRename { from: name.into(), to: name.into() };
    matches!(request(PluginRequest::TableOperation { operation: rename }), Ok(PluginResponse::TableResult(Err(e))) if e != format!("layer {name:?} does not exist"))
}

/// A layer group's name: cleaned as a layer name ([`emit::clean_name`]).
/// OCS compares group names without case, so a source named by its data
/// has its kind in front (`Bestand-bgt.csv`, `WMS-Luchtfoto_2025`, `XYZ-…`,
/// `WFS-pand`) and never takes the group of a fixed source (`BGT`). A name
/// longer than 60 characters is cut and ends in a code of the whole source
/// ([`coded`]), so two sources that differ only after the cut keep apart.
pub(crate) fn layer_group_name(raw: &str) -> String {
    let raw = raw.trim();
    let name = crate::emit::clean_name(raw);
    if name.chars().count() <= GROUP_NAME_LEN { name } else { coded(&name, raw, GROUP_NAME_LEN) }
}

/// The source of a file's import: its name with the extension, so that
/// `wegen.csv` and `wegen.gpkg` are two sources with two layer groups.
pub(crate) fn file_source(path: &std::path::Path) -> String {
    format!("Bestand-{}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())
}

/// Queue layers to join layer group `name` (already a group's name, see
/// [`GroupRecord::group_name`]).
fn queue_layer_group(name: &str, layers: impl IntoIterator<Item = (String, Handle)>) {
    let Some(target) = target() else { return };
    let layers: Vec<(String, Handle)> = layers.into_iter().collect();
    if name.is_empty() || layers.is_empty() {
        return;
    }
    let drawing = drawing_key(&target);
    let mut s = shared().lock().unwrap();
    // Several writes of one import share its entry. A group that waits for
    // an earlier import keeps its own: made with this import's step, it
    // would go with an undo of this import.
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

/// The command lines for group `group`: ADD fills a group that exists, NEW
/// makes one that does not (each refuses the other case without a change).
/// Layer names with whitespace cannot be named on the line and stay out.
fn layer_group_lines(group: &str, layers: &[String]) -> Vec<String> {
    let names: Vec<&str> = layers.iter().map(String::as_str).filter(|l| !l.contains(char::is_whitespace)).collect();
    if names.is_empty() {
        return Vec::new();
    }
    let names = names.join(" ");
    vec![format!("LAYERGROUP ADD {group} {names}"), format!("LAYERGROUP NEW {group} {names}")]
}

/// How long a worker waits before it asks OCS again for a waiting group.
const GROUP_RETRY: std::time::Duration = std::time::Duration::from_millis(if cfg!(test) { 20 } else { 2000 });

/// Make the layer groups of the target drawing. API 33 offers layer groups
/// only through the LAYERGROUP command; run inside the import's held undo
/// group, it joins that step. Call this with [`WRITING`] held. OCS runs a
/// command only in the active drawing and while no other command runs:
/// until then the group waits (`deferred`) and a worker asks again, each
/// time as a step of its own (knownbugs.md 153). An import leaves the
/// groups that wait for an earlier one to that worker (`deferred` false);
/// the worker makes them all (`deferred` true). A waiting group whose
/// import is no longer in the drawing (undone) lapses.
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

/// Ask OCS again for the target drawing's waiting layer groups until none
/// is left: the user may return to the drawing or end a command any time.
/// Closing the drawing drops them, and so ends this worker.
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

/// Whether one of these elements is still in the drawing.
fn still_drawn(layers: &[(String, Handle)]) -> bool {
    let handles: Vec<Handle> = layers.iter().map(|(_, h)| *h).collect();
    entities(&handles).map_or(true, |found| found.iter().any(Option::is_some))
}

fn run_quiet(line: String) -> Result<(), String> {
    use ocs_plugin_api::host::CommandRequest;
    match request(PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } }) {
        Ok(PluginResponse::CommandResult(Ok(outcome))) if outcome.error.is_none() && outcome.status == "completed" => Ok(()),
        Ok(PluginResponse::CommandResult(Ok(outcome))) => Err(outcome.error.unwrap_or(outcome.status)),
        Ok(PluginResponse::CommandResult(Err(error))) | Err(error) => Err(error),
        Ok(other) => Err(format!("{other:?}")),
    }
}

pub(crate) fn add_imported_entities(label: &str, group: &str, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    write_import(label, group, entities, false)
}

/// Add to the drawing as one undo step without locking the layers (a
/// sheet, a design, a terrain from an outside source); `group` is the
/// layer group of what it draws (#143), `originals` what it replaces.
pub(crate) fn append_entities(label: &str, group: Option<&str>, entities: Vec<EntityType>, originals: &[(Handle, String)]) -> Result<Vec<Handle>, String> {
    with_layer_writes(label, false, Locks::Open, group, |layers| {
        let handles = layers.write_entities_inner(entities, Some(label))?;
        layers.remove_originals(originals)?;
        Ok(handles)
    })
}

/// [`append_entities`] for elements that belong in `space` (the block record
/// of model space, say). With the block editor open OCS adds to the block
/// being edited: what it put elsewhere is taken back while its layers are
/// still open, and the write fails with `elsewhere`.
pub(crate) fn append_in(label: &str, new: Vec<EntityType>, space: Handle, elsewhere: &str) -> Result<Vec<Handle>, String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| {
        let handles = layers.write_entities_inner(new, Some(label))?;
        let Some(&first) = handles.first() else { return Ok(handles) };
        match owner(first) {
            Ok(owner) if owner == space => Ok(handles),
            Ok(_) => Err(take_back(label, &handles, elsewhere.into())),
            Err(error) => Err(take_back(label, &handles, error)),
        }
    })
}

/// The block record that owns element `handle`.
pub(crate) fn owner(handle: Handle) -> Result<Handle, String> {
    entities(&[handle])?.into_iter().flatten().next().map(|e| e.common().owner_handle).ok_or_else(|| format!("{handle:?}?"))
}

/// Remove what a failed write added; `error` says why the write failed,
/// with a request to undo when OCS kept part of it.
fn take_back(label: &str, handles: &[Handle], error: String) -> String {
    // What this write drew hands no identity on.
    match remove_entities_as(label, handles, false) {
        Ok(count) if count == handles.len() => {
            step_imports(|imports| imports.take_back(handles));
            error
        }
        _ => format!("{error}\n{}", crate::lang::tr(
            "OCS kon de reeds geplaatste kopieën niet allemaal opruimen. Gebruik Ongedaan maken.",
            "OCS could not clean up all newly added copies. Use Undo.",
        )),
    }
}

/// Remove `originals` (handle, layer) in one undo step, also from a locked
/// layer, which is locked again after it.
pub(crate) fn remove_replaced(label: &str, originals: &[(Handle, String)]) -> Result<(), String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| layers.remove_originals(originals))
}

/// Write `records` (handle, its layer, record) in one undo step, also on a
/// locked layer, which is locked again after it. Says per record whether
/// OCS took it.
pub(crate) fn write_records(label: &str, records: &[(Handle, String, ExtendedDataRecord)]) -> Result<Vec<bool>, String> {
    with_layer_writes(label, false, Locks::Open, None, |layers| {
        layers.unlock(records.iter().map(|(_, layer, _)| layer.clone()))?;
        Ok(records
            .iter()
            .map(|(handle, _, record)| matches!(request(PluginRequest::WriteRecord { handle: *handle, record: record.clone() }), Ok(PluginResponse::Bool(true))))
            .collect())
    })
}

fn send_entities(entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    let count = entities.len();
    match request(PluginRequest::AddEntities(entities))? {
        PluginResponse::Handles(handles) if handles.len() == count => {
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

pub(crate) fn add_imported_map(label: &str, group: &str, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
    write_import(label, group, entities, true)
}

fn write_import(label: &str, group: &str, entities: Vec<EntityType>, map: bool) -> Result<Vec<Handle>, String> {
    if entities.is_empty() {
        return Ok(Vec::new());
    }
    with_import_layers(label, Some(group), |layers| {
        let handles = layers.write_entities(entities)?;
        if map {
            image_to_back(&handles, layers)?;
        }
        Ok(handles)
    })
}

impl ImportLayers {
    /// Remove `originals` (handle, layer), opening a locked layer for it. One
    /// that is gone already counts as removed. A replacement that must keep
    /// its originals until the new elements are in calls it after them
    /// ([`append_entities`]).
    pub(crate) fn remove_originals(&mut self, originals: &[(Handle, String)]) -> Result<(), String> {
        self.unlock(originals.iter().map(|(_, layer)| layer.clone()))?;
        let handles: Vec<Handle> = originals.iter().map(|(handle, _)| *handle).collect();
        let retiring = crate::identity::Retiring::read(&handles);
        let mut removed = Vec::new();
        let result = (|| -> Result<(), String> {
            for handle in &handles {
                match request(PluginRequest::RemoveEntity { handle: *handle })? {
                    PluginResponse::Bool(true) => removed.push(*handle),
                    // Gone already (a user deleted it meanwhile): removed.
                    _ if entities(&[*handle])?.first().is_some_and(Option::is_none) => {}
                    _ => return Err(crate::lang::tr(
                        "OCS kon een origineel object niet verwijderen.",
                        "OCS could not remove an original entity.",
                    ).into()),
                }
            }
            Ok(())
        })();
        // An object replaced hands its identity to its successor, while
        // the layers are still open.
        retiring.done(removed);
        result?;
        if !originals.is_empty() {
            let _ = request(PluginRequest::SetDirty);
            let _ = request(PluginRequest::BumpGeometry);
        }
        Ok(())
    }

    pub(crate) fn write_entities(&mut self, entities: Vec<EntityType>) -> Result<Vec<Handle>, String> {
        self.write_entities_inner(entities, None)
    }

    fn write_entities_inner(&mut self, mut entities: Vec<EntityType>, rollback_label: Option<&str>) -> Result<Vec<Handle>, String> {
        let mut handles = Vec::with_capacity(entities.len());
        let stamped = crate::identity::stamp_new(&mut entities);
        if let Err(error) = entity_batches(entities, |chunk| self.add(chunk, &mut handles)) {
            return Err(match rollback_label {
                Some(label) => take_back(label, &handles, error),
                None => error,
            });
        }
        // While the layers are still open: a locked layer refuses the record.
        stamped.written(&handles);
        let _ = request(PluginRequest::SetDirty);
        // Force a rebuild after a batch (an image can hide newer lines).
        let _ = request(PluginRequest::BumpGeometry);
        Ok(handles)
    }
}

const SCRIPT_COMMANDS_OFF: &str = "running commands from a script is turned off (SCRIPTCOMMANDS = 0); turn it on at the command line with SCRIPTCOMMANDS 1";

/// Return a notice if the host refuses draw order before running the command.
fn run_draw_order(handles: &[Handle], command: &str) -> Result<Option<&'static str>, String> {
    let select = |handles| {
        match request(PluginRequest::SetSelection { handles })? {
            PluginResponse::SelectionResult(result) => result,
            other => Err(format!("SetSelection: {other:?}")),
        }
    };
    let previous = selection()?;
    select(handles.to_vec())?;
    let moved = run_on_target(command);
    let restored = select(previous);
    let notice = match moved {
        Ok(()) => None,
        // API 23 returns these strings before running the command. The
        // actual import has already written its geometry.
        Err(error) => Some(match error.as_str() {
            "commands act on the active document; switch to it first" => crate::lang::tr(
                "Kaartbeelden geplaatst. De tekenvolgorde is overgeslagen omdat de tekening niet meer actief is.",
                "Map images were placed. Draw order was skipped because the drawing is no longer active.",
            ),
            "a command is already active; cancel it first" => crate::lang::tr(
                "Kaartbeelden geplaatst. De tekenvolgorde is overgeslagen omdat er al een tekenopdracht actief is.",
                "Map images were placed. Draw order was skipped because another drawing command is active.",
            ),
            SCRIPT_COMMANDS_OFF => crate::lang::tr(
                "Kaartbeelden geplaatst. De tekenvolgorde is overgeslagen omdat SCRIPTCOMMANDS uitstaat.",
                "Map images were placed. Draw order was skipped because SCRIPTCOMMANDS is off.",
            ),
            _ => return Err(error),
        }),
    };
    restored.map(|()| notice)
}

/// Keep the new map below vector data and above older images. The host
/// excludes locked entities from DRAWORDER, so reopen the older image layers
/// for this part of the same import and restore their original lock state.
pub(crate) fn image_to_back(new: &[Handle], layers: &mut ImportLayers) -> Result<(), String> {
    if new.is_empty() {
        return Ok(());
    }
    let rasters = query(serde_json::json!({"type": "RASTERIMAGE"}))?;
    let imported: HashSet<Handle> = new.iter().copied().collect();
    let owner = rasters.iter().find(|e| imported.contains(&e.common().handle))
        .map(|e| e.common().owner_handle);
    let Some(owner) = owner else {
        return Err(crate::lang::tr("OCS gaf de geplaatste kaartbeelden niet terug", "OCS did not return the placed map images").into());
    };
    let older: Vec<_> = rasters.into_iter().filter_map(|e| {
        let c = e.common();
        (c.owner_handle == owner && !imported.contains(&c.handle))
            .then(|| (c.handle, c.layer.clone()))
    }).collect();
    let current = effective_draw_order(owner);
    let moves = raster_draw_order(older.iter().map(|(handle, _)| *handle), new, current.as_deref());
    if moves.is_empty() {
        return Ok(());
    }
    let moved_handles: HashSet<_> = moves.iter().flat_map(|step| step.handles.iter().copied()).collect();
    layers.unlock(older.iter().filter(|(handle, _)| moved_handles.contains(handle)).map(|(_, name)| name.clone()))?;
    let moved = (|| {
        for step in moves {
            let command = match step.under {
                Some(reference) => format!("DRAWORDER UNDER {:X}", reference.value()),
                None => "DRAWORDER_BACK".to_owned(),
            };
            if let Some(notice) = run_draw_order(&step.handles, &command)? {
                return Ok::<_, String>(Some(notice));
            }
        }
        Ok(None)
    })();
    if !layers.relock.is_empty() {
        // Native DRAWORDER can close the import group. Record the subsequent
        // lock changes together even when several image layers were reopened.
        let scope = begin_layer_undo(crate::lang::tr("Kaartlagen vergrendelen", "Lock map layers"));
        scope?;
    }
    if let Some(message) = moved? {
        crate::civiel::api::note("tekenvolgorde_overgeslagen", message);
        push_info(message);
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct RasterMove {
    handles: Vec<Handle>,
    under: Option<Handle>,
}

fn raster_draw_order(
    older: impl IntoIterator<Item = Handle>,
    new: &[Handle],
    current: Option<&[(Handle, u64)]>,
) -> Vec<RasterMove> {
    let mut remaining: HashSet<_> = older.into_iter().collect();
    let mut order: Vec<_> = current.into_iter().flatten().map(|(handle, _)| *handle)
        .filter(|handle| remaining.remove(handle))
        .collect();
    // A large drawing may not fit in a snapshot. Use handle order for
    // rasters whose positions are unavailable, then append the new tiles.
    let mut unknown: Vec<_> = remaining.into_iter().collect();
    unknown.sort_unstable_by_key(|handle| handle.value());
    order.extend(unknown);
    let old_count = order.len();
    order.extend_from_slice(new);
    let back = |handles| vec![RasterMove { handles, under: None }];
    let Some(current) = current else { return back(order) };
    let current_handles = || current.iter().map(|(handle, _)| *handle);
    if current_handles().take(order.len()).eq(order.iter().copied()) {
        return Vec::new();
    }
    let rasters: HashSet<_> = order.iter().copied().collect();
    let Some((vector, sort_key)) = current.iter().find(|(handle, _)| !rasters.contains(handle)).copied() else {
        return back(order);
    };
    if sort_key > order.len() as u64 {
        return back(order);
    }

    // With no spare keys below the first vector, BACK can leapfrog vectors.
    // UNDER preserves the effective order of the selection and its siblings.
    let under = |handles| RasterMove { handles, under: Some(vector) };
    if current_handles().filter(|handle| rasters.contains(handle)).eq(order.iter().copied()) {
        return vec![under(order)];
    }
    let new_handles: HashSet<_> = new.iter().copied().collect();
    if current_handles().filter(|handle| !new_handles.contains(handle)).take(old_count).eq(order[..old_count].iter().copied()) {
        return vec![under(new.to_vec())];
    }
    vec![under(order[..old_count].to_vec()), under(new.to_vec())]
}

fn effective_draw_order(owner: Handle) -> Option<Vec<(Handle, u64)>> {
    use ocs_plugin_api::host::codec::objects::ObjectType;
    // Shared views have no sort table. Only request the full snapshot when
    // the shared view puts the drawing comfortably below the IPC frame limit.
    if !view_entities(|_| false).is_some_and(|(_, _, bytes)| bytes < SNAPSHOT_SAFE) {
        return None;
    }
    let Ok(drawing) = full_snapshot() else {
        return None;
    };
    let overrides: std::collections::HashMap<_, _> = drawing.objects.values().find_map(|object| match object {
        ObjectType::SortEntitiesTable(table) if table.block_owner_handle == owner => {
            Some(table.entries().map(|entry| (entry.entity_handle, entry.sort_handle.value())).collect())
        }
        _ => None,
    }).unwrap_or_default();
    let mut order: Vec<_> = drawing.entities().filter_map(|entity| {
        let c = entity.common();
        (c.owner_handle == owner || c.owner_handle.is_null()).then(|| {
            (c.handle, overrides.get(&c.handle).copied().unwrap_or_else(|| c.handle.value()))
        })
    }).collect();
    order.sort_unstable_by_key(|(handle, key)| (*key, handle.value()));
    Some(order)
}

fn run_on_target(line: &str) -> Result<(), String> {
    match request(PluginRequest::RunCommand { request: CommandRequest::Run { line: line.into() } })? {
        PluginResponse::CommandResult(result) => {
            let result = result?;
            if let Some(error) = result.error {
                return Err(error);
            }
            if result.status != "completed" {
                return Err(format!("Open CAD Studio heeft '{line}' niet voltooid"));
            }
            Ok(())
        }
        other => Err(format!("onverwacht antwoord op '{line}': {other:?}")),
    }
}

/// An import that failed, and whether the drawing still holds something of
/// it: then importing again would place it twice.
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

/// Attach a point cloud on its own layer. OCS's native command always uses
/// the current layer and creates the definition and reactor itself. It
/// reads the insertion point in the current UCS, so the cloud is then set
/// at the world origin with the world axes and scale 1, where the points
/// were written (#158: about 21 m off). On an error the drawing itself
/// says whether a new cloud stayed behind. The write lock is held from the
/// snapshot of the clouds already there to that answer, so a cloud another
/// import attaches meanwhile is never taken for this one. The new cloud is
/// also the proof for its layer group `group` (#143).
pub(crate) fn attach_imported_cloud(path: &str, layer: &str, group: &str) -> Result<(), ImportError> {
    use ocs_plugin_api::host::HostSettingValue;
    use crate::lang::tr;

    // The command line keeps a quoted path whole; a quote inside cannot be.
    if path.contains('"') {
        return Err(format!("{}: {path}", tr("Het pad bevat een aanhalingsteken: koppel het bestand met POINTCLOUDATTACH", "The path holds a quote: attach the file with POINTCLOUDATTACH")).into());
    }
    let label = tr("Puntenwolk importeren", "Import point cloud");
    with_writes_held(|| {
        let before: HashSet<Handle> = point_clouds()?.iter().map(|e| e.common().handle).collect();
        with_import_layers(label, Some(group), |layers| {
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
            let result = request(PluginRequest::RunCommand {
                request: CommandRequest::RunQuiet { line: format!("-POINTCLOUDATTACH \"{path}\" 0,0,0 1 0") },
            });
            let restore = current(&previous);
            match result? {
                PluginResponse::CommandResult(Ok(outcome)) if outcome.added == 1 && outcome.error.is_none() => {}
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
            restore?;
            let Some(mut cloud) = point_clouds()?.into_iter().find(|e| !before.contains(&e.common().handle)) else {
                return Err(tr("OCS gaf de gekoppelde puntenwolk niet terug", "OCS did not return the attached point cloud").into());
            };
            if !at_world_origin(&mut cloud) {
                // A cloud that cannot be placed does not stay behind, off its points.
                if let Err(error) = update_entities(label, vec![cloud.clone()]) {
                    // A cloud attached locked (POINTCLOUDLOCK 1) refuses both.
                    let removed = matches!(request(PluginRequest::RemoveEntity { handle: cloud.common().handle }), Ok(PluginResponse::Bool(true)));
                    if removed {
                        return Err(error);
                    }
                    return Err(format!("{error}. {}", tr(
                        "De puntenwolk is vergrendeld gekoppeld (POINTCLOUDLOCK 1) en staat in de huidige UCS, niet op zijn coördinaten. Ontgrendel en verplaats hem, of verwijder hem en importeer opnieuw met UCS Wereld",
                        "The point cloud was attached locked (POINTCLOUDLOCK 1) and sits in the current UCS, not at its coordinates. Unlock and move it, or erase it and import again in the World UCS",
                    )));
                }
            }
            layers.drew(&cloud, cloud.common().handle);
            Ok(())
        })
        .map_err(|message| {
            // Whatever failed, a cloud the drawing still holds stays counted;
            // when the drawing cannot be read, assume it might.
            let left_output = point_clouds().map(|now| now.iter().any(|e| !before.contains(&e.common().handle))).unwrap_or(true);
            ImportError { message, left_output }
        })
    })
}

/// The point clouds in the drawing (OCS matches the class name).
fn point_clouds() -> Result<Vec<EntityType>, String> {
    use ocs_plugin_api::host::codec::entities::ExtendedEntityData;

    let found = query(serde_json::json!({"type": "ACDBPOINTCLOUDEX"}))?;
    Ok(found
        .into_iter()
        .filter(|e| matches!(e, EntityType::Extended(x) if matches!(x.data, ExtendedEntityData::PointCloudEx(_))))
        .collect())
}

/// Put the cloud at the world origin with the world axes and scale 1;
/// whether it was there already.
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

/// Run a command line in the active drawing (tokens answer its prompts).
pub fn execute(command: &str) -> Result<(), String> {
    match request(PluginRequest::ExecuteCommand(command.into()))? {
        PluginResponse::Bool(false) => Err(format!("Open CAD Studio voerde '{}' niet uit", command.split_whitespace().next().unwrap_or(""))),
        _ => Ok(()),
    }
}

pub fn zoom_extents() {
    let _ = run_on_target("ZOOMEXTENTS");
}

/// A file beside the drawing (`<tekening>_<suffix>`), or in the plugin's
/// config folder while the drawing has not been saved.
pub fn beside_drawing(suffix: &str) -> PathBuf {
    file_beside(target().and_then(|t| t.doc_path), suffix)
}

/// `<folder of doc>/<stem>_<suffix>` as one file name: a name in the suffix
/// (an axis, a sewer, from the drawing or an agent) cannot add folders or
/// `..` to the path.
fn file_beside(doc: Option<PathBuf>, suffix: &str) -> PathBuf {
    let suffix: String = suffix.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    let suffix = suffix.as_str();
    match doc {
        Some(p) => {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("tekening").to_string();
            p.parent().map(|d| d.join(format!("{stem}_{suffix}"))).unwrap_or_else(|| crate::gis::servers::config_dir().join(suffix))
        }
        None => crate::gis::servers::config_dir().join(format!("tekening_{suffix}")),
    }
}

/// The drawing's file name, for reports.
pub fn drawing_name() -> String {
    target().and_then(|t| t.doc_path).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "(niet opgeslagen tekening)".into())
}

/// Folder for downloaded map images: beside the drawing when it is saved,
/// otherwise in the plugin's config folder.
pub fn image_dir() -> PathBuf {
    let doc = target().and_then(|t| t.doc_path);
    match doc {
        Some(p) => {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("tekening").to_string();
            p.parent().map(|d| d.join(format!("{stem}_GIS"))).unwrap_or_else(|| crate::gis::servers::config_dir().join("kaarten"))
        }
        None => crate::gis::servers::config_dir().join("kaarten"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_import_preserves_existing_stacking() {
        let [older_bottom, older_top, vector, new_bottom, new_top] = [21, 15, 12, 30, 32].map(Handle::new);
        let older = [older_top, older_bottom];
        let new = [new_bottom, new_top];
        let wanted = [older_bottom, older_top, new_bottom, new_top];

        let current = [(older_bottom, 5), (older_top, 6), (vector, 12), (new_bottom, 30), (new_top, 32)];
        assert_eq!(raster_draw_order(older, &new, Some(&current)), [RasterMove { handles: wanted.to_vec(), under: None }]);

        let current = [(older_bottom, 1), (older_top, 2), (new_bottom, 3), (new_top, 4), (vector, 5)];
        assert!(raster_draw_order(older, &new, Some(&current)).is_empty());
        assert_eq!(
            raster_draw_order(older, &new, None),
            [RasterMove { handles: [older_top, older_bottom, new_bottom, new_top].to_vec(), under: None }],
        );
    }

    #[test]
    fn raster_import_uses_relative_order_when_back_would_collide() {
        let [older_bottom, older_top, vector, new] = [21, 15, 25, 30].map(Handle::new);
        let older = [older_top, older_bottom];
        let under_vector = |handles| RasterMove { handles, under: Some(vector) };

        let current = [(older_bottom, 1), (older_top, 2), (vector, 3), (new, 30)];
        assert_eq!(raster_draw_order(older, &[new], Some(&current)), [under_vector(vec![older_bottom, older_top, new])]);

        let current = [(older_bottom, 1), (new, 2), (older_top, 3), (vector, 3)];
        assert_eq!(raster_draw_order(older, &[new], Some(&current)), [under_vector(vec![new])]);

        let current = [(older_bottom, 1), (new, 2), (vector, 3), (older_top, 4)];
        assert_eq!(
            raster_draw_order(older, &[new], Some(&current)),
            [under_vector(vec![older_bottom, older_top]), under_vector(vec![new])],
        );
    }

    /// A point cloud as OCS returns it, set in the UCS at `origin`.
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

    /// #158: a path with a space goes quoted, the command runs on the
    /// cloud's layer, and a cloud the UCS moved is set back at the world
    /// origin; one the host will not place is removed again.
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
                Ok(match req {
                    PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } } => {
                        self.lines.lock().unwrap().push(line);
                        self.clouds.lock().unwrap().push(cloud(0xE13, Vector3::new(-18.8, -10.66, 0.0)));
                        PluginResponse::CommandResult(Ok(CommandOutcome { status: "completed".into(), added: 1, ..Default::default() }))
                    }
                    // A new source reads the drawing's layer groups: none (#143).
                    PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::Error("no shared view in the test host".into()),
                    PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
                    PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
                    PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
                    PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::new(1))),
                    PluginRequest::QueryEntities { query } => {
                        assert!(query.contains(r#""type":"ACDBPOINTCLOUDEX""#), "{query}");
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
                    PluginRequest::AddEntity(_) => PluginResponse::Handle(Handle::new(0xF00)),
                    PluginRequest::RemoveEntity { handle } => {
                        let refused = self.locked && handle == Handle::new(0xE13);
                        if !refused {
                            self.removed.lock().unwrap().push(handle);
                            self.clouds.lock().unwrap().retain(|c| c.common().handle != handle);
                        }
                        PluginResponse::Bool(!refused)
                    }
                    // Relocking an imported layer, when the setting is on.
                    PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::SetDirty | PluginRequest::BumpGeometry => PluginResponse::Ok,
                    // The layer with a space stays out of group AHN (#143).
                    PluginRequest::PushInfo(_) => PluginResponse::Ok,
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        let run = |refuse: bool, locked: bool| {
            let host = Arc::new(Host { refuse, locked, ..Host::default() });
            // An earlier cloud of the same drawing stays as it is.
            host.clouds.lock().unwrap().push(cloud(0xA0, Vector3::new(5.0, 5.0, 0.0)));
            let target = Target { sender: host.clone(), tab_id: 158, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
            let result = with_command_context(target, None, None, || attach_imported_cloud("/home/x/OIS leerproject_GIS/ahn5.rcs", "GIS-AHN5 PUNTENWOLK", "AHN"));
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

        // A refused cloud is removed again: the drawing holds nothing of it.
        let (host, result) = run(true, false);
        let error = result.unwrap_err();
        assert!(!error.message.contains("POINTCLOUDLOCK") && !error.left_output);
        assert!(host.removed.lock().unwrap().contains(&Handle::new(0xE13)));

        // A locked cloud stays; the message says so and what to do, and
        // the error says the drawing now holds it.
        let (host, result) = run(true, true);
        let error = result.unwrap_err();
        assert!(error.message.contains("POINTCLOUDLOCK 1") && error.left_output);
        assert!(!host.removed.lock().unwrap().contains(&Handle::new(0xE13)));

        let refused = Target { sender: Arc::new(Host::default()), tab_id: 158, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let quoted = with_command_context(refused, None, None, || attach_imported_cloud("/home/x/a\"b.rcs", "GIS-X", "AHN"));
        let error = quoted.unwrap_err();
        assert!(error.message.contains("POINTCLOUDATTACH") && !error.left_output);
    }

    /// Two cloud imports into one drawing, in a shifted UCS: the second
    /// starts while the first takes its snapshot of the clouds already
    /// there, or asks after a failure what stayed behind. Each import must
    /// correct its own cloud and judge only its own failure.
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
            /// Updates per import: (thread, cloud).
            updated: Mutex<Vec<(String, Handle)>>,
            refuse: Option<Handle>,
            /// Import a pauses at this cloud query (1 = its snapshot),
            /// and answers it before the pause or after it.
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
                let me = std::thread::current().name().unwrap_or_default().to_string();
                Ok(match req {
                    PluginRequest::RunCommand { request: CommandRequest::RunQuiet { line } } => {
                        let handle = if line.contains("a.rcs") { 0xA1 } else { 0xB1 };
                        self.clouds.lock().unwrap().push(cloud(handle, SHIFTED));
                        PluginResponse::CommandResult(Ok(CommandOutcome { status: "completed".into(), added: 1, ..Default::default() }))
                    }
                    // A new source reads the drawing's layer groups: none (#143).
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
                        // Without the write lock import b runs now; with it,
                        // b waits and this times out.
                        let _ = self.resume.lock().unwrap().take().unwrap().recv_timeout(Duration::from_millis(500));
                        if self.answer_after { self.page() } else { before }
                    }
                    PluginRequest::QueryEntities { .. } => self.page(),
                    // Each import reads back its cloud, for its record (#143).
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
                    PluginRequest::AddEntity(_) => PluginResponse::Handle(Handle::new(0xF00)),
                    PluginRequest::RemoveEntity { handle } => {
                        self.clouds.lock().unwrap().retain(|c| c.common().handle != handle);
                        PluginResponse::Bool(true)
                    }
                    PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup | PluginRequest::SetDirty | PluginRequest::BumpGeometry => PluginResponse::Ok,
                    // The layer with a space stays out of group AHN (#143).
                    PluginRequest::PushInfo(_) => PluginResponse::Ok,
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        // Import a runs until its pause; import b then starts and tells a
        // when it is done.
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
                    with_command_context(target, None, None, || attach_imported_cloud(&path, "GIS-AHN5 PUNTENWOLK", "AHN"))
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

        // b attaches while a takes its snapshot: a must still correct its
        // own cloud, not b's.
        let (host, a, b) = run(None, 1, false);
        a.unwrap();
        b.unwrap();
        assert_eq!(origin(&host, handle_of("a.rcs")), Vector3::ZERO, "a's cloud left in the UCS: {:?}", host.updated.lock().unwrap());
        assert_eq!(origin(&host, handle_of("b.rcs")), Vector3::ZERO);
        let mut updated = host.updated.lock().unwrap().clone();
        updated.sort();
        assert_eq!(updated, [("a".to_string(), handle_of("a.rcs")), ("b".to_string(), handle_of("b.rcs"))]);

        // a's cloud is refused and removed again; b attaches while a asks
        // what stayed behind: b's cloud is not a's leftover.
        let (host, a, b) = run(Some(handle_of("a.rcs")), 3, true);
        let error = a.unwrap_err();
        assert!(!error.left_output, "b's cloud counted as a's leftover: {}", error.message);
        b.unwrap();
        assert_eq!(origin(&host, handle_of("b.rcs")), Vector3::ZERO);
    }

    /// The rename of a layer from before #160 passes when there is nothing
    /// to rename, and reports any other refusal.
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
    fn draw_order_restores_selection_and_reports_refusals() {
        use ocs_plugin_api::host::PluginRequestError;

        struct Sender {
            command: Result<(), &'static str>,
            restore: Result<(), &'static str>,
            selections: Mutex<Vec<Vec<Handle>>>,
        }
        impl PluginRequestSender for Sender {
            fn request(&self, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                Ok(match req {
                    PluginRequest::GetSelection => PluginResponse::Selection(vec![Handle::new(1)]),
                    PluginRequest::SetSelection { handles } => {
                        let mut selections = self.selections.lock().unwrap();
                        selections.push(handles);
                        let result = if selections.len() == 1 { Ok(()) } else { self.restore };
                        PluginResponse::SelectionResult(result.map_err(str::to_string))
                    }
                    PluginRequest::RunCommand { request: CommandRequest::Run { line } } => {
                        assert_eq!(line, "DRAWORDER_BACK");
                        assert_eq!(*self.selections.lock().unwrap(), [vec![Handle::new(2)]]);
                        PluginResponse::CommandResult(self.command.map(|()| ocs_plugin_api::host::CommandOutcome {
                            status: "completed".into(),
                            ..Default::default()
                        }).map_err(str::to_string))
                    }
                    other => panic!("unexpected request: {other:?}"),
                })
            }
        }

        let run = |command, restore| {
            let sender = Arc::new(Sender { command, restore, selections: Mutex::default() });
            let target = Target { sender: sender.clone(), tab_id: 141, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
            let result = with_command_context(target, None, None, || run_draw_order(&[Handle::new(2)], "DRAWORDER_BACK"));
            assert_eq!(*sender.selections.lock().unwrap(), [vec![Handle::new(2)], vec![Handle::new(1)]]);
            result
        };
        let inactive_tab = Err("commands act on the active document; switch to it first");
        let active_command = Err("a command is already active; cancel it first");
        assert_eq!(run(Ok(()), Ok(())), Ok(None));
        assert!(run(inactive_tab, Ok(())).unwrap().is_some());
        assert!(run(active_command, Ok(())).unwrap().is_some());
        assert!(run(Err(SCRIPT_COMMANDS_OFF), Ok(())).unwrap().is_some());
        assert_eq!(run(active_command, Err("restore failed")), Err("restore failed".into()));
        assert_eq!(run(Err("DRAWORDER failed"), Ok(())), Err("DRAWORDER failed".into()));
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
                        let name = if ents.len() == 2000 { "first chunk" } else { "second chunk" };
                        (name, PluginResponse::Handles(vec![Handle::new(1); ents.len()]))
                    }
                    PluginRequest::SetDirty | PluginRequest::BumpGeometry => return Ok(PluginResponse::Ok),
                    // No layer of an import group here (#143).
                    PluginRequest::ReadXRecord { .. } => return Ok(PluginResponse::XRecordEntries(Ok(Vec::new()))),
                    other => panic!("unexpected request: {other:?}"),
                };
                self.0.lock().unwrap().push(name);
                Ok(response)
            }
        }

        let sender = Arc::new(Sender::default());
        let drawing = Target { sender: sender.clone(), tab_id: 141, unit_factor: 1.0, doc_path: None, writes: Writes::Replace };
        let points = vec![EntityType::Point(Point::from_coords(1.0, 2.0, 0.0)); 2001];
        let count = with_command_context(drawing, None, None, || add_entities("Import", points)).unwrap();
        assert_eq!(count, 2001);
        assert_eq!(*sender.0.lock().unwrap(), ["begin", "first chunk", "second chunk", "end"]);
    }

    #[test]
    fn a_name_stays_one_file_beside_the_drawing() {
        let doc = PathBuf::from("/werkmap/tekening.dwg");
        assert_eq!(file_beside(Some(doc.clone()), "punten.csv"), PathBuf::from("/werkmap/tekening_punten.csv"));
        // An axis named "a/../../../outside/overwrite" (review of #103).
        let out = file_beside(Some(doc.clone()), "corridor_a/../../../outside/overwrite.csv");
        assert_eq!(out, PathBuf::from("/werkmap/tekening_corridor_a_.._.._.._outside_overwrite.csv"));
        assert_eq!(out.parent(), Some(std::path::Path::new("/werkmap")));
        assert_eq!(file_beside(Some(doc), "a\\..\\b\nc.csv"), PathBuf::from("/werkmap/tekening_a_.._b_c.csv"));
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
        /// The records of Open Infra's layer groups (`GroupRecord`) and
        /// imports (`ImportRecord`), by name.
        pub records: Mutex<BTreeMap<String, Vec<XRecordEntry>>>,
        /// Layer groups as OCS's LAYERGROUP keeps them, by layer name. A
        /// full snapshot has them as OCS keeps them in the drawing.
        pub groups: Mutex<Vec<(String, Vec<String>)>>,
        /// The block definitions in the drawing: description, explodable.
        pub blocks: Mutex<HashMap<String, (String, bool)>>,
        /// How many commands to refuse as OCS does while another runs.
        pub busy: Mutex<u32>,
        /// Undo groups, record writes and command lines, in order.
        pub log: Mutex<Vec<String>>,
        pub info: Mutex<Vec<String>>,
        /// CLAYER, where `-POINTCLOUDATTACH` puts its cloud.
        clayer: Mutex<String>,
        /// The current layout (CTAB). OCS adds to a sheet's layout while one
        /// is current, and to the block being edited while the block editor
        /// is open (CTAB `Model`, and a switch of layout does not close it
        /// while the block has unsaved changes): `outside` keeps what went
        /// outside model space.
        pub layout: Mutex<String>,
        pub outside: Mutex<Vec<Handle>>,
        /// The block editor is open on a block with unsaved changes: a
        /// switch of layout leaves it open.
        pub block_edit: bool,
        /// The block editor is open on a block without changes: a switch of
        /// layout closes it, then switches. Either way OCS first closes an
        /// open undo group (`block_edit_delta` → `finish_pending_history`).
        pub clean_block_edit: Mutex<bool>,
        /// An undo group is open (OCS ignores an end without one).
        open: Mutex<bool>,
        /// Two commands in step: the first two reads of a record wait for
        /// each other (at most a moment), as two commands started together.
        pub meet: Option<(Mutex<u32>, std::sync::Condvar)>,
        /// Elements OCS refuses to remove (as on a layer locked meanwhile).
        pub refuse: Mutex<Vec<Handle>>,
        /// A sheet's layout, once current, stays a moment (at most 300 ms)
        /// before the next request, so another command can switch away
        /// from it meanwhile.
        pub hold_sheet: bool,
        switched: std::sync::Condvar,
        /// The size on the wire of each answer to a read by handle.
        pub reads: Mutex<Vec<u64>>,
        /// Reads by handle OCS cannot answer.
        pub unreadable: Mutex<bool>,
        /// A native edit (JOIN) someone makes right after the next read by
        /// handle is answered.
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

        /// `LAYERGROUP ADD|NEW|REMOVE <group> <layers>` as OCS 2026.48
        /// runs it: ADD and REMOVE only in a group that exists, NEW only for
        /// one that does not, layers that do not exist left out.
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

        /// The drawing with its layer groups where OCS keeps them (see
        /// `layer_groups`), as a full snapshot sends it.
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

        /// A new element, in the current layout or the block being edited.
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
                name == GROUPS_RECORD || name == VALUE_LAYERS_RECORD || name == LOCKED_RECORD || name.starts_with(IMPORT_RECORD)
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
                    // As OCS 2026.48 (`handles_expanded_for_leader_annotations`):
                    // a clip boundary goes with its viewport, a leader with
                    // its annotation and the other way round.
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
                // As OCS: refused without a change when it cannot rename.
                // As OCS: a layer that does not exist first, then a name
                // that stays the same.
                Q::TableOperation { operation: TableOperation::LayerRename { from, to } } => A::TableResult(if !doc.layers.contains(&from) {
                    Err(format!("layer {from:?} does not exist"))
                } else if from == to {
                    Err("the new layer name is the same as the current one".into())
                } else if doc.layers.contains(&to) {
                    Err(format!("layer {to:?} already exists"))
                } else {
                    doc.rename_layer(&from, &to).map_err(|e| e.to_string())
                }),
                // As OCS: a block that does not exist first, then a change of
                // nothing.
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
                // As OCS: a layer that holds something is refused.
                Q::TableOperation { operation: TableOperation::LayerDelete { name, erase_objects: false } } => A::TableResult(
                    if doc.entities().any(|e| e.common().layer.eq_ignore_ascii_case(&name)) {
                        Err(format!("layer {name:?} still holds objects"))
                    } else {
                        doc.layers.remove(&name).map(|_| Handle::new(1005)).ok_or_else(|| format!("layer {name:?} does not exist"))
                    },
                ),
                Q::TableOperation { .. } => A::TableResult(Ok(Handle::new(1001))),
                Q::OpenDocumentViewV4 { .. } => A::Error("no shared view in the test host".into()),
                Q::GetSelection => A::Selection(doc.model_space_entities().map(|e| e.common().handle).collect()),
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
                        (None, Some("ACDBPOINTCLOUDEX")) => doc.model_space_entities().filter(|e| matches!(e, EntityType::Extended(_))).cloned().collect(),
                        (None, Some("VIEWPORT")) => doc.entities().filter(|e| matches!(e, EntityType::Viewport(_))).cloned().collect(),
                        (None, Some("LEADER")) => doc.entities().filter(|e| matches!(e, EntityType::Leader(_))).cloned().collect(),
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
                Q::PushInfo(message) => {
                    self.info.lock().unwrap().push(message);
                    A::Ok
                }
                Q::CloseDocumentViewV4 { .. } | Q::SetDirty | Q::BumpGeometry | Q::PushUndo { .. } => A::Ok,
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

    /// A host that shares a small drawing. OCS sends no answer at all to a
    /// full snapshot too large for one message (its tables and records do
    /// not count in the shared view): `answers` false plays that.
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

    /// The legend of a sheet reads the pens of the drawing's layers (#142).
    #[test]
    fn the_layer_table_has_the_pens_of_the_drawing() {
        on(Host::new(142_001, true), 142_001, || {
            let doc = small_drawing().expect("a small drawing comes whole");
            assert_eq!(doc.layers.get("B-XX-VH-GESLOTENVERHARDING_ASFALT-G").unwrap().color, Color::Index(5));
        });
    }

    /// A drawing whose snapshot OCS cannot send: no table and no stalled
    /// command, so a sheet set never stops halfway (#142).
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

    // Other commands may still be importing into their own drawings.
    // Replacing Shared would discard their pending groups and tab state.
    struct ActiveDocument(Option<Target>, Option<Site>);

    impl ActiveDocument {
        fn replace(target: Target, site: Site) -> Self {
            let mut state = shared().lock().unwrap();
            Self(state.target.replace(target), state.site.replace(site))
        }
    }

    impl Drop for ActiveDocument {
        fn drop(&mut self) {
            let mut state = shared().lock().unwrap_or_else(|e| e.into_inner());
            state.target = self.0.take();
            state.site = self.1.take();
        }
    }

    #[test]
    fn workbench_without_a_drawing_cannot_use_a_later_global_target() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct NeverSend;
        impl PluginRequestSender for NeverSend {
            fn request(&self, _: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
                panic!("the documentless workbench contacted CAD");
            }
        }
        let _restore = ActiveDocument::replace(Target {
            sender: Arc::new(NeverSend),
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
                paused.recv_timeout(Duration::from_secs(5)).unwrap();
                done.send((target().unwrap().tab_id, site().unwrap().label, beside_drawing("export.csv"))).unwrap();
            });
        });
        with_command_context(drawing(120002, "/buiten/b.dwg"), Some(other_site), None, || {
            resume.send(()).unwrap();
            let (tab, label, path) = finished.recv_timeout(Duration::from_secs(5)).unwrap();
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
                    PluginRequest::BeginUndoGroup { .. } | PluginRequest::EndUndoGroup => Ok(PluginResponse::Ok),
                    PluginRequest::SetGeoLocation { .. } => Ok(PluginResponse::GeoLocationSet(Ok(Handle::from(2u64)))),
                    PluginRequest::RemoveGeoLocation => Ok(PluginResponse::GeoLocationRemoved(Ok(false))),
                    PluginRequest::GetSystemVariable { name } if name == "INSUNITS" => Ok(PluginResponse::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Number(6.0)))),
                    other => panic!("onverwacht verzoek: {other:?}"),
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
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut updated = Site::default();
            updated.label = "Alleen project A".into();
            save_site(&updated).unwrap();
            done.send(site().unwrap().label).unwrap();
        });
        {
            let mut s = shared().lock().unwrap();
            s.target = Some(drawing(120005));
            s.site = None;
        }
        resume.send(()).unwrap();
        let worker_site = finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(writes.lock().unwrap().len(), 1, "A is opgeslagen");
        let (active_tab, active_site) = {
            let s = shared().lock().unwrap();
            (s.target.as_ref().unwrap().tab_id, s.site.clone())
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
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
            adopt_site(&old).unwrap()
        }));
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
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


    /// The GEODATA of a drawing as Open CAD Studio v2026.46 keeps it
    /// (`src/io/crs.rs`, `HostSession::set_geo_location`): a CRS outside its
    /// registry is refused before anything changes; a new object takes its
    /// unit scale from INSUNITS, an existing one keeps its scale.
    struct Drawing { unit_scale: f64, geodata: Option<(ocs_plugin_api::host::GeoLocation, f64)>, site: Option<Site> }
    /// Every request one drawing receives, answered from `drawing`.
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
        site.set_origin(104885.0, 425330.0);
        site.absolute = absolute;
        site
    }

    /// Save `site` in a drawing of `unit_factor` units per metre; the requests it sent.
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
            let kinds: Vec<String> = seen.iter().map(kind).collect();
            assert_eq!(kinds, ["BeginUndoGroup", "UpdateXRecord", "GetSystemVariable", "RemoveGeoLocation", "SetGeoLocation", "EndUndoGroup"], "één ongedaanmaakstap voor record en GEODATA");
            let design = if absolute { [104885.0 * unit_factor, 425330.0 * unit_factor, 0.0] } else { [0.0; 3] };
            let expected = ocs_plugin_api::host::GeoLocation { coordinate_system: "EPSG:28992".into(), design_point: design, reference_point: [104885.0, 425330.0, 0.0], north_direction: [0.0, 1.0] };
            assert_eq!(drawing.lock().unwrap().geodata, Some((expected, 1.0 / unit_factor)));
        }
    }

    #[test]
    fn geodata_follows_a_change_of_drawing_units() {
        let _one = COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let drawing = Arc::new(Mutex::new(Drawing { unit_scale: 0.001, geodata: None, site: None }));
        save_in(&drawing, 120023, 1000.0, &rd_site(false));
        // INSUNITS millimetres → metres, then the location is stored again.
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
        // The location window keeps the target cached at attach. Only the
        // host's INSUNITS changes from mm to m before its next OK click.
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
        assert_eq!(kinds, ["BeginUndoGroup", "UpdateXRecord", "GetSystemVariable", "RemoveGeoLocation", "SetGeoLocation", "EndUndoGroup", "PushError"]);
        let Some(PluginRequest::UpdateXRecord { entries, .. }) = seen.get(1) else { unreachable!() };
        assert!(matches!(&entries[0].value, XRecordValue::String(v) if v.contains("Weigering")), "SITE B is geschreven");
        let Some(PluginRequest::PushError(warning)) = seen.last() else { unreachable!() };
        assert!(warning.contains("EPSG:9999") && warning.contains("GEODATA"), "{warning}");
    }
}

#[cfg(test)]
mod layer_group_tests {
    use super::replacement_test_host::Drawing;
    use super::*;
    use ocs_plugin_api::host::codec::{CadDocument, Point};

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

    /// Wait until no worker asks OCS again for `drawing`'s groups.
    fn retries_done(drawing: &Arc<Drawing>) {
        let key = Arc::as_ptr(drawing) as *const () as usize;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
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

    /// OCS refused part of a write, which is taken back: nothing of it
    /// stays, so it makes no layer group and no import (#143).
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

    /// Each import fills the layer group of its source (#143), inside its
    /// undo step: since OCS v2026.48 a LAYERGROUP the plug-in runs inside its
    /// held undo group joins that group.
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
            // Again into existing layers and one new layer: still one group.
            add_imported_entities("BGT (NLCS)", "BGT", vec![on("B-XX-WE-RIJBAAN-G"), on("B-XX-WE-FIETSPAD-G")]).unwrap();
            add_imported_entities("Kadastrale kaart (NLCS)", "Kadaster", vec![on("B-XX-KG-PERCEEL-G")]).unwrap();
            assert_eq!(groups(drawing), [
                group("BGT", &["B-XX-WE-RIJBAAN-G", "B-XX-WE-RIJBAAN-T", "B-XX-WE-FIETSPAD-G"]),
                group("Kadaster", &["B-XX-KG-PERCEEL-G"]),
            ]);
            assert!(drawing.info.lock().unwrap().is_empty());
        });
    }

    /// Review round 3 of #149, item 1: a group someone made by hand with a
    /// source's name stays as it is; the import makes a group of its own
    /// with a free name, which a re-import extends again.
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

    /// Review round 3 of #149, item 4: a name with a code that another
    /// source already has gives way to the next free one, which a re-import
    /// finds again in the record. A drawing whose groups cannot be read gets
    /// no plain name, which might be someone's own group.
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

    /// OCS refuses LAYERGROUP while the drawing is not the active one or the
    /// user runs a command: the group follows once OCS takes it, without
    /// waiting for another import.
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

    /// A group that waits for an earlier import is left to its worker: it
    /// does not join the undo step of the next import, which an undo of
    /// that import would take with it (#143).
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

    /// The same source imported again while its first group still waits:
    /// the re-import's step holds only its own layers, so undoing it leaves
    /// the first import's group to its worker (#143).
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

    /// Review round 3 of #149, item 7: a drawing opened again in the same
    /// tab is another drawing. The worker of the closed one ends without
    /// touching the new drawing's waiting group, and the new drawing gets a
    /// worker of its own.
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
            // Its worker may be asking OCS right now; let that one end too.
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

    /// An import undone while its group waits: the group lapses, and does
    /// not come along with a later import.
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

    /// Imported again while its group waits, and the first elements gone
    /// after that (as when a re-import replaces them): the first import's
    /// group lapses, the new import's group follows.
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

    /// Maps and features placed together (PDOK, one Ctrl+Z, #141): each
    /// fills its own group, all in the one undo step (#143).
    #[test]
    fn the_datasets_of_one_import_fill_their_groups_in_its_one_undo_step() {
        in_drawing(143_007, |drawing| {
            for layer in ["GIS-WMS-LUCHTFOTO", "GIS-OSM_WEGEN"] {
                ensure_layer(layer, Color::from_index(7));
            }
            with_import_layers("PDOK", None, |layers| {
                // A map through the shared writer, as `PreparedDataset::write`.
                layers.group = Some("Luchtfoto".into());
                layers.write_entities(vec![on("GIS-WMS-LUCHTFOTO")])?;
                layers.group = None;
                // Features through their own write, which joins the import.
                add_imported_entities("GIS OSM wegen", "OSM", vec![on("GIS-OSM_WEGEN")])
            })
            .unwrap();
            let log = drawing.log.lock().unwrap().clone();
            assert_eq!((log.first().map(String::as_str), log.last().map(String::as_str)), (Some("begin"), Some("end")), "{log:?}");
            assert!(log.len() > 2 && log[1..log.len() - 1].iter().all(|line| line.starts_with("LAYERGROUP ")), "{log:?}");
            let mut made = groups(drawing);
            made.sort();
            assert_eq!(made, [group("Luchtfoto", &["GIS-WMS-LUCHTFOTO"]), group("OSM", &["GIS-OSM_WEGEN"])]);
            // Two sources, two imports, each removable on its own.
            let sources: Vec<String> = ImportRecord::all().into_iter().map(|import| import.source).collect();
            assert_eq!(sources, ["Luchtfoto", "OSM"]);
        });
    }

    /// OCS's own command attaches a point cloud and names no handle: the
    /// cloud on its layer is the proof for its group (#143).
    #[test]
    fn a_point_cloud_fills_its_layer_group() {
        in_drawing(143_008, |drawing| {
            attach_imported_cloud("/tmp/ahn5.laz", "GIS-AHN5_PUNTENWOLK", "AHN").unwrap();
            assert_eq!(groups(drawing), [group("AHN", &["GIS-AHN5_PUNTENWOLK"])]);
            assert_eq!(ImportRecord::all().len(), 1);
        });
    }

    /// A drawing from before #143 has its GIS layer with spaces: a re-import
    /// draws on it as it is, which a layer group cannot hold, and says so,
    /// also when the drawing has the layer without spaces as well. A drawing
    /// with neither gets the layer without spaces. No layer is renamed.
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

    /// A layer group is for overview: a layer the import draws on joins its
    /// group, also when it holds other work (a line drawn by hand, a
    /// corridor). Removing the import (`GIS_IMPORT_REMOVE`) takes only the
    /// import's own elements: the other work and its layer stay, and a
    /// layer only the import used goes with it, in one undo step.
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
            change_layer_lock(SURFACE, false).unwrap();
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

    /// Review round 3 of #149, item 3: `wegen.csv` and `wegen.gpkg` draw on
    /// the same layer, as on main, but are two sources: each has its own
    /// group and is removed on its own.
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

    /// Imported twice: two imports. Removing the second keeps the first,
    /// and the first then goes on its own; a removed element that is gone
    /// already counts for nothing.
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

    /// A polyline on `layer` through (0, 0), (10, 0) and (10, 10).
    fn polyline(layer: &str, closed: bool) -> EntityType {
        use ocs_plugin_api::host::codec::{LwPolyline, Vector2};
        let mut line = LwPolyline::from_points(vec![Vector2::new(0.0, 0.0), Vector2::new(10.0, 0.0), Vector2::new(10.0, 10.0)]);
        line.is_closed = closed;
        line.common.layer = layer.into();
        EntityType::LwPolyline(line)
    }

    /// Review round 4 of #149, item 1: a native JOIN with the imported
    /// polyline as its source keeps the import's handle, adds a line drawn
    /// by hand to it and erases that line. Removing the import keeps the
    /// joined polyline, says so, and the import is gone from the list; its
    /// untouched elements go. Moving an element to another layer does not
    /// change what it draws.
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
                // JOIN: the source in place, with the hand-drawn line's end.
                let Some(EntityType::LwPolyline(joined)) = doc.get_entity_mut(drawn[0]) else { panic!("no polyline") };
                joined.add_point(Vector2::new(20.0, 10.0));
                doc.remove_entity(by_hand);
                // CHPROP: another layer only.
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

    /// Review round 5 of #149, item 1: a native JOIN made after the
    /// removal's first read and before its erase (the removal waited, say,
    /// for another import's write lock) keeps the joined polyline: each
    /// element is read again right before it is erased. The import's other
    /// elements go, in one undo step.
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
                // JOIN: the source in place, with the hand-drawn line's end.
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

    /// Review round 4 of #149, item 2: OCS erases a viewport together with
    /// its clip boundary (VPCLIP), and a leader with its text. Removing the
    /// import that drew the boundary and the text keeps both, and the
    /// viewport and the leader, says so, and keeps them in the import; once
    /// the links are gone they go too.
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
                (viewport, doc.add_entity(EntityType::Leader(pointer)).unwrap())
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

    /// Review round 4 of #149, item 4: an import of large meshes (CityGML)
    /// is read back, and later removed, in several reads, each well under
    /// the host's 64 MiB message limit. A read OCS cannot answer stops the
    /// removal with a clear message and removes nothing.
    #[test]
    fn an_import_of_large_meshes_is_read_in_bounded_parts() {
        use ocs_plugin_api::host::codec::{entities::Mesh, Vector3};
        in_drawing(149_403, |drawing| {
            ensure_layer("GIS-3D", Color::from_index(7));
            let mesh = |n: usize| {
                let mut mesh = Mesh::default();
                mesh.common.layer = "GIS-3D".into();
                mesh.vertices = (0..50_000).map(|i| Vector3::new(i as f64, n as f64, 0.0)).collect();
                EntityType::Mesh(mesh)
            };
            let drawn = add_imported_entities("CityGML", "CityGML", (0..12).map(mesh).collect()).unwrap();
            let import = ImportRecord::all().pop().unwrap();
            let reads = std::mem::take(&mut *drawing.reads.lock().unwrap());
            assert!(reads.len() > 1 && reads.iter().all(|size| *size <= BATCH_BYTES as u64), "{reads:?}");
            *drawing.unreadable.lock().unwrap() = true;
            let error = remove_import(&import).unwrap_err();
            assert!(error.contains("nothing was removed") || error.contains("niets verwijderd"), "{error}");
            assert_eq!(drawing.doc.lock().unwrap().model_space_entities().count(), 12);
            *drawing.unreadable.lock().unwrap() = false;
            assert_eq!(remove_import(&import).unwrap().removed, drawn.len());
            let reads = drawing.reads.lock().unwrap();
            assert!(reads.len() > 1 && reads.iter().all(|size| *size <= BATCH_BYTES as u64), "{reads:?}");
        });
    }

    /// The fingerprint of an element is the same after the drawing is saved
    /// as DWG and read again, for the kinds an import draws.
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
        // A survey's kerb line (`civiel::landmeten`).
        let mut kerb = Polyline3D::from_points(vec![Vector3::new(105_000.0, 425_000.0, 1.0), Vector3::new(105_010.0, 425_000.0, 1.25)]);
        kerb.common.layer = "B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G".into();
        doc.layers.add(ocs_plugin_api::host::codec::Layer::new("B-XX-VH-KANTOPSLUITING_TROTTOIRBAND-G")).unwrap();
        let kinds = vec![polyline("0", false), polyline("0", true), on("0"), EntityType::Text(text), EntityType::MText(Box::new(mtext)), EntityType::Circle(circle), EntityType::Mesh(mesh), EntityType::Polyline3D(kerb)];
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

    /// Review round 3 of #149, item 3 continued: two files whose names share
    /// their first 52 characters have layers of their own, and so groups of
    /// their own: a cut group name ends in a code of the whole source.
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

    /// A sheet or a terrain from an outside source goes into its group but
    /// stays unlocked for the next edit, also with imported layers locked.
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

    /// Named as the layers are: sources whose layers differ keep apart, and
    /// a name is one word on OCS's command line.
    #[test]
    fn layer_groups_are_named_like_the_layers_of_their_source() {
        assert_eq!(layer_group_name("weg,west"), "weg-west");
        assert_eq!(layer_group_name("weg_west"), "weg_west");
        assert_eq!(crate::emit::layer_name("GIS", "weg,west"), "GIS-WEG-WEST");
        assert_eq!(layer_group_name(" Luchtfoto 2025 (8 cm) "), "Luchtfoto_2025_(8_cm)");
        assert_eq!(layer_group_name(&"x".repeat(80)).len(), 60);
        // A layer with a space cannot be named; the rest still is.
        let lines = layer_group_lines("G", &["A".into(), "Mijn wegen".into(), "B".into()]);
        assert_eq!(lines, ["LAYERGROUP ADD G A B", "LAYERGROUP NEW G A B"]);
        assert!(layer_group_lines("G", &["Mijn wegen".into()]).is_empty());
    }
}
