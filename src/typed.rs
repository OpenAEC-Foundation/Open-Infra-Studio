use std::borrow::Cow;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue, TextStyle};
use ocs_plugin_api::host::{CommandStep, HostApi, HostNotification, InteractiveCommand};

use crate::gis::routes::{self, Waiting};
use crate::lang::{tr, tr_format};
use crate::{bridge, civiel::api::CHOSEN_FILE};

pub struct FileKind<'a> {
    pub title: &'a str,
    pub kind: &'a str,
    pub extensions: &'a [&'a str],
}

struct FileQuestion {
    window: DialogDef,
    title: String,
    line_before_the_file: String,
}

const FILE: &str = "file";

pub fn ask_for_a_file(host: &mut dyn HostApi, wanted: &FileKind, line_before_the_file: String) {
    let field = DialogControl::FilePicker {
        id: FILE.into(),
        label: wanted.kind.into(),
        default_path: String::new(),
        filter_name: wanted.kind.into(),
        extensions: wanted.extensions.iter().map(|e| e.to_string()).collect(),
        save: false,
    };
    let window = DialogDef::new(wanted.title).width(560.0).with_control(field).submit_label(tr("Openen", "Open")).cancel_label(tr("Annuleren", "Cancel"));
    bridge::start_interactive(host, Box::new(FileQuestion { window, title: wanted.title.into(), line_before_the_file }));
}

impl InteractiveCommand for FileQuestion {
    fn prompt(&self) -> String {
        self.title.clone()
    }

    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::Done
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        Some(self.window.clone())
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(values) = response else { return CommandStep::Done };
        let file = match values.get(FILE) {
            Some(DialogValue::FilePath(path) | DialogValue::Text(path)) => path.trim().trim_matches('"'),
            _ => "",
        };
        if file.is_empty() {
            bridge::push_error(tr("er is geen bestand gekozen", "no file was chosen"));
            return CommandStep::Done;
        }
        CommandStep::Dispatch(format!("{} {CHOSEN_FILE}{file}", self.line_before_the_file))
    }
}

struct MayRead {
    asked: Waiting,
    tab: u64,
    opened: Instant,
    came_by_itself: bool,
    answered: bool,
}

const INPUT_STILL_MEANT_FOR_THE_DRAWING: Duration = Duration::from_millis(1500);

enum Unsettled {
    OpensWhenTheDrawingIsFree,
    ClosedWithoutAnAnswer(Waiting),
}

static UNSETTLED_IN_TAB: Mutex<Option<(u64, Unsettled)>> = Mutex::new(None);

fn unsettled(now: Option<(u64, Unsettled)>) -> Option<(u64, Unsettled)> {
    std::mem::replace(&mut UNSETTLED_IN_TAB.lock().unwrap_or_else(PoisonError::into_inner), now)
}

pub fn ask_whether_it_may_read(host: &mut dyn HostApi, asked: Waiting) {
    open(host, asked, false);
}

fn open(host: &mut dyn HostApi, asked: Waiting, came_by_itself: bool) {
    let Some(target) = bridge::target() else { return };
    bridge::start_interactive(host, Box::new(MayRead { asked, tab: target.tab_id, opened: Instant::now(), came_by_itself, answered: false }));
}

pub fn put_the_question_on_screen() {
    if !routes::a_question_is_not_on_screen() {
        return;
    }
    let Some(target) = bridge::target() else { return };
    unsettled(Some((target.tab_id, Unsettled::OpensWhenTheDrawingIsFree)));
    std::thread::spawn(move || bridge::with_command_context(target, None, None, have_the_host_tell_that_the_drawing_is_free));
}

fn have_the_host_tell_that_the_drawing_is_free() {
    let _ = bridge::run_unseen("REDRAW");
}

