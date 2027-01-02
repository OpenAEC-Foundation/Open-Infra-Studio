use super::*;
use std::any::Any;
use std::sync::{mpsc, Arc};
use std::time::Duration;
use ocs_plugin_api::host::{
    codec::{Document, EntityType, Handle}, DocumentReader, ExtendedDataRecord,
    HostNotification, PluginRequestError, PluginRequestSender,
};
use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};

#[derive(Default)]
struct IdleHost {
    command: Option<Box<dyn InteractiveCommand>>,
    drawing: Option<usize>,
    insunits: Option<i16>,
    notification: Option<HostNotification>,
}

struct EmptyDrawing;
impl PluginRequestSender for EmptyDrawing {
    fn request(&self, req: Q) -> Result<A, PluginRequestError> {
        match req {
            Q::GetSystemVariable { name } if name == "CTAB" => Ok(A::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Text("Model".into())))),
            Q::OpenDocumentViewV4 { .. } => Err(PluginRequestError("geen GEODATA beschikbaar".into())),
            Q::CloseDocumentViewV4 { .. } | Q::PushInfo(_) => Ok(A::Ok),
            other => Err(PluginRequestError(format!("onverwacht verzoek: {other:?}"))),
        }
    }
}

impl HostApi for IdleHost {
    fn tab_index(&self) -> usize { self.drawing.unwrap_or(120003) }
    fn plugin_request_sender(&self) -> Option<Box<dyn PluginRequestSender>> {
        self.drawing.map(|_| Box::new(EmptyDrawing) as Box<dyn PluginRequestSender>)
    }
    fn try_recv_notification(&mut self) -> Option<(Option<u64>, HostNotification)> {
        self.notification.take().map(|notification| (None, notification))
    }
    fn document(&self) -> &Document { panic!("geen directe documenttoegang") }
    fn document_mut(&mut self) -> &mut Document { panic!("geen directe documenttoegang") }
    fn document_reader(&self) -> Box<dyn DocumentReader + '_> { panic!("geen directe documenttoegang") }
    fn add_entity(&mut self, _: EntityType) -> Handle { panic!("geen geometrie in deze proef") }
    fn bump_geometry(&mut self) { panic!("geen geometrie in deze proef") }
    fn read_record(&self, _: Handle, _: &str) -> Option<&ExtendedDataRecord> { None }
    fn write_record(&mut self, _: Handle, _: ExtendedDataRecord) -> bool { false }
    fn remove_record(&mut self, _: Handle, _: &str) -> bool { false }
    fn push_undo(&mut self, _: &str) { panic!("geen geometrie in deze proef") }
    fn set_dirty(&mut self) { panic!("geen geometrie in deze proef") }
    fn push_info(&mut self, _: &str) {}
    fn push_output(&mut self, _: &str) {}
    fn push_error(&mut self, msg: &str) { panic!("{msg}") }
    fn system_variable(&self, name: &str) -> Option<ocs_plugin_api::host::HostSettingValue> {
        (name == "INSUNITS").then(|| self.insunits.map(|n| ocs_plugin_api::host::HostSettingValue::Number(f64::from(n)))).flatten()
    }
    fn start_interactive(&mut self, command: Box<dyn InteractiveCommand>) { self.command = Some(command); }
    fn plugin_state_any(&self, _: &str) -> Option<&(dyn Any + Send + Sync)> { None }
    fn plugin_state_any_mut(&mut self, _: &str) -> Option<&mut (dyn Any + Send + Sync)> { None }
    fn ensure_plugin_state_any(&mut self, _: &'static str, _: &mut dyn FnMut() -> Box<dyn Any + Send + Sync>) -> Option<&mut (dyn Any + Send + Sync)> { None }
}

#[test]
fn live_units_take_precedence_over_the_tab_cache() {
    let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct NoWrites;
    impl PluginRequestSender for NoWrites {
        fn request(&self, req: Q) -> Result<A, PluginRequestError> {
            panic!("the units wrote to the drawing: {req:?}")
        }
    }
    let target = bridge::Target { sender: Arc::new(NoWrites), tab_id: 120025, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, None, None, || {
        let mut host = IdleHost { insunits: Some(4), ..Default::default() };
        assert_eq!(bridge::units_told(&mut host, 120025), Some(1000.0));
        host.insunits = Some(6);
        assert_eq!(bridge::units_told(&mut host, 120025), Some(1.0), "attach mag de oude factor niet terugzetten");
    });
}

#[test]
fn command_after_open_binds_to_the_replacement_drawing() {
    let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    const TAB_ID: u64 = 147001;

    let original = bridge::workbench_test_target(TAB_ID, Box::new(EmptyDrawing));
    let mut host = IdleHost {
        drawing: Some(TAB_ID as usize),
        insunits: Some(6),
        notification: Some(HostNotification::DocumentOpened { tab_id: TAB_ID }),
        ..Default::default()
    };
    bridge::attach(&mut host);
    let current = bridge::target().unwrap();
    let mut plugin = OpenInfra;
    while let Some((id, notification)) = host.try_recv_notification() {
        plugin.on_notification(id, notification);
    }

    assert!(current.sender.request(Q::PushInfo("current drawing".into())).is_ok());
    assert!(original.sender.request(Q::PushInfo("replaced drawing".into())).is_err());

    plugin.on_notification(None, HostNotification::DocumentTabClosed { tab_id: TAB_ID });
    assert!(current.sender.request(Q::PushInfo("closed drawing".into())).is_err());
}

#[test]
fn geodata_adoption_keeps_the_first_commands_reply_id() {
    let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct NoGeodata(mpsc::Sender<()>);
    impl PluginRequestSender for NoGeodata {
        fn request(&self, req: Q) -> Result<A, PluginRequestError> {
            match req {
                Q::OpenDocumentViewV4 { .. } => Err(PluginRequestError("geen GEODATA beschikbaar".into())),
                Q::CloseDocumentViewV4 { .. } => { self.0.send(()).unwrap(); Ok(A::Ok) }
                other => panic!("onverwacht verzoek: {other:?}"),
            }
        }
    }
    let (done, finished) = mpsc::channel();
    let target = bridge::Target { sender: Arc::new(NoGeodata(done)), tab_id: 120003, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, None, None, || {
        bridge::expect_reply(Some(crate::civiel::api::Reply::Script("eerste".into())));
        assert!(bridge::geodata_site(1.0).is_none());
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let reply = bridge::take_reply_id();
    assert_eq!(reply, Some(crate::civiel::api::Reply::Script("eerste".into())), "alleen de gevraagde opdracht mag haar antwoord-ID innemen");
}

#[test]
fn an_area_started_in_a_keeps_its_site_after_callbacks_resume_with_b_active() {
    let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    struct Writer { tab_id: u64, sites: Arc<std::sync::Mutex<Vec<Site>>>, asked: Arc<std::sync::Mutex<Vec<u64>>>, done: mpsc::Sender<()> }
    impl PluginRequestSender for Writer {
        fn request(&self, req: Q) -> Result<A, PluginRequestError> {
            Ok(match req {
                Q::UpdateXRecord { name, entries, .. } => {
                    assert_eq!(name, "SITE");
                    for entry in entries {
                        if let ocs_plugin_api::host::XRecordValue::String(value) = entry.value {
                            self.sites.lock().unwrap().push(serde_json::from_str(&value).unwrap());
                        }
                    }
                    A::XRecordUpdateResult(Ok(Handle::from(1u64)))
                }
                Q::ListXRecords { .. } => A::XRecordNames(Ok(Vec::new())),
                Q::ReadXRecord { .. } => A::XRecordEntries(Ok(Vec::new())),
                Q::QueryEntities { .. } => {
                    self.asked.lock().unwrap().push(self.tab_id);
                    A::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: Vec::new(), count: 0, next_offset: None }))
                }
                Q::ReadXRecords { reads } => A::ReadXRecordsResult(Ok(reads.iter().map(|r| Err(format!("XRecord {:?} does not exist", r.name))).collect())),
                Q::OpenDocumentViewV4 { .. } | Q::DocumentSnapshot => A::Error("no drawing in the test host".into()),
                Q::CloseDocumentViewV4 { .. } => A::Ok,
                Q::PushInfo(_) => { self.done.send(()).unwrap(); A::Ok }
                Q::BeginUndoGroup { .. } | Q::EndUndoGroup => A::Ok,
                Q::RunCommand { .. } => A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() })),
                Q::SetGeoLocation { .. } => A::GeoLocationSet(Ok(Handle::from(2u64))),
                Q::RemoveGeoLocation => A::GeoLocationRemoved(Ok(false)),
                Q::GetSystemVariable { name } if name == "CTAB" => A::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Text("Model".into()))),
                Q::GetSystemVariable { name } if name == "INSUNITS" => A::SystemVariable(Some(ocs_plugin_api::host::HostSettingValue::Number(6.0))),
                other => panic!("onverwacht verzoek: {other:?}"),
            })
        }
    }
    let (done, finished) = mpsc::channel();
    let first = Arc::new(std::sync::Mutex::new(Vec::new()));
    let second = Arc::new(std::sync::Mutex::new(Vec::new()));
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let drawing = |tab_id, sites| bridge::Target { sender: Arc::new(Writer { tab_id, sites, asked: asked.clone(), done: done.clone() }), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let mut site = Site::default();
    site.label = "Project A".into();
    let mut host = IdleHost::default();
    bridge::with_command_context(drawing(120010, first.clone()), Some(site.clone()), None, || {
        bridge::start_interactive(&mut host, Box::new(AreaCmd { first: None, site, unit_factor: 1.0 }));
    });
    let mut command = host.command.take().unwrap();
    assert!(matches!(command.on_point([0.0, 0.0, 0.0]), CommandStep::NeedPoint));
    bridge::with_command_context(drawing(120011, second.clone()), None, None, || {
        assert!(matches!(command.on_point([100.0, 50.0, 0.0]), CommandStep::Done));
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(bridge::target().unwrap().tab_id, 120011, "callback herstelt de context van B");
    });
    let written = first.lock().unwrap();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].label, "Project A");
    assert_eq!(written[0].width, 100.0);
    assert_eq!(written[0].height, 50.0);
    assert!(second.lock().unwrap().is_empty(), "A's gebied kwam in B");
    assert_eq!(*asked.lock().unwrap(), [120010], "whether the drawing is still empty was asked of another drawing than A");
}

