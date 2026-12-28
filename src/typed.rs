use std::borrow::Cow;

use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue};
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand};

use crate::{bridge, civiel::api::CHOSEN_FILE, lang::tr};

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
