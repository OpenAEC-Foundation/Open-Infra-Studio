//! Een puntenexport blijft bij zijn tekening wanneer het actieve tabblad wisselt.
use super::*;
use std::any::Any;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Duration;
use ocs_plugin_api::host::{
    codec::{entities::Point, Document, EntityType, Handle},
    DocumentReader, ExtendedDataRecord, PluginRequestError, PluginRequestSender,
    XRecordEntry,
};
use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};

#[derive(Clone)]
struct Drawing {
    entity: EntityType,
    pause: Arc<Mutex<Option<(mpsc::SyncSender<()>, mpsc::Receiver<()>)>>>,
    done: mpsc::Sender<Result<String, String>>,
    messages: Arc<Mutex<Vec<String>>>,
}

impl PluginRequestSender for Drawing {
    fn request(&self, req: Q) -> Result<A, PluginRequestError> {
        Ok(match req {
            Q::OpenDocumentViewV4 { .. } => return Err(PluginRequestError("geen gedeelde weergave".into())),
            Q::CloseDocumentViewV4 { .. } => A::Ok,
            Q::GetSelection => A::Selection(vec![Handle::from(1u64)]),
            Q::ReadXRecord { .. } => A::XRecordEntries(Ok(Vec::new())),
            Q::GetEntitiesBatch { handles } => {
                let pause = self.pause.lock().unwrap().take();
                if let Some((entered, resume)) = pause {
                    entered.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                A::GetEntitiesBatchResult(Ok(handles.iter().map(|h| {
                    (*h == Handle::from(1u64)).then(|| self.entity.clone())
                }).collect()))
            }
            Q::PushInfo(msg) => {
                self.messages.lock().unwrap().push(msg.clone());
                self.done.send(Ok(msg)).unwrap();
                A::Ok
            }
            Q::PushError(msg) => { self.done.send(Err(msg)).unwrap(); A::Ok }
            other => return Err(PluginRequestError(format!("onverwacht verzoek: {other:?}"))),
        })
    }
}

struct Host { tab: u64, path: PathBuf, drawing: Drawing, interactive: Option<Box<dyn InteractiveCommand>>, errors: Vec<String> }

impl HostApi for Host {
    fn tab_index(&self) -> usize { self.tab as usize }
    fn document(&self) -> &Document { panic!("geen directe documenttoegang") }
    fn document_mut(&mut self) -> &mut Document { panic!("geen directe documenttoegang") }
    fn document_reader(&self) -> Box<dyn DocumentReader + '_> { panic!("geen directe documenttoegang") }
    fn add_entity(&mut self, _: EntityType) -> Handle { panic!("export schrijft geen geometrie") }
    fn bump_geometry(&mut self) { panic!("export schrijft geen geometrie") }
    fn read_record(&self, _: Handle, _: &str) -> Option<&ExtendedDataRecord> { None }
    fn write_record(&mut self, _: Handle, _: ExtendedDataRecord) -> bool { false }
    fn remove_record(&mut self, _: Handle, _: &str) -> bool { false }
    fn push_undo(&mut self, _: &str) { panic!("export schrijft geen geometrie") }
    fn set_dirty(&mut self) { panic!("export schrijft geen geometrie") }
    fn push_info(&mut self, _: &str) {}
    fn push_output(&mut self, _: &str) {}
    fn push_error(&mut self, msg: &str) { self.errors.push(msg.to_string()); }
    fn start_interactive(&mut self, command: Box<dyn InteractiveCommand>) { self.interactive = Some(command); }
    fn plugin_state_any(&self, _: &str) -> Option<&(dyn Any + Send + Sync)> { None }
    fn plugin_state_any_mut(&mut self, _: &str) -> Option<&mut (dyn Any + Send + Sync)> { None }
    fn ensure_plugin_state_any(&mut self, _: &'static str, _: &mut dyn FnMut() -> Box<dyn Any + Send + Sync>) -> Option<&mut (dyn Any + Send + Sync)> { None }
    fn plugin_request_sender(&self) -> Option<Box<dyn PluginRequestSender>> { Some(Box::new(self.drawing.clone())) }
    fn document_path(&self, _: u64) -> Option<PathBuf> { Some(self.path.clone()) }
    fn selection(&self) -> Vec<Handle> { vec![Handle::from(1u64)] }
    fn read_xrecord(&self, _: &[&str], name: &str) -> Result<Vec<XRecordEntry>, String> {
        let value = if name == "SITE" {
            serde_json::to_string(&open_infra::gis::site::Site::default()).unwrap()
        } else { "1".into() };
        Ok(vec![XRecordEntry::string(1, value)])
    }
}

static TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn points_export_keeps_its_folder_after_the_active_drawing_changes() {
    let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("oi-job-{}-{nonce}", std::process::id()));
    let work = root.join("werkmap");
    let outside = root.join("buiten");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let (entered, started) = mpsc::sync_channel(0);
    let (resume, paused) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let mut point = Point::from_coords(1.0, 2.0, 3.5);
    point.common.handle = Handle::from(1u64);
    let a = Drawing { entity: EntityType::Point(point.clone()), pause: Arc::new(Mutex::new(Some((entered, paused)))), done: done.clone(), messages: Arc::new(Mutex::new(Vec::new())) };
    let b = Drawing { entity: EntityType::Point(point), pause: Arc::new(Mutex::new(None)), done, messages: Arc::new(Mutex::new(Vec::new())) };
    let mut first = Host { tab: 103001, path: work.join("a.dwg"), drawing: a, interactive: None, errors: Vec::new() };
    let mut second = Host { tab: 103002, path: outside.join("b.dwg"), drawing: b, interactive: None, errors: Vec::new() };
    bridge::attach(&mut first);
    let opt = civiel::CivielOptions::default();
    job(&mut first, "Punten exporteren", None, move |_| landmeten::export(&opt, None));
    started.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|e| panic!("export leest punten van A: {e}; uitkomst: {:?}", finished.try_recv()));
    bridge::attach(&mut second);
    resume.send(()).unwrap();
    let result = finished.recv_timeout(Duration::from_secs(5)).expect("export afgerond");
    assert!(result.is_ok(), "{result:?}");
    assert!(work.join("a_punten.csv").exists(), "export hoort bij A: {result:?}");
    assert!(!outside.join("b_punten.csv").exists(), "export mag niet naar B verhuizen");
    assert!(std::fs::read_to_string(work.join("a_punten.csv")).unwrap().contains("3.5"));
    assert_eq!(bridge::target().unwrap().tab_id, second.tab);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_civil_click_command_resumes_on_its_original_drawing() {
    let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use ocs_plugin_api::host::codec::{Line, Vector3};
    let (done, finished) = mpsc::channel();
    let entity = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(100.0, 0.0, 0.0)));
    let drawing = || Drawing { entity: entity.clone(), pause: Arc::new(Mutex::new(None)), done: done.clone(), messages: Arc::new(Mutex::new(Vec::new())) };
    let mut first = Host { tab: 103003, path: PathBuf::from("/werkmap/a.dwg"), drawing: drawing(), interactive: None, errors: Vec::new() };
    let mut second = Host { tab: 103004, path: PathBuf::from("/buiten/b.dwg"), drawing: drawing(), interactive: None, errors: Vec::new() };
    assert!(OpenInfraCiviel.dispatch(&mut first, "CIV_STATION"));
    let mut command = first.interactive.take().expect("stationopdracht gestart in A");
    assert!(OpenInfraCiviel.dispatch(&mut second, "CIV_HELP"));
    assert!(matches!(command.on_point([40.0, 5.0, 0.0]), CommandStep::NeedPoint));
    let result = finished.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(first.drawing.messages.lock().unwrap().len(), 1, "A's klikantwoord moet naar A");
    assert!(second.drawing.messages.lock().unwrap().is_empty(), "A's klikantwoord kwam in B");
    assert_eq!(bridge::target().unwrap().tab_id, second.tab);
}

