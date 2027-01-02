use std::path::{Path, PathBuf};

use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::lang::tr;
use crate::sources::form::{Delivery, Form, Subject};
use crate::sources::{form_file, near, reader};
use crate::sources::forms::why_not_finished;
use crate::things::kinds::{without_revision, Kind, Kinds};
use crate::things::settle::settle;

static SHIPPED: LazyLock<Vec<(Form, bool)>> = LazyLock::new(|| {
    let texts: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/forms.rs"));
    let kinds = Kinds::shipped().unwrap_or_default();
    texts.iter().filter_map(|(_, text)| Form::parse(text, &kinds).ok().map(|form| { let checked = crate::sources::forms::checked(&form, text); (form, checked) })).collect()
});

const BEFORE_THINGS: [&str; 2] = ["ahn4", "terrain-tiles"];

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Kept {
    pub id: String,
    pub name: String,
    pub unfinished: Option<String>,
    pub own: bool,
    pub delivery: Delivery,
    pub subject: Option<Subject>,
    pub classes: Vec<&'static str>,
    pub coverage: Option<[f64; 4]>,
    pub key: Option<String>,
    pub provider: String,
    pub words: String,
    pub terms: Option<String>,
    pub note: Option<String>,
    pub reads_from: Vec<String>,
}

impl Kept {
    fn of(form: &Form, unfinished: Option<String>, own: bool) -> Kept {
        let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
        let provider = form.provider.clone().unwrap_or_else(|| form.credit());
        let former = crate::gis::servers::former_services()
            .find_map(|(id, names)| (!own && id == form.id).then_some(names));
        Kept {
            name: form.called(language).to_owned(),
            words: [form.id.as_str(), provider.as_str(), form.attribution.as_str()].into_iter()
                .chain(former).chain(form.name.values().chain(form.label.values()).map(String::as_str))
                .collect::<Vec<_>>().join(" ").to_lowercase(),
            id: form.id.clone(),
            reads_from: if own { near::hosts(form).into_iter().collect() } else { Vec::new() },
            delivery: form.delivery,
            subject: form.about(),
            classes: if form.delivery == Delivery::Points { crate::sources::points::classes_of(form) } else { Vec::new() },
            coverage: form.coverage.as_ref().map(|c| c.bbox),
            key: form.key.as_ref().map(|k| k.name.clone()),
            terms: form.terms_note(),
            note: form.reading_note().map(str::to_owned),
            provider,
            unfinished,
            own,
        }
    }

    pub fn finished(&self) -> bool {
        self.unfinished.is_none()
    }
}

fn folder(finished: bool) -> PathBuf {
    let forms = crate::gis::servers::config_dir().join("forms");
    if finished { forms } else { forms.join("unfinished") }
}

fn own_folders() -> impl Iterator<Item = bool> {
    [true, false].into_iter().filter(|_| crate::settings::things())
}

fn own_kind_files() -> PathBuf {
    folder(true).join("kinds")
}

fn kind_file(id: &str) -> PathBuf {
    own_kind_files().join(format!("{id}.json"))
}

const LARGEST_KIND: u64 = 1 << 20;

pub(super) fn read_kind(path: &Path) -> Result<Kind, String> {
    let about = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !about.is_file() || about.len() > LARGEST_KIND {
        return Err(tr("geen bestand van een soort; dat is hooguit 1 MB", "not the file of a kind; that is at most 1 MB").to_owned());
    }
    Kind::parse(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)
}

fn kinds_in(folder: &Path) -> (Kinds, Vec<(PathBuf, String)>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    let mut kinds = Kinds::default();
    let unread = files.into_iter().filter_map(|path| {
        let why = read_kind(&path).and_then(|kind| kinds.add(kind)).err()?;
        Some((path, why))
    }).collect();
    (kinds, unread)
}

fn own_kinds() -> (Kinds, Vec<(PathBuf, String)>) {
    if crate::settings::things() { kinds_in(&own_kind_files()) } else { Default::default() }
}

fn may_hold(path: &Path, kind: &str) -> bool {
    path.file_stem().and_then(|stem| stem.to_str()).is_some_and(|file| kind == file || without_revision(kind) == without_revision(file) && !(kind.contains('@') && file.contains('@')))
}

pub fn why_not_read(kind: &str) -> Option<String> {
    own_kinds().1.into_iter().find(|(path, _)| may_hold(path, kind)).map(|(path, why)| format!("{}: {why}", path.display()))
}

