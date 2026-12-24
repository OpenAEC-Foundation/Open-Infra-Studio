use std::path::{Path, PathBuf};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, Mutex};

use serde::Serialize;

use crate::lang::tr;
use crate::sources::form::{Delivery, Form, Subject};

static SHIPPED: LazyLock<Vec<(Form, bool)>> = LazyLock::new(|| {
    let texts: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/forms.rs"));
    texts.iter().filter_map(|(_, text)| Form::parse(text, crate::sources::forms::kinds()).ok().map(|form| { let checked = crate::sources::forms::checked(&form, text); (form, checked) })).collect()
});

const BEFORE_THINGS: [&str; 2] = ["ahn4", "terrain-tiles"];

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Kept {
    pub id: String,
    pub name: String,
    pub finished: bool,
    pub own: bool,
    pub delivery: Delivery,
    pub subject: Option<Subject>,
    pub coverage: Option<[f64; 4]>,
    pub key: Option<String>,
    pub provider: String,
    pub words: String,
    pub terms: Option<String>,
    pub note: Option<String>,
}

impl Kept {
    fn of(form: &Form, finished: bool, own: bool) -> Kept {
        let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
        let provider = form.provider.clone().unwrap_or_else(|| form.attribution.clone());
        Kept {
            name: form.called(language).to_owned(),
            words: [form.id.as_str(), provider.as_str(), form.attribution.as_str()].into_iter().chain(form.name.values().chain(form.label.values()).map(String::as_str)).collect::<Vec<_>>().join(" ").to_lowercase(),
            id: form.id.clone(),
            delivery: form.delivery,
            subject: form.subject,
            coverage: form.coverage.as_ref().map(|c| c.bbox),
            key: form.key.as_ref().map(|k| k.name.clone()),
            terms: form.terms_note(),
            note: form.reading_note().map(str::to_owned),
            provider,
            finished,
            own,
        }
    }
}

fn folder(finished: bool) -> PathBuf {
    let forms = crate::gis::servers::config_dir().join("forms");
    if finished { forms } else { forms.join("unfinished") }
}

fn own_folders() -> impl Iterator<Item = bool> {
    [true, false].into_iter().filter(|_| crate::settings::things())
}

fn file(id: &str, finished: bool) -> Result<PathBuf, String> {
    let safe = !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')) && !id.starts_with('.');
    if !safe {
        return Err(format!("{id} · {}", tr("geen geldige id voor een formulier: alleen kleine letters, cijfers, - _ en ., zoals ottawa-trees", "not a valid form id: only lowercase letters, digits, - _ and ., such as ottawa-trees")));
    }
    Ok(folder(finished).join(format!("{id}.json")))
}

pub fn is_shipped(id: &str) -> bool {
    SHIPPED.iter().any(|(form, _)| form.id == id)
}

pub fn free(base: &str) -> String {
    let taken = |id: &str| [true, false].into_iter().any(|finished| file(id, finished).is_ok_and(|path| path.exists())) || is_shipped(id);
    (1..).map(|n| if n == 1 { base.to_owned() } else { format!("{base}-{n}") }).find(|id| !taken(id)).unwrap_or_default()
}

pub(super) fn write(path: &Path, document: &impl Serialize) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(document).map_err(|e| e.to_string())?;
    write_bytes(path, &json)
}

fn write_bytes(path: &Path, json: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().unwrap_or(path)).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, json).and_then(|()| std::fs::rename(&temporary, path)).map_err(|e| e.to_string())
}

pub(super) fn save_checked(id: &str, text: &str) -> Result<PathBuf, String> {
    let path = file(id, true)?;
    write_bytes(&path, text.as_bytes())?;
    let _ = std::fs::remove_file(file(id, false)?);
    Ok(path)
}

pub fn keep(form: &Form) -> Result<PathBuf, String> {
    let path = file(&form.id, false)?;
    write(&path, form)?;
    Ok(path)
}

