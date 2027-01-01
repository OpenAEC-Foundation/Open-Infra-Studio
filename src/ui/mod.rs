mod app;
mod browse;
mod compare;
mod files;
mod jobs;
mod library;
mod infra;
mod map;
mod planning;
mod property;

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;

use eframe::egui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Localisation,
    Location,
    Raster,
    Wfs,
    Osm,
    Pdok,
    Nlcs,
    Ahn,
    Controle,
    Hoeveelheden,
    Servers,
    Coords,
    Library,
    Files,
    Services,
    Planning,
    Civiel,
    Compare,
    Property,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Product {
    Gis,
    Civiel,
}

static PRODUCT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_product(p: Product) {
    PRODUCT.store(p as u8, std::sync::atomic::Ordering::Relaxed);
}

pub fn product() -> Product {
    if PRODUCT.load(std::sync::atomic::Ordering::Relaxed) == Product::Civiel as u8 { Product::Civiel } else { Product::Gis }
}

pub enum UiMsg {
    RegionalServices(crate::localisation::Region),
    InfraLibrary,
    Show(Tab),
    Picked { point: [f64; 2], source_crs: String },
    DrawingClosed(u64),
    Klic(Option<std::path::PathBuf>),
    File(std::path::PathBuf, Option<String>),
    Run(Tab),
    Compare { path: std::path::PathBuf, draw: bool },
    Property { property: Option<String>, group: Option<String>, only_selected: bool },
    AskPointCloud { site: crate::gis::site::Site, initial: crate::gis::pointcloud::Options, cloud: crate::gis::pointcloud::Options, plan: crate::gis::pointcloud::Plan },
}

pub type Fallback = Box<dyn FnOnce() + Send>;

struct Message {
    target: Option<crate::bridge::Target>,
    site: Option<crate::gis::site::Site>,
    action: UiMsg,
    fallback: Option<Fallback>,
}

impl Message {
    fn capture(action: UiMsg) -> Self {
        let (target, site) = crate::bridge::workbench_document();
        Self { target, site, action, fallback: None }
    }
}

struct Handle {
    tx: Option<Sender<Message>>,
    ctx: Option<egui::Context>,
}

static HANDLE: Mutex<Handle> = Mutex::new(Handle { tx: None, ctx: None });

pub fn send(msg: UiMsg) -> bool {
    let msg = Message::capture(msg);
    let handle = HANDLE.lock().unwrap();
    let sent = handle.tx.as_ref().is_some_and(|tx| tx.send(msg).is_ok());
    if sent {
        request_repaint(&handle);
    }
    sent
}

pub(crate) fn repaint() {
    request_repaint(&HANDLE.lock().unwrap());
}

fn request_repaint(handle: &Handle) {
    if let Some(ctx) = &handle.ctx {
        ctx.request_repaint();
    }
}

pub(crate) fn allow_debugger() {
    #[cfg(all(target_os = "linux", any(feature = "ui-test", debug_assertions)))]
    if crate::gis::servers::config_dir().join("bridge-trace").exists() {
        extern "C" {
            fn prctl(option: i32, arg2: u64, arg3: u64, arg4: u64, arg5: u64) -> i32;
        }
        const PR_SET_PTRACER: i32 = 0x5961_6d61;
        unsafe {
            prctl(PR_SET_PTRACER, u64::MAX, 0, 0, 0);
        }
    }
}

pub fn open(tab: Tab) -> Result<(), String> {
    deliver(Message::capture(UiMsg::Show(tab))).map_err(|(e, _)| e)
}

pub fn available() -> bool {
    HANDLE.lock().unwrap().tx.is_some() || !cfg!(target_os = "macos")
}

pub fn ask(msg: UiMsg, fallback: Fallback) -> Result<(), Fallback> {
    let mut message = Message::capture(msg);
    message.fallback = Some(fallback);
    deliver(message).map_err(|(_, fallback)| fallback.expect("a question has a fallback"))
}

