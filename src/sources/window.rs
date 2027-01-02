mod history;
mod layout;
pub use history::Review;
mod picture;
mod position;
mod questions;
mod sample;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use super::coordinates::{Coordinates, Reading};
use super::{
    draft,
    form::{Delivery, Form},
    forms, personal, recognise, store,
};
use crate::{
    bridge,
    civiel::api::Args,
    gis::site::Site,
    lang::{tr, tr_format},
};
use ocs_plugin_api::dialog::{
    ControlWidth, DialogActionResponse as Act, DialogControl as Control, DialogDef, DialogEvent, DialogResponse, DialogRow, DialogValue as Value,
    TextStyle, VerticalAlign,
};
use ocs_plugin_api::host::{CommandStep, HostApi, HostNotification, InteractiveCommand};
use ocs_plugin_api::ipc::protocol::PluginRequest;
use sample::Session;

pub fn title() -> &'static str {
    tr("Bron toevoegen", "Add a source")
}
fn add() -> &'static str {
    tr("Toevoegen en tekenen", "Add and draw")
}

type Values = HashMap<String, Value>;
type Loading = Arc<Mutex<Option<Result<Session, Failure>>>>;

enum Failure {
    Coordinates(Coordinates),
    Layers(Vec<(String, String)>),
    Message(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<forms::Failed> for Failure {
    fn from(why: forms::Failed) -> Self {
        let Some(layers) = why.data["layers"].as_array() else { return Self::Message(why.message) };
        let layers = layers
            .iter()
            .filter_map(|l| {
                let name = l["name"].as_str()?;
                let title = l["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(name);
                Some((name.into(), title.into()))
            })
            .collect();
        Self::Layers(layers)
    }
}

#[derive(Default)]
struct Input {
    address: String,
    kind: usize,
    coordinates: Option<Coordinates>,
    layers: Vec<(String, String)>,
    layer: usize,
    resume: usize,
}

struct Window {
    target: bridge::Target,
    changed: bool,
    interrupted: bool,
    failure: Option<String>,
    site: Option<Site>,
    kinds: Vec<(String, String)>,
    drafts: Vec<(String, String)>,
    input: Input,
    loading: Option<Loading>,
    session: Option<Session>,
    name: String,
    selected: usize,
    typed: String,
    resolution: String,
    draw: Option<Form>,
    large: bool,
    omitted: bool,
    page: usize,
}

struct Opened(Option<Window>);

struct Interrupted {
    window: Window,
    comes_back: bool,
}

impl Interrupted {
    fn belongs_to(&self, drawing: &bridge::Target) -> bool {
        self.window.target.opened() == drawing.opened()
    }
}

static INTERRUPTED: Mutex<Vec<Interrupted>> = Mutex::new(Vec::new());
static ON_SCREEN: Mutex<Option<bridge::OpenedDrawing>> = Mutex::new(None);

fn is_on_screen(drawing: &bridge::Target) -> bool {
    ON_SCREEN.lock().unwrap().as_ref() == Some(&drawing.opened())
}

impl Drop for Opened {
    fn drop(&mut self) {
        let Some(window) = self.0.take() else { return };
        let own = window.target.clone();
        take_interrupted_in(&own);
        INTERRUPTED.lock().unwrap().push(Interrupted { window, comes_back: false });
        std::thread::spawn(move || tell_what_it_waits_for(Some(own)));
    }
}

fn take_interrupted_in(drawing: &bridge::Target) -> Option<Window> {
    let mut all = INTERRUPTED.lock().unwrap();
    let at = all.iter().position(|this| this.belongs_to(drawing))?;
    Some(all.remove(at).window)
}

fn show_on_the_window(says: &str) -> bool {
    bridge::panel_updated(title(), HashMap::from([("notice".into(), Value::Text(says.into()))]))
}

fn tell_what_it_waits_for(just_interrupted: Option<bridge::Target>) {
    static ONE_AFTER_THE_OTHER: Mutex<()> = Mutex::new(());
    let in_turn = ONE_AFTER_THE_OTHER.lock().unwrap();
    let Some(front) = bridge::in_front() else { return };
    let (closed, own) = {
        let mut all = INTERRUPTED.lock().unwrap();
        let (closed, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|this| this.window.target.is_closed());
        *all = waiting;
        let concerned = || all.iter().filter(|this| just_interrupted.as_ref().is_none_or(|just| this.belongs_to(just)));
        let here = concerned().find(|this| this.belongs_to(&front));
        (closed, here.or_else(|| concerned().find(|this| is_on_screen(&this.window.target))).map(|this| this.window.target.clone()))
    };
    if !closed.is_empty() {
        bridge::with_command_context(front.clone(), None, None, || {
            for Interrupted { window, .. } in closed {
                let says = its_drawing_is_closed(window.session.is_some());
                if is_on_screen(&window.target) {
                    show_on_the_window(says);
                }
                bridge::push_info(says);
            }
        });
    }
    let Some(own) = own else { return };
    let here = own.opened() == front.opened();
    let waits_for = match (here, is_on_screen(&own)) {
        (true, true) => another_command().into(),
        (true, false) => another_window().into(),
        (false, _) => belongs_to(&own),
    };
    bridge::with_command_context(front, None, None, || {
        let shown = show_on_the_window(&waits_for);
        if !is_on_screen(&own) {
            if !here {
                show_on_the_window("");
            }
        } else if !shown && just_interrupted.is_some_and(|this| this.opened() == own.opened()) {
            take_interrupted_in(&own);
            return;
        }
        {
            let mut all = INTERRUPTED.lock().unwrap();
            let Some(this) = all.iter_mut().find(|this| this.belongs_to(&own)) else { return };
            this.comes_back = true;
        }
        drop(in_turn);
        if here && bridge::run_unseen("REDRAW").is_err() && !shown {
            bridge::push_info(&waits_for);
        }
    });
}

pub(crate) fn notice_of_the_host(host: &mut dyn HostApi, notification: &HostNotification) {
    match notification {
        HostNotification::TabActivated { .. } | HostNotification::DocumentTabClosed { .. } if !INTERRUPTED.lock().unwrap().is_empty() => {
            std::thread::spawn(|| tell_what_it_waits_for(None));
        }
        HostNotification::CommandStateChanged { tab_id, command: None } => {
            let own = INTERRUPTED.lock().unwrap().iter().find(|this| this.comes_back && this.window.target.tab_id == *tab_id).map(|this| this.window.target.clone());
            if own.zip(bridge::in_front()).is_some_and(|(own, front)| own.opened() == front.opened()) {
                open(host);
            }
        }
        _ => {}
    }
}

fn another_command() -> &'static str {
    tr(
        "Een andere opdracht onderbrak dit venster. Klik op de blauwe knop om hier verder te gaan. Je antwoorden blijven bewaard.",
        "Another command interrupted this window. Click the blue button to carry on here. Your answers are kept.",
    )
}

fn another_window() -> &'static str {
    tr(
        "Voor deze tekening staat nog een venster klaar, met je antwoorden. Kies Bron toevoegen om daarin verder te gaan.",
        "A window for this drawing is still waiting, with your answers. Choose Add a source to carry on there.",
    )
}

fn its_drawing_is_closed(started: bool) -> &'static str {
    if started {
        tr(
            "De tekening van dit venster is gesloten. Er is niets getekend. Je bron is bewaard: kies Bron toevoegen en dan «Doorgaan met een eerder begonnen bron».",
            "The drawing of this window was closed. Nothing was drawn. Your source is kept: choose Add a source and then “Continue an unfinished source”.",
        )
    } else {
        tr(
            "De tekening van dit venster is gesloten. Er is niets getekend. Kies Bron toevoegen om opnieuw te beginnen.",
            "The drawing of this window was closed. Nothing was drawn. Choose Add a source to start again.",
        )
    }
}