pub fn notice(host: &mut dyn HostApi, notification: &HostNotification) {
    let HostNotification::CommandStateChanged { tab_id, command } = notification else { return };
    let (tab, left) = match unsettled(None) {
        Some((tab, left)) if tab == *tab_id => (tab, left),
        elsewhere => {
            unsettled(elsewhere);
            return;
        }
    };
    match (left, command) {
        (Unsettled::OpensWhenTheDrawingIsFree, None) => {
            if let Some(asked) = routes::waiting_for_a_yes().pop() {
                open(host, asked, true);
            }
        }
        (Unsettled::ClosedWithoutAnAnswer(asked), None) => refuse(&asked),
        (Unsettled::ClosedWithoutAnAnswer(_), Some(_)) => {
            bridge::post_info(tr("Het formulier wacht op toestemming. Typ GIS_FORM_ALLOW.", "The form is waiting for permission. Type GIS_FORM_ALLOW."));
        }
        (Unsettled::OpensWhenTheDrawingIsFree, Some(_)) => {
            unsettled(Some((tab, Unsettled::OpensWhenTheDrawingIsFree)));
        }
    }
}

fn refuse(asked: &Waiting) {
    bridge::post_info(&asked.refused());
    crate::panel::asks();
}

impl MayRead {
    fn came_too_recently_to_be_answered(&self) -> bool {
        self.came_by_itself && self.opened.elapsed() < INPUT_STILL_MEANT_FOR_THE_DRAWING
    }

    fn refused(&mut self) -> CommandStep {
        if self.came_too_recently_to_be_answered() {
            return CommandStep::NeedPoint;
        }
        self.answered = true;
        refuse(&self.asked);
        CommandStep::Done
    }
}

impl Drop for MayRead {
    fn drop(&mut self) {
        if !self.answered {
            let left = match self.came_too_recently_to_be_answered() {
                true => Unsettled::OpensWhenTheDrawingIsFree,
                false => Unsettled::ClosedWithoutAnAnswer(self.asked.clone()),
            };
            unsettled(Some((self.tab, left)));
        }
    }
}

impl InteractiveCommand for MayRead {
    fn prompt(&self) -> String {
        self.asked.says()
    }

    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn on_enter(&mut self) -> CommandStep {
        self.refused()
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        let question = DialogControl::StyledText { text: self.asked.says(), style: TextStyle::Warning, align_h: None };
        let title = if self.asked.post.is_some() { tr_format!("Zoeken bij {}?", "Send a search to {}?", self.asked.host) } else { tr_format!("Lezen van {}?", "Read from {}?", self.asked.host) };
        Some(DialogDef::new(title).width(560.0).with_control(question).submit_label(tr_format!("Toestaan: {}", "Allow: {}", self.asked.host)).cancel_label(tr("Niet toestaan", "Do not allow")))
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(_) = response else { return self.refused() };
        if self.came_too_recently_to_be_answered() {
            return CommandStep::NeedPoint;
        }
        self.answered = true;
        match self.asked.allowed() {
            Ok(says) => bridge::push_info(&says),
            Err(why) => bridge::push_error(&why),
        }
        crate::panel::asks();
        CommandStep::Done
    }
}

pub fn keeping_its_spaces(message: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut told = 0;
    for (at, _) in message.match_indices("GIS_").chain(message.match_indices("CIV_")).collect::<std::collections::BTreeMap<_, _>>() {
        let before = message[..at].chars().next_back();
        let name = message[at..].find(|c: char| !c.is_ascii_uppercase() && !c.is_ascii_digit() && c != '_').map_or("", |end| &message[at + end..]);
        let takes_words = name.strip_prefix(' ').and_then(|rest| rest.split_whitespace().next()).is_some_and(is_an_argument);
        if takes_words && !before.is_some_and(|c| c == '>' || c == '_' || c == '/' || c.is_alphanumeric()) {
            out.push_str(&message[told..at]);
            out.push('>');
            told = at;
        }
    }
    if told == 0 && out.is_empty() {
        return Cow::Borrowed(message);
    }
    out.push_str(&message[told..]);
    Cow::Owned(out)
}

fn is_an_argument(word: &str) -> bool {
    if word.starts_with('[') || word.starts_with("x,y") {
        return true;
    }
    let bare = word.trim_start_matches('(');
    bare.starts_with(['<', '"']) || bare.contains('=') || (bare.len() > 1 && bare.trim_end_matches([',', '.', ';', ':', ')']).chars().all(|c| c.is_ascii_uppercase()))
        || bare.starts_with(|c: char| c == '-' || c.is_ascii_digit())
}