pub fn kinds() -> Kinds {
    Kinds::shipped().unwrap_or_default().beneath(own_kinds().0)
}

pub struct Catalogue {
    pub kinds: Kinds,
    pub not_read: Vec<String>,
}

impl Catalogue {
    pub fn own() -> Catalogue {
        Catalogue::with(own_kinds())
    }

    fn with((own, unread): (Kinds, Vec<(PathBuf, String)>)) -> Catalogue {
        let not_read = unread.iter().map(|(path, why)| format!("{}: {why}", path.display())).collect();
        Catalogue { kinds: Kinds::shipped().unwrap_or_default().beneath(own), not_read }
    }

    pub fn beside(path: &Path, form: &str) -> Result<Catalogue, String> {
        let whole = |path: &Path| path.canonicalize().ok();
        let beside = whole(path).and_then(|path| path.parent().map(Path::to_owned)).filter(|beside| !is_own_folder(beside));
        let own = own_kinds();
        let (theirs, unread) = beside.map_or_else(Default::default, |beside| kinds_in(&beside.join("kinds")));
        let named = form_file::kinds_named_in(form);
        let needed = |path: &Path| named.iter().any(|kind| may_hold(path, kind));
        if let Some((path, why)) = unread.iter().chain(&own.1).find(|(path, _)| needed(path)) {
            return Err(format!("{}: {why}", path.display()));
        }
        let mut catalogue = Catalogue::with((own.0, own.1.into_iter().chain(unread).collect()));
        catalogue.kinds = catalogue.kinds.beneath(theirs.beside_the_form());
        Ok(catalogue)
    }
}

fn read_with_its_kinds(path: &Path) -> Result<(Form, String), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((Form::parse(&text, &Catalogue::beside(path, &text)?.kinds)?.read_at(path), text))
}

pub fn from_file(path: &Path) -> Result<Form, String> {
    read_with_its_kinds(path).map(|(form, _)| form)
}

pub fn pointed_at(path: &Path) -> Result<(Form, Option<String>), String> {
    let (form, text) = read_with_its_kinds(path)?;
    if form.personal {
        if let Some(why) = why_not_finished(&form, &text, true) {
            return Err(why);
        }
        return Ok((form, None));
    }
    let said = crate::sources::forms::why_not_checked(&form, &text).map(|why| format!("{} · {}. {why}", form.id, Form::personal_mark()));
    Ok((form, said))
}

fn install(kinds_of_the_form: &Kinds, here: &Kinds) -> Result<Vec<PathBuf>, String> {
    let new: Vec<(PathBuf, &Kind)> = kinds_of_the_form.iter().filter(|kind| here.get(&kind.id()).is_none()).map(|kind| (kind_file(&kind.id()), kind)).collect();
    if let Some((path, _)) = new.iter().find(|(path, _)| path.exists()) {
        return Err(format!("{} · {}", path.display(), tr("dit bestand staat er al maar is niet als soort te lezen; herstel het of haal het weg", "this file is already there but cannot be read as a kind; repair it or remove it")));
    }
    for (path, kind) in &new {
        write(path, kind)?;
    }
    Ok(new.into_iter().map(|(path, _)| path).collect())
}

