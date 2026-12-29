use std::path::{Path, PathBuf};

use ocs_plugin_api::host::XRecordEntry;
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::bridge;
use crate::gis::http::{FileId, OwnFile, Place};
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

pub fn selected(form: &Form) -> Option<Place> {
    of(form)?.place.ok()
}

pub fn said(form: &Form) -> Option<String> {
    let place = selected(form)?;
    Some(format!("{} · {} {}", form.id, tr("gelezen uit jouw bestand", "read from your file"), place.path().display()))
}

fn located(form: &Form) -> Result<Place, String> {
    let known = Reader::of(form).and_then(|reader| chosen(&reader, &form.url)).transpose().map_err(|why| format!("{} · {why} {}", form.id, how_to_pick(form)))?;
    let place = match (&form.read_from, known) {
        (ReadFrom::Picked(path), _) => Some(Place::picked(path)),
        (_, Some(known)) => Some(known),
        (ReadFrom::FormFile(path), None) => path.parent().and_then(|folder| Place::beside(folder, &form.url).ok()),
        (ReadFrom::Drawing { .. } | ReadFrom::Program | ReadFrom::Typed { .. }, None) => None,
    };
    if let Some(place) = place {
        let file = place.open().map_err(|e| format!("{} · {} · {e}. {}", form.id, place.path().display(), how_to_pick(form)))?;
        if file.metadata().is_ok_and(|about| about.len() == 0) {
            return Err(format!("{} · {} {}", form.id, place.path().display(), tr("is leeg", "is empty")));
        }
        return Ok(place);
    }
    Err(format!("{} · {} {}. {}", form.id, form.url, tr("is hier nog niet aangewezen voor dit formulier", "has not been pointed at here for this form"), how_to_pick(form)))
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
    #[serde(flatten)]
    place: Place,
    #[serde(skip_serializing_if = "Option::is_none")]
    relative: Option<Relative>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_id: Option<FileId>,
}

#[derive(Deserialize, Serialize)]
struct Relative {
    up: usize,
    down: PathBuf,
}

impl Relative {
    fn to(file: &Path) -> Option<Relative> {
        let source = file.parent()?.canonicalize().ok()?;
        let drawing = drawing_folder()?;
        let (up, common) = drawing.ancestors().enumerate().find(|(_, parent)| source.starts_with(parent))?;
        Some(Relative { up, down: source.strip_prefix(common).ok()?.to_owned() })
    }
}

pub(super) const CHOICES: Remembered = Remembered("files.json");

fn marks() -> Vec<String> {
    vec!["OPENINFRA".into(), "FILE".into()]
}

fn drawing_folder() -> Option<PathBuf> {
    bridge::target()?.doc_path?.parent()?.canonicalize().ok()
}

fn mark_of(digest: &str) -> Option<(Uuid, Option<String>)> {
    let (_, entries) = bridge::xrecords_read(&marks(), &[digest]).ok()?.pop()?;
    let mark = Uuid::parse_str(entries.first()?.value.as_string()?).ok()?;
    let location = entries.get(1).and_then(|entry| entry.value.as_string()).map(str::to_owned);
    Some((mark, location))
}

fn chosen(reader: &Reader, name: &str) -> Option<Result<Place, String>> {
    let key = match reader {
        Reader::Drawing(digest) => format!("{}:file:{}", reader.key(), mark_of(digest)?.0),
        _ => reader.key(),
    };
    let choice: Choice = serde_json::from_value(CHOICES.of(&key)?).ok()?;
    if choice.name != name {
        return None;
    }
    Some(match reader {
        Reader::Drawing(_) => choice.in_drawing(),
        _ => Ok(choice.place),
    })
}

impl Choice {
    fn location(&self, mark: Uuid) -> Option<String> {
        let relative = self.relative.as_ref()?;
        let mut digest = Context::new(&SHA256);
        digest.update(mark.as_bytes());
        digest.update(&(relative.up as u64).to_le_bytes());
        for part in relative.down.iter().chain([self.place.path().file_name()?]) {
            digest.update(b"/");
            digest.update(part.to_str()?.as_bytes());
        }
        Some(hex::encode(digest.finish()))
    }

