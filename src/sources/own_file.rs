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

pub fn modified(place: &Place) -> Option<u128> {
    let time = |file: &Place| file.open().ok()?.metadata().ok()?.modified().ok();
    let shapes = time(place)?;
    let table = super::techniques::file::companion(&place.name(), "dbf")
        .and_then(|name| place.companion(Path::new(&name).extension()?).ok());
    let latest = table.as_ref().and_then(time).map_or(shapes, |dbf| shapes.max(dbf));
    Some(latest.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos())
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
    #[serde(skip_serializing_if = "Option::is_none")]
    joined_in: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    confirmed_in: Vec<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct Relative {
    up: usize,
    down: PathBuf,
}

impl Relative {
    fn to(drawing: &Path, file: &Path) -> Option<Relative> {
        let source = file.parent()?.canonicalize().ok()?;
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

const MAX_PREVIOUS_MARKS: usize = 16;

struct Mark {
    id: Uuid,
    location: Option<String>,
    previous: Vec<Uuid>,
}

fn mark_of(digest: &str) -> Option<Mark> {
    let (_, entries) = bridge::xrecords_read(&marks(), &[digest]).ok()?.pop()?;
    let id = Uuid::parse_str(entries.first()?.value.as_string()?).ok()?;
    let location = entries.get(1).filter(|e| e.code == 1).and_then(|entry| entry.value.as_string()).map(str::to_owned);
    let previous = entries.iter().filter(|e| e.code == 2).take(MAX_PREVIOUS_MARKS).filter_map(|e| Uuid::parse_str(e.value.as_string()?).ok()).collect();
    Some(Mark { id, location, previous })
}

fn choice_key(reader: &Reader) -> Option<String> {
    match reader {
        Reader::Drawing(digest) => Some(format!("{}:file:{}", reader.key(), mark_of(digest)?.id)),
        _ => Some(reader.key()),
    }
}

pub fn drawing_binding(form: &Form) -> Option<(String, bool)> {
    if !is_name(&form.url) || !matches!(form.read_from, ReadFrom::Drawing { .. }) {
        return None;
    }
    let key = choice_key(&Reader::of(form)?)?;
    let known = CHOICES.of(&key).is_some();
    Some((key, known))
}

fn chosen(reader: &Reader, name: &str) -> Option<Result<Place, String>> {
    let key = choice_key(reader)?;
    let choice: Choice = serde_json::from_value(CHOICES.of(&key)?).ok()?;
    if choice.name != name {
        return None;
    }
    Some(match reader {
        Reader::Drawing(_) => choice.in_drawing(&key),
        _ => Ok(choice.place),
    })
}

impl Choice {
    fn written(&self) -> Result<serde_json::Value, String> {
        serde_json::to_value(self).map_err(|_| format!("{} · {}", self.name, tr("deze naam is niet te bewaren", "this name cannot be kept")))
    }

    fn location(&self, drawing: &Path, mark: Uuid) -> Option<String> {
        let relative = self.relative.as_ref()?;
        let common = drawing.ancestors().nth(relative.up)?;
        let source = common.join(&relative.down);
        if ["HOME", "USERPROFILE"].iter().filter_map(std::env::var_os).filter_map(|path| PathBuf::from(path).canonicalize().ok())
            .any(|home| source.starts_with(&home) && !common.starts_with(home)) {
            return None;
        }
        let mut digest = Context::new(&SHA256);
        digest.update(mark.as_bytes());
        digest.update(&(relative.up as u64).to_le_bytes());
        for part in relative.down.iter().chain([self.place.path().file_name()?]) {
            digest.update(b"/");
            digest.update(part.to_str()?.as_bytes());
        }
        Some(hex::encode(digest.finish()))
    }

    fn at_known_path(mut self, key: &str) -> Result<Place, String> {
        if let Some(id) = self.place.id().filter(|id| self.file_id.as_ref() != Some(id)) {
            self.file_id = Some(id);
            CHOICES.put(key, self.written()?)?;
        }
        Ok(self.place)
    }

    fn in_drawing(mut self, key: &str) -> Result<Place, String> {
        let folder = drawing_folder();
        if folder.as_ref().is_some_and(|here| self.joined_in.as_ref() == Some(here) || self.confirmed_in.contains(here)) {
            return self.at_known_path(key);
        }
        let Some(other) = folder.as_deref().and_then(|here| self.other_file(here)) else {
            if (self.relative.is_some() && folder.is_none()) || self.joined_in.is_some() {
                return Err(tr("Wijs het bestand voor deze tekening aan.", "Point at the file for this drawing.").to_owned());
            }
            return self.at_known_path(key);
        };
        let remembered = self.place.path();
        if self.place.is_the_file_of(&other) {
            return self.at_known_path(key);
        }
        let missing = matches!(remembered.try_exists(), Ok(false));
        if missing && self.file_id.as_ref().is_some_and(|id| Some(id) == other.id().as_ref()) {
            self.place = other;
            self.confirmed_in.clear();
            if self.joined_in.is_some() {
                self.joined_in = folder;
            }
            CHOICES.put(key, self.written()?)?;
            return Ok(self.place);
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
        if let Some(folder) = self.relative.as_ref().and_then(|relative| Some(here.ancestors().nth(relative.up)?.join(&relative.down))) {
            if Some(folder.as_path()) == file.parent() {
                return None;
            }
            if let Some(other) = beside(&folder) {
                return Some(other);
            }
        }
        let parent = file.parent()?;
        let source = parent.canonicalize().unwrap_or_else(|_| parent.to_owned());
        for parent in here.ancestors().take_while(|p| !source.starts_with(p)) {
            if let Some(other) = beside(&parent.join("data")) {
                return Some(other);
            }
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

fn choose(reader: &Reader, name: &str, place: Place, pointed: bool) -> Result<Option<bridge::Put>, String> {
    let mut choice = Choice { name: name.to_owned(), place, relative: None, file_id: None, joined_in: None, confirmed_in: Vec::new() };
    let Reader::Drawing(digest) = reader else {
        CHOICES.put(&reader.key(), choice.written()?)?;
        return Ok(None);
    };
    let folder = drawing_folder();
    choice.relative = folder.as_deref().and_then(|here| Relative::to(here, choice.place.path()));
    choice.file_id = choice.place.id();
    if pointed && folder.as_deref().and_then(|here| choice.other_file(here)).is_some() {
        choice.joined_in = folder.clone();
    }
    let fresh = choice.written()?;
    choice.joined_in = folder.clone();
    let joined = choice.written()?;
    let location = |mark| choice.location(folder.as_deref()?, mark);
    let key = |mark| format!("{}:file:{mark}", reader.key());
    let current = mark_of(digest);
    let mark = Uuid::new_v4();
    let address = location(mark);
    let outside = pointed && folder.is_some() && (address.is_none() || choice.relative.as_ref().is_some_and(|path| path.up > 0));
    let mut record = None;
    let mut saved = Ok(());
    CHOICES.change(|all| {
        let confirmed = |id| all.get(&key(id)).and_then(|old| serde_json::from_value::<Choice>(old.clone()).ok())
            .filter(|old| old.place.path() == choice.place.path());
        if let Some((id, mut old)) = current.as_ref().and_then(|m| confirmed(m.id).map(|old| (m.id, old))) {
            if let Some(here) = folder.as_ref().filter(|here| old.joined_in.as_ref() != Some(*here) && !old.confirmed_in.contains(here)) {
                old.confirmed_in.push(here.clone());
            }
            saved = old.written().map(|value| { all.insert(key(id), value); });
            return;
        }
        let unknown = current.filter(|mark| !all.contains_key(&key(mark.id)));
        if let Some(mark) = &unknown {
            let same_location = mark.location.is_some() && mark.location == location(mark.id);
            if same_location || (outside && mark.previous.iter().copied().any(|id| confirmed(id).is_some())) {
                all.insert(key(mark.id), joined);
                return;
            }
        }
        let mut entries = vec![XRecordEntry::string(1, mark.to_string())];
        entries.extend(address.map(|location| XRecordEntry::string(1, location)));
        if let Some(old) = unknown.filter(|_| outside) {
            let previous = std::iter::once(old.id).chain(old.previous).take(MAX_PREVIOUS_MARKS);
            entries.extend(previous.map(|id| XRecordEntry::string(2, id.to_string())));
        }
        record = Some((marks(), digest.clone(), entries));
        all.insert(key(mark), fresh);
    })?;
    saved?;
    Ok(record)
}

pub(super) fn hand_over(form: &Form, to: &Reader) -> Result<Option<bridge::Put>, String> {
    if !matches!(to, Reader::Drawing(_)) {
        return match selected(form) {
            Some(place) => choose(to, &form.url, place, false),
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
    choose(to, &form.url, place, false)
}

pub fn point(forms: &[&Form], text: &str) -> Result<(PathBuf, bool), String> {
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
        records.extend(choose(&reader, &form.url, place, true)?);
    }
    let changed = !records.is_empty();
    if changed {
        bridge::with_import_undo("GIS_FORM_FILE", || bridge::xrecords_put(records))?;
    }
    Ok((path, changed))
}