fn file(id: &str, finished: bool) -> Result<PathBuf, String> {
    let safe = !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')) && !id.starts_with('.');
    if !safe && id.contains(['/', '\\']) {
        return Err(format!("{id} · {}", tr("hier staat geen bestand; een pad met een spatie erin hoort tussen aanhalingstekens: FORM=\"C:/mijn map/bron.json\"", "there is no file here; a path with a space in it goes between quotes: FORM=\"C:/my folder/source.json\"")));
    }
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

pub(super) struct Saved {
    pub form: Form,
    pub path: PathBuf,
    pub kinds: Vec<PathBuf>,
    pub said: Vec<String>,
}

fn revision_after(before: Option<&Form>, form: &Form) -> u32 {
    before.map_or(form.revision, |before| form.revision.max(before.revision + u32::from(before.reads_as() != form.reads_as())))
}

fn with_kinds_settled_here(form: &Form, path: PathBuf, finished: bool) -> Result<(Saved, bool), String> {
    let here = kinds();
    let before = std::fs::read_to_string(&path).ok().and_then(|text| form_file::stored(&text, &here).ok());
    if form.personal && (is_shipped(&form.id) || path.exists() && before.as_ref().is_none_or(|old| !old.personal)
        || !finished && file(&form.id, true)?.exists() && open(&form.id).ok().is_none_or(|(old, _)| !old.personal)) {
        return Err(format!("{} · {}", form.id, tr("kies een andere naam voor je persoonlijke bron", "choose another name for your personal source")));
    }
    let (settled, mut said) = settle(form, &here, before.as_slice())?;
    let revision = if finished { revision_after(before.as_ref(), &settled) } else { form.revision };
    if revision != form.revision {
        said.push(format!("{} · {} {revision}: {} {} {}", form.id, tr("bewaard als revision", "saved as revision"), tr("onder revision", "under revision"), form.revision, tr("stond hier al een andere inhoud. GIS_UPDATE biedt de verandering aan in tekeningen met deze bron.", "other content was already here. GIS_UPDATE offers the change in drawings with this source.")));
    }
    let as_written = revision == form.revision && settled.kind_names == form.kind_names && settled.digests_of_its_kinds() == form.digests_of_its_kinds();
    let kinds = install(&settled.kinds, &here)?;
    said.extend(settled.kinds.iter().map(|kind| (kind.id(), kind_file(&kind.id()))).filter(|(_, path)| path.exists()).map(|(id, path)| {
        let copied = if kinds.contains(&path) { tr("deze soort is gekopieerd; vanaf nu telt dit bestand:", "this kind was copied; from now on this file counts:") } else { tr("deze soort was hier al; dit bestand telt:", "this kind was already here; this file counts:") };
        format!("{id} · {copied} {}", path.display())
    }));
    Ok((Saved { form: Form { revision, ..if as_written { form.clone() } else { settled } }, path, kinds, said }, as_written))
}

pub(super) fn save(form: &Form, text: &str) -> Result<Saved, String> {
    let (mut saved, as_written) = with_kinds_settled_here(form, file(&form.id, true)?, true)?;
    if saved.form.personal && (!saved.form.draft_columns.is_empty() || saved.form.draft_review.is_some()) {
        saved.form.draft_review = None;
        saved.form.draft_columns.clear();
        saved.form.draft_sample = None;
        write(&saved.path, &saved.form)?;
    } else if as_written {
        write_bytes(&saved.path, text.as_bytes())?;
    } else if saved.form.personal {
        write(&saved.path, &saved.form)?;
    } else {
        saved.form.check.get_or_insert_default().kinds = saved.form.digests_of_its_kinds();
        let mut document = serde_json::to_value(&saved.form).map_err(|e| e.to_string())?;
        document["check"]["digest"] = form_file::digest_of(&document).into();
        write(&saved.path, &document)?;
    }
    let draft = file(&form.id, false)?;
    if !form.personal || std::fs::read_to_string(&draft).is_ok_and(|draft| draft == text) {
        let _ = std::fs::remove_file(draft);
    }
    reader::installed_as(&form.id, form)?;
    Ok(saved)
}

pub(super) fn keep(form: &Form) -> Result<Saved, String> {
    let (saved, _) = with_kinds_settled_here(form, file(&form.id, false)?, false)?;
    write(&saved.path, &saved.form)?;
    reader::installed_as(&form.id, form)?;
    Ok(saved)
}

pub(super) fn is_own_folder(folder: &Path) -> bool {
    let whole = |path: &Path| path.canonicalize().ok();
    [true, false].into_iter().any(|finished| whole(&self::folder(finished)).is_some_and(|own| whole(folder) == Some(own)))
}

pub(super) fn is_installed(path: &Path) -> bool {
    path.parent().and_then(|parent| parent.canonicalize().ok()).is_some_and(|parent| folder(true).canonicalize().is_ok_and(|installed| installed == parent))
}

pub(super) fn answer_draft(id: &str, claim: &str, value: &str) -> Result<(Form, PathBuf), String> {
    let (mut form, path) = draft_at(id)?;
    super::personal::answer(&mut form, claim, value)?;
    form.draft_review = None;
    write(&path, &form)?;
    Ok((form, path))
}

pub(super) fn keep_as_measured(id: &str, claim: &str) -> Result<(Form, PathBuf), String> {
    let mut form = open_finished(id)?;
    if !form.personal { return Err(format!("{id} · {}", tr("geen eigen bron met deze naam", "no own source with this name"))); }
    super::personal::keep_as_measured(&mut form, claim)?;
    let text = serde_json::to_string_pretty(&form).map_err(|e| e.to_string())?;
    save(&form, &text).map(|saved| (saved.form, saved.path))
}

pub(super) fn draft_at(id: &str) -> Result<(Form, PathBuf), String> {
    let path = file(id, false)?;
    let text = std::fs::read_to_string(&path).map_err(|_| format!("{id} · {}", tr("geen concept, begin met GIS_FORM_DRAFT", "no draft, start with GIS_FORM_DRAFT")))?;
    let form = form_file::stored(&text, &kinds()).map_err(|e| e.to_string())?;
    if form.id != id { return Err(format!("{id} ≠ {}", form.id)); }
    Ok((form.read_at(&path), path))
}

pub(super) fn personal_draft(id: &str) -> Option<PathBuf> {
    let path = file(id, false).ok()?;
    if !path.is_file() || !file(id, true).ok()?.is_file() {
        return None;
    }
    open(id).ok()?.0.personal.then_some(path)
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

pub(crate) fn in_this_program(id: &str) -> Option<&'static Form> {
    SHIPPED.iter().map(|(form, _)| form).find(|form| form.id == id)
}

pub fn shipped() -> impl Iterator<Item = &'static Form> {
    let things = crate::settings::things();
    SHIPPED.iter().filter(move |(form, checked)| offered(&form.id) && (*checked || !things)).map(|(form, _)| form)
}