#[test]
fn an_old_command_name_starts_the_same_command_as_the_english_name() {
    let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let start = |line: &str| {
        let mut host = IdleHost { drawing: Some(120020), ..IdleHost::default() };
        assert!(OpenInfra.dispatch(&mut host, line));
        host.command.take().unwrap_or_else(|| panic!("{line} startte geen opdracht")).prompt()
    };
    for name in ["GIS_AREA", "GIS_POINT_INFO"] {
        let english = start(name);
        let aliases: Vec<&str> = commands::ALIASES.iter().filter(|(_, n)| *n == name).map(|(a, _)| *a).collect();
        assert!(!aliases.is_empty(), "{name} heeft geen oude naam");
        for alias in aliases {
            assert_eq!(start(alias), english, "{alias} ≠ {name}");
        }
    }
    assert_ne!(start("GIS_AREA"), start("GIS_POINT_INFO"), "twee opdrachten, twee vragen");
}

#[test]
fn saved_ribbon_buttons_keep_their_ids_and_run_english_commands() {
    let tools: Vec<_> = GisModule.ribbon_groups().iter().flat_map(|g| &g.tools).filter_map(|item| match item {
        RibbonItem::Tool(t) | RibbonItem::LargeTool(t) | RibbonItem::LabeledTool(t) => Some(t),
        _ => None,
    }).collect();
    let ids: std::collections::HashSet<_> = tools.iter().map(|t| t.id).collect();
    assert_eq!(ids.len(), tools.len(), "duplicate ribbon button id");
    for id in include_str!("../tests/fixtures/ribbon-command-ids.txt").lines().filter(|id| id.starts_with("GIS_")) {
        if id == "GIS_US_SERVICES" && localisation::current() != localisation::Region::UnitedStates { continue; }
        let tool = tools.iter().find(|t| t.id == id).unwrap_or_else(|| panic!("saved button {id} is missing"));
        let cmd = match &tool.event {
            ModuleEvent::Command(cmd) | ModuleEvent::PluginFileDialog { command: cmd, .. } => cmd,
            _ => panic!("{id}: expected a command or file dialog"),
        };
        assert_eq!(cmd.split_whitespace().next(), Some(commands::canonical(id)), "{id}: ribbon must run its English command");
    }
}