fn deliver(mut message: Message) -> Result<(), (String, Option<Fallback>)> {
    let mut handle = HANDLE.lock().unwrap();
    if let Some(tx) = &handle.tx {
        return match tx.send(message) {
            Ok(()) => {
                request_repaint(&handle);
                Ok(())
            }
            Err(mut e) => Err((crate::lang::tr("de GIS-workbench is gestopt", "the GIS workbench has stopped").into(), e.0.fallback.take())),
        };
    }
    if cfg!(target_os = "macos") {
        return Err((crate::lang::tr("het venster is op macOS niet beschikbaar; gebruik de opdrachten", "the panel is not available on macOS; use the commands").into(), message.fallback.take()));
    }
    let (tx, rx) = channel();
    allow_debugger();
    if let Err(e) = std::thread::Builder::new().name("open-infra-ui".into()).spawn(move || run_workbench(rx)) {
        return Err((e.to_string(), message.fallback.take()));
    }
    tx.send(message).expect("new workbench channel");
    handle.tx = Some(tx);
    Ok(())
}

#[derive(Default)]
struct Workbench {
    drawings: HashMap<Option<u64>, app::App>,
    civiel_offsets: Option<String>,
}

impl Workbench {
    fn with_document(
        &mut self,
        target: Option<crate::bridge::Target>,
        site: Option<crate::gis::site::Site>,
        run: impl FnOnce(&mut app::App, &mut Option<String>),
    ) {
        let tab = target.as_ref().map(|target| target.tab_id);
        crate::gis::crs::Placement::for_interactive_step(|| crate::bridge::with_workbench_document(target, site, || {
            let app = self.drawings.entry(tab).or_insert_with(app::App::new);
            run(app, &mut self.civiel_offsets);
        }));
    }

    fn with_document_ui(
        &mut self,
        ui: &mut egui::Ui,
        draw: impl FnOnce(&mut app::App, &mut egui::Ui, &mut Option<String>),
    ) {
        let (target, site) = crate::bridge::workbench_document();
        self.with_document(target, site.clone(), |app, civiel_offsets| {
            app.sync_site(site);
            ui.push_id(app.widget_scope, |ui| draw(app, ui, civiel_offsets));
        });
    }

    fn handle_message(&mut self, msg: Message) -> bool {
        if let UiMsg::DrawingClosed(tab_id) = msg.action {
            self.drawings.remove(&Some(tab_id));
            return false;
        }
        if msg.target.as_ref().is_some_and(|target| !crate::bridge::workbench_target_is_open(target)) {
            return false;
        }

        let (active, saved_site) = crate::bridge::workbench_document();
        let focus = match (&msg.target, &active) {
            (Some(target), Some(active)) => std::sync::Arc::ptr_eq(&target.sender, &active.sender),
            (None, None) => true,
            _ => false,
        };
        let site = if focus { saved_site } else { msg.site };
        self.with_document(msg.target, site.clone(), |app, _| {
            if focus {
                app.sync_site(site);
            }
            app.handle_message(msg.action);
        });
        focus
    }
}

const WORKBENCH: [f32; 2] = [1280.0, 1000.0];
const WORKBENCH_AT_LEAST: [f32; 2] = [760.0, 400.0];

fn run_workbench(rx: Receiver<Message>) {
    let mut workbench = Workbench::default();
    while let Ok(msg) = rx.recv() {
        let mut question = None;
        if msg.fallback.is_some() {
            question = Some(msg);
        } else if !workbench.handle_message(msg) {
            continue;
        }

        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(if product() == Product::Civiel { crate::lang::tr("Open Infra — Civiel", "Open Infra — Civil design") } else { "Open Infra — GIS-workbench" })
                .with_app_id(if product() == Product::Civiel { "open-infra-civiel" } else { "open-infra-gis" })
                .with_inner_size(WORKBENCH)
                .with_min_inner_size(WORKBENCH_AT_LEAST)
                .with_icon(std::sync::Arc::new(app_icon())),
            run_and_return: true,
            event_loop_builder: Some(Box::new(|builder| {
                #[cfg(all(unix, not(target_os = "macos")))]
                winit::platform::x11::EventLoopBuilderExtX11::with_any_thread(builder, true);
                #[cfg(windows)]
                winit::platform::windows::EventLoopBuilderExtWindows::with_any_thread(builder, true);
                #[cfg(target_os = "macos")]
                winit::platform::macos::EventLoopBuilderExtMacOS::with_default_menu(builder, false);
                let _ = builder;
            })),
            ..Default::default()
        };
        let result = eframe::run_native(
            "Open Infra GIS",
            options,
            Box::new(|cc| {
                app::App::configure_window(&cc.egui_ctx);
                HANDLE.lock().unwrap().ctx = Some(cc.egui_ctx.clone());
                Ok(Box::new(Window {
                    workbench: &mut workbench, rx: &rx, question: &mut question, is_small: false, opening: true,
                    #[cfg(windows)]
                    display: None,
                    #[cfg(windows)]
                    resize_from: None,
                }))
            }),
        );
        HANDLE.lock().unwrap().ctx = None;
        for app in workbench.drawings.values_mut() {
            app.reset_window();
        }
        if result.is_err() {
            crate::bridge::error(crate::lang::tr(
                "Het venster van Open Infra kan niet starten. Werk het grafische stuurprogramma bij of probeer het op de lokale computer zonder extern bureaublad.",
                "Open Infra could not open its window. Update the graphics driver or try the local computer without remote desktop.",
            ));
        }
        if let Some(fallback) = question.and_then(|q| q.fallback) {
            fallback();
        }
    }
}

