use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::bridge;
use crate::gis::http::{OwnFile, Place};
use crate::identity::DrawingId;
use crate::lang::tr;
use crate::sources::form::Form;
use crate::sources::reader::{ReadFrom, Reader, Remembered};
use crate::sources::store;

pub const TECHNIQUES: [&str; 3] = ["parquet", "cog", "file"];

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

fn located(form: &Form) -> Result<Place, String> {
    let known = Reader::of(form).and_then(|reader| chosen(&reader, &form.url));
    let place = match (&form.read_from, known) {
        (ReadFrom::Picked(path), _) => Some(Place::picked(path)),
        (_, Some(known)) => Some(known),
        (ReadFrom::FormFile(path), None) => path.parent().and_then(|folder| Place::beside(folder, &form.url).ok()),
        (ReadFrom::Drawing(_) | ReadFrom::Program | ReadFrom::Typed { .. }, None) => None,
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
    format!("{} >GIS_FORM_FILE FORM={reference} FILE=\"<{}>\"", tr("Heb je het, wijs het dan aan:", "If you have it, point at it:"), tr("het hele pad", "the whole path"))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_the_drawing: Option<PathBuf>,
    #[serde(flatten)]
    place: Place,
}

pub(super) const CHOICES: Remembered = Remembered("files.json");

fn chosen(reader: &Reader, name: &str) -> Option<Place> {
    let choice: Choice = serde_json::from_value(CHOICES.of(&key_in(reader, DrawingId::read().stored())?)?).ok()?;
    if choice.name != name {
        return None;
    }
    let seen_from_the_drawing = |way: &Path| {
        let path = folder_of_the_drawing()?.join(way);
        Place::beside(path.parent()?, path.file_name()?.to_str()?).ok().filter(|place| place.open().is_ok())
    };
    match (&choice.from_the_drawing, reader) {
        (Some(way), _) => Some(seen_from_the_drawing(way).unwrap_or(choice.place)),
        (None, Reader::Drawing(_)) => Some(choice.place).filter(|place| seen_from_the_drawing(Path::new(name)).is_none_or(|beside| beside.is_the_file_of(place))),
        _ => Some(choice.place),
    }
}

fn key_in(reader: &Reader, drawing: Option<Uuid>) -> Option<String> {
    match reader {
        Reader::Drawing(_) => Some(format!("{}:{}", reader.key(), drawing?)),
        _ => Some(reader.key()),
    }
}

fn folder_of_the_drawing() -> Option<PathBuf> {
    bridge::target()?.doc_path?.parent().map(Path::to_owned)
}

fn the_way_from(folder: &Path, file: &Path) -> Option<PathBuf> {
    let shared = folder.components().zip(file.components()).take_while(|(one, other)| one == other).count();
    let has_a_folder_in_common = file.components().take(shared).any(|part| matches!(part, Component::Normal(_)));
    let up = folder.components().skip(shared).map(|_| Component::ParentDir);
    has_a_folder_in_common.then(|| up.chain(file.components().skip(shared)).collect())
}

fn choose(reader: &Reader, name: &str, place: Place) -> Result<(), String> {
    let drawing = DrawingId::read();
    let is_in_the_drawing = matches!(reader, Reader::Drawing(_));
    if is_in_the_drawing {
        drawing.keep()?;
    }
    let from_the_drawing = folder_of_the_drawing().filter(|_| is_in_the_drawing).and_then(|folder| the_way_from(&folder, place.path()));
    let written = serde_json::to_value(Choice { name: name.to_owned(), from_the_drawing, place }).map_err(|_| format!("{name} · {}", tr("deze naam is niet te bewaren", "this name cannot be kept")))?;
    CHOICES.put(&key_in(reader, Some(drawing.id)).unwrap_or_default(), written)
}

pub(super) fn hand_over(form: &Form, to: &Reader) -> Result<(), String> {
    match of(form) {
        Some(OwnFile { name, place: Ok(place) }) => choose(to, &name, place),
        _ => key_in(to, DrawingId::read().stored()).map_or(Ok(()), |key| CHOICES.forget(&key)),
    }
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
