mod chosen;
mod home;
mod review;
pub(crate) mod view;
mod work;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use ocs_plugin_api::dialog::{DialogValue, PanelDef, TextStyle};
use ocs_plugin_api::host::{HostApi, HostNotification, PluginRequestSender};
use ocs_plugin_api::ipc::protocol::PluginRequest;

use crate::gis::routes;
use crate::lang::tr;
use crate::sources::store;
use crate::things::change::Question;
use crate::things::kinds::with_unit;
use crate::things::record::Layer;

pub const ID: &str = "openaec.open-infra.sources";
const CLASS: &str = "class:";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    #[default]
    Home,
    Here,
    Thing,
    Asked,
    Views,
}

#[derive(Default)]
pub struct Panel {
    part: Part,
    questions: Vec<Question>,
    chosen: Option<chosen::Chosen>,
    row: usize,
    typed: String,
    term: usize,
    whole_history: bool,
    all_left_out: bool,
    show_unknown: bool,
    review: Option<review::Review>,
    busy: Option<String>,
    cancel: Arc<AtomicBool>,
    message: Option<(TextStyle, String)>,
    mine: Vec<store::Kept>,
    picked: usize,
    present: Vec<crate::things::present::Present>,
    present_picked: usize,
    area: usize,
    find: String,
    subject: usize,
    covering: usize,
    keys_typed: std::collections::BTreeMap<String, String>,
    view_known: bool,
    site: Option<[f64; 4]>,
    counted: Option<(TextStyle, String)>,
    detail: Option<crate::sources::detail::Detail>,
    seen: Option<home::Seen>,
    legend: bool,
    classes: std::collections::BTreeMap<&'static str, bool>,
    colour: usize,
    resolution: String,
    asking: Option<home::Asking>,
    outcome: Vec<(TextStyle, String)>,
    writing: bool,
    drawing: Option<crate::bridge::OpenedDrawing>,
}

static PANEL: LazyLock<Mutex<Panel>> = LazyLock::new(|| Mutex::new(Panel::default()));
static SENDER: Mutex<Option<Box<dyn PluginRequestSender>>> = Mutex::new(None);

fn publish(def: PanelDef, host: Option<&mut dyn HostApi>) {
    match host {
        Some(host) => {
            host.register_panel(def);
        }
        None => {
            if let Some(sender) = SENDER.lock().unwrap().as_ref() {
                let _ = sender.post(PluginRequest::RegisterPanel(def));
            }
        }
    }
}

pub fn made(host: Option<&mut dyn HostApi>, style: TextStyle, text: String) {
    if !SHOWN.load(Ordering::SeqCst) {
        return;
    }
    {
        let mut panel = PANEL.lock().unwrap();
        panel.part = Part::Views;
        panel.message = Some((style, text));
    }
    redraw(host);
}

pub fn asks() {
    if crate::settings::things() {
        PANEL.lock().unwrap().message.take_if(|(style, _)| *style == TextStyle::Success);
        redraw(None);
    }
}

fn redraw(host: Option<&mut dyn HostApi>) {
    let def = view::def(&PANEL.lock().unwrap());
    publish(def, host);
}

pub fn load(host: &mut dyn HostApi) {
    if !crate::settings::things() {
        return;
    }
    *SENDER.lock().unwrap() = host.plugin_request_sender();
    PANEL.lock().unwrap().mine = store::list();
    redraw(Some(host));
}

pub fn own_sources_changed() {
    if !crate::settings::things() {
        return;
    }
    let mine = store::list();
    {
        let mut panel = PANEL.lock().unwrap();
        let picked = home::chosen(&panel).map(|k| k.id);
        panel.mine = mine;
        home::keep_picked(&mut panel, picked);
    }
    redraw(None);
}

fn look_around(panel: &mut Panel) {
    let drawing = crate::bridge::target().map(|t| t.opened());
    if drawing != panel.drawing {
        if panel.drawing.is_some() {
            if panel.busy.is_none() {
                panel.outcome.clear();
                panel.message = None;
            }
            panel.asking = None;
            panel.counted = None;
            panel.review = None;
            panel.chosen = None;
            panel.questions.clear();
        }
        panel.drawing = drawing;
    }
    let picked = home::chosen(panel).map(|k| k.id);
    panel.mine = store::list();
    panel.site = crate::bridge::site().and_then(|s| s.bbox_lonlat().ok());
    home::keep_picked(panel, picked);
}