fn belongs_to(own: &bridge::Target) -> String {
    match own.file_name() {
        Some(name) => tr_format!(
            "Dit venster hoort bij {name}. Ga terug naar die tekening en kies opnieuw. Je antwoorden blijven bewaard.",
            "This window belongs to {name}. Go back to that drawing and choose again. Your answers are kept."
        ),
        None => tr(
            "Dit venster hoort bij een andere tekening. Ga terug naar die tekening en kies opnieuw. Je antwoorden blijven bewaard.",
            "This window belongs to another drawing. Go back to that drawing and choose again. Your answers are kept.",
        )
        .into(),
    }
}

pub fn open(host: &mut dyn HostApi) {
    let Ok((target, site)) = bridge::active_project() else {
        return bridge::error(tr("De actieve tekening is nu niet te lezen.", "Cannot read the active drawing right now."));
    };
    if is_on_screen(&target) && bridge::a_command_of_ours_waits_in(target.tab_id) {
        return;
    }
    *ON_SCREEN.lock().unwrap() = Some(target.opened());
    if let Some(window) = take_interrupted_in(&target) {
        return bridge::start_interactive(host, Box::new(Opened(Some(Window { interrupted: true, ..window }))));
    }
    let mut drafts = store::listed()
        .into_iter()
        .filter_map(|(entry, form)| {
            if !entry.own || entry.finished() || !form.personal || form.check.is_some() {
                return None;
            }
            Some((entry.id, display_name(&form)))
        })
        .collect::<Vec<_>>();
    drafts.sort_by_cached_key(|(id, _)| std::cmp::Reverse(store::path_of(id).ok().and_then(|path| path.metadata().ok()?.modified().ok())));
    bridge::start_interactive(
        host,
        Box::new(Opened(Some(Window {
            site,
            target,
            changed: false,
            interrupted: false,
            failure: None,
            kinds: questions::kinds(),
            drafts,
            input: Input::default(),
            loading: None,
            session: None,
            name: String::new(),
            selected: usize::MAX,
            typed: String::new(),
            resolution: String::new(),
            draw: None,
            large: false,
            omitted: false,
            page: 0,
        }))),
    );
}

