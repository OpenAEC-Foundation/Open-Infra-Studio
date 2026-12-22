use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue, TextStyle, VerticalAlign};
use ocs_plugin_api::host::codec::objects::ObjectType;
use ocs_plugin_api::host::codec::{CadDocument, EntityType};
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand, XRecordEntry, XRecordValue};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::journal::{self, Change, Named};
use super::kinds::{Kind, Plan};
use super::record::Record;
use super::check::{self, Findings, Shown, Watch};
use super::store::{self, Live, Store};
use super::views::ifc as things_ifc;
use super::{copies, originals, place, views};
use crate::bridge::{self, Target};
use crate::civiel::api::{self, Args, Reply};
use crate::gis::site::Site;
use crate::identity::{self, DrawingId, Identities};
use crate::lang::{tr, Lang};
use crate::project;

pub const PATH: &[&str] = &["OPENINFRA", "ISSUE"];
const PEOPLE: &str = "PEOPLE";
const ROWS: usize = 1000;
const ROW: usize = 20;
const PER_CHUNK: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    None,
    Since,
    All,
}

impl History {
    fn word(self) -> &'static str {
        match self {
            History::None => "none",
            History::Since => "since",
            History::All => "all",
        }
    }

    fn parse(word: &str) -> Option<History> {
        match word.to_ascii_lowercase().as_str() {
            "geen" | "none" | "nee" | "no" => Some(History::None),
            "sinds" | "since" => Some(History::Since),
            "alles" | "all" => Some(History::All),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Choices {
    pub recipient: String,
    pub file: Option<PathBuf>,
    pub history: History,
    pub people: bool,
    pub originals: bool,
    pub ifc: bool,
    pub revision: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Choices { recipient: String::new(), file: None, history: History::None, people: false, originals: true, ifc: false, revision: false }
    }
}

pub struct Delivered {
    pub id: Uuid,
    pub name: String,
    pub rows: Vec<String>,
    pub allowed: Result<(), String>,
}

pub struct Issued {
    pub n: u32,
    pub recipient: String,
    pub next: u32,
}

pub struct Contents {
    pub kinds: BTreeMap<String, usize>,
    pub things: Vec<(Uuid, u32)>,
    pub changes: Vec<u32>,
    pub people: Vec<String>,
    pub deliveries: Vec<Delivered>,
    pub views: Vec<Named>,
    pub issues: Vec<Issued>,
    pub next: u32,
    pub measured: usize,
}

impl Contents {
    fn last_to(&self, recipient: &str) -> Option<&Issued> {
        self.issues.iter().filter(|i| i.recipient.trim().eq_ignore_ascii_case(recipient.trim())).max_by_key(|i| i.n)
    }

    fn kept(&self, ch: &Choices) -> BTreeSet<u32> {
        let from = match ch.history {
            History::None => return BTreeSet::new(),
            History::All => 0,
            History::Since => self.last_to(&ch.recipient).map_or(0, |i| i.next),
        };
        self.changes.iter().copied().filter(|s| *s >= from).collect()
    }

    fn sends(&self, d: &Delivered, ch: &Choices) -> bool {
        ch.originals && d.allowed.is_ok()
    }

    fn number(&self) -> u32 {
        self.issues.iter().map(|i| i.n).max().unwrap_or(0) + 1
    }
}

fn language() -> &'static str {
    if crate::lang::current() == Lang::Nl {
        "nl"
    } else {
        "en"
    }
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mark = if crate::lang::current() == Lang::Nl { '.' } else { ',' };
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(mark);
        }
        out.push(c);
    }
    out
}

fn shown(kind: &Kind) -> String {
    kind.name.get(language()).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone())
}

fn seq_of(name: &str) -> Option<u32> {
    (name.len() == 9 && name.starts_with('C')).then(|| name[1..].parse().ok()).flatten()
}

fn strings(entries: &[XRecordEntry]) -> Vec<String> {
    entries.iter().filter_map(|e| e.value.as_string().map(str::to_string)).collect()
}

fn frozen(entries: &[XRecordEntry]) -> bool {
    entries.get(1).and_then(|e| e.value.as_bool()).unwrap_or(false)
}

fn with_frozen((name, mut entries): Named, on: bool) -> Named {
    if let Some(e) = entries.get_mut(1) {
        e.value = XRecordValue::Bool(on);
    }
    (name, entries)
}