pub fn show(host: &mut dyn HostApi) {
    crate::bridge::attach(host);
    let view_known = crate::bridge::view_rect().is_some();
    {
        let mut panel = PANEL.lock().unwrap();
        panel.view_known = view_known;
        if !view_known {
            panel.area = 0;
        }
        look_around(&mut panel);
    }
    redraw(Some(host));
    host.toggle_panel(ID, Some(true));
    SHOWN.store(true, Ordering::SeqCst);
    changed();
    chosen::again();
    crate::bridge::reply(true, tr("Paneel Objecten geopend", "Objects panel opened"));
}

type Apply = Box<dyn FnOnce(&mut Panel) + Send>;

fn spawn<W>(host: Option<&mut dyn HostApi>, label: String, work: W)
where
    W: FnOnce(&dyn Fn() -> bool) -> Apply + Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut panel = PANEL.lock().unwrap();
        panel.cancel.store(true, Ordering::SeqCst);
        panel.cancel = cancel.clone();
        panel.busy = Some(label);
    }
    redraw(host);
    std::thread::spawn(move || {
        crate::things::this_thread_heeds(Some(cancel.clone()));
        let stop = cancel.clone();
        let cancelled = move || stop.load(Ordering::SeqCst) || crate::bridge::works_for_a_closed_drawing();
        let apply = work(&cancelled);
        {
            let mut panel = PANEL.lock().unwrap();
            if !Arc::ptr_eq(&panel.cancel, &cancel) {
                return;
            }
            panel.busy = None;
            apply(&mut panel);
        }
        routes::questions_are_on_screen();
        redraw(None);
        changed();
    });
}

fn index_of(value: &Option<DialogValue>) -> Option<usize> {
    match value {
        Some(DialogValue::Choice { index, .. }) => Some(*index),
        Some(DialogValue::Number(n)) if *n >= 0.0 => Some(*n as usize),
        _ => None,
    }
}

static SHOWN: AtomicBool = AtomicBool::new(false);
static STALE: AtomicBool = AtomicBool::new(false);
static LOOKING: AtomicBool = AtomicBool::new(false);

fn changed() {
    if !SHOWN.load(Ordering::SeqCst) {
        return;
    }
    STALE.store(true, Ordering::SeqCst);
    if LOOKING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        while STALE.swap(false, Ordering::SeqCst) {
            {
                let mut panel = PANEL.lock().unwrap();
                if panel.busy.is_some() {
                    STALE.store(true, Ordering::SeqCst);
                    LOOKING.store(false, Ordering::SeqCst);
                    return;
                }
                look_around(&mut panel);
            }
            if PANEL.lock().unwrap().chosen.is_some() {
                chosen::again();
            }
            for wait in [0, 200, 500, 1000, 2000] {
                std::thread::sleep(std::time::Duration::from_millis(wait));
                if home::refreshed().is_ok() {
                    break;
                }
            }
            redraw(None);
        }
        LOOKING.store(false, Ordering::SeqCst);
        if !STALE.load(Ordering::SeqCst) || LOOKING.swap(true, Ordering::SeqCst) {
            break;
        }
    });
}

pub fn notify(host: &mut dyn HostApi, notification: &HostNotification) {
    let elsewhere = |tab: &u64| crate::bridge::target().is_none_or(|t| t.tab_id != *tab);
    if matches!(notification, HostNotification::DocumentChangedDelta { .. } | HostNotification::DocumentOpened { .. }) {
        if SHOWN.load(Ordering::SeqCst) {
            if matches!(notification, HostNotification::DocumentOpened { .. }) {
                crate::bridge::attach(host);
            }
            changed();
        }
        return;
    }
    if let HostNotification::SelectionChangedDigest { tab_id, count, .. } = notification {
        if SHOWN.load(Ordering::SeqCst) && crate::settings::things() {
            if elsewhere(tab_id) {
                crate::bridge::attach(host);
            }
            match count {
                0 => chosen::follow(Vec::new()),
                _ => chosen::again(),
            }
        }
        return;
    }
    let HostNotification::PanelAction { panel_id, control_id, action, value } = notification else { return };
    if panel_id != ID || !crate::settings::things() {
        return;
    }
    if crate::bridge::target().is_none() {
        crate::bridge::attach(host);
    }
    let again = {
        let mut panel = PANEL.lock().unwrap();
        if let Some(part) = part_of(control_id) {
            if part != panel.part && panel.busy.is_none() {
                panel.message = None;
            }
            panel.part = part;
        }
        let next = decide(&mut panel, control_id, action, value);
        look_around(&mut panel);
        next
    };
    match again {
        Next::Answer(question, answer, ids) => work::answer(host, question, answer, ids),
        Next::Show(ids) => work::show(ids),
        Next::Point(thing) => {
            redraw(None);
            if let Some(thing) = thing {
                work::show(vec![thing]);
            }
        }
        Next::Set(layer) => work::set(host, layer),
        Next::ToSource => work::to_source(host),
        Next::Back(step) => work::back(host, step),
        Next::Look => work::look(host),
        Next::Take => work::take(host),
        Next::Quantities => work::quantities(host),
        Next::Nothing => {}
        Next::Redraw => redraw(None),
        Next::Count => home::count_now(host),
        Next::Place => home::place_now(host, false),
        Next::PlaceLarge => home::place_now(host, true),
        Next::PlaceAnyway => home::place_anyway(host),
        Next::Zoom => home::zoom_now(host),
        Next::Remove => home::remove_now(host),
    }
}