fn label(id: &str, text: impl Into<String>) -> Control {
    Control::Label { id: id.into(), text: text.into(), align_h: None }
}
fn half(controls: Vec<Control>) -> Control {
    Control::sized(ControlWidth::Fill(1), controls)
}
fn heading(text: &str) -> Control {
    Control::StyledText { text: text.into(), style: TextStyle::Heading, align_h: None }
}
fn button(id: &str, text: &str) -> Control {
    Control::Button { id: id.into(), label: text.into(), width: None, action: None, align_h: None }
}
fn text(id: &str, label: &str, default: &str) -> Control {
    Control::Text { id: id.into(), label: label.into(), default: default.into() }
}
fn notice(message: impl Into<String>) -> Act {
    Act::UpdateValues(HashMap::from([("notice".into(), Value::Text(message.into()))]))
}
fn muted(text: impl Into<String>) -> Control {
    Control::StyledText { text: text.into(), style: TextStyle::Muted, align_h: None }
}
fn site_description(site: &Site) -> String {
    let coordinates = !site.label.starts_with(char::is_alphabetic) || site.label.contains("EPSG:");
    let place = if coordinates { String::new() } else { format!("{} · ", compact(&site.label, 40)) };
    format!(
        "{place}{}: {:.0} × {:.0} m {} {:.0}, {:.0} ({})",
        tr("Projectgebied", "Project area"),
        site.width,
        site.height,
        tr("rond", "around"),
        site.origin_e,
        site.origin_n,
        site.crs
    )
}

fn project(site: &Site) -> Control {
    muted(site_description(site))
}

fn display_name(form: &Form) -> String {
    let name = form.called(draft::language());
    if form.delivery == Delivery::Image && (name == form.id || name == form.technique || name == form.url) {
        if let Some(title) =
            form.layers.first().and_then(|l| l.label.get(draft::language()).or_else(|| l.label.get("en"))).filter(|v| !v.trim().is_empty())
        {
            return title.clone();
        }
        if let Some(host) = url::Url::parse(&form.url).ok().and_then(|url| url.host_str().map(str::to_owned)) {
            return host;
        }
    }
    if name == form.url && !name.contains("://") {
        Path::new(name).file_stem().and_then(|n| n.to_str()).unwrap_or(name).into()
    } else {
        name.into()
    }
}

fn compact(text: &str, width: usize) -> String {
    if text.chars().count() > width {
        format!("{}…", text.chars().take(width - 1).collect::<String>())
    } else {
        text.to_owned()
    }
}

fn counted(kind: Option<&str>, n: u64) -> String {
    let noun = match (kind, n) {
        (Some("parcel"), 1) => tr("perceel", "parcel"),
        (Some("parcel"), _) => tr("percelen", "parcels"),
        (Some("building"), 1) => tr("gebouw", "building"),
        (Some("building"), _) => tr("gebouwen", "buildings"),
        (Some("manhole"), 1) => tr("put", "manhole"),
        (Some("manhole"), _) => tr("putten", "manholes"),
        (Some("sewer_pipe"), 1) => tr("rioolleiding", "sewer pipe"),
        (Some("sewer_pipe"), _) => tr("rioolleidingen", "sewer pipes"),
        (_, 1) => tr("object", "object"),
        _ => tr("objecten", "objects"),
    };
    format!("{n} {noun}")
}

impl Window {
    fn replace(&self) -> Act {
        Act::ReplaceDialog(Box::new(self.layout()))
    }

