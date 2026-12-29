use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::gis::http::{OwnFile, Place};
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::store;

pub const TECHNIQUES: [&str; 3] = ["parquet", "cog", "file"];

#[derive(Clone, Debug, Default)]
pub enum ReadFrom {
    #[default]
    Elsewhere,
    FormFile(PathBuf),
    Drawing(String),
    Picked(PathBuf),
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
    is_name(&form.url).then(|| OwnFile { name: form.url.clone(), place: located(form) })
}

pub fn said(form: &Form) -> Option<String> {
    let place = of(form)?.place.ok()?;
    Some(format!("{} · {} {}", form.id, tr("gelezen uit jouw bestand", "read from your file"), place.name()))
}

enum Reader {
    Installed(String),
    Elsewhere(PathBuf),
    Drawing(String),
}

impl Reader {
    fn of(form: &Form) -> Option<Reader> {
        match &form.read_from {
            ReadFrom::FormFile(path) if path.parent().is_some_and(store::is_own_folder) => Some(Reader::Installed(path.file_stem()?.to_str()?.to_owned())),
            ReadFrom::FormFile(path) => Some(Reader::Elsewhere(path.canonicalize().ok()?)),
            ReadFrom::Drawing(digest) => Some(Reader::Drawing(digest.clone())),
            ReadFrom::Picked(_) | ReadFrom::Elsewhere => None,
        }
    }

    fn key(&self) -> String {
        match self {
            Reader::Installed(id) => id.clone(),
            Reader::Elsewhere(path) => format!("form:{}", path.display()),
            Reader::Drawing(digest) => format!("drawing:{digest}"),
        }
    }
}

fn located(form: &Form) -> Result<Place, String> {
    let known = Reader::of(form).and_then(|reader| chosen(&reader, &form.url));
    let place = match (&form.read_from, known) {
        (ReadFrom::Picked(path), _) => Some(Place::picked(path)),
        (_, Some(known)) => Some(known),
        (ReadFrom::FormFile(path), None) => path.parent().and_then(|folder| Place::beside(folder, &form.url).ok()),
        (ReadFrom::Drawing(_) | ReadFrom::Elsewhere, None) => None,
    };
    match place.map(|place| place.open().map(|_| place)) {
        Some(Ok(place)) => Ok(place),
        Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{} · {e}. {}", form.id, how_to_pick(form))),
        _ => Err(format!("{} · {} {}. {}", form.id, form.url, tr("is een eigen bestand en staat niet op deze computer, of is hier niet aangewezen voor dit formulier", "is somebody's own file and is not on this computer, or was not pointed at here for this form"), how_to_pick(form))),
    }
}

fn how_to_pick(form: &Form) -> String {
    let reference = match &form.read_from {
        ReadFrom::FormFile(path) if !path.parent().is_some_and(store::is_own_folder) => format!("\"<{}>\"", tr("het formulierbestand", "the form file")),
        _ => form.id.clone(),
    };
    format!("{} GIS_FORM_FILE FORM={reference} FILE=\"<{}>\"", tr("Heb je het, wijs het dan aan:", "If you have it, point at it:"), tr("het hele pad", "the whole path"))
}

pub fn read_the_same(one: &Form, other: &Form) -> bool {
    located(one).ok().zip(located(other).ok()).is_some_and(|(one, other)| one.is_the_file_of(&other))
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
    Err(format!("{} · {}", path.file_name().unwrap_or_default().to_string_lossy(), tr("geef het bestand een naam met een uitgang en zonder / \\ : * ? \" < > | # { }", "give the file a name with an ending and without / \\ : * ? \" < > | # { }")))
}

#[derive(Deserialize, Serialize)]
struct Choice {
    name: String,
    #[serde(flatten)]
    place: Place,
}

fn choices() -> PathBuf {
    crate::settings::path().with_file_name("files.json")
}

fn chosen(reader: &Reader, name: &str) -> Option<Place> {
    let mut all: Json = serde_json::from_str(&std::fs::read_to_string(choices()).ok()?).ok()?;
    let choice: Choice = serde_json::from_value(all[reader.key()].take()).ok()?;
    (choice.name == name).then_some(choice.place)
}

fn change(edit: impl FnOnce(&mut Map<String, Json>)) -> Result<(), String> {
    let path = choices();
    let _lock = crate::settings::hold(&path)?;
    crate::settings::update(&path, edit)
}

fn choose(reader: &Reader, name: &str, place: Place) -> Result<(), String> {
    let written = serde_json::to_value(Choice { name: name.to_owned(), place }).map_err(|_| format!("{name} · {}", tr("deze naam is niet te bewaren", "this name cannot be kept")))?;
    change(|all| {
        all.insert(reader.key(), written);
    })
}

fn forget_choice(reader: &Reader) -> Result<(), String> {
    if !choices().exists() {
        return Ok(());
    }
    change(|all| {
        all.remove(&reader.key());
    })
}

fn hand_over(form: &Form, to: Reader) -> Result<(), String> {
    match of(form) {
        Some(OwnFile { name, place: Ok(place) }) => choose(&to, &name, place),
        _ => forget_choice(&to),
    }
}

pub fn installed_as(id: &str, form: &Form) -> Result<(), String> {
    hand_over(form, Reader::Installed(id.to_owned()))
}

pub fn drawn_as(digest: String, form: &Form) -> Result<(), String> {
    if is_name(&form.url) { hand_over(form, Reader::Drawing(digest)) } else { Ok(()) }
}

pub fn forget(id: &str) -> Result<(), String> {
    forget_choice(&Reader::Installed(id.to_owned()))
}

pub fn point(forms: &[&Form], text: &str) -> Result<String, String> {
    let path = pointed_at(text).ok_or_else(|| format!("FILE={text} · {}", tr("geen bestand op deze computer; geef het hele pad", "no file on this computer; give the whole path")))?;
    let ending = |path: &Path| path.extension().map(|ending| ending.to_ascii_lowercase());
    let id = forms.first().map_or("", |form| form.id.as_str());
    let named: Vec<&&Form> = forms.iter().filter(|form| is_name(&form.url)).collect();
    let fitting: Vec<&&&Form> = named.iter().filter(|form| ending(Path::new(&form.url)) == ending(&path)).collect();
    if fitting.is_empty() {
        return Err(match named.as_slice() {
            [] => format!("{id} · {}", tr("dit formulier leest geen eigen bestand", "this form reads no file of your own")),
            [form, ..] => format!("{id} · {} {}; {}", tr("dit formulier leest", "this form reads"), form.url, tr("wijs een bestand met dezelfde uitgang aan", "point at a file with the same ending")),
        });
    }
    for form in fitting {
        let reader = Reader::of(form).ok_or_else(|| format!("{id} · {}", tr("dit formulier staat niet in een bestand en niet in de tekening", "this form is in no file and not in the drawing")))?;
        choose(&reader, &form.url, Place::picked(&path))?;
    }
    Ok(Place::picked(&path).name())
}
