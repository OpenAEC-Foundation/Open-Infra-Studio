use std::path::{Path, PathBuf};

use std::collections::BTreeSet;
use std::sync::LazyLock;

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
            subject: form.about(crate::sources::forms::kinds()),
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
    if let SavedKey::Released(value) = own_key(id) {
        save_key(&form, &value)?;
    }
    Ok(form.id)
}

pub fn delete(id: &str) -> Result<(), String> {
    for finished in [true, false] {
        let path = file(id, finished)?;
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("{} · {e}", path.display()))?;
        }
    }
    if saved(id).is_some() {
        crate::settings::update(&crate::settings::path(), |settings| {
            if let Some(keys) = settings.get_mut("keys").and_then(|k| k.as_object_mut()) {
                keys.remove(id);
            }
        })?;
    }
    Ok(())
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

fn saved(id: &str) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(crate::settings::path()).ok()?;
    let mut settings: serde_json::Value = serde_json::from_str(&text).ok()?;
    settings.get_mut("keys")?.get_mut(id).map(serde_json::Value::take)
}

pub fn key_for(form: &Form) -> SavedKey {
    let saved = saved(&form.id).unwrap_or_default();
    let (value, trusted) = match saved.as_str() {
        Some(value) => (value, open(&form.id).map(|(own, _)| own.named_origins()).unwrap_or_default()),
        None => (saved["value"].as_str().unwrap_or_default(), saved["origins"].as_array().into_iter().flatten().filter_map(|o| o.as_str().map(str::to_owned)).collect()),
    };
    let named = form.named_origins();
    match value {
        "" => SavedKey::None,
        _ if named.is_empty() || named.iter().any(|o| !trusted.contains(o)) => SavedKey::ForOtherAddresses,
        value => SavedKey::Released(value.to_owned()),
    }
}

pub fn own_key(id: &str) -> SavedKey {
    open(id).map_or(SavedKey::None, |(form, _)| key_for(&form))
}

pub fn save_key(form: &Form, value: &str) -> Result<(), String> {
    crate::settings::update(&crate::settings::path(), |settings| {
        let keys = settings.entry("keys").or_insert_with(|| serde_json::json!({}));
        if let Some(keys) = keys.as_object_mut() {
            keys.insert(form.id.clone(), serde_json::json!({"value": value, "origins": form.named_origins()}));
        }
    })
}