    fn start(&mut self) -> Result<Act, String> {
        let Some(site) = self.site.clone() else { return Ok(Act::Submit) };
        let target = self.target.clone();
        self.changed = false;
        let resume = self.input.resume.checked_sub(1).and_then(|i| self.drafts.get(i)).map(|d| d.0.clone());
        if resume.is_none() && self.input.address.is_empty() {
            return Ok(notice(tr("Kies een bestand of typ een adres.", "Choose a file or enter an address.")));
        }
        let args = self.input.args(&self.kinds);
        let names_files = self.input.coordinates.as_ref().is_some_and(Coordinates::names_files);
        let work: Loading = Arc::default();
        let weak = Arc::downgrade(&work);
        self.loading = Some(work);
        std::thread::spawn(move || {
            bridge::with_command_context(target.clone(), Some(site.clone()), None, || {
                let answer = forms::while_reading(
                    || Session::read(&args, resume, names_files, &site, &|| weak.strong_count() == 0),
                    |seconds| {
                        if weak.strong_count() == 0 {
                            return;
                        }
                        let line = format!(
                            "{} · {seconds} s. {}",
                            tr("Bron lezen", "Reading source"),
                            tr("Kies Terug om te stoppen.", "Choose Back to stop.")
                        );
                        let values = HashMap::from([("notice".into(), Value::Text(line))]);
                        let _ = target.sender.post(PluginRequest::UpdatePanel { panel_id: title().into(), values });
                    },
                );
                let Some(work) = weak.upgrade() else { return };
                let mut values = HashMap::new();
                let status = match &answer {
                    Ok(s) => {
                        if !s.sample.lines.is_empty() {
                            values.insert("site".into(), Value::Sketch(s.sample.draw(&s.form, usize::MAX)));
                        }
                        format!(
                            "{} · {}. {}",
                            display_name(&s.form),
                            s.sample.caption(&s.form),
                            if s.sample.picture.is_some() {
                                tr("Kies Volgende om het beeld te bekijken.", "Choose Next to see the picture.")
                            } else {
                                tr("Kies Volgende om door te gaan.", "Choose Next to continue.")
                            }
                        )
                    }
                    Err(Failure::Coordinates(points)) => {
                        let (items, _) = position::map(points, &site);
                        values.insert("site".into(), Value::Sketch(items));
                        match points.points_or_files {
                            Some(_) => tr("Kies Volgende om te zeggen wat er in deze tabel staat.", "Choose Next to say what this table holds."),
                            None => tr("Kies Volgende om de coördinaten te controleren.", "Choose Next to check the coordinates."),
                        }
                        .into()
                    }
                    Err(Failure::Layers(_)) => tr("Kies Volgende om een laag te kiezen.", "Choose Next to select a layer.").into(),
                    Err(Failure::Message(why)) => problem(why),
                };
                if !current(&target, &site) {
                    values.clear();
                    values.insert("notice".into(), Value::Text(changed_place().into()));
                } else {
                    if values.contains_key("site") {
                        values.insert("site:visible".into(), Value::Visible(true));
                    }

                    values.insert("notice".into(), Value::Text(status));
                }
                *work.lock().unwrap() = Some(answer);
                if weak.strong_count() > 1 {
                    let _ = bridge::request(PluginRequest::UpdatePanel { panel_id: title().into(), values });
                }
            })
        });
        Ok(self.replace())
    }