pub fn path_of(id: &str) -> Result<PathBuf, String> {
    for finished in [true, false] {
        let path = file(id, finished)?;
        if path.exists() {
            return Ok(path);
        }
    }
    Err(format!("{id} · {}", tr("geen eigen bron met deze naam", "no own source with this name")))
}

pub fn shipped() -> impl Iterator<Item = &'static Form> {
    let things = crate::settings::things();
    SHIPPED.iter().filter(move |(form, checked)| offered(&form.id) && (*checked || !things)).map(|(form, _)| form)
}

fn offered(id: &str) -> bool {
    crate::settings::things() || BEFORE_THINGS.contains(&id)
}

pub fn delivering(delivery: Delivery) -> Vec<Form> {
    list().into_iter().filter(|k| k.finished && k.delivery == delivery && offered(&k.id)).filter_map(|k| open(&k.id).ok().map(|(form, _)| form)).collect()
}

fn finished(saved: bool, form: &Form, text: &str) -> bool {
    saved && crate::sources::forms::checked(form, text)
}

pub fn open(id: &str) -> Result<(Form, bool), String> {
    let mut own = None;
    for saved in own_folders() {
        let path = file(id, saved)?;
        if let Ok(text) = std::fs::read_to_string(&path) {
            match serde_json::from_str::<Form>(&text) {
                Ok(form) if finished(saved, &form, &text) => return Ok((form, true)),
                read => own = own.or(Some(read.map(|form| (form, false)).map_err(|e| format!("{} · {e}", path.display())))),
            }
        }
    }
    if let Some(form) = shipped().find(|form| form.id == id) {
        return Ok((form.clone(), true));
    }
    own.unwrap_or_else(|| Err(format!("{id} · {}", tr("geen bron met deze naam", "no source with this name"))))
}

pub fn unfinished() -> String {
    tr("Deze bron is nog niet af. Maak hem eerst af en sla hem op.", "This source is not finished yet. Finish it and save it first.").to_owned()
}

pub fn copy(id: &str) -> Result<String, String> {
    let (mut form, finished) = open(id)?;
    form.id = free(&format!("{id}-copy"));
    for name in form.name.values_mut() {
        name.push_str(" (copy)");
    }
    write(&file(&form.id, finished)?, &form)?;
    Ok(form.id)
}

pub fn delete(id: &str) -> Result<(), String> {
    let deleted = open(id).map(|(form, _)| form);
    for finished in [true, false] {
        let path = file(id, finished)?;
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("{} · {e}", path.display()))?;
        }
    }
    let keyed = |form: &Form| if form.key.is_some() { form.named_origins() } else { Vec::new() };
    let mut unused = deleted.as_ref().map(keyed).unwrap_or_default();
    if !unused.is_empty() {
        let used: BTreeSet<String> = list().iter().filter(|kept| kept.key.is_some()).filter_map(|kept| open(&kept.id).ok()).flat_map(|(form, _)| keyed(&form)).collect();
        unused.retain(|origin| !used.contains(origin));
    }
    if unused.is_empty() { Ok(()) } else { change_keys(|keys| keys.retain(|origin, _| !unused.contains(origin))) }
}

pub fn list() -> Vec<Kept> {
    let mut kept = Vec::new();
    for saved in own_folders() {
        let Ok(entries) = std::fs::read_dir(folder(saved)) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some((form, text)) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Form>(&t).ok().map(|f| (f, t))) else { continue };
            let finished = finished(saved, &form, &text);
            kept.push(Kept::of(&form, finished, true));
        }
    }
    let own: BTreeSet<String> = kept.iter().filter(|k| k.finished).map(|k| k.id.clone()).collect();
    kept.extend(shipped().filter(|form| !own.contains(&form.id)).map(|form| Kept::of(form, true, false)));
    kept.sort_by(|a, b| (!a.finished, a.name.to_lowercase(), &a.id).cmp(&(!b.finished, b.name.to_lowercase(), &b.id)));
    kept
}