fn parts(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

pub fn contents(store: &dyn Store, doc: &CadDocument, drawing: Uuid) -> Result<Contents, String> {
    let kinds = things_ifc::kinds_in(store)?;
    let (found, _) = things_ifc::gather(doc.model_space_entities(), &Identities::read(doc, drawing));
    let mut by_kind = BTreeMap::new();
    for t in &found {
        let name = kinds.get(&t.record.kind).map(shown).unwrap_or_else(|| t.record.kind.clone());
        *by_kind.entry(name).or_insert(0) += 1;
    }
    let mut changes: Vec<u32> = store.names(journal::PATH)?.iter().filter_map(|n| seq_of(n)).collect();
    changes.sort_unstable();
    let next = journal::read(&store.read(journal::PATH, &["HEAD"])?)?.next.max(changes.last().map_or(0, |s| s + 1));
    let people = store.read(&["OPENINFRA"], &[PEOPLE])?.first().map(|(_, e)| strings(e)).unwrap_or_default();
    let forms = copies::forms_of(store.records(copies::FORM_PATH)?, &kinds);
    let mut deliveries = Vec::new();
    for id in store::deliveries(store)? {
        let path = originals::path(&id);
        let at = parts(&path);
        let header = store.read(&at, &["HEADER"])?.first().and_then(|(_, e)| originals::read_header(e)).unwrap_or_default();
        let form = forms.iter().find(|f| format!("{}@{}", f.id, f.revision) == header.form);
        let name = form.map_or_else(|| header.form.clone(), |f| f.called(language()).to_owned());
        let allowed = match form {
            None => Err(tr("het formulier staat niet in de tekening", "the form is not in the drawing").to_string()),
            Some(_) => Ok(()),
        };
        let rows = store.names(&at)?.into_iter().filter(|n| n.starts_with('R')).collect();
        deliveries.push(Delivered { id, name, rows, allowed });
    }
    let views = store.records(place::VIEW_PATH)?;
    let mut issues = Vec::new();
    for name in store.names(PATH)? {
        let Ok(n) = name.parse::<u32>() else { continue };
        let Some((_, e)) = store.read(PATH, &[&name])?.into_iter().next() else { continue };
        let recipient = e.get(1).and_then(|v| v.value.as_string()).unwrap_or_default().to_string();
        let next = e.get(2).and_then(|v| v.value.as_i32()).unwrap_or(0) as u32;
        issues.push(Issued { n, recipient, next });
    }
    let measured = found.iter().filter(|t| t.record.measured.keys().any(|p| t.record.measured(p).is_some())).count();
    Ok(Contents { kinds: by_kind, things: found.iter().map(|t| (t.id, t.record.rev)).collect(), changes, people, deliveries, views, issues, next, measured })
}

pub fn summary(c: &Contents, ch: &Choices) -> String {
    let things = if c.kinds.is_empty() {
        tr("geen dingen", "no things").to_string()
    } else {
        c.kinds.iter().map(|(k, n)| format!("{k} {}", grouped(*n))).collect::<Vec<_>>().join(", ")
    };
    let deliveries = match c.deliveries.len() {
        1 => tr("1 levering", "1 delivery").to_string(),
        n => format!("{n} {}", tr("leveringen", "deliveries")),
    };
    let kept = c.kept(ch).len();
    let history = match ch.history {
        History::None => tr("niet mee", "none").to_string(),
        History::All => format!("{} {}", tr("alle", "all"), changes(kept)),
        History::Since => match c.last_to(&ch.recipient) {
            Some(i) => format!("{} {} {} {}", changes(kept), tr("sinds uitgifte", "since issue"), i.n, recipient_words(&ch.recipient)),
            None => format!("{} {} ({})", tr("alle", "all"), changes(kept), tr("nog niet eerder aan deze ontvanger uitgegeven", "not issued to this recipient before")),
        },
    };
    let people = match (ch.people, c.people.len()) {
        (_, 0) => tr("geen", "none").to_string(),
        (false, _) => tr("weggelaten", "removed").to_string(),
        (true, n) => format!("{n} {}", tr("meegegeven", "kept")),
    };
    let sent = c.deliveries.iter().filter(|d| c.sends(d, ch)).count();
    let mut originals = if ch.originals {
        format!("{sent} {} {} {}", tr("van", "of"), c.deliveries.len(), tr("leveringen", "deliveries"))
    } else {
        tr("niet mee", "none").to_string()
    };
    let held: Vec<String> = refused(c).into_iter().filter(|_| ch.originals).map(|(name, why)| format!("{name}: {why}")).collect();
    if !held.is_empty() {
        originals.push_str(&format!("; {} {}", tr("niet mee:", "withheld:"), held.join("; ")));
    }
    let measured = match c.measured {
        0 => String::new(),
        n => format!("; {n} {}", tr("dingen met waarden waarvan de betekenis gemeten is, niet door de leverancier gezegd", "things with values whose meaning was measured, not stated by the supplier")),
    };
    format!(
        "{things}; {deliveries}; {}: {history}; {}: {people}; {}: {originals}{measured}",
        tr("wijzigingsgeschiedenis", "change history"),
        tr("namen", "people"),
        tr("oorspronkelijke velden", "original fields"),
    )
}

fn refused(c: &Contents) -> Vec<(String, String)> {
    let mut by: BTreeMap<(String, String), usize> = BTreeMap::new();
    for d in &c.deliveries {
        if let Err(why) = &d.allowed {
            *by.entry((d.name.clone(), why.clone())).or_insert(0) += 1;
        }
    }
    by.into_iter().map(|((name, why), n)| (if n == 1 { name } else { format!("{name}, {n}×") }, why)).collect()
}

fn changes(n: usize) -> String {
    match n {
        1 => tr("1 wijziging", "1 change").to_string(),
        n => format!("{} {}", grouped(n), tr("wijzigingen", "changes")),
    }
}

fn recipient_words(recipient: &str) -> String {
    if recipient.trim().is_empty() {
        String::new()
    } else {
        format!("{} {}", tr("aan", "to"), recipient.trim())
    }
}

fn remove(doc: &mut CadDocument, path: &[&str], name: &str) -> bool {
    let Some(at) = journal::dictionary(doc, path) else { return false };
    let Some(ObjectType::Dictionary(d)) = doc.objects.get_mut(&at) else { return false };
    let Some(key) = d.keys().find(|k| k.eq_ignore_ascii_case(name)).map(str::to_string) else { return false };
    match d.remove(&key) {
        Some(h) => {
            drop_object(doc, h);
            true
        }
        None => false,
    }
}

fn drop_object(doc: &mut CadDocument, h: ocs_plugin_api::host::codec::Handle) {
    match doc.objects.remove(&h) {
        Some(ObjectType::Dictionary(d)) => {
            for child in d.iter().map(|(_, c)| c).collect::<Vec<_>>() {
                drop_object(doc, child);
            }
        }
        Some(ObjectType::XRecord(x)) => {
            if let Some(x) = x.xdictionary_handle {
                drop_object(doc, x);
            }
        }
        _ => {}
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

pub struct Sent {
    pub kept: BTreeSet<u32>,
    pub withheld: Vec<Uuid>,
}

pub fn prepare(doc: &mut CadDocument, c: &Contents, ch: &Choices) -> Result<Sent, String> {
    let kept = c.kept(ch);
    for seq in c.changes.iter().filter(|s| !kept.contains(s)) {
        remove(doc, journal::PATH, &journal::change_name(*seq));
    }
    if !ch.people {
        remove(doc, &["OPENINFRA"], PEOPLE);
        let names: HashSet<String> = kept.iter().map(|s| journal::change_name(*s)).collect();
        let records: Vec<Named> = journal::records_in(doc, journal::PATH).into_iter().filter(|(n, _)| names.contains(n)).collect();
        let nameless = journal::read(&records)?.changes.into_iter().map(|c| journal::change_record(&Change { person: 0, ..c })).collect::<Result<Vec<_>, _>>()?;
        journal::put_in(doc, journal::PATH, nameless)?;
        doc.summary_info.author.clear();
        doc.summary_info.last_saved_by.clear();
        doc.header.last_saved_by.clear();
    }
    let mut withheld = Vec::new();
    for d in c.deliveries.iter().filter(|d| !c.sends(d, ch)) {
        let path = originals::path(&d.id);
        for row in &d.rows {
            remove(doc, &parts(&path), row);
        }
        withheld.push(d.id);
    }
    remove(doc, &["OPENINFRA"], "ISSUE");
    journal::put_in(doc, place::VIEW_PATH, c.views.iter().cloned().map(|v| with_frozen(v, true)).collect())?;
    for f in &mut doc.file_dependencies {
        f.file_name = file_name(&f.file_name);
        f.found_path.clear();
    }
    for o in doc.objects.values_mut() {
        if let ObjectType::ImageDefinition(i) = o {
            i.file_name = file_name(&i.file_name);
        }
    }
    for b in doc.block_records.iter_mut() {
        if !b.xref_path.is_empty() {
            b.xref_path = file_name(&b.xref_path);
        }
    }
    Ok(Sent { kept, withheld })
}

fn delivered_names(c: &Contents) -> HashMap<String, String> {
    c.deliveries.iter().map(|d| (d.id.simple().to_string().to_uppercase(), d.name.clone())).collect()
}

fn watch(doc: &CadDocument, c: &Contents, ch: &Choices, drawing: &Path) -> Watch {
    let mut names: Vec<String> = Vec::new();
    if !ch.people {
        names.extend(c.people.iter().cloned());
        names.extend(["USER", "USERNAME"].iter().filter_map(|v| std::env::var(v).ok()));
        names.extend([&doc.summary_info.author, &doc.summary_info.last_saved_by, &doc.header.last_saved_by].into_iter().cloned());
    }
    let mut paths: Vec<String> = ["HOME", "USERPROFILE"].iter().filter_map(|v| std::env::var(v).ok()).collect();
    paths.extend(drawing.parent().map(|p| p.to_string_lossy().into_owned()));
    paths.push(std::env::temp_dir().to_string_lossy().into_owned());
    paths.push(crate::gis::servers::config_dir().to_string_lossy().into_owned());
    Watch::new(names, paths)
}

pub fn remains(back: &CadDocument, c: &Contents, ch: &Choices, sent: &Sent, drawing: Uuid) -> Vec<String> {
    let mut out = Vec::new();
    for o in back.objects.values() {
        let ObjectType::XRecord(x) = o else { continue };
        let Ok(j) = journal::read(&[("C00000000".to_string(), x.entries.clone())]) else { continue };
        for change in &j.changes {
            if !sent.kept.contains(&change.seq) {
                out.push(format!("{} {}", tr("wijziging", "change"), change.seq));
            } else if !ch.people && change.person != 0 {
                out.push(format!("{} {}", tr("naam bij wijziging", "name with change"), change.seq));
            }
        }
    }
    if !ch.people {
        if journal::records_in(back, &["OPENINFRA"]).iter().any(|(n, _)| n.eq_ignore_ascii_case(PEOPLE)) {
            out.push(tr("lijst met namen", "list of names").to_string());
        }
        if [&back.summary_info.author, &back.summary_info.last_saved_by, &back.header.last_saved_by].iter().any(|s| !s.trim().is_empty()) {
            out.push(tr("naam in de bestandseigenschappen", "name in the file properties").to_string());
        }
    }
    for d in c.deliveries.iter().filter(|d| sent.withheld.contains(&d.id)) {
        let path = originals::path(&d.id);
        if journal::names_in(back, &parts(&path)).iter().any(|n| n.starts_with('R')) {
            out.push(format!("{}: {}", d.name, tr("oorspronkelijke velden", "original fields")));
        }
    }
    if journal::dictionary(back, PATH).is_some() {
        out.push(tr("eerdere uitgiften", "earlier issues").to_string());
    }
    let (found, _) = things_ifc::gather(back.model_space_entities(), &Identities::read(back, drawing));
    if found.len() != c.things.len() {
        out.push(format!("{} {} {} {}", grouped(found.len()), tr("van", "of"), grouped(c.things.len()), tr("dingen in de kopie", "things in the copy")));
    }
    out
}

fn record(n: u32, time: &str, c: &Contents, ch: &Choices, sent: &Sent, files: &[(String, String)]) -> Vec<Named> {
    let mut e = vec![
        XRecordEntry::string(1, time.to_string()),
        XRecordEntry::string(1, ch.recipient.trim().to_string()),
        XRecordEntry::new(90, XRecordValue::Int32(c.next as i32)),
        XRecordEntry::string(1, ch.history.word().to_string()),
        XRecordEntry::new(290, XRecordValue::Bool(ch.people)),
        XRecordEntry::new(290, XRecordValue::Bool(ch.originals)),
        XRecordEntry::new(91, XRecordValue::Int32(c.things.len() as i32)),
    ];
    e.extend(files.iter().map(|(name, sha)| XRecordEntry::string(300, format!("{name}\t{sha}"))));
    e.extend(c.views.iter().map(|(name, _)| XRecordEntry::string(301, name.clone())));
    e.extend(c.deliveries.iter().map(|d| XRecordEntry::string(302, format!("{}\t{}", d.id, if sent.withheld.contains(&d.id) { "withheld" } else { "sent" }))));
    let mut out = vec![(n.to_string(), e)];
    let mut things = c.things.clone();
    things.sort();
    for (i, block) in things.chunks(ROWS).enumerate() {
        let mut bytes = Vec::with_capacity(block.len() * ROW);
        for (id, rev) in block {
            bytes.extend_from_slice(id.as_bytes());
            bytes.extend_from_slice(&rev.to_le_bytes());
        }
        out.push((format!("{n}-T{i:05}"), bytes.chunks(ROW * PER_CHUNK).map(|c| XRecordEntry::new(310, XRecordValue::Chunk(c.to_vec()))).collect()));
    }
    out
}

fn owned(path: &[&str]) -> Vec<String> {
    path.iter().map(|s| s.to_string()).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(ring::digest::digest(&ring::digest::SHA256, bytes))
}

fn default_file(drawing: &Path, n: u32) -> PathBuf {
    let stem = drawing.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    drawing.with_file_name(format!("{stem}-{}-{n}.dwg", tr("uitgifte", "issue")))
}

fn chosen_file(ch: &Choices, drawing: &Path) -> Result<Option<PathBuf>, String> {
    let Some(file) = ch.file.clone().filter(|f| !f.as_os_str().is_empty()) else { return Ok(None) };
    let file = project::exchange_file(file)?;
    if project::format(&file) != Some(project::Format::Dwg) {
        return Err(format!("{}: {}", file.display(), tr("een uitgifte is een DWG", "an issue is a DWG")));
    }
    if project::same_file(&file, drawing) {
        return Err(tr("De kopie kan niet over de tekening zelf heen.", "The copy cannot replace the drawing itself.").into());
    }
    Ok(Some(file))
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string()
}

pub fn issue(ch: &Choices) -> Result<(Json, String), String> {
    let target = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?;
    let drawing = project::file()?;
    let chosen = chosen_file(ch, &drawing)?;
    project::save(&drawing)?;
    let mut doc = project::read(&drawing)?;
    if ch.revision {
        revise_copy(&mut doc)?;
    }
    let drawing_id = DrawingId::read().id;
    let c = contents(&doc, &doc, drawing_id)?;
    let n = c.number();
    let file = chosen.unwrap_or_else(|| default_file(&drawing, n));
    let watch = watch(&doc, &c, ch, &drawing);
    let sent = prepare(&mut doc, &c, ch)?;
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let part = file.with_file_name(format!(".part-{name}"));
    let written = (|| {
        project::write(&doc, &part)?;
        drop(doc);
        let bytes = std::fs::read(&part).map_err(|e| format!("{}: {e}", part.display()))?;
        let mut back = project::read(&part)?;
        back.source_path = None;
        let look = check::look(&back, &watch, &delivered_names(&c))?;
        let mut found = look.found;
        check::file(&bytes, &watch, &look.shown, &mut found);
        found.remains = remains(&back, &c, ch, &sent, drawing_id);
        if !found.clean() {
            return Err(format!("{} {}", tr("De kopie is niet uitgegeven: er zat nog in", "The copy was not issued: it still held"), found.says()));
        }
        std::fs::rename(&part, &file).map_err(|e| format!("{}: {e}", file.display()))?;
        Ok((sha256(&bytes), back, bytes.len(), look.shown))
    })();
    let (sha, mut back, size, shown) = written.inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })?;
    let mut files = vec![(name.clone(), sha.clone())];
    let mut ifc = Json::Null;
    if ch.ifc {
        let path = file.with_extension("ifc");
        let site = bridge::site();
        bridge::heights().read_document(&mut back);
        let src = crate::ifc::Source { doc: &back, f: target.unit_factor, site: site.as_ref(), name: name.clone(), drawing: Some(drawing_id) };
        let report = crate::ifc::write(&src, &crate::ifc::Options { things: true, ..Default::default() }, &path)?;
        let bytes = std::fs::read(&report.path).map_err(|e| format!("{}: {e}", report.path.display()))?;
        let mut found = Findings::default();
        check::file(&bytes, &watch, &shown, &mut found);
        if !found.clean() {
            let _ = std::fs::remove_file(&report.path);
            let _ = std::fs::remove_file(&file);
            return Err(format!("{} {}", tr("De IFC is niet uitgegeven: er zat nog in", "The IFC was not issued: it still held"), found.says()));
        }
        let ifc_name = report.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ifc = json!({"file": report.path, "sha256": sha256(&bytes), "summary": report.summary()});
        files.push((ifc_name, sha256(&bytes)));
    }
    drop(back);
    let time = now();
    let frozen_views: Vec<Named> = c.views.iter().cloned().map(|v| with_frozen(v, true)).collect();
    let (revised, unrevised) = bridge::as_one_step(tr("Open Infra: uitgeven", "Open Infra: issue"), || {
        let revised = match ch.revision.then(new_revision) {
            Some(Ok((revised, _))) => (Some(revised), None),
            Some(Err(why)) => (None, Some(why)),
            None => (None, None),
        };
        bridge::xrecords_write(&owned(PATH), record(n, &time, &c, ch, &sent, &files))?;
        if !frozen_views.is_empty() {
            bridge::xrecords_write(&owned(place::VIEW_PATH), frozen_views)?;
        }
        Ok::<_, String>(revised)
    })?;
    super::follow::forget_here();
    let unsaved = project::save(&drawing).err();
    let deliveries: Vec<Json> = c
        .deliveries
        .iter()
        .map(|d| json!({"id": d.id, "name": d.name, "originals": !sent.withheld.contains(&d.id), "why": d.allowed.as_ref().err()}))
        .collect();
    let report = json!({
        "issue": n,
        "time": time,
        "recipient": ch.recipient.trim(),
        "file": file,
        "bytes": size,
        "sha256": sha,
        "ifc": ifc,
        "things": c.things.len(),
        "kinds": c.kinds,
        "history": ch.history.word(),
        "changes": sent.kept.len(),
        "people": ch.people,
        "deliveries": deliveries,
        "views_frozen": c.views.len(),
        "watched": {"names": watch.names.len(), "paths": watch.paths.len()},
        "shown": shown.json(),
        "revision": revised,
        "unrevised": unrevised,
        "unsaved": unsaved,
    });
    let in_sight = if shown.is_empty() { String::new() } else { format!(" {} {}.", tr("Zichtbaar meegegaan:", "Sent along in plain sight:"), shown.says()) };
    let says = format!(
        "{} {n}{}: {} — {}. {}{in_sight} {}",
        tr("Uitgifte", "Issue"),
        if ch.recipient.trim().is_empty() { String::new() } else { format!(" {}", recipient_words(&ch.recipient)) },
        file.display(),
        summary(&c, ch),
        tr(
            "Gecontroleerd: geen mappen of sleutels van deze computer en geen namen op verborgen plekken in het bestand.",
            "Checked: no folders or keys of this computer and no names in hidden places in the file.",
        ),
        frozen_says(c.views.len()),
    );
    let says = [says].into_iter().chain(still_to_do(&report)).collect::<Vec<_>>().join(" ");
    Ok((report, says))
}

fn still_to_do(report: &Json) -> Vec<String> {
    [
        ("unrevised", tr("De labels in de tekening zelf zijn niet bijgewerkt, in de kopie wel. Kies later opnieuw een nieuwe revisie:", "The labels in the drawing itself were not brought up to date, those in the copy were. Choose a new revision again later:")),
        ("unsaved", tr("De tekening zelf is daarna niet opgeslagen. Sla die alsnog op, anders staat deze uitgifte er niet in:", "The drawing itself was not saved afterwards. Save it, or it will not remember this issue:")),
    ]
    .into_iter()
    .filter_map(|(what, says)| Some(format!("{says} {}", report[what].as_str()?)))
    .collect()
}

fn frozen_says(n: usize) -> String {
    match n {
        0 => String::new(),
        n => format!(
            "{} {}",
            if n == 1 { tr("1 weergave staat nu vast", "1 view is now fixed").to_string() } else { format!("{n} {}", tr("weergaven staan nu vast", "views are now fixed")) },
            tr("tot je bij een volgende uitgifte een nieuwe revisie kiest.", "until you choose a new revision with a next issue."),
        ),
    }
}

pub fn frozen_views() -> Result<HashSet<Uuid>, String> {
    Ok(Live.records(place::VIEW_PATH)?.into_iter().filter(|(_, e)| frozen(e)).filter_map(|(n, _)| Uuid::parse_str(&n).ok()).collect())
}

fn label_template(kind: &Kind) -> Option<String> {
    kind.plan.iter().find_map(|p| match p {
        Plan::Label { text, .. } => Some(text.clone()),
        Plan::Hatch | Plan::Outline => None,
    })
}

struct Stale {
    views: Vec<Named>,
    labels: Vec<EntityType>,
    by_kind: BTreeMap<String, usize>,
}

fn stale(doc: &CadDocument) -> Result<Stale, String> {
    let views: Vec<Named> = Live.records(place::VIEW_PATH)?.into_iter().filter(|(_, e)| frozen(e)).collect();
    let mut out = Stale { views, labels: Vec::new(), by_kind: BTreeMap::new() };
    if out.views.is_empty() {
        return Ok(out);
    }
    let languages: HashMap<Uuid, String> = out.views.iter().filter_map(|(n, e)| Some((Uuid::parse_str(n).ok()?, e.get(3).and_then(|v| v.value.as_string()).unwrap_or("nl").to_string()))).collect();
    let kinds = copies::kinds()?;
    let (things, _) = things_ifc::gather(doc.model_space_entities(), &Identities::read(doc, DrawingId::read().id));
    let records: HashMap<Uuid, &Record> = things.iter().map(|t| (t.id, &t.record)).collect();
    for e in doc.model_space_entities() {
        let EntityType::Text(t) = e else { continue };
        let Some((id, tag)) = identity::view_of(e) else { continue };
        let Some(language) = identity::view_record_of(e).and_then(|v| languages.get(&v)).filter(|_| tag == "label") else { continue };
        let Some(r) = records.get(&id) else { continue };
        let Some(kind) = kinds.get(&r.kind) else { continue };
        let Some(template) = label_template(kind) else { continue };
        let words = views::plan::text(kind, &template, &|n| r.value(kind, n), language);
        if t.value != words {
            let mut t = t.clone();
            t.value = words;
            out.labels.push(EntityType::Text(t));
            *out.by_kind.entry(shown(kind)).or_default() += 1;
        }
    }
    Ok(out)
}

fn labels(n: usize) -> String {
    match n {
        1 => tr("1 label", "1 label").to_string(),
        n => format!("{} {}", grouped(n), tr("labels", "labels")),
    }
}

fn revise_copy(doc: &mut CadDocument) -> Result<(), String> {
    let updated = stale(doc)?.labels;
    let layers: Vec<String> = updated.iter().map(|e| e.common().layer.clone()).collect();
    bridge::refuse_locked(tr("Open Infra: nieuwe revisie", "Open Infra: new revision"), &layers)?;
    for label in updated {
        if let Some(e) = doc.get_entity_mut(label.common().handle) {
            *e = label;
        }
    }
    Ok(())
}

pub fn new_revision() -> Result<(Json, String), String> {
    let doc = bridge::view().ok_or(tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared drawing view is unavailable"))?;
    let Stale { views, labels: updated, .. } = stale(&doc)?;
    drop(doc);
    if views.is_empty() {
        return Ok((json!({"views": 0, "labels": 0}), tr("Er staat geen weergave vast.", "No view is fixed.").into()));
    }
    let count = views.len();
    let redrawn = updated.len();
    let label = tr("Open Infra: nieuwe revisie", "Open Infra: new revision");
    bridge::as_one_step(label, || {
        bridge::xrecords_write(&owned(place::VIEW_PATH), views.into_iter().map(|v| with_frozen(v, false)).collect())?;
        if !updated.is_empty() {
            bridge::update_drawn_in_place(label, updated)?;
        }
        Ok::<_, String>(())
    })?;
    super::follow::forget_here();
    Ok((
        json!({"views": count, "labels": redrawn}),
        format!("{}: {} {}.", tr("Nieuwe revisie", "New revision"), labels(redrawn), tr("bijgewerkt naar de gegevens van nu", "brought up to date")),
    ))
}

struct Now {
    contents: Contents,
    shown: Shown,
    stale: Stale,
    drawing: Result<PathBuf, String>,
}

fn now_in_drawing(ch: &Choices) -> Result<Now, String> {
    let doc = bridge::view().ok_or(tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared drawing view is unavailable"))?;
    let contents = contents(&Live, &doc, DrawingId::read().id)?;
    let drawing = project::file();
    let w = watch(&doc, &contents, ch, drawing.as_deref().unwrap_or(Path::new("")));
    let mut look = check::look(&doc, &w, &delivered_names(&contents))?;
    for d in contents.deliveries.iter().filter(|d| contents.sends(d, ch)) {
        let path = originals::path(&d.id);
        let rows: Vec<&str> = d.rows.iter().map(String::as_str).collect();
        for (_, entries) in Live.read(&parts(&path), &rows)? {
            check::row(&entries, &d.name, &w, &mut look.shown)?;
        }
    }
    let stale = stale(&doc)?;
    Ok(Now { contents, shown: look.shown, stale, drawing })
}

fn preview(ch: &Choices) -> Result<(Json, String), String> {
    let now = now_in_drawing(ch)?;
    let c = &now.contents;
    let file = ch.file.clone().or_else(|| now.drawing.as_ref().ok().map(|d| default_file(d, c.number())));
    let deliveries: Vec<Json> = c.deliveries.iter().map(|d| json!({"id": d.id, "name": d.name, "originals": c.sends(d, ch), "why": d.allowed.as_ref().err()})).collect();
    let in_sight = if now.shown.is_empty() { String::new() } else { format!(". {} {}", tr("Zichtbaar, en dat gaat mee:", "In plain sight, and sent along:"), now.shown.says()) };
    Ok((
        json!({
            "issue": c.number(), "file": file, "things": c.things.len(), "kinds": c.kinds, "changes": c.changes.len(), "kept": c.kept(ch).len(),
            "people": c.people.len(), "deliveries": deliveries, "views": c.views.len(), "shown": now.shown.json(),
            "stale": {"views": now.stale.views.len(), "labels": now.stale.labels.len(), "kinds": now.stale.by_kind},
        }),
        format!("{}{in_sight}", summary(c, ch)),
    ))
}

fn answer(outcome: Result<(Json, String), String>) {
    match outcome {
        Ok((v, says)) => {
            api::note("issue", v);
            bridge::info(&says);
        }
        Err(e) => bridge::error(&e),
    }
}

fn issued(outcome: Result<(Json, String), String>) {
    let told = match &outcome {
        Ok((v, _)) => {
            let name = |p: &Json| p.as_str().map(Path::new).and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
            let files: Vec<String> = [name(&v["file"]), name(&v["ifc"]["file"])].into_iter().flatten().collect();
            let done = format!("{} {}: {}", tr("Uitgifte", "Issue"), v["issue"], files.join(&format!(" {} ", tr("en", "and"))));
            match still_to_do(v) {
                left if left.is_empty() => (TextStyle::Success, done),
                left => (TextStyle::Warning, format!("{done}. {}", left.join(" "))),
            }
        }
        Err(e) => (TextStyle::Danger, e.clone()),
    };
    answer(outcome);
    crate::panel::made(None, told.0, told.1);
}

fn yes(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "ja" | "yes" | "1" | "true" | "nieuw" | "new")
}

fn choices(a: &Args) -> Result<Choices, String> {
    let get = |nl: &str, en: &str| a.str(nl).or_else(|| a.str(en));
    let mut ch = Choices::default();
    ch.recipient = get("ONTVANGER", "RECIPIENT").unwrap_or_default().to_string();
    ch.file = get("BESTAND", "FILE").map(PathBuf::from);
    if let Some(h) = get("GESCHIEDENIS", "HISTORY") {
        ch.history = History::parse(h).ok_or_else(|| format!("{h}: {}", tr("kies geen, sinds of alles", "choose none, since or all")))?;
    }
    if let Some(p) = get("NAMEN", "PEOPLE") {
        ch.people = matches!(p.to_ascii_lowercase().as_str(), "meegeven" | "houden" | "keep" | "kept" | "ja" | "yes");
    }
    if let Some(o) = get("ORIGINELEN", "ORIGINALS") {
        ch.originals = !matches!(o.to_ascii_lowercase().as_str(), "nee" | "no" | "geen" | "none");
    }
    ch.ifc = get("IFC", "IFC").is_some_and(yes);
    ch.revision = get("REVISIE", "REVISION").is_some_and(yes);
    Ok(ch)
}

pub fn command(host: &mut dyn HostApi, a: &Args, target: Target, site: Option<Site>, reply: Option<Reply>) {
    let word = |w: &[&str]| a.words.iter().any(|x| w.iter().any(|y| x.eq_ignore_ascii_case(y)));
    if word(&["NIEUWE_REVISIE", "NEW_REVISION"]) {
        return bridge::with_command_context(target, site, reply, || answer(new_revision()));
    }
    let ch = match choices(a) {
        Ok(ch) => ch,
        Err(e) => return bridge::with_command_context(target, site, reply, || bridge::error(&e)),
    };
    if word(&["VOORBEELD", "PREVIEW"]) {
        return bridge::with_command_context(target, site, reply, || answer(preview(&ch)));
    }
    if reply.is_some() {
        std::thread::spawn(move || bridge::with_command_context(target, site, reply, || issued(issue(&ch))));
        return;
    }
    bridge::with_command_context(target, site, None, || match now_in_drawing(&ch).and_then(|now| now.drawing.clone().map(|d| (d, now))) {
        Ok((drawing, now)) => {
            let file = ch.file.clone().unwrap_or_else(|| default_file(&drawing, now.contents.number()));
            let recipient = if ch.recipient.is_empty() { now.contents.issues.iter().max_by_key(|i| i.n).map(|i| i.recipient.clone()).unwrap_or_default() } else { ch.recipient.clone() };
            bridge::start_interactive(host, Box::new(Dialog { choices: Choices { recipient, file: Some(file), ..ch }, now }));
        }
        Err(e) => bridge::error(&e),
    });
}

struct Dialog {
    now: Now,
    choices: Choices,
}

fn styled(text: String, style: TextStyle) -> DialogControl {
    DialogControl::StyledText { text, style, align_h: None }
}

impl Dialog {
    fn definition(&self) -> DialogDef {
        let c = &self.now.contents;
        let ch = &self.choices;
        let things = format!("{} {}", tr("De hele tekening, met", "The whole drawing, with"), if c.kinds.is_empty() { tr("geen dingen", "no things").to_string() } else { c.kinds.iter().map(|(k, n)| format!("{k}: {}", grouped(*n))).collect::<Vec<_>>().join(", ") });
        let sources = match c.deliveries.len() {
            0 => tr("Geen gegevens van buiten.", "No outside data.").to_string(),
            1 => tr("1 levering van een bron, met bronvermelding en licentie.", "1 delivery from a source, with attribution and licence.").to_string(),
            n => format!("{n} {}", tr("leveringen van bronnen, elk met bronvermelding en licentie.", "deliveries from sources, each with attribution and licence.")),
        };
        let since = match c.last_to(&ch.recipient) {
            Some(i) => format!("{} {} ({})", tr("Alleen wat veranderde sinds uitgifte", "Only what changed since issue"), i.n, changes(c.kept(&Choices { history: History::Since, ..ch.clone() }).len())),
            None => tr("Alleen wat veranderde sinds de vorige uitgifte aan deze ontvanger", "Only what changed since the last issue to this recipient").to_string(),
        };
        let allowed = c.deliveries.iter().filter(|d| d.allowed.is_ok()).count();
        let held: Vec<String> = refused(c).into_iter().map(|(name, why)| format!("{name}: {why}")).collect();
        let mut d = DialogDef::new(tr("Tekening uitgeven", "Issue drawing")).with_control(styled(format!("{things}. {sources}"), TextStyle::Strong));
        if !self.now.shown.is_empty() {
            d = d.with_control(styled(
                format!("{} {}. {}", tr("Zichtbaar in de tekening, en dat gaat mee:", "In plain sight in the drawing, and sent along:"), self.now.shown.says(), tr("Hoort iets daarvan er niet in, annuleer dan en pas de tekening eerst aan.", "If any of that does not belong there, cancel and change the drawing first.")),
                TextStyle::Normal,
            ));
        }
        let history = DialogControl::Choice {
            id: "history".into(),
            label: tr("Wie wat wanneer veranderde", "Who changed what, when").into(),
            options: vec![tr("Niet meegeven", "Leave out").into(), since, format!("{} ({})", tr("Alles meegeven", "Include everything"), changes(c.changes.len()))],
            default_index: match ch.history {
                History::None => 0,
                History::Since => 1,
                History::All => 2,
            },
        };
        let people = DialogControl::Choice {
            id: "people".into(),
            label: tr("Namen van wie veranderde", "Names of who changed").into(),
            options: vec![tr("Weglaten", "Leave out").into(), format!("{} ({})", tr("Meegeven", "Include"), c.people.len())],
            default_index: usize::from(ch.people),
        };
        let originals = DialogControl::Choice {
            id: "originals".into(),
            label: tr("Oorspronkelijke gegevens van de leverancier", "The supplier's original data").into(),
            options: vec![
                format!("{} ({allowed} {} {})", tr("Waar de licentie het toestaat", "Where the licence allows it"), tr("van", "of"), c.deliveries.len()),
                tr("Niet meegeven", "Leave out").into(),
            ],
            default_index: usize::from(!ch.originals),
        };
        let ifc = DialogControl::Checkbox { id: "ifc".into(), label: tr("Ook een IFC-bestand meegeven", "Include an IFC file as well").into(), default: ch.ifc };
        d = d
            .with_control(DialogControl::row(vec![
                DialogControl::Text { id: "recipient".into(), label: tr("Ontvanger", "Recipient").into(), default: ch.recipient.clone() },
                DialogControl::FilePicker {
                    id: "file".into(),
                    label: tr("Kopie opslaan als", "Save the copy as").into(),
                    default_path: ch.file.as_ref().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
                    filter_name: "DWG".into(),
                    extensions: vec!["dwg".into()],
                    save: true,
                },
            ]))
            .with_control(styled(tr("Wat je meegeeft", "What you include").into(), TextStyle::Heading))
            .with_control(DialogControl::Row { controls: vec![DialogControl::column(vec![history, people]), DialogControl::column(vec![originals, ifc])], align_h: None, align_v: Some(VerticalAlign::Top) });
        if !held.is_empty() {
            d = d.with_control(styled(format!("{} {}", tr("Mag niet mee:", "May not be included:"), held.join("; ")), TextStyle::Muted));
        }
        let stale = &self.now.stale;
        if !stale.views.is_empty() {
            let last = c.issues.iter().map(|i| i.n).max().unwrap_or(0);
            let behind = match stale.labels.len() {
                0 => tr("geen enkel label loopt achter op de gegevens", "no label is behind the data").to_string(),
                n => format!(
                    "{} ({}) {}",
                    labels(n),
                    stale.by_kind.iter().map(|(k, n)| format!("{k} {}", grouped(*n))).collect::<Vec<_>>().join(", "),
                    if n == 1 { tr("loopt achter op de gegevens", "is behind the data") } else { tr("lopen achter op de gegevens", "are behind the data") }
                ),
            };
            d = d.with_control(DialogControl::Choice {
                id: "revision".into(),
                label: format!("{} {last}; {behind}", tr("Labels staan vast sinds uitgifte", "Labels are fixed since issue")),
                options: vec![
                    tr("Laten zoals ze toen uitgingen", "Leave them as they went out").into(),
                    tr("Nieuwe revisie: eerst bijwerken", "New revision: bring them up to date first").into(),
                ],
                default_index: usize::from(ch.revision),
            });
        }
        d.with_control(styled(
            tr(
                "Je tekening wordt eerst opgeslagen. De kopie wordt nagekeken op mappen, sleutels en verborgen namen van deze computer; de labels erin blijven staan tot een volgende uitgifte met een nieuwe revisie.",
                "Your drawing is saved first. The copy is checked for folders, keys and hidden names of this computer; its labels stay as they are until a next issue with a new revision.",
            )
            .into(),
            TextStyle::Muted,
        ))
        .submit_label(tr("Uitgeven", "Issue"))
        .cancel_label(tr("Annuleren", "Cancel"))
        .width(640.0)
    }
}

impl InteractiveCommand for Dialog {
    fn prompt(&self) -> String {
        tr("Tekening uitgeven", "Issue drawing").into()
    }

    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::Done
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        Some(self.definition())
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        let DialogResponse::Submitted(values) = response else { return CommandStep::Cancel };
        let text = |id: &str| match values.get(id) {
            Some(DialogValue::Text(t) | DialogValue::FilePath(t)) => Some(t.trim().to_string()),
            _ => None,
        };
        let index = |id: &str| match values.get(id) {
            Some(DialogValue::Choice { index, .. }) => Some(*index),
            _ => None,
        };
        let mut ch = self.choices.clone();
        ch.recipient = text("recipient").unwrap_or(ch.recipient);
        ch.file = text("file").filter(|f| !f.is_empty()).map(PathBuf::from).or(ch.file);
        ch.history = match index("history") {
            Some(1) => History::Since,
            Some(2) => History::All,
            Some(_) => History::None,
            None => ch.history,
        };
        ch.people = index("people").map_or(ch.people, |i| i == 1);
        ch.originals = index("originals").map_or(ch.originals, |i| i == 0);
        ch.revision = index("revision").map_or(ch.revision, |i| i == 1);
        ch.ifc = matches!(values.get("ifc"), Some(DialogValue::Bool(true)));
        bridge::spawn_command(move || issued(issue(&ch)));
        CommandStep::Done
    }
}