    fn action(&mut self, event: DialogEvent) -> Result<Act, String> {
        let values = &event.current_values;
        self.interrupted = false;

        if self.failure.take().is_some() {
            return Ok(self.replace());
        }
        let submit = event.action == "submit" || event.control_id == "map_extra";
        if submit {
            if self.session.is_none() && self.loading.is_none() {
                self.input.read(values);
            }
            if bridge::in_front().is_none_or(|front| front.opened() != self.target.opened()) {
                return Ok(notice(belongs_to(&self.target)));
            }
            let Ok((target, site)) = bridge::active_project() else {
                return Ok(notice(tr(
                    "De tekening is nu niet te lezen. Wacht even en kies opnieuw.",
                    "The drawing cannot be read right now. Wait a moment and choose again.",
                )));
            };
            if self.site != site || self.target.unit_factor != target.unit_factor {
                self.site = site;
                self.target = target;
                self.loading = None;
                self.session = None;
                self.input.coordinates = None;
                self.input.layers.clear();
                self.changed = true;
                return Ok(self.replace());
            }
        }
        if self.loading.is_some() && event.control_id == "back" {
            self.loading = None;
            return Ok(self.replace());
        }
        if self.session.is_none() && self.loading.is_none() {
            if !submit {
                self.input.read(values);
            }
            if event.control_id == "back" {
                self.input.coordinates = None;
                self.input.layers.clear();
                return Ok(self.replace());
            }
            let asks_for_a_layer = self.input.asks_for_a_layer();
            if let Some(points) = self.input.coordinates.as_mut().filter(|_| !asks_for_a_layer) {
                if !submit {
                    let Some(site) = &self.site else { return Ok(Act::None) };
                    if matches!(event.control_id.as_str(), "system" | "reading") {
                        return Ok(self.replace());
                    }
                    let (items, note) = position::map(points, site);
                    return Ok(Act::UpdateValues(HashMap::from([("site".into(), Value::Sketch(items)), ("notice".into(), Value::Text(note))])));
                }
                if !points.names_files() && (points.pair().is_none() || points.crs().is_empty()) {
                    return Ok(notice(tr(
                        "Kies twee verschillende kolommen en het stelsel.",
                        "Choose two different columns and the coordinate system.",
                    )));
                }
            }
            if submit && !self.input.layers.is_empty() && self.input.layer >= self.input.layers.len() {
                return Ok(notice(tr("Kies eerst een laag.", "Choose a layer first.")));
            }
            return if submit { self.start() } else { Ok(Act::None) };
        }
        if let Some(loading) = &self.loading {
            if !submit {
                return Ok(Act::None);
            }
            let Some(answer) = loading.lock().unwrap().take() else {
                return Ok(notice(tr("We wachten op de bron…", "Waiting for the source…")));
            };
            self.loading = None;
            let session = match answer {
                Ok(s) => s,
                Err(Failure::Coordinates(points)) => {
                    self.input.coordinates = Some(points);
                    return Ok(self.replace());
                }
                Err(Failure::Layers(layers)) => {
                    self.input.layers = layers;
                    self.input.layer = usize::MAX;
                    return Ok(self.replace());
                }
                Err(Failure::Message(why)) if is_about_a_key(&why) => return self.start(),
                Err(Failure::Message(why)) => {
                    self.failure = Some(problem(&why));
                    return Ok(self.replace());
                }
            };
            self.name = display_name(&session.form);
            self.resolution = session.sample.picture.as_ref().and_then(|p| p.best).map(picture::pitch).unwrap_or_default();
            self.page = 0;
            self.omitted = false;
            (self.selected, self.typed) = session.selection();
            self.session = Some(session);
            return Ok(self.replace());
        }
        let s = self.session.as_mut().unwrap();
        if let Some(Value::Text(name)) = values.get("name") {
            self.name = name.clone()
        }
        if let Some(Value::Text(v)) = values.get("resolution") {
            self.resolution = v.clone();
            if event.control_id == "resolution" {
                if let (Some(site), Some(best)) = (&self.site, s.sample.picture.as_ref().and_then(|p| p.best)) {
                    return Ok(Act::UpdateValues(HashMap::from([("size".into(), Value::Text(picture::size(site, &self.resolution, best)))])));
                }
            }
        }
        if let Some(q) = s.form.questions.first().filter(|q| !q.codes.is_empty()) {
            self.typed = questions::meanings(q, values);
        } else if let Some(q) = s.form.questions.first().filter(|q| q.multiple) {
            self.typed = questions::chosen(q, &s.form, values);
        } else if values.contains_key("marker") {
            self.typed = questions::written(values);
        } else if let Some(Value::Text(v)) = values.get("typed") {
            self.typed = v.clone()
        }
        if let Some(index) = event.control_id.strip_prefix("pick").and_then(|v| v.parse::<usize>().ok()) {
            self.selected = index;
            return Ok(self.replace());
        }
        if let Some(Value::Choice { index, .. }) = values.get("choice") {
            self.selected =
                if s.form.questions.first().is_some_and(|q| !questions::radios(&questions::options(q))) { index.wrapping_sub(1) } else { *index };
        }
        if matches!(event.control_id.as_str(), "more" | "less") {
            self.page = if event.control_id == "more" { self.page + 1 } else { self.page.saturating_sub(1) };
            return Ok(self.replace());
        }
        if event.control_id == "omitted" {
            self.page = 0;
            self.omitted = !self.omitted;
            return Ok(self.replace());
        }
        if event.control_id == "back" {
            self.page = 0;
            self.omitted = false;
            if let Some((selected, typed)) = s.back(&self.name)? {
                self.selected = selected;
                self.typed = typed;
            } else {
                self.drafts.retain(|(id, _)| id != &s.form.id);
                self.drafts.insert(0, (s.form.id.clone(), self.name.clone()));
                self.input.resume = 0;
                self.input.layer = usize::MAX;
                self.session = None;
            }
            return Ok(self.replace());
        }
        if event.control_id == "choice" {
            let mut changed = HashMap::from([("site".into(), Value::Sketch(s.sample.draw(&s.form, self.selected)))]);
            if let Some(q) = s.form.questions.first() {
                let names = questions::options(q);
                if !questions::radios(&names) && !q.claim.ends_with(".unit") {
                    changed.insert("example".into(), Value::Text(names.get(self.selected).map(|v| compact(v, 114)).unwrap_or_default()));
                }
            }
            return Ok(Act::UpdateValues(changed));
        }
        if !submit {
            return Ok(Act::None);
        }
        if self.name.trim().is_empty() {
            return Ok(notice(tr("Geef de bron een naam.", "Name this source.")));
        }
        if s.form.questions.is_empty() {
            if let Some(best) = s.sample.picture.as_ref().and_then(|p| p.best) {
                if self.resolution != picture::pitch(best) && picture::metres(&self.resolution).is_none_or(|v| v < best) {
                    return Ok(notice(format!("{} {}", tr("Kies ten minste", "Choose at least"), picture::pitch(best))));
                }
            }
            let confirmed = matches!(values.get("units"), Some(Value::Bool(true)));
            if !confirmed && !personal::conflicting_units(&s.form).is_empty() {
                return Ok(notice(tr("Controleer de eenheden.", "Check the units.")));
            }
            if let Some(size) = s.to_fetch() {
                match values.get("large") {
                    Some(Value::Bool(true)) => self.large = true,
                    Some(_) => return Ok(notice(format!("{} {size}.", tr("Bevestig eerst het ophalen van", "First confirm downloading")))),
                    None => return Ok(self.replace()),
                }
            }
            s.change(self.selected, &self.typed, &self.name, false)?;
            forms::save(&s.form.id, confirmed).map_err(|why| why.message)?;
            self.draw = Some(store::open_finished(&s.form.id)?);
            return Ok(Act::Submit);
        }
        s.change(self.selected, &self.typed, &self.name, event.control_id == "map_extra")?;
        (self.selected, self.typed) = s.selection();
        Ok(self.replace())
    }
}