#[derive(Clone, Debug, PartialEq)]
pub enum SavedKey {
    None,
    ForOtherAddresses,
    Released(String),
}

impl SavedKey {
    pub fn released(self) -> Option<String> {
        match self {
            SavedKey::Released(value) => Some(value),
            _ => None,
        }
    }
}

type Keys = BTreeMap<String, String>;

static ASKED_FOR: Mutex<Option<String>> = Mutex::new(None);

fn key_file() -> PathBuf {
    crate::settings::path().with_file_name("keys.json")
}

fn read_keys() -> Result<Keys, String> {
    let path = key_file();
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} · {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Keys::new()),
        Err(e) => Err(format!("{} · {e}", path.display())),
    }
}

fn change_keys(edit: impl FnOnce(&mut Keys)) -> Result<(), String> {
    let path = key_file();
    let _lock = crate::settings::hold(&path)?;
    let mut keys = read_keys()?;
    edit(&mut keys);
    crate::settings::write_private(&path, &serde_json::to_vec_pretty(&keys).map_err(|e| e.to_string())?)
}

fn take_keys_out_of_settings() -> Result<(), String> {
    let settings = crate::settings::path();
    let Some(serde_json::Value::Object(old)) = std::fs::read_to_string(&settings).ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|mut settings| settings.get_mut("keys").map(serde_json::Value::take)) else { return Ok(()) };
    change_keys(|keys| {
        for (id, saved) in &old {
            let (value, origins) = match saved.as_str() {
                Some(value) => (value, open(id).map(|(form, _)| form.named_origins()).unwrap_or_default()),
                None => (saved["value"].as_str().unwrap_or_default(), saved["origins"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_owned)).collect()),
            };
            for origin in origins.into_iter().filter(|_| !value.is_empty()) {
                keys.entry(origin).or_insert_with(|| value.to_owned());
            }
        }
    })?;
    crate::settings::update(&settings, |settings| {
        settings.remove("keys");
    })
}

fn keys() -> Keys {
    let _ = take_keys_out_of_settings();
    read_keys().unwrap_or_default()
}

pub fn key_for(form: &Form) -> SavedKey {
    let keys = keys();
    let named = form.named_origins();
    let given: BTreeSet<Option<&String>> = named.iter().map(|origin| keys.get(origin)).collect();
    match given.first() {
        Some(Some(value)) if given.len() == 1 => SavedKey::Released((*value).clone()),
        _ if given.iter().any(Option::is_some) => SavedKey::ForOtherAddresses,
        _ => SavedKey::None,
    }
}

pub fn key_at(address: &str) -> Option<String> {
    keys().remove(&crate::gis::http::origin(address)?)
}

pub fn own_key(id: &str) -> SavedKey {
    open(id).map_or(SavedKey::None, |(form, _)| key_for(&form))
}

pub fn save_key(origins: Vec<String>, value: &str) -> Result<(), String> {
    take_keys_out_of_settings()?;
    change_keys(|keys| keys.extend(origins.into_iter().map(|origin| (origin, value.to_owned()))))
}

pub fn ask_for_key(address: &str) {
    *ASKED_FOR.lock().unwrap() = crate::gis::http::origin(address);
}

pub fn asked_for_key() -> Option<String> {
    ASKED_FOR.lock().unwrap().clone()
}

pub fn key_asked_for_is_given(value: &str) -> Result<(), String> {
    let origin = asked_for_key();
    save_key(origin.into_iter().collect(), value)?;
    ASKED_FOR.lock().unwrap().take();
    Ok(())
}

pub fn no_key_in(args: &crate::civiel::api::Args) -> Result<(), String> {
    match args.str("KEY") {
        Some(_) => Err(tr("Een sleutel hoort niet in een opdracht: daar blijft hij in de geschiedenis staan. Vul hem in het paneel Bronnen in (GIS_SOURCE).", "A key does not belong in a command: it would stay in the history. Fill it in on the Sources panel (GIS_SOURCE).").into()),
        None => Ok(()),
    }
}