#[test]
fn native_save_as_cannot_move_a_managed_points_export_outside() {
    // Environment changes must not affect the other library tests.
    if std::env::var("OI_NATIVE_PATH_TEST_CHILD").as_deref() != Ok("1") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "job_tests::native_save_as_cannot_move_a_managed_points_export_outside", "--nocapture"])
            .env("OI_NATIVE_PATH_TEST_CHILD", "1")
            .status().unwrap();
        assert!(status.success(), "proef in afzonderlijk proces faalde: {status}");
        return;
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("oi-native-path-{}-{nonce}", std::process::id()));
    let work = root.join("werkmap");
    let outside = root.join("buiten");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(work.join("a.dwg"), b"synthetische tekening A").unwrap();
    std::fs::write(outside.join("b.dwg"), b"synthetische tekening B").unwrap();
    std::env::set_var("OPENAEC_BEHEERD", "1");
    std::env::set_var("OPENAEC_MAP", &work);
    std::env::set_var("APPDATA", &root);
    let (done, _finished) = mpsc::channel();
    let mut point = Point::from_coords(1.0, 2.0, 3.5);
    point.common.handle = Handle::from(1u64);
    let drawing = Drawing { entity: EntityType::Point(point), pause: Arc::new(Mutex::new(None)), done, messages: Arc::new(Mutex::new(Vec::new())) };
    let mut host = Host { tab: 103005, path: work.join("a.dwg"), drawing, interactive: None, errors: Vec::new() };
    bridge::attach(&mut host); // The earlier MCP check observed allowed A.
    host.path = outside.join("b.dwg"); // Native Save As keeps the same tab.
    let reply = |id: &str| {
        let path = api::result_dir().join(format!("{id}.json"));
        for _ in 0..500 {
            if path.exists() { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).expect("opdracht krijgt een antwoord")).unwrap()
    };
    assert!(OpenInfraCiviel.dispatch(&mut host, "CIV_POINTS_EXPORT ID=native-path-refused"));
    let refused = reply("native-path-refused");
    assert!(!outside.join("b_punten.csv").exists(), "export volgde het native buitenpad");
    assert_eq!(refused["ok"], false, "{refused}");
    host.path = work.join("a.dwg");
    assert!(OpenInfraCiviel.dispatch(&mut host, "CIV_POINTS_EXPORT ID=native-path-ok"));
    let accepted = reply("native-path-ok");
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert!(work.join("a_punten.csv").exists(), "toegestane export blijft werken");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_old_command_name_starts_the_same_command_as_the_english_name() {
    let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use ocs_plugin_api::host::codec::{Line, Vector3};
    let (done, _finished) = mpsc::channel();
    let entity = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(100.0, 0.0, 0.0)));
    let start = |line: &str| {
        let drawing = Drawing { entity: entity.clone(), pause: Arc::new(Mutex::new(None)), done: done.clone(), messages: Arc::new(Mutex::new(Vec::new())) };
        let mut host = Host { tab: 103006, path: PathBuf::from("/werkmap/a.dwg"), drawing, interactive: None, errors: Vec::new() };
        assert!(OpenInfraCiviel.dispatch(&mut host, line));
        assert!(host.errors.is_empty(), "{line}: {:?}", host.errors);
        host.interactive.take().unwrap_or_else(|| panic!("{line} startte geen opdracht")).prompt()
    };
    for name in ["CIV_LONG_PROFILE", "CIV_CROSS_SECTIONS"] {
        let english = start(name);
        let aliases: Vec<&str> = open_infra::commands::ALIASES.iter().filter(|(_, n)| *n == name).map(|(a, _)| *a).collect();
        assert!(!aliases.is_empty(), "{name} heeft geen oude naam");
        for alias in aliases {
            assert_eq!(start(alias), english, "{alias} ≠ {name}");
            assert_eq!(start(&alias.to_ascii_lowercase()), english, "{alias} in kleine letters");
        }
    }
}