fn offered(id: &str) -> bool {
    crate::settings::things() || BEFORE_THINGS.contains(&id)
}

pub fn delivering(delivery: Delivery) -> Vec<Form> {
    listed().into_iter().filter(|(k, _)| k.finished() && k.delivery == delivery && offered(&k.id)).map(|(_, form)| form).collect()
}

pub fn open_finished(id: &str) -> Result<Form, String> {
    match open(id)? {
        (form, None) => Ok(form),
        (_, Some(why)) => Err(format!("{id} · {why}")),
    }
}

pub fn open(id: &str) -> Result<(Form, Option<String>), String> {
    let (mut own, kinds) = (None, kinds());
    for saved in own_folders() {
        let path = file(id, saved)?;
        if let Ok(text) = std::fs::read_to_string(&path) {
            match form_file::stored(&text, &kinds) {
                Ok(form) => match why_not_finished(&form, &text, saved) {
                    None => return Ok((form.read_at(&path), None)),
                    why => own = own.or(Some(Ok((form.read_at(&path), why)))),
                },
                Err(e) => own = own.or(Some(Err(format!("{} · {e}", path.display())))),
            }
        }
    }
    if let Some(form) = shipped().find(|form| form.id == id) {
        return Ok((form.clone(), None));
    }
    own.unwrap_or_else(|| Err(format!("{id} · {}", tr("geen bron met deze naam", "no source with this name"))))
}

pub fn copy(id: &str) -> Result<String, String> {
    let (mut form, unfinished) = open(id)?;
    let original = form.clone();
    form.id = free(&format!("{id}-copy"));
    reader::installed_as(&form.id, &original)?;
    for name in form.name.values_mut() {
        name.push_str(" (copy)");
    }
    write(&file(&form.id, unfinished.is_none())?, &form)?;
    Ok(form.id)
}

pub fn delete(id: &str) -> Result<(), String> {
    let deleted = open(id).ok().map(|(form, _)| form);
    for finished in [true, false] {
        let path = file(id, finished)?;
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("{} · {e}", path.display()))?;
        }
    }
    super::draft_copy::forget(id);
    reader::forget(id)?;
    let saved = keys();
    let used: BTreeSet<usize> = list().iter().filter(|kept| kept.key.is_some()).filter_map(|kept| open(&kept.id).ok()).filter_map(|(form, _)| best_for(&saved, &form)).collect();
    let its_own = deleted.filter(|form| form.key.is_some()).and_then(|form| best_for(&saved, &form));
    let goes = |at: usize, key: &SourceKey| (key.source == id || Some(at) == its_own) && !used.contains(&at);
    if !saved.iter().enumerate().any(|(at, key)| key.source == id || goes(at, key)) {
        return Ok(());
    }
    let gone: Vec<String> = saved.iter().enumerate().filter(|(at, key)| goes(*at, key)).map(|(_, key)| key.source.clone()).collect();
    change_keys(|keys| {
        keys.retain(|key| !gone.contains(&key.source));
        for key in keys.iter_mut().filter(|key| key.source == id) {
            key.source = key.address.clone().unwrap_or_default();
        }
    })
}

pub fn list() -> Vec<Kept> {
    listed().into_iter().map(|(kept, _)| kept).collect()
}