struct Window<'a> {
    workbench: &'a mut Workbench,
    rx: &'a Receiver<Message>,
    question: &'a mut Option<Message>,
    is_small: bool,
    opening: bool,
    #[cfg(windows)]
    display: Option<(Option<f32>, Option<egui::Vec2>)>,
    #[cfg(windows)]
    resize_from: Option<egui::Vec2>,
}

#[cfg(windows)]
fn place_window(frame: &eframe::Frame, activate: bool) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, IsIconic, IsZoomed, SetForegroundWindow, SetWindowPos, ShowWindow,
        HWND_NOTOPMOST, HWND_TOPMOST, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::Win32(window) = handle.as_raw() else { return };
    let hwnd = window.hwnd.get() as _;
    let mut bounds = RECT::default();
    let mut monitor = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        if activate {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd) == 0 {
                for level in [HWND_TOPMOST, HWND_NOTOPMOST] {
                    SetWindowPos(hwnd, level, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                }
            }
        }
        if IsIconic(hwnd) != 0 || IsZoomed(hwnd) != 0 || GetWindowRect(hwnd, &mut bounds) == 0
            || GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0 {
            return;
        }
        let work = monitor.rcWork;
        let width = (bounds.right - bounds.left).min(work.right - work.left);
        let height = (bounds.bottom - bounds.top).min(work.bottom - work.top);
        let x = bounds.left.clamp(work.left, work.right - width);
        let y = bounds.top.clamp(work.top, work.bottom - height);
        if (x, y, x + width, y + height) != (bounds.left, bounds.top, bounds.right, bounds.bottom) {
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
}

