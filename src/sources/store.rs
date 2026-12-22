use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::lang::tr;
use crate::sources::form::{Form, Subject};

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Kept {
    pub id: String,
    pub name: String,
    pub finished: bool,
    pub subject: Option<Subject>,
    pub coverage: Option<[f64; 4]>,
    pub key: Option<String>,
    pub provider: String,
    pub words: String,
    pub terms: Option<String>,
}

fn folder(finished: bool) -> PathBuf {
    let forms = crate::gis::servers::config_dir().join("forms");
    if finished { forms } else { forms.join("unfinished") }
}

fn file(id: &str, finished: bool) -> Result<PathBuf, String> {
    let safe = !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')) && !id.starts_with('.');
    if !safe {
        return Err(format!("{id} · {}", tr("geen geldige id voor een formulier: alleen kleine letters, cijfers, - _ en ., zoals ottawa-trees", "not a valid form id: only lowercase letters, digits, - _ and ., such as ottawa-trees")));
    }
    Ok(folder(finished).join(format!("{id}.json")))
}

pub fn free(base: &str) -> String {
    let taken = |id: &str| [true, false].into_iter().any(|finished| file(id, finished).is_ok_and(|path| path.exists()));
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

fn finished(saved: bool, form: &Form, text: &str) -> bool {
    saved && crate::sources::forms::checked(form, text)
}

pub fn open(id: &str) -> Result<(Form, bool), String> {
    for saved in [true, false] {
        let path = file(id, saved)?;
        if let Ok(text) = std::fs::read_to_string(&path) {
            let form: Form = serde_json::from_str(&text).map_err(|e| format!("{} · {e}", path.display()))?;
            let finished = finished(saved, &form, &text);
            return Ok((form, finished));
        }
    }
    Err(format!("{id} · {}", tr("geen eigen bron met deze naam", "no own source with this name")))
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
    for saved in [true, false] {
        let Ok(entries) = std::fs::read_dir(folder(saved)) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some((form, text)) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Form>(&t).ok().map(|f| (f, t))) else { continue };
            let finished = finished(saved, &form, &text);
            let name = form.name.get(if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" }).or_else(|| form.name.get("en")).cloned().unwrap_or_else(|| form.id.clone());
            let provider = form.provider.clone().unwrap_or_else(|| form.attribution.clone());
            let words = [form.id.as_str(), provider.as_str(), form.attribution.as_str()].into_iter().map(str::to_owned).chain(form.name.values().cloned()).collect::<Vec<_>>().join(" ").to_lowercase();
            let terms = form.terms_note();
            kept.push(Kept { id: form.id, name, finished, subject: form.subject, coverage: form.coverage.map(|c| c.bbox), key: form.key.map(|k| k.name), provider, words, terms });
        }
    }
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