pub fn listed() -> Vec<(Kept, Form)> {
    let (mut kept, kinds) = (Vec::new(), kinds());
    for saved in own_folders() {
        let Ok(entries) = std::fs::read_dir(folder(saved)) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some((form, text)) = std::fs::read_to_string(&path).ok().and_then(|t| form_file::stored(&t, &kinds).ok().map(|f| (f.read_at(&path), t))) else { continue };
            kept.push((Kept::of(&form, why_not_finished(&form, &text, saved), true), form));
        }
    }
    let own: BTreeSet<String> = kept.iter().filter(|(k, _)| k.finished()).map(|(k, _)| k.id.clone()).collect();
    kept.extend(shipped().filter(|form| !own.contains(&form.id)).map(|form| (Kept::of(form, None, false), form.clone())));
    kept.sort_by(|(a, _), (b, _)| (!a.finished(), a.name.to_lowercase(), &a.id).cmp(&(!b.finished(), b.name.to_lowercase(), &b.id)));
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

#[derive(Clone, Deserialize, Serialize)]
struct SourceKey {
    source: String,
    address: Option<String>,
    origins: Vec<String>,
    value: String,
}

static ASKED_FOR: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn service(address: &str) -> Option<String> {
    let mut url = url::Url::parse(address).ok().filter(|url| matches!(url.scheme(), "http" | "https"))?;
    url.set_query(None);
    url.set_fragment(None);
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    Some(url.as_str().trim_end_matches('/').to_owned())
}

fn steps_shared_within_one_supplier(one: &str, other: &str) -> Option<usize> {
    let [one, other] = [url::Url::parse(one).ok()?, url::Url::parse(other).ok()?];
    let [here, there] = [&one, &other].map(|url| url.path().split('/').filter(|step| !step.is_empty()).collect::<Vec<_>>());
    let shared = here.iter().zip(&there).take_while(|(a, b)| a.eq_ignore_ascii_case(b)).count();
    (one.origin() == other.origin() && (shared > 0 || here.is_empty() || there.is_empty())).then_some(shared)
}

fn meant_for<'a>(keys: &'a [SourceKey], source: &'a str, address: &'a str) -> impl Iterator<Item = (Option<usize>, bool, usize)> + 'a {
    keys.iter().enumerate().filter_map(move |(at, key)| {
        let shared = key.address.as_ref().and_then(|given| steps_shared_within_one_supplier(given, address));
        let own = key.source == source;
        (own || shared.is_some()).then_some((shared, own, at))
    })
}

fn best(keys: &[SourceKey], source: &str, address: &str, origins: &[String]) -> Option<usize> {
    let may_go_to_all = |at: usize| !origins.is_empty() && origins.iter().all(|origin| keys[at].origins.contains(origin));
    meant_for(keys, source, address).filter(|(.., at)| may_go_to_all(*at)).max().map(|(.., at)| at)
}

fn best_for(keys: &[SourceKey], form: &Form) -> Option<usize> {
    best(keys, &form.id, &form.url, &form.named_origins())
}

fn best_at(keys: &[SourceKey], address: &str) -> Option<usize> {
    best(keys, "", address, &[crate::gis::http::origin(address)?])
}

fn key_file() -> PathBuf {
    crate::settings::path().with_file_name("keys.json")
}

fn by_name(names: Map<String, Json>) -> Vec<SourceKey> {
    names.into_iter().filter_map(|(source, saved)| {
        let form = open(&source).ok().map(|(form, _)| form);
        let origins = match saved["origins"].as_array() {
            Some(origins) => origins.iter().filter_map(|origin| origin.as_str().map(str::to_owned)).collect(),
            None => form.as_ref().map_or_else(|| crate::gis::http::origin(&source).into_iter().collect(), Form::named_origins),
        };
        let value = saved.as_str().or(saved["value"].as_str()).filter(|value| !value.is_empty())?.to_owned();
        Some(SourceKey { address: service(form.as_ref().map_or(&source, |form| &form.url)), source, origins, value })
    }).collect()
}

fn keys_in_settings() -> Option<Map<String, Json>> {
    let text = std::fs::read_to_string(crate::settings::path()).ok()?;
    match serde_json::from_str::<Json>(&text).ok()?.get_mut("keys")?.take() {
        Json::Object(keys) => Some(keys),
        _ => None,
    }
}

