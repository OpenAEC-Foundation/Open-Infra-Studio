use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as Json};

use crate::gis::http::OwnFile;
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::store;

pub const TECHNIQUES: [&str; 3] = ["parquet", "cog", "file"];

#[derive(Clone, Debug, Default)]
pub enum ReadFrom {
    #[default]
    Elsewhere,
    Folder(PathBuf),
    Chosen(PathBuf),
}

impl PartialEq for ReadFrom {
    fn eq(&self, _: &ReadFrom) -> bool {
        true
    }
}

pub fn is_name(url: &str) -> bool {
    let refused = |c: char| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '{' | '}');
    let has_an_ending = Path::new(url).file_stem().zip(Path::new(url).extension()).is_some();
    has_an_ending && !url.starts_with('.') && !url.ends_with(['.', ' ']) && url.trim() == url && !url.contains(refused)
}

pub fn of(form: &Form) -> Option<OwnFile> {
    is_name(&form.url).then(|| OwnFile { name: form.url.clone(), path: located(form) })
}

pub fn said(form: &Form) -> Option<String> {
    let path = of(form)?.path.ok()?;
    Some(format!("{} · {} {}", form.id, tr("gelezen uit jouw bestand", "read from your file"), shown(&path)))
}

fn shown(path: &Path) -> String {
    let path = path.display().to_string();
    path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path)
}

fn located(form: &Form) -> Result<PathBuf, String> {
    let (brought, from_outside) = match &form.read_from {
        ReadFrom::Chosen(path) => return Ok(path.clone()),
        ReadFrom::Folder(folder) => (inside(folder, &form.url), !store::is_own_folder(folder)),
        ReadFrom::Elsewhere => (None, false),
    };
    let chosen = chosen(&form.id, &form.url).filter(|path| path.is_file());
    match (chosen, brought) {
        (Some(chosen), Some(brought)) if from_outside && !is_same_file(&chosen, &brought) => Err(format!(
            "{} · {} {}, {} {}. {} GIS_FORM_FILE FORM={} FILE=\"{}\"",
            form.id, tr("onder deze naam leest deze computer al", "under this name this computer already reads"), shown(&chosen), tr("en naast dit formulier ligt", "and beside this form lies"), shown(&brought),
            tr("Geef dit formulier een eigen id, of kies zijn bestand voortaan voor beide:", "Give this form an id of its own, or choose its file for both from now on:"), form.id, shown(&brought),
        )),
        (Some(chosen), _) => Ok(chosen),
        (None, Some(brought)) => {
            choose(&form.id, &form.url, &brought)?;
            Ok(brought)
        }
        (None, None) => Err(format!(
            "{} · {} {}. {} GIS_FORM_FILE FORM={} FILE=\"<{}>\"",
            form.id, form.url, tr("is een eigen bestand en staat niet op deze computer", "is somebody's own file and is not on this computer"),
            tr("Heb je het, wijs het dan aan:", "If you have it, point at it:"), form.id, tr("het hele pad", "the whole path"),
        )),
    }
}

fn is_same_file(one: &Path, other: &Path) -> bool {
    one == other || one.canonicalize().ok().zip(other.canonicalize().ok()).is_some_and(|(one, other)| one == other)
}

fn inside(folder: &Path, name: &str) -> Option<PathBuf> {
    let path = folder.join(name);
    let (whole, folder) = (path.canonicalize().ok()?, folder.canonicalize().ok()?);
    (whole.is_file() && whole.parent() == Some(folder.as_path())).then_some(path)
}

pub fn pointed_at(text: &str) -> Option<PathBuf> {
    let path = Path::new(text.trim().trim_matches(['"', '\'']));
    (path.is_absolute() && path.is_file()).then(|| path.to_owned())
}

pub fn name_of(path: &Path) -> Result<String, String> {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    if is_name(name) {
        return Ok(name.to_owned());
    }
    Err(format!("{} · {}", shown(path), tr("geef het bestand een naam met een uitgang en zonder / \\ : * ? \" < > | # { }", "give the file a name with an ending and without / \\ : * ? \" < > | # { }")))
}

fn choices() -> PathBuf {
    crate::settings::path().with_file_name("files.json")
}

fn chosen(id: &str, name: &str) -> Option<PathBuf> {
    let all: Json = serde_json::from_str(&std::fs::read_to_string(choices()).ok()?).ok()?;
    all[id][name].as_str().map(PathBuf::from)
}

fn change(edit: impl FnOnce(&mut Map<String, Json>)) -> Result<(), String> {
    let path = choices();
    let _lock = crate::settings::hold(&path)?;
    crate::settings::update(&path, edit)
}

pub fn choose(id: &str, name: &str, path: &Path) -> Result<(), String> {
    let written = path.to_str().ok_or_else(|| format!("{} · {}", shown(path), tr("deze naam is niet te bewaren", "this name cannot be kept")))?;
    change(|all| {
        let of_the_form = all.entry(id).or_insert_with(|| json!({}));
        if !of_the_form.is_object() {
            *of_the_form = json!({});
        }
        of_the_form[name] = json!(written);
    })
}

pub fn forget(id: &str) -> Result<(), String> {
    if !choices().exists() {
        return Ok(());
    }
    change(|all| {
        all.remove(id);
    })
}

pub fn point(id: &str, names: &[String], text: &str) -> Result<PathBuf, String> {
    let path = pointed_at(text).ok_or_else(|| format!("FILE={text} · {}", tr("geen bestand op deze computer; geef het hele pad", "no file on this computer; give the whole path")))?;
    let ending = |name: &str| Path::new(name).extension().map(|ending| ending.to_ascii_lowercase());
    let named: Vec<&String> = names.iter().filter(|name| is_name(name)).collect();
    let same_name = named.iter().find(|name| path.file_name().is_some_and(|file| file == name.as_str()));
    let Some(name) = same_name.or_else(|| named.iter().find(|name| ending(name) == ending(&path.to_string_lossy()))) else {
        return Err(match named.as_slice() {
            [] => format!("{id} · {}", tr("dit formulier leest geen eigen bestand", "this form reads no file of your own")),
            [name, ..] => format!("{id} · {} {name}; {}", tr("dit formulier leest", "this form reads"), tr("wijs een bestand met dezelfde uitgang aan", "point at a file with the same ending")),
        });
    };
    choose(id, name, &path)?;
    Ok(path)
}