fn speaks_of_a_command(why: &str) -> bool {
    let sets_a_word = |word: &str| word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase()));
    why.trim().is_empty() || why.contains("GIS_") || why.split_whitespace().any(sets_a_word)
}

fn is_about_a_key(why: &str) -> bool {
    let lower = why.to_lowercase();
    !recognise::is_about_a_key_in_the_address(why) && ["een sleutel", "de sleutel", "bewaarde sleutel", "saved key", "needs a key", "key is missing", "api key", "api-key"].iter().any(|words| lower.contains(words))
}

fn problem(why: &str) -> String {
    if recognise::is_about_a_key_in_the_address(why) {
        return why.into();
    }
    if why.starts_with(recognise::key_refused()) {
        return tr("De leverancier weigert je sleutel. Er is niets toegevoegd. Controleer de sleutel en vul hem opnieuw in op het paneel Objecten. We sturen hem mee onder de naam «token». Vraag de leverancier of dat klopt.", "The supplier refuses your key. Nothing was added. Check the key and enter it again in the Objects panel. We send it under the name “token”. Ask the supplier whether that is right.").into();
    }
    if why.contains("KIND=") {
        return tr("Ga terug en kies wat je wilt tekenen.", "Go back and choose what you want to draw.").into();
    }
    let lower = why.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let code = why.split_once("HTTP ").and_then(|(_, part)| part.get(..3)).filter(|n| n.bytes().all(|c| c.is_ascii_digit()));
    let reason = match code {
        Some("429") => tr("De bron krijgt te veel verzoeken (429). Er is niets toegevoegd. Probeer het later opnieuw.", "The source has received too many requests (429). Nothing was added. Try again later."),
        _ if is_about_a_key(why) => tr("Deze bron vraagt een sleutel. Er is niets toegevoegd. Vul de sleutel in op het paneel Objecten en probeer het opnieuw.", "This source needs a key. Nothing was added. Enter the key in the Objects panel and try again."),
        Some("403") => tr("Deze bron weigert het verzoek (403). Er is niets toegevoegd. Misschien moet je inloggen of staat de bron geen programma’s toe. Open het adres in je browser om dit te controleren of kies een andere bron.", "This source refuses the request (403). Nothing was added. It may need a login or not allow programs. Open the address in your browser to check, or use another source."),
        _ if code==Some("401") || says(&["login", "inloggen"]) => tr("Deze bron vraagt om aanmelding. Er is niets toegevoegd. Controleer bij de aanbieder hoe je toegang krijgt.", "This source requires a login. Nothing was added. Check with the provider how to get access."),
        Some("404" | "410") => tr("Dit adres is niet gevonden. Er is niets toegevoegd. Ga terug en controleer het adres.", "The address was not found. Nothing was added. Go back and check the address."),
        Some("408" | "504") => tr("De bron antwoordde niet op tijd. Er is niets toegevoegd. Probeer het later opnieuw.", "The source did not answer in time. Nothing was added. Try again later."),
        Some(status) => return format!("{} ({status}). {}",tr("De bron geeft een fout", "The source returned an error"),tr("Er is niets toegevoegd. Controleer het adres of probeer het later opnieuw.", "Nothing was added. Check the address or try again later.")),
        None if says(&["broken off","afgebroken","truncated","incomplete","unexpected eof","unexpected end","early eof","premature eof","onvolledig","body ended","body shorter","ended before","end of file"]) => tr("Het bestand is niet volledig ontvangen. Controleer het bestand of haal het opnieuw op.","The file ended before it was complete. Check the file or download it again."),
        None if says(&["no image","geen beeld","empty picture","leeg beeld"]) => tr("Deze laag geeft hier geen beeld. Kies een andere laag of een ander gebied.","This layer has no picture here. Select another layer or area."),
        None if says(&["timed out","timeout","time-out","geen antwoord","did not answer","connection","verbinding"]) => tr("De bron antwoordt niet. Er is niets toegevoegd. Controleer je verbinding of probeer het later opnieuw.", "The source is not answering. Nothing was added. Check your connection or try again later."),
        None if says(&["not found","no such file","niet gevonden","dns","bestaat niet"]) => tr("Het adres of bestand is niet gevonden. Er is niets toegevoegd. Ga terug en controleer het adres of kies het bestand opnieuw.", "The address or file was not found. Nothing was added. Go back and check the address or choose the file again."),
        None if says(&["no objects","no features","geen objecten","geen enkel object","nothing in","niets in","outside the area","buiten het gebied"]) => tr("De bron bevat hier geen gegevens. Er is niets toegevoegd. Controleer het projectgebied of kies een andere laag.", "This source has no data in the project area. Nothing was added. Check the area or choose another layer."),
        None if !speaks_of_a_command(why) => return format!("{}. {}", why.lines().next().unwrap_or_default().trim_end_matches(['.', ' ']), tr("Er is niets toegevoegd.", "Nothing was added.")),
        None => tr("We herkennen hier geen kaart of gegevensbron. Er is niets toegevoegd. Controleer het bestand of gebruik het adres van de gegevens zelf.", "No map or data source was recognised here. Nothing was added. Check the file or use the address of the data itself."),
    };
    reason.into()
}