impl eframe::App for Window<'_> {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        crate::bridge::read_what_changed();
        let opening = self.question.take();
        for mut msg in opening.into_iter().chain(self.rx.try_iter()) {
            msg.fallback = None;
            if self.workbench.handle_message(msg) {
                self.opening = true;
            }
        }
        let activate = self.opening && ctx.cumulative_frame_nr() > 0;
        #[cfg(windows)]
        {
            let display = ctx.input(|i| (i.viewport().native_pixels_per_point, i.viewport().monitor_size));
            let resized = self.resize_from.is_some_and(|size| size != ctx.viewport_rect().size());
            if resized {
                self.resize_from = None;
            }
            if self.display.replace(display) != Some(display) || activate || resized {
                place_window(_frame, activate);
            }
        }
        #[cfg(not(windows))]
        if activate {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if activate {
            self.opening = false;
        } else if self.opening {
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let mut is_small = false;
        self.workbench.with_document_ui(ui, |app, ui, offsets| {
            is_small = app.is_small();
            app.ui(ui, offsets);
        });
        if std::mem::replace(&mut self.is_small, is_small) != is_small {
            let (size, at_least) = if is_small { (property::SIZE, property::AT_LEAST) } else { (WORKBENCH, WORKBENCH_AT_LEAST) };
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::MinInnerSize(at_least.into()));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(size.into()));
            #[cfg(windows)]
            {
                self.resize_from = Some(ui.ctx().viewport_rect().size());
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn run_macos_plugin(socket: String) -> Result<(), String> {
    let (tx, rx) = channel();
    HANDLE.lock().unwrap().tx = Some(tx);
    std::thread::Builder::new()
        .name("open-infra-ipc".into())
        .spawn(move || {
            let result = std::panic::catch_unwind(|| {
                ocs_plugin_api::runner::run_with_plugin(
                    &socket,
                    ocs_plugin_api::API_VERSION,
                    Box::new(crate::OpenInfra),
                )
            });
            std::process::exit(match result {
                Ok(Ok(())) => 0,
                Ok(Err(e)) => {
                    eprintln!("[plugin] {e}");
                    1
                }
                Err(_) => 2,
            });
        })
        .map_err(|e| e.to_string())?;
    run_workbench(rx);
    Ok(())
}

fn app_icon() -> egui::IconData {
    let png: &[u8] = if product() == Product::Civiel { include_bytes!("../../assets/app-icon-civiel.png") } else { include_bytes!("../../assets/app-icon-gis.png") };
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

#[cfg(test)]
mod widget_scope_tests {
    use super::*;
    use crate::bridge::{self, Target};
    use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender};
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    use std::sync::Arc;

    struct NoHost;

    impl PluginRequestSender for NoHost {
        fn request(&self, _: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
            panic!("a widget-state test must not contact CAD");
        }
    }

    fn frame(
        ctx: &egui::Context,
        workbench: &mut Workbench,
        tab_id: u64,
        text: &mut String,
        input: egui::RawInput,
    ) -> (egui::Id, egui::Response) {
        let target = Target {
            sender: Arc::new(NoHost),
            tab_id,
            unit_factor: 1.0,
            doc_path: None,
            writes: Default::default(),
        };
        let mut widgets = None;
        ctx.run_ui(input, |ui| {
            bridge::with_workbench_document(Some(target.clone()), None, || {
                workbench.with_document_ui(ui, |_, ui, _| {
                    let id = ui.text_edit_singleline(text).id;
                    widgets = Some((id, ui.button("→")));
                });
            });
        }).drop_without_applying_deltas();
        widgets.unwrap()
    }

    #[test]
    fn undo_after_switching_drawings_does_not_use_the_previous_draft() {
        let ctx = egui::Context::default();
        let mut workbench = Workbench::default();
        let mut a = "Edited A".to_owned();
        let (id_a, _) = frame(&ctx, &mut workbench, 1, &mut a, egui::RawInput::default());
        let mut state = egui::TextEdit::load_state(&ctx, id_a).unwrap();
        let mut undoer = state.undoer();
        undoer.add_undo(&(egui::text::CCursorRange::default(), "Concept A".into()));
        state.set_undoer(undoer);
        egui::TextEdit::store_state(&ctx, id_a, state);

        let mut b = "Concept B".to_owned();
        let (id_b, _) = frame(&ctx, &mut workbench, 2, &mut b, egui::RawInput::default());
        ctx.memory_mut(|memory| memory.request_focus(id_b));
        let modifiers = egui::Modifiers::COMMAND;
        let key = egui::Event::Key {
            key: egui::Key::Z, physical_key: Some(egui::Key::Z),
            pressed: true, repeat: false, modifiers,
        };
        let input = egui::RawInput { events: vec![key], ..Default::default() };
        frame(&ctx, &mut workbench, 2, &mut b, input);
        assert_eq!(b, "Concept B");
    }

    #[test]
    fn releasing_a_pressed_button_after_a_drawing_switch_does_not_click() {
        let ctx = egui::Context::default();
        let mut workbench = Workbench::default();
        let mut text = String::new();
        let (_, action) = frame(&ctx, &mut workbench, 1, &mut text, egui::RawInput::default());
        let pos = action.rect.center();
        let pointer = |pressed| egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        assert!(!frame(&ctx, &mut workbench, 1, &mut text, pointer(true)).1.clicked());
        assert!(!frame(&ctx, &mut workbench, 2, &mut text, pointer(false)).1.clicked());
        assert!(frame(&ctx, &mut workbench, 2, &mut text, pointer(true)).1.is_pointer_button_down_on());
        assert!(frame(&ctx, &mut workbench, 2, &mut text, pointer(false)).1.clicked());
    }
}