#[test]
fn saved_ribbon_buttons_keep_their_ids_and_run_english_commands() {
    let tools: Vec<_> = CivielModule.ribbon_groups().iter().flat_map(|g| &g.tools).filter_map(|item| match item {
        RibbonItem::Tool(t) | RibbonItem::LargeTool(t) | RibbonItem::LabeledTool(t) => Some(t),
        _ => None,
    }).collect();
    let ids: std::collections::HashSet<_> = tools.iter().map(|t| t.id).collect();
    assert_eq!(ids.len(), tools.len(), "duplicate ribbon button id");
    for id in include_str!("../../tests/fixtures/ribbon-command-ids.txt").lines().filter(|id| id.starts_with("CIV_")) {
        if open_infra::commands::canonical(id) == "CIV_SEWER_IMPORT" && !open_infra::lang::dutch() { continue; }
        let tool = tools.iter().find(|t| t.id == id).unwrap_or_else(|| panic!("saved button {id} is missing"));
        let cmd = match &tool.event {
            ModuleEvent::Command(cmd) | ModuleEvent::PluginFileDialog { command: cmd, .. } => cmd,
            _ => panic!("{id}: expected a command or file dialog"),
        };
        assert_eq!(cmd.split_whitespace().next(), Some(open_infra::commands::canonical(id)), "{id}: ribbon must run its English command");
    }
}