    fn in_drawing(self) -> Result<Place, String> {
        let Some(other) = drawing_folder().and_then(|folder| self.other_file(&folder)) else {
            return Ok(self.place);
        };
        let remembered = self.place.path();
        if self.place.is_the_file_of(&other) {
            return Ok(self.place);
        }
        let missing = matches!(remembered.try_exists(), Ok(false));
        if missing && self.file_id.is_some_and(|id| Some(id) == other.id()) {
            return Ok(other);
        }
        let status = if missing { tr("Niet meer gevonden:", "No longer found:") } else { tr("Aangewezen:", "Pointed at:") };
        Err(format!("{status} {} · {} {}. {}", remembered.display(), tr("Bij deze tekening:", "Beside this drawing:"), other.path().display(), tr("Welk bestand wil je gebruiken?", "Which file do you want to use?")))
    }

    fn other_file(&self, here: &Path) -> Option<Place> {
        let file = self.place.path();
        let beside = |folder: &Path| {
            let path = folder.join(file.file_name()?);
            if path == file || !path.is_file() {
                return None;
            }
            Place::beside(folder, file.file_name()?.to_str()?).ok()
        };
        if let Some(relative) = &self.relative {
            return beside(&here.ancestors().nth(relative.up)?.join(&relative.down));
        }
        let parent = file.parent()?;
        let source = parent.canonicalize().unwrap_or_else(|_| parent.to_owned());
        for parent in here.ancestors().take_while(|p| !source.starts_with(p)) {
            for root in source.ancestors() {
                if let Some(other) = beside(&parent.join(source.strip_prefix(root).ok()?)) {
                    return Some(other);
                }
                if here.starts_with(root) {
                    break;
                }
            }
        }
        None
    }
}

fn choose(reader: &Reader, name: &str, place: Place) -> Result<Option<bridge::Put>, String> {
    let mut choice = Choice { name: name.to_owned(), place, relative: None, file_id: None };
    if matches!(reader, Reader::Drawing(_)) {
        choice.relative = Relative::to(choice.place.path());
        choice.file_id = choice.place.id();
    }
    let written = serde_json::to_value(&choice).map_err(|_| format!("{name} · {}", tr("deze naam is niet te bewaren", "this name cannot be kept")))?;
    let Reader::Drawing(digest) = reader else {
        CHOICES.put(&reader.key(), written)?;
        return Ok(None);
    };
    let key = |mark| format!("{}:file:{mark}", reader.key());
    let shared = mark_of(digest).and_then(|(mark, location)| (location? == choice.location(mark)?).then(|| key(mark)));
    let mut record = None;
    CHOICES.change(|all| {
        if let Some(key) = shared.filter(|key| !all.contains_key(key)) {
            all.insert(key, written);
            return;
        }
        let mark = Uuid::new_v4();
        let mut entries = vec![XRecordEntry::string(1, mark.to_string())];
        entries.extend(choice.location(mark).map(|location| XRecordEntry::string(1, location)));
        record = Some((marks(), digest.clone(), entries));
        all.insert(key(mark), written);
    })?;
    Ok(record)
}

pub(super) fn hand_over(form: &Form, to: &Reader) -> Result<Option<bridge::Put>, String> {
    if !matches!(to, Reader::Drawing(_)) {
        return match selected(form) {
            Some(place) => choose(to, &form.url, place),
            None => CHOICES.forget(&to.key()).map(|()| None),
        };
    }
    let Some(file) = of(form) else {
        return Ok(None);
    };
    let place = file.place?;
    if chosen(to, &form.url).and_then(Result::ok).is_some_and(|old| old.is_the_file_of(&place)) {
        return Ok(None);
    }
    choose(to, &form.url, place)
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
    let mut records = Vec::new();
    for form in fitting {
        let reader = Reader::of(form).ok_or_else(|| format!("{id} · {}", tr("dit formulier staat niet in een bestand en niet in de tekening", "this form is in no file and not in the drawing")))?;
        let place = Place::picked(&path);
        if matches!(reader, Reader::Drawing(_)) && selected(form).is_some_and(|known| known.path() == path) {
            continue;
        }
        records.extend(choose(&reader, &form.url, place)?);
    }
    if !records.is_empty() {
        bridge::with_import_undo("GIS_FORM_FILE", || bridge::xrecords_put(records))?;
    }
    Ok(Place::picked(&path).name())
}