impl Input {
    fn asks_for_a_layer(&self) -> bool {
        !self.layers.is_empty() && self.coordinates.as_ref().is_none_or(Coordinates::names_files)
    }

    fn read(&mut self, values: &Values) {
        if let Some(Value::FilePath(path)) = values.get("address") {
            if self.address != path.trim() {
                self.address = path.trim().into();
                self.coordinates = None;
                self.layers.clear();
                self.resume = 0;
            }
        }
        if let Some(Value::Choice { index, .. }) = values.get("layer") {
            self.layer = *index;
            self.resume = 0;
        }
        if let Some(Value::Choice { index, .. }) = values.get("kind") {
            self.kind = *index
        }
        if let Some(Value::Choice { index, .. }) = values.get("resume") {
            self.resume = *index
        }
        if let Some(points) = &mut self.coordinates {
            let index = |id| if let Some(Value::Choice { index, .. }) = values.get(id) { Some(*index) } else { None };
            if let Some(reading) = index("reading") {
                points.points_or_files = Some(if reading == 0 { Reading::Points } else { Reading::Files });
            }
            if let Some(x) = index("X") {
                points.x = x.wrapping_sub(1);
            }
            if let Some(y) = index("Y") {
                points.y = y.wrapping_sub(1);
            }
            if let Some(system) = index("system") {
                points.system = system;
            }
            if let Some(Value::Text(value)) = values.get("CRS") {
                points.other = value.clone();
            }
        }
    }
    fn args(&self, kinds: &[(String, String)]) -> Args {
        let mut pairs = vec![("ADDRESS", self.address.clone())];
        let stem = Path::new(&self.address).file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_lowercase();
        let automatic = || {
            let mut found = kinds.iter().filter(|(k, _)| !k.is_empty() && stem.split(|c: char| !c.is_alphabetic()).any(|s| s == k));
            let (k, _) = found.next()?;
            found.next().is_none().then_some(k)
        };
        if let Some(k) = kinds.get(self.kind).map(|p| &p.0).filter(|k| !k.is_empty()).or_else(automatic) {
            pairs.push(("KIND", k.clone()))
        }
        if let Some(points) = self.coordinates.as_ref().filter(|points| !points.names_files()) {
            if let Some((x, y)) = points.pair() {
                pairs.push(("CRS", points.crs()));
                if points.in_a_table {
                    pairs.extend([("X", x.name.clone()), ("Y", y.name.clone())]);
                }
            }
        }
        if let Some((name, _)) = self.layers.get(self.layer) {
            pairs.push(("LAYER", name.clone()));
        }
        Args::of(&pairs)
    }
}

impl Window {
    fn answered(mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(_) = response else { return CommandStep::Done };
        if self.site.is_none() {
            return CommandStep::Dispatch("GIS_SITE".into());
        }
        let Some(form) = self.draw.take() else { return CommandStep::Done };
        match bridge::active_project() {
            Ok((target, Some(site)))
                if self.target.opened() == target.opened()
                    && self.site.as_ref() == Some(&site)
                    && self.target.unit_factor == target.unit_factor =>
            {
                let best = self.session.as_ref().and_then(|s| s.sample.picture.as_ref()).and_then(|p| p.best);
                let resolution = best.filter(|v| picture::pitch(*v) != self.resolution).and_then(|_| picture::metres(&self.resolution));
                bridge::with_command_context(target.clone(), Some(site.clone()), None, || {
                    bridge::push_info(tr(
                        "De bron is opgeslagen. We tekenen nu de gegevens in het projectgebied…",
                        "Source saved. Drawing the data in the project area…",
                    ));
                    crate::things::add_source(target, site, form, resolution, self.large)
                });
            }
            _ => bridge::error(changed_place()),
        }
        CommandStep::Done
    }
}