fn part_of(control: &str) -> Option<Part> {
    let head = control.split(':').next().unwrap_or_default();
    Some(match head {
        "here" | "left_out" | "zoom" | "remove" | "remove_yes" | "update" | "review_group" | "review_items" | "conflict" | "review_take" | "review_close" | "review_let_go" => Part::Here,
        "ask" | "ask_show" => Part::Asked,
        "rows" | "value" | "term" | "as_correction" | "as_design" | "to_source" | "back" | "history" => Part::Thing,
        "section" | "quantities" | "issue" => Part::Views,
        "cancel" | "ask_no" => return None,
        _ => Part::Home,
    })
}

enum Next {
    Answer(&'static str, String, std::collections::HashSet<uuid::Uuid>),
    Show(Vec<uuid::Uuid>),
    Point(Option<uuid::Uuid>),
    Set(Layer),
    ToSource,
    Back(u32),
    Look,
    Take,
    Quantities,
    Nothing,
    Redraw,
    Count,
    Place,
    PlaceLarge,
    PlaceAnyway,
    Zoom,
    Remove,
}

fn rows_of(value: &Option<DialogValue>) -> Vec<Vec<String>> {
    match value {
        Some(DialogValue::Table(rows)) => rows.clone(),
        _ => Vec::new(),
    }
}

fn on(value: &Option<DialogValue>) -> bool {
    matches!(value, Some(DialogValue::Bool(true)))
}

fn text_of(value: &Option<DialogValue>) -> String {
    match value {
        Some(DialogValue::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

fn refilter(panel: &mut Panel, change: impl FnOnce(&mut Panel)) -> Next {
    let picked = home::chosen(panel).map(|k| k.id);
    change(panel);
    home::keep_picked(panel, picked);
    if home::chosen(panel).is_none() {
        panel.counted = None;
        panel.asking = None;
    }
    Next::Redraw
}

fn decide(panel: &mut Panel, control: &str, action: &str, value: &Option<DialogValue>) -> Next {
    let index = index_of(value);
    let kept = home::chosen(panel);
    let busy = panel.busy.is_some();
    match (control, action) {
        ("find", "change") => refilter(panel, |p| p.find = text_of(value)),
        ("subject", "change") => refilter(panel, |p| p.subject = index.unwrap_or(0)),
        ("where", "change") => refilter(panel, |p| p.covering = index.unwrap_or(0)),
        (other, "change") if other.starts_with("key:") => {
            panel.keys_typed.insert(other[4..].to_owned(), text_of(value));
            Next::Nothing
        }
        (other, "click") if other.starts_with("key_save:") => {
            let form_or_address = &other[9..];
            let typed = panel.keys_typed.remove(form_or_address).unwrap_or_default().trim().to_owned();
            let for_address = form_or_address.contains("://");
            panel.message = Some(match typed.as_str() {
                "" => (TextStyle::Warning, tr("Typ eerst de sleutel.", "Type the key first.").into()),
                key => match store::save_key(form_or_address, key) {
                    Ok(()) if for_address => (TextStyle::Success, tr("Sleutel bewaard op deze computer. Zoek het adres nu opnieuw op.", "Key kept on this computer. Now look the address up again.").into()),
                    Ok(()) => (TextStyle::Success, tr("Sleutel bewaard op deze computer; hij staat niet in het formulier.", "Key kept on this computer; it is not in the form.").into()),
                    Err(e) => (TextStyle::Danger, e),
                },
            });
            if for_address { Next::Redraw } else { Next::Count }
        }
        (other, "click") if other.starts_with(routes::ALLOWS) => {
            let asked = routes::waiting_for_a_yes().into_iter().find(|asked| asked.button(routes::ALLOWS) == other);
            panel.message = asked.map(|asked| match asked.allowed() {
                Ok(says) => (TextStyle::Success, says),
                Err(e) => (TextStyle::Danger, e),
            });
            Next::Redraw
        }
        (other, "click") if other.starts_with(routes::REFUSES) => {
            let asked = routes::waiting_for_a_yes().into_iter().find(|asked| asked.button(routes::REFUSES) == other);
            panel.message = asked.map(|asked| (TextStyle::Success, asked.refused()));
            Next::Redraw
        }
        ("cancel", "click") if !panel.writing => {
            panel.cancel.store(true, Ordering::SeqCst);
            panel.cancel = Arc::new(AtomicBool::new(false));
            panel.busy = None;
            panel.message = Some((TextStyle::Warning, tr("Gestopt.", "Stopped.").into()));
            changed();
            Next::Redraw
        }
        ("mine", "change") => {
            panel.picked = index.unwrap_or(0).min(home::shown(panel).len());
            panel.detail = None;
            panel.resolution.clear();
            panel.legend = false;
            panel.classes.clear();
            panel.colour = 0;
            panel.asking = None;
            panel.outcome.clear();
            panel.message = None;
            Next::Count
        }
        ("area", "change") => {
            panel.area = index.unwrap_or(0).min(home::areas(panel) - 1);
            Next::Count
        }
        ("resolution", "change") => {
            panel.resolution = text_of(value);
            Next::Count
        }
        ("legend", "change") => {
            panel.legend = on(value);
            Next::Nothing
        }
        ("resolution_finest" | "resolution_lighter", "click") => {
            let size = panel.detail.and_then(|d| if control == "resolution_finest" { d.finest } else { d.lighter });
            if let (Some(kept), Some(size)) = (&kept, size) {
                panel.resolution = home::typed_as(kept, size);
            }
            Next::Count
        }
        ("resolution_all", "click") => {
            panel.resolution = "0".to_owned();
            Next::Count
        }
        ("colour", "change") => {
            panel.colour = index.unwrap_or(0);
            Next::Nothing
        }
        (other, "change") if other.starts_with(CLASS) => {
            let ticked = on(value);
            let term = kept.and_then(|kept| kept.classes.into_iter().find(|term| *term == &other[CLASS.len()..]));
            panel.classes.extend(term.map(|term| (term, ticked)));
            if panel.detail.is_some_and(|detail| detail.most_here.is_some()) { Next::Redraw } else { Next::Nothing }
        }
        ("resolution_to_suit", "click") => {
            panel.resolution.clear();
            Next::Count
        }
        ("place_large", "click") if kept.is_some() && !busy => Next::PlaceLarge,
        ("place", "click") if kept.is_some() && !busy => Next::Place,
        ("delete", "click") if kept.is_some() && !busy => {
            panel.asking = Some(home::Asking::Delete);
            Next::Redraw
        }
        ("delete_yes", "click") if panel.asking == Some(home::Asking::Delete) => {
            let Some(kept) = kept else { return Next::Nothing };
            panel.message = Some(match store::delete(&kept.id) {
                Ok(()) => (TextStyle::Success, format!("«{}» {}", kept.name, tr("is verwijderd uit je eigen bronnen.", "was deleted from your own sources."))),
                Err(e) => (TextStyle::Danger, e),
            });
            panel.asking = None;
            panel.mine = store::list();
            panel.picked = 0;
            panel.counted = None;
            Next::Redraw
        }
        ("ask_no", "click") => {
            panel.asking = None;
            Next::Redraw
        }
        ("place_anyway", "click") => {
            panel.asking = None;
            Next::PlaceAnyway
        }
        ("place_not", "click") => {
            home::forget();
            panel.asking = None;
            panel.message = Some((TextStyle::Normal, tr("Niet geplaatst; de tekening is niet veranderd.", "Not placed; the drawing is unchanged.").into()));
            Next::Redraw
        }
        ("here", "change") => {
            panel.present_picked = index.unwrap_or(0);
            if matches!(panel.asking, Some(home::Asking::Remove)) {
                panel.asking = None;
            }
            Next::Redraw
        }
        ("zoom", "click") => Next::Zoom,
        ("update", "click") if panel.present_picked > 0 && !busy => Next::Look,
        ("review_close", "click") => {
            panel.review = None;
            Next::Redraw
        }
        ("review_let_go", "change") => {
            if let Some(r) = panel.review.as_mut() {
                r.let_go = on(value);
            }
            Next::Redraw
        }
        ("review_items", "cell_change") => {
            if let Some(r) = panel.review.as_mut() {
                r.pick_rows(&rows_of(value));
            }
            Next::Redraw
        }
        ("review_items", "select" | "activate") => {
            let Some(r) = panel.review.as_mut() else { return Next::Nothing };
            r.pointed = index;
            let thing = index.and_then(|i| r.items.get(i)?.thing);
            Next::Point(thing)
        }
        (other, "change") if other.starts_with("conflict:") => {
            if let (Ok(at), Some(r)) = (other[9..].parse::<usize>(), panel.review.as_mut()) {
                r.choose(at, index == Some(1));
            }
            Next::Redraw
        }
        ("review_take", "click") if !busy && panel.review.as_ref().is_some_and(review::Review::takes_any) => Next::Take,
        ("rows:fold", "click") => {
            panel.show_unknown = !panel.show_unknown;
            if !panel.show_unknown && chosen::row(panel).is_some_and(|r| r.unknown) {
                panel.row = 0;
            }
            Next::Redraw
        }
        ("rows" | "rows:source" | "rows:unknown", "select" | "activate") => {
            panel.row = index.and_then(|i| panel.chosen.as_ref()?.rows.iter().enumerate().filter(|(_, r)| r.table() == control).nth(i)).map_or(0, |(i, _)| i + 1);
            if let Some(row) = chosen::row(panel).cloned() {
                panel.typed = if row.raw.is_empty() { String::new() } else { with_unit(&row.raw, &row.unit) };
                panel.term = row.terms.iter().position(|(code, _)| *code == row.raw).unwrap_or(0);
            }
            Next::Redraw
        }
        ("value", "change") => {
            panel.typed = text_of(value);
            Next::Nothing
        }
        ("term", "change") => {
            panel.term = index.unwrap_or(0);
            Next::Nothing
        }
        ("as_correction", "click") if !busy => Next::Set(Layer::Corrected),
        ("as_design", "click") if !busy => Next::Set(Layer::Designed),
        ("to_source", "click") if !busy => Next::ToSource,
        ("left_out", "click") => {
            panel.all_left_out = !panel.all_left_out;
            Next::Redraw
        }
        ("history", "click") => {
            panel.whole_history = !panel.whole_history;
            Next::Redraw
        }
        ("quantities", "click") if !busy => Next::Quantities,
        (other, "click") if other.starts_with("back:") && !busy => other[5..].parse().map_or(Next::Nothing, Next::Back),
        (other, "click") if other.starts_with("ask_show:") => {
            let things = other[9..].parse::<usize>().ok().and_then(|q| panel.questions.get(q)).map(|q| q.things.iter().filter_map(|t| t["thing"].as_str().and_then(|t| uuid::Uuid::parse_str(t).ok())).collect());
            things.map_or(Next::Nothing, Next::Show)
        }
        (other, "click") if other.starts_with("ask:") && !busy => {
            let mut parts = other[4..].splitn(2, ':');
            let (Some(q), Some(answer)) = (parts.next().and_then(|q| q.parse::<usize>().ok()), parts.next()) else { return Next::Nothing };
            let Some(q) = panel.questions.get(q) else { return Next::Nothing };
            let ids = q.things.iter().filter_map(|t| t["thing"].as_str().and_then(|t| uuid::Uuid::parse_str(t).ok())).collect();
            Next::Answer(q.question, answer.to_string(), ids)
        }
        (other, "change") if other.starts_with("review_group:") => {
            let group = other[13..].parse::<usize>().ok().and_then(|g| review::Group::ALL.get(g).copied());
            if let (Some(g), Some(r)) = (group, panel.review.as_mut()) {
                r.set_group(g, on(value));
            }
            Next::Redraw
        }
        ("remove", "click") if panel.present_picked > 0 && !busy => {
            home::ask_to_remove(panel);
            Next::Redraw
        }
        ("remove_yes", "click") if panel.asking == Some(home::Asking::Remove) => {
            panel.asking = None;
            Next::Remove
        }
        _ => Next::Nothing,
    }
}