#[test]
fn a_tool_job_never_waits_for_clicks() {
    let _one = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use ocs_plugin_api::host::codec::{Line, Vector3};
    let (done, finished) = mpsc::channel();
    let entity = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(100.0, 0.0, 0.0)));
    let drawing = Drawing { entity, pause: Arc::new(Mutex::new(None)), done, messages: Arc::new(Mutex::new(Vec::new())) };
    let mut host = Host { tab: 103010, path: PathBuf::from("/werkmap/a.dwg"), drawing, interactive: None, errors: Vec::new() };
    // From the ribbon, with one line selected, the command waits for clicks…
    assert!(OpenInfraCiviel.dispatch(&mut host, "CIV_FEATURE_LINE_POINT"));
    assert!(host.interactive.take().is_some(), "the ribbon command picks its points");
    // …the run tool refuses that input before it reaches the command.
    let err = OpenInfraCiviel.call_tool(&mut host, "run", r#"{"command":"CIV_FEATURE_LINE_POINT","args":{"line":"1"}}"#).unwrap_err();
    assert!(err.contains("'at' is required"), "{err}");
    assert!(host.interactive.is_none(), "a tool job started a click command");
    // With a point it is a job that answers through the real dispatch.
    let out: serde_json::Value = serde_json::from_str(&OpenInfraCiviel.call_tool(&mut host, "run", r#"{"command":"CIV_FEATURE_LINE_POINT","args":{"line":"1","at":[40,5]}}"#).unwrap()).unwrap();
    assert!(host.interactive.is_none(), "a tool job started a click command");
    let job = out["job"].as_str().unwrap_or_else(|| panic!("{out}")).to_string();
    let _ = finished.recv_timeout(Duration::from_secs(10));
    let mut state = serde_json::Value::Null;
    for _ in 0..500 {
        state = serde_json::from_str(&OpenInfraCiviel.call_tool(&mut host, "status", &serde_json::json!({"job": job}).to_string()).unwrap()).unwrap();
        if state["state"] != "running" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(state["state"] == "done" || state["state"] == "failed", "{state}");
    // Without arguments the ribbon command takes the selected line and asks
    // for the side; a tool job has an answer to give and never asks.
    assert!(OpenInfraCiviel.dispatch(&mut host, "CIV_SLOPE"));
    assert!(host.interactive.take().is_some(), "the ribbon command asks for the side");
    let out: serde_json::Value = serde_json::from_str(&OpenInfraCiviel.call_tool(&mut host, "run", r#"{"command":"CIV_SLOPE"}"#).unwrap()).unwrap();
    assert!(host.interactive.is_none(), "a tool job started a click command: {out}");
}

// Managed writing is implemented on Linux only; elsewhere managed mode refuses to write.
#[cfg(target_os = "linux")]
#[test]
fn in_managed_mode_scripts_replace_as_before_and_tool_jobs_write_fresh_files() {
    // Environment changes must not affect the other library tests.
    if std::env::var("OI_WRITES_TEST_CHILD").as_deref() != Ok("1") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "job_tests::in_managed_mode_scripts_replace_as_before_and_tool_jobs_write_fresh_files", "--nocapture"])
            .env("OI_WRITES_TEST_CHILD", "1")
            .status().unwrap();
        assert!(status.success(), "proef in afzonderlijk proces faalde: {status}");
        return;
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("oi-writes-{}-{nonce}", std::process::id()));
    let work = root.join("werkmap");
    std::fs::create_dir_all(&work).unwrap();
    let work = work.canonicalize().unwrap();
    std::fs::write(work.join("a.dwg"), b"synthetische tekening").unwrap();
    std::env::set_var("OPENAEC_BEHEERD", "1");
    std::env::set_var("OPENAEC_MAP", &work);
    std::env::set_var("APPDATA", &root);
    let (done, _finished) = mpsc::channel();
    let mut point = Point::from_coords(1.0, 2.0, 3.5);
    point.common.handle = Handle::from(1u64);
    let drawing = Drawing { entity: EntityType::Point(point), pause: Arc::new(Mutex::new(None)), done, messages: Arc::new(Mutex::new(Vec::new())) };
    let mut host = Host { tab: 103011, path: work.join("a.dwg"), drawing, interactive: None, errors: Vec::new() };
    let script = |host: &mut Host, id: &str| {
        let csv = work.join("script.csv");
        assert!(OpenInfraCiviel.dispatch(host, &format!("CIV_POINTS_EXPORT PAD={} ID={id}", csv.display())));
        let path = api::result_dir().join(format!("{id}.json"));
        for _ in 0..500 {
            if path.exists() { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        let answer: serde_json::Value = serde_json::from_slice(&std::fs::read(path).expect("script krijgt een antwoord")).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
    };
    let tool = |host: &mut Host| -> serde_json::Value {
        let out: serde_json::Value = serde_json::from_str(&OpenInfraCiviel.call_tool(host, "run", r#"{"command":"CIV_POINTS_EXPORT","args":{"path":"tool.csv"}}"#).unwrap()).unwrap();
        let job = out["job"].as_str().unwrap_or_else(|| panic!("{out}")).to_string();
        let mut state = serde_json::Value::Null;
        for _ in 0..500 {
            state = serde_json::from_str(&OpenInfraCiviel.call_tool(host, "status", &serde_json::json!({"job": job}).to_string()).unwrap()).unwrap();
            if state["state"] != "running" { break; }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state["state"], "done", "{state}");
        // A job answers in memory, never in a file.
        assert!(!api::result_dir().join(format!("{job}.json")).exists());
        state
    };
    // A script (the Python tools) exports twice to one path: the second
    // export replaces the first, as it always did.
    script(&mut host, "writes-1");
    std::fs::write(work.join("script.csv"), "oud").unwrap();
    script(&mut host, "writes-2");
    assert_ne!(std::fs::read_to_string(work.join("script.csv")).unwrap(), "oud", "het tweede script verving het bestand niet");
    assert!(!work.join("script-2.csv").exists());
    // A job of the AI tools never replaces: the second gets a free name, and
    // its answer names it.
    let first = tool(&mut host);
    assert_eq!(first["data"]["bestand"], work.join("tool.csv").to_string_lossy().as_ref(), "{first}");
    std::fs::write(work.join("tool.csv"), "van een ander").unwrap();
    let second = tool(&mut host);
    assert_eq!(second["data"]["bestand"], work.join("tool-2.csv").to_string_lossy().as_ref(), "{second}");
    assert_eq!(std::fs::read_to_string(work.join("tool.csv")).unwrap(), "van een ander");
    // A typed command after the jobs writes as typed commands do.
    script(&mut host, "writes-3");
    assert!(!work.join("script-2.csv").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_import_dialog_preselects_replace_only_for_a_likely_revision_and_only_the_ribbon_asks() {
    use ocs_plugin_api::dialog::{DialogControl, DialogValue};
    use std::collections::HashMap;
    let candidate = |handle: &str, name: &str, alike| landxml::Candidate { handle: handle.into(), label: format!("'{name}' (r.xml, {handle})"), alike, above: true };
    let dialog = |candidates| ImportDialog { tab: 7, file: "/werk/r1.xml".into(), opt: civiel::CivielOptions::default(), design: Vec::new(), candidates };
    let preselected = |d: &ImportDialog| {
        let def = d.modal_dialog().expect("a dialog");
        def.rows.iter().flat_map(|r| &r.controls).find_map(|c| match c {
            DialogControl::Choice { options, default_index, .. } => Some((options.len(), options[*default_index].clone())),
            _ => None,
        }).expect("a choice")
    };
    // Default order, then replaces / above / under per overlapped delivery.
    let (n, chosen) = preselected(&dialog(vec![candidate("86", "Model", false), candidate("8A", "Inmeting R0", true)]));
    assert_eq!(n, 7);
    assert!(chosen.contains("Inmeting R0") && (chosen.starts_with("Vervangt") || chosen.starts_with("Replaces")), "{chosen}");
    let (_, chosen) = preselected(&dialog(vec![candidate("86", "Model", false)]));
    assert!(chosen.starts_with("Standaardvolgorde") || chosen.starts_with("Default order"), "{chosen}");
    // The answer the designer picks is the import's choice.
    let mut d = dialog(vec![candidate("86", "Model", false)]);
    let values = HashMap::from([("plaats".to_string(), DialogValue::Choice { index: 3, text: String::new() })]);
    assert!(matches!(d.on_dialog_response(DialogResponse::Submitted(values)), CommandStep::Dispatch(_)));
    let submitted = SUBMITTED_IMPORT.lock().unwrap().take().expect("an answer");
    assert_eq!(submitted.3, civiel::levering::Choice::Below("86".into()));
    // Only the ribbon's file pick marks that it may ask: a script sends
    // the same line without it, and never gets the dialog.
    let groups = CivielModule.ribbon_groups();
    let tool = groups.iter().flat_map(|g| &g.tools).find_map(|item| match item {
        RibbonItem::Tool(t) | RibbonItem::LargeTool(t) | RibbonItem::LabeledTool(t) if t.id == "CIV_LANDXML" => Some(t),
        _ => None,
    }).expect("the LandXML button");
    assert!(matches!(&tool.event, ModuleEvent::PluginFileDialog { command, .. } if command == "CIV_LANDXML VRAAG=JA"));
}