impl InteractiveCommand for Opened {
    fn prompt(&self) -> String {
        title().into()
    }
    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::Done
    }
    fn modal_dialog(&self) -> Option<DialogDef> {
        self.0.as_ref().map(Window::layout)
    }
    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        self.0.take().map_or(CommandStep::Done, |window| window.answered(response))
    }
    fn on_dialog_action(&mut self, event: DialogEvent) -> Act {
        let Some(window) = &mut self.0 else { return Act::None };
        window.action(event).unwrap_or_else(|mut why| {
            if let Some(key) = window.session.as_ref().and_then(|s| store::key_for(&s.form).released()).filter(|v| !v.is_empty()) {
                why = why.replace(&key, tr("je sleutel", "your key"));
            }
            window.failure = Some(why);
            window.replace()
        })
    }
}

fn current(target: &bridge::Target, site: &Site) -> bool {
    bridge::active_project().is_ok_and(|(active, location)| {
        active.opened() == target.opened() && active.unit_factor == target.unit_factor && location.as_ref() == Some(site)
    })
}

pub(crate) fn changed_place() -> &'static str {
    tr(
        "De tekening of projectlocatie is veranderd, controleer de bron opnieuw voor dit gebied.",
        "The drawing or project location changed, so check the source again for this area.",
    )
}

pub(crate) struct Added {
    area: [f64; 4],
    name: String,
    kind: Option<String>,
    terms: String,
}

pub(crate) fn still_here() -> bool {
    bridge::target().zip(bridge::site()).is_some_and(|(target, site)| current(&target, &site))
}

pub(crate) fn told_to_both_drawings(outcome: Result<String, String>) {
    let Some(own) = bridge::target() else { return };
    let called = own.file_name().unwrap_or_else(|| tr("de tekening waarvoor je hem koos", "the drawing you chose it for").into());
    let says = outcome.unwrap_or_else(|_| {
        tr_format!(
            "De bron is opgeslagen, maar niet getekend: tijdens het ophalen veranderde de tekening of de projectlocatie. Ga terug naar {called} en kies de bron in het paneel Objecten.",
            "The source was saved, but not drawn: the drawing or project location changed while it was being fetched. Go back to {called} and choose the source in the Objects panel."
        )
    });
    own.post_info(&says);
    if let Some(front) = bridge::in_front().filter(|front| front.opened() != own.opened()) {
        front.post_info(&format!("{called} · {says}"));
    }
}

pub(crate) fn failed_drawing(waits_for_a_yes: Option<String>) -> String {
    if let Some(why) = waits_for_a_yes {
        return format!(
            "{} {why} {}",
            tr("De bron is opgeslagen, maar nog niet getekend.", "Source saved, but not drawn yet."),
            tr("Kies hem in het paneel Objecten om hem toch te tekenen.", "Choose it in the Objects panel to draw it anyway.")
        );
    }
    tr(
        "De bron is opgeslagen, maar tekenen is niet gelukt. Controleer het projectgebied en de bron.",
        "Source saved, but drawing failed. Check the project area and source.",
    )
    .into()
}

impl Added {
    pub fn new(form: &Form, area: [f64; 4]) -> Self {
        Self {
            area,
            name: form.called(draft::language()).into(),
            kind: form.meaning.as_ref().and_then(|m| m.kind.clone()),
            terms: personal::terms(form),
        }
    }

    pub fn drawn(&self, count: Option<u64>, missing: &[String]) -> String {
        let mut missing: String = missing.iter().map(|why| format!(" {}.", why.trim_end_matches('.'))).collect();
        if !missing.is_empty() && count != Some(0) {
            missing.push_str(tr(" Dit blijft te lezen in het paneel Objecten.", " You can read this again in the Objects panel."));
        }
        if count == Some(0) {
            return format!("{} · {}{missing}", self.name, tr("Geen nieuwe objecten in het projectgebied.", "No new objects in the project area."));
        }
        if still_here() {
            let _ = crate::things::present::zoom_to(self.area);
        }
        let what = match count {
            None => tr("Getekend uit", "Drawn from").to_string(),
            Some(n) => {
                format!("{} {}", counted(self.kind.as_deref(), n), tr("getekend uit", "drawn from"))
            }
        };
        format!(
            "{what} {}.{missing} {}. {}",
            self.name,
            self.terms.trim_end_matches('.'),
            if count.is_some() {
                tr("Zoom in om de tekst te lezen. Ctrl+Z maakt het tekenen ongedaan.", "Zoom in to read the labels. Ctrl+Z undoes the drawing.")
            } else {
                tr("Ctrl+Z maakt het tekenen ongedaan.", "Ctrl+Z undoes the drawing.")
            }
        )
    }
}