fn read_keys(in_settings: Option<Map<String, Json>>) -> Result<Vec<SourceKey>, String> {
    let path = key_file();
    let unreadable = |e: &dyn std::fmt::Display| format!("{} · {e}", path.display());
    let mut keys = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text).map_err(|e| unreadable(&e))? {
            Json::Object(names) => by_name(names),
            list => serde_json::from_value(list).map_err(|e| unreadable(&e))?,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(unreadable(&e)),
    };
    for key in in_settings.map(by_name).unwrap_or_default() {
        put(&mut keys, key);
    }
    Ok(keys)
}

fn put(keys: &mut Vec<SourceKey>, key: SourceKey) {
    keys.retain(|known| known.source != key.source);
    keys.push(key);
}

fn change_keys(edit: impl FnOnce(&mut Vec<SourceKey>)) -> Result<(), String> {
    let path = key_file();
    let _lock = crate::settings::hold(&path)?;
    let in_settings = keys_in_settings();
    let moved = in_settings.is_some();
    let mut keys = read_keys(in_settings)?;
    edit(&mut keys);
    crate::settings::write_private(&path, &serde_json::to_vec_pretty(&keys).map_err(|e| e.to_string())?)?;
    if moved {
        crate::settings::update(&crate::settings::path(), |settings| {
            settings.remove("keys");
        })?;
    }
    Ok(())
}

fn keys() -> Vec<SourceKey> {
    if keys_in_settings().is_some() {
        let _ = change_keys(|_| {});
    }
    read_keys(keys_in_settings()).unwrap_or_default()
}

pub fn key_for(form: &Form) -> SavedKey {
    let mut keys = keys();
    match best_for(&keys, form) {
        Some(at) => SavedKey::Released(keys.swap_remove(at).value),
        None if meant_for(&keys, &form.id, &form.url).next().is_some() => SavedKey::ForOtherAddresses,
        None => SavedKey::None,
    }
}

pub fn key_at(address: &str) -> Option<String> {
    let mut keys = keys();
    best_at(&keys, address).map(|at| keys.swap_remove(at).value)
}

pub fn own_key(id: &str) -> SavedKey {
    open(id).map_or(SavedKey::None, |(form, _)| key_for(&form))
}

pub fn save_key(form_or_address: &str, value: &str) -> Result<(), String> {
    let form = open(form_or_address).map(|(form, _)| form);
    let origins = form.as_ref().map_or_else(|_| crate::gis::http::origin(form_or_address).into_iter().collect(), Form::named_origins);
    let address = match &form {
        Ok(form) => service(&form.url),
        Err(unknown) => Some(service(form_or_address).ok_or_else(|| unknown.clone())?),
    };
    let served = address.clone();
    change_keys(|keys| {
        let refused_here = best_at(keys, form_or_address).map(|at| &keys[at]).filter(|key| form.is_err() && key.address == address);
        let source = refused_here.map_or_else(|| form_or_address.to_owned(), |key| key.source.clone());
        put(keys, SourceKey { source, address, origins, value: value.to_owned() });
    })?;
    if let Some(served) = served {
        no_longer_asked_for(&mut ASKED_FOR.lock().unwrap(), &served);
    }
    Ok(())
}

fn no_longer_asked_for(asked: &mut Vec<String>, address: &str) {
    asked.retain(|other| steps_shared_within_one_supplier(other, address).is_none());
}

pub fn ask_for_key(address: &str) {
    if let Some(address) = service(address) {
        {
            let mut asked = ASKED_FOR.lock().unwrap();
            no_longer_asked_for(&mut asked, &address);
            asked.push(address);
        }
        crate::panel::asks();
    }
}

pub fn key_was_refused_at(address: &str) -> bool {
    let asked_again = service(address).is_some_and(|address| ASKED_FOR.lock().unwrap().iter().any(|asked| steps_shared_within_one_supplier(asked, &address).is_some()));
    asked_again && key_at(address).is_some()
}

pub fn asked_for_keys() -> Vec<String> {
    ASKED_FOR.lock().unwrap().clone()
}

pub fn no_key_in(args: &crate::civiel::api::Args) -> Result<(), String> {
    match args.str("KEY") {
        Some(_) => Err(tr("Een sleutel hoort niet in een opdracht: daar blijft hij in de geschiedenis staan. Vul hem in het paneel Bronnen in (GIS_SOURCE).", "A key does not belong in a command: it would stay in the history. Fill it in on the Sources panel (GIS_SOURCE).").into()),
        None => Ok(()),
    }
}
