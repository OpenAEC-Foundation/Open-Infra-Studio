pub mod behind;
pub mod body;
pub mod change;
pub mod check;
mod border;
pub mod copies;
pub mod datums;
pub mod follow;
pub mod geodata;
pub mod ground;
pub mod issue;
pub mod journal;
pub mod kinds;
pub mod levels;
pub mod moment;
pub mod originals;
pub mod overview;
pub mod place;
pub mod present;
pub mod reconcile;
pub mod record;
pub mod schema;
pub mod settle;
pub mod shape;
pub mod stands;
pub mod store;
pub mod units;
pub mod update;
pub mod views;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use ocs_plugin_api::host::codec::{EntityType, Handle};
use ocs_plugin_api::dialog::TextStyle;
use ocs_plugin_api::host::{HostApi, HostNotification, XRecordEntry};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use crate::bridge::{self, Target};
use crate::civiel::api::{self, Args, Reply};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::sources::fetch::{self, Area};

use kinds::{Kind, Kinds};

use reconcile::Binding;

pub const VERBS: &[&str] = &["GIS_SOURCE", "GIS_UPDATE", "GIS_THING", "GIS_CHANGES", "GIS_ISSUE", "GIS_THINGS_INSPECT", "GIS_THINGS_EDIT", "GIS_THINGS_SECTION", "GIS_THINGS_QUANTITIES", "GIS_THINGS_VIEW"];

pub fn handles(verb: &str) -> bool {
    VERBS.contains(&verb) && crate::settings::things()
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

#[derive(Default)]
struct Index {
    things: HashMap<Uuid, Vec<Handle>>,
    known: HashSet<Handle>,
}

impl Index {
    fn add(&mut self, id: Uuid, handles: Vec<Handle>) {
        self.known.extend(handles.iter().copied());
        self.things.entry(id).or_default().extend(handles);
    }
}

static INDEX: LazyLock<Mutex<HashMap<u64, Index>>> = LazyLock::new(Default::default);

static BUSY: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
thread_local! { static STOP_BUTTON: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) }; }

pub fn notice(notification: &HostNotification) {
    overview::notice(notification);
    follow::notice(notification);
    match notification {
        HostNotification::DocumentTabClosed { tab_id } | HostNotification::DocumentOpened { tab_id } => {
            INDEX.lock().unwrap().remove(tab_id);
        }
        HostNotification::DocumentChangedDelta { tab_id, added, full_refresh_required, .. } => {
            let mut index = INDEX.lock().unwrap();
            if index.get(tab_id).is_some_and(|i| *full_refresh_required || added.iter().any(|h| !i.known.contains(h))) {
                index.remove(tab_id);
            }
        }
        HostNotification::Cancel if BUSY.load(Ordering::SeqCst) => CANCEL.store(true, Ordering::SeqCst),
        _ => {}
    }
}

pub fn busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

pub fn dispatch(host: &mut dyn HostApi, cmd: &str) {
    let (verb, text) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let a = Args::parse(text);
    let verb = verb.to_ascii_uppercase();
    let Some(target) = bridge::target() else {
        bridge::error(crate::lang::tr("geen tekening actief", "no active drawing"));
        return;
    };
    let site = bridge::site();
    let reply = bridge::take_reply_id();
    if let Err(refused) = crate::sources::store::no_key_in(&a) {
        return bridge::with_command_context(target, site, reply, || bridge::error(&refused));
    }
    if verb == "GIS_SOURCE" && text.split_whitespace().any(|w| w.eq_ignore_ascii_case("STOP")) {
        return stop(target, site, reply);
    }
    let _following = match bridge::with_command_context(target.clone(), site.clone(), None, follow::caught_up) {
        Ok(guard) => guard,
        Err(e) => return bridge::with_command_context(target, site, reply, || bridge::error(&e)),
    };
    match verb.as_str() {
        "GIS_SOURCE" if text.split_whitespace().any(|w| w.eq_ignore_ascii_case("COVERING")) => return crate::sources::image::list_covering(target, site, reply),
        "GIS_SOURCE" if a.str("FORM").is_some_and(crate::sources::heights::delivers) => return crate::sources::heights::place(target, site, reply, &a, None),
        "GIS_SOURCE" if a.str("FORM").is_some_and(crate::sources::image::delivers) => return crate::sources::image::place(target, site, reply, &a, None),
        "GIS_SOURCE" if a.str("FORM").is_some_and(crate::sources::points::delivers) => return crate::sources::points::place(target, site, reply, &a, None),
        "GIS_SOURCE" => return source(target, site, reply, &a, None),
        "GIS_ISSUE" => return issue::command(host, &a, target, site, reply),
        "GIS_UPDATE" if a.str("FORM").is_some_and(crate::sources::detail::delivers) => return crate::sources::detail::update(target, site, reply, &a),
        "GIS_UPDATE" if estimate(&a) => return bridge::with_command_context(target, site, reply, || bridge::error(tr("ESTIMATE= werkt bij GIS_UPDATE alleen voor grond, beelden en puntenwolken. Objecten worden bij GIS_UPDATE opgehaald om ze te vergelijken; zonder TAKE= verandert er niets in de tekening. Hoeveel objecten er bij de bron zijn, zegt GIS_SOURCE FORM=… ESTIMATE=yes.", "With GIS_UPDATE, ESTIMATE= works for ground, images and point clouds only. Objects are fetched by GIS_UPDATE to compare them; without TAKE= nothing changes in the drawing. How many objects the source has, GIS_SOURCE FORM=… ESTIMATE=yes tells."))),
        "GIS_UPDATE" if a.str("TAKE").or(a.str("OVERNEMEN")).is_none() => return look(target, site, reply, a),
        "GIS_UPDATE" => return bridge::with_command_context(target, site, reply, || answer(update::take(&a))),
        "GIS_THINGS_SECTION" if a.str("LINE").is_none() && reply.is_none() => {
            crate::panel::made(Some(&mut *host), TextStyle::Normal, tr("Wijs in de tekening het begin en het eind van de snijlijn aan.", "Point at the start and the end of the cut line in the drawing.").into());
            return bridge::with_command_context(target, site, None, || bridge::start_interactive(host, Box::new(Cut { first: None, args: a })));
        }
        _ => {}
    }
    bridge::with_command_context(target, site, reply, || {
        let started = Instant::now();
        let outcome = match verb.as_str() {
            "GIS_THINGS_INSPECT" => inspect(&a),
            "GIS_THINGS_EDIT" | "GIS_THING" | "GIS_CHANGES" => {
                let said = command(&verb, &a);
                answer(said.map(|(mut v, says)| {
                    if let Some(o) = v.as_object_mut() {
                        o.insert("ms".into(), json!(started.elapsed().as_millis() as u64));
                        o.insert("says".into(), json!(says));
                    }
                    (v, says)
                }));
                return;
            }
            "GIS_THINGS_SECTION" => {
                let out = bridge::as_one_step(tr("Open Infra: doorsnede", "Open Infra: section"), || section(&a));
                follow::forget_here();
                out
            }
            "GIS_THINGS_QUANTITIES" => {
                let out = bridge::as_one_step(tr("Open Infra: hoeveelheden", "Open Infra: quantities"), || quantities(&a));
                follow::forget_here();
                out
            }
            "GIS_THINGS_VIEW" => {
                let out = bridge::as_one_step(tr("Open Infra: weergave", "Open Infra: view"), || view(&a));
                follow::forget_here();
                out
            }
            other => Err(format!("{other}: unknown")),
        };
        answer(outcome.map(|mut v| {
            if let Some(o) = v.as_object_mut() {
                o.insert("ms".into(), json!(started.elapsed().as_millis() as u64));
            }
            (v, "things".to_string())
        }));
    });
}

fn command(verb: &str, a: &Args) -> Result<(Json, String), String> {
    let ids = change::chosen(a.str("THING").or(a.str("THINGS")))?;
    let layer = change::layer_named(a.str("AS").or(a.str("LAYER")).unwrap_or("design"))?;
    match verb {
        "GIS_CHANGES" => match (a.str("QUESTION"), a.str("ANSWER")) {
            (Some(q), Some(answer)) => change::answer(&q.to_ascii_lowercase(), &answer.to_ascii_lowercase(), &if a.str("THINGS").or(a.str("THING")).is_some() { ids } else { HashSet::new() }),
            (None, None) => change::list(),
            _ => Err(tr("Geef QUESTION= en ANSWER= samen; GIS_CHANGES zonder iets toont de vragen.", "Give QUESTION= and ANSWER= together; GIS_CHANGES alone lists the questions.").into()),
        },
        _ if a.str("SOURCE").or(a.str("BRON")).is_some() => change::set(&ids, change::Set::Supplied(a.str("SOURCE").or(a.str("BRON")).unwrap_or_default().to_string()), layer),
        _ => match (a.str("PROPERTY").or(a.str("SET")), a.str("STATUS"), a.str("BACK")) {
            (Some(property), _, _) => change::set(&ids, change::Set::Property(property.to_string(), a.str("VALUE").ok_or_else(|| tr("VALUE ontbreekt", "VALUE missing").to_string())?.to_string()), layer),
            (None, Some(status), _) => change::set(&ids, change::Set::Status(status.to_string()), layer),
            (None, None, Some(seq)) => change::back(change::one(&ids)?, seq.parse().map_err(|_| format!("BACK={seq} · {}", tr("geef het nummer van een wijziging", "give the number of a change")))?),
            (None, None, None) => change::show(change::one(&ids)?),
        },
    }
}

fn answer(outcome: Result<(Json, String), String>) {
    match outcome {
        Ok((v, says)) => {
            api::note("things", v);
            bridge::info(&says);
        }
        Err(e) => bridge::error(&e),
    }
}

pub(crate) fn yes(a: &Args, key: &str) -> bool {
    a.str(key).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "ja" | "yes" | "true" | "1"))
}

pub(crate) fn estimate(a: &Args) -> bool {
    yes(a, "ESTIMATE") || yes(a, "SCHATTING")
}

pub(crate) fn area(a: &Args, site: &Site) -> Result<Area, String> {
    let here = update::project_area(site);
    match a.str("AREA") {
        Some(text) => Area::given(text, Some(&here)),
        None => Ok(here),
    }
}

fn request(a: &Args, site: &Site, saved: bool) -> Result<place::Request, String> {
    let named = a.str("FORM").ok_or_else(|| tr("FORM ontbreekt: een formulierbestand of de id van een bron (GIS_FORM_LIST noemt ze)", "FORM missing: a form file or the id of a source (GIS_FORM_LIST names them)").to_string())?;
    let file = Path::new(named);
    let mut said = Vec::new();
    let form = if saved {
        crate::sources::store::open_finished(named)?
    } else if file.is_file() {
        let (form, unchecked) = crate::sources::store::pointed_at(file)?;
        said.extend(unchecked);
        form
    } else {
        let drawn = copies::Drawn::read()?;
        match drawn.form(named).map(|form| (form.clone(), None)).or_else(|| drawn.now(named)) {
            Some((form, why)) => {
                said.extend(why);
                form
            }
            None => crate::sources::store::open_finished(named)?,
        }
    };
    let layers: Vec<String> = match a.str("LAYER") {
        Some(l) => l.split(';').map(str::to_string).collect(),
        None => form.layers.iter().filter(|l| form.meaning(&l.name).is_some()).map(|l| l.name.clone()).collect(),
    };
    if layers.is_empty() {
        return Err(format!("{} · {}", form.id, tr("geen laag met een betekenis", "no layer with a meaning")));
    }
    let mut request = place::Request { incomplete: yes(a, "INCOMPLETE"), again: yes(a, "AGAIN"), large: crate::sources::image::large(a), ..place::Request::of(&form, layers, area(a, site)?)? };
    request.said.splice(0..0, said);
    Ok(request)
}

fn stop(target: Target, site: Option<Site>, reply: Option<Reply>) {
    let running = BUSY.load(Ordering::SeqCst);
    CANCEL.store(running, Ordering::SeqCst);
    bridge::with_command_context(target, site, reply, || {
        api::note("things", json!({"stopping": running}));
        bridge::info(if running { tr("GIS_SOURCE wordt afgebroken.", "GIS_SOURCE is being cancelled.") } else { tr("Er wordt geen bron geplaatst.", "No source is being placed.") });
    });
}

pub(crate) struct Placing;

impl Drop for Placing {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn placing() -> Option<Placing> {
    if BUSY.swap(true, Ordering::SeqCst) {
        return None;
    }
    CANCEL.store(false, Ordering::SeqCst);
    Some(Placing)
}

pub(crate) fn stopped() -> bool {
    CANCEL.load(Ordering::SeqCst) || bridge::works_for_a_closed_drawing()
}

pub(crate) fn stopping() -> bool {
    BUSY.load(Ordering::SeqCst) && CANCEL.load(Ordering::SeqCst) || stop_button().is_some_and(|stop| stop.load(Ordering::SeqCst)) || bridge::works_for_a_closed_drawing()
}

pub(crate) fn unless_stopping() -> Result<(), String> {
    if stopping() { Err(place::cancelled_text()) } else { Ok(()) }
}

pub(crate) fn stop_button() -> Option<Arc<AtomicBool>> {
    STOP_BUTTON.with_borrow(Clone::clone)
}

pub(crate) fn this_thread_heeds(stop: Option<Arc<AtomicBool>>) {
    STOP_BUTTON.set(stop);
}

pub(crate) fn setting(target: &Target, site: &Site) -> Result<place::Setting, String> {
    let looks = views::Looks::of_the_drawing(site.region, target.unit_factor);
    Ok(place::Setting { site: site.clone(), unit_factor: target.unit_factor, looks, datum: place::project_datum(site), plan_view: place::plan_view()? })
}

pub(crate) fn write(tab: u64, prepared: place::Prepared) -> Result<Json, String> {
    let started = Instant::now();
    let (mut report, drawn) = place::write(prepared)?;
    let handles: Vec<Handle> = drawn.iter().flat_map(|(_, h)| h.iter().copied()).collect();
    follow::placed(tab);
    let fresh = || -> Result<Vec<EntityType>, String> {
        let mut all = Vec::with_capacity(handles.len());
        for part in handles.chunks(10_000) {
            all.extend(bridge::entities(part)?.into_iter().flatten());
        }
        Ok(all)
    };
    let label = tr("Open Infra: weergave bijwerken", "Open Infra: update view");
    let due = drawn.iter().map(|(id, _)| *id).collect();
    bridge::as_one_step(label, || follow::redraw_written(label, None, &due, fresh)).note(&mut report);
    let mut index = INDEX.lock().unwrap();
    let index = index.entry(tab).or_default();
    for (id, handles) in drawn {
        index.add(id, handles);
    }
    report["write_ms"] = json!(started.elapsed().as_millis() as u64);
    report["shown"] = json!(bring_into_view(&report));
    Ok(report)
}

fn bring_into_view(report: &Json) -> bool {
    let Some(placed) = serde_json::from_value::<[f64; 4]>(report["extent"].clone()).ok() else { return false };
    let apart = |v: [f64; 4]| placed[2] < v[0] || placed[0] > v[2] || placed[3] < v[1] || placed[1] > v[3];
    let wanted = report["first"] == true || bridge::view_rect().is_some_and(apart);
    wanted && present::zoom_to(placed).is_ok()
}

fn look(target: Target, site: Option<Site>, reply: Option<Reply>, a: Args) {
    let Some(placing) = placing() else {
        return bridge::with_command_context(target, site, reply, || bridge::error(tr("Er wordt al een bron opgehaald; GIS_SOURCE STOP breekt die af.", "A source is already being fetched; GIS_SOURCE STOP cancels it.")));
    };
    std::thread::spawn(move || {
        bridge::with_command_context(target, site, reply, || {
            let outcome = update::look(&a, &stopped, &|m| bridge::post_info(&m));
            drop(placing);
            answer(outcome);
        });
    });
}

pub(crate) fn add_source(target: Target, site: Site, form: crate::sources::form::Form, resolution: Option<f64>, large: bool) {
    use crate::sources::{form::Delivery, window::Added};
    let _following = match follow::caught_up() {
        Ok(guard) => guard,
        Err(e) => return bridge::error(&e),
    };
    let mut pairs = vec![("FORM", form.id.clone())];
    if let Some(value) = resolution { pairs.push(("RESOLUTION", value.to_string())); }
    if large { pairs.push(("LARGE", "yes".into())); }
    let args = Args::of(&pairs);
    let added = Some(Added::new(&form, site.drawing_rect(target.unit_factor)));
    match form.delivery {
        Delivery::Objects => source(target, Some(site), None, &args, added),
        Delivery::Image => crate::sources::image::place(target, Some(site), None, &args, added),
        Delivery::Heights => crate::sources::heights::place(target, Some(site), None, &args, added),
        Delivery::Points => crate::sources::points::place(target, Some(site), None, &args, added),
    }
}

fn source(target: Target, site: Option<Site>, reply: Option<Reply>, a: &Args, added: Option<crate::sources::window::Added>) {
    let Some(site) = site else {
        return bridge::with_command_context(target, None, reply, || {
            bridge::error(tr("Stel eerst de projectlocatie in (GIS_SITE): de bron wordt naar het stelsel van de tekening omgezet.", "Set the project location first (GIS_SITE): the source is transformed to the drawing's CRS."))
        });
    };
    let Some(placing) = placing() else {
        return bridge::with_command_context(target, Some(site), reply, || bridge::error(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it.")));
    };
    let begun = Instant::now();
    let asked = bridge::with_command_context(target.clone(), Some(site.clone()), None, || {
        let request = request(a, &site, added.is_some())?;
        let mut setting = setting(&target, &site)?;
        if let Some(d) = a.str("DATUM") {
            setting.datum = crate::datum::Datum::declared(d);
        }
        Ok::<_, String>((request, setting))
    });
    let (request, setting) = match asked {
        Ok(r) => r,
        Err(e) => {
            drop(placing);
            return bridge::with_command_context(target, Some(site), reply, || bridge::error(&e));
        }
    };
    if estimate(a) {
        let named = if a.str("AREA").is_some() { tr("het gevraagde gebied", "the area asked for") } else { tr("het projectgebied", "the project area") };
        std::thread::spawn(move || {
            bridge::with_command_context(target, Some(site), reply, || {
                let counted = fetch::count_layers(&request.form, &request.layers, &request.area, None, &stopped).map_err(|e| e.message());
                drop(placing);
                answer(counted.map(|counted| (json!({"estimate": {"objects": counted.objects, "before_filter": counted.before_filter, "bytes": counted.bytes, "still_to_fetch": counted.coming}}), format!("{}: {}", request.form.called(crate::sources::draft::language()), counted.told(request.layers.len() > 1, named)))));
            });
        });
        return;
    }
    std::thread::spawn(move || {
        bridge::with_command_context(target.clone(), Some(site), reply, || {
            if added.is_some() { crate::bridge::require_current_project(); }
            let mut how_large = None;
            let outcome = place::prepare(request, setting, &stopped, &|m| bridge::post_info(&m)).map_err(|fault| {
                how_large = fault.how_large();
                String::from(fault)
            }).and_then(|prepared| {
                if stopped() {
                    return Err(place::cancelled_text());
                }
                let mut report = write(target.tab_id, prepared)?;
                report["ms"] = json!(begun.elapsed().as_millis() as u64);
                let held_because = place::held_because(&report);
                let says = match &added {
                    Some(_) if held_because.is_some() => crate::sources::window::failed_drawing(held_because),
                    Some(added) => added.drawn(report["placed"].as_u64(), &[place::missing_from_the_drawing(&report), place::said_of_the_file(&report)].concat()),
                    None => place::says(&report),
                };
                report["says"] = json!(says);
                Ok((report, says))
            });
            drop(placing);
            if added.is_some() && !crate::sources::window::still_here() {
                return crate::sources::window::told_to_both_drawings(outcome.map(|(_, says)| says));
            }
            answer(outcome.map_err(|why| if added.is_some() { crate::sources::window::failed_drawing(how_large) } else { why }));
        });
    });
}

pub(crate) fn now() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string()
}

pub(crate) fn names_taken_out() -> Result<Option<bridge::Put>, String> {
    let named = bridge::xrecords_read(&path(&["OPENINFRA"]), &["PEOPLE"])?.first().is_some_and(|(_, names)| !names.is_empty());
    Ok(named.then(|| (path(&["OPENINFRA"]), "PEOPLE".into(), Vec::new())))
}

fn read_journal() -> Result<journal::Journal, String> {
    journal::read(&bridge::xrecords_list(&path(journal::PATH))?)
}

pub(crate) fn binds(kinds: &Kinds, unit_factor: f64) -> HashMap<String, Binding> {
    kinds.iter().filter_map(|k| k.bind.as_ref().map(|b| (k.id(), Binding { property: b.radius.half_of.clone(), placeholder: b.radius.placeholder, scale: unit_factor }))).collect()
}

pub(crate) fn deliveries() -> Result<HashSet<Uuid>, String> {
    Ok(bridge::xrecords_list(&path(place::DELIVERY_PATH))?
        .into_iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("LIST"))
        .flat_map(|(_, e)| e.into_iter().filter_map(|e| e.value.as_string().and_then(|s| Uuid::parse_str(s).ok())))
        .collect())
}

fn as_set(kind: Option<&Kind>, property: &str, value: &mut Json) {
    let Some(p) = kind.and_then(|k| k.property(property)) else { return };
    if value["type"] != "number" {
        return;
    }
    if let Some(stored) = value["value"].as_f64() {
        value["value"] = json!(p.for_people(stored));
        value["unit"] = json!(p.unit_for_people());
    }
}

fn record_as_set(kind: Option<&Kind>, record: &mut Json) {
    for (property, values) in record["properties"].as_object_mut().into_iter().flatten() {
        for value in values.as_array_mut().into_iter().flatten() {
            as_set(kind, property, &mut value[1]);
        }
    }
}

fn change_as_set(kinds: &Kinds, checkpoint: &journal::Checkpoint, change: &journal::Change, taken_out: &dyn Fn(&Uuid, &str) -> String) -> Json {
    let mut out = json!(change);
    for (thing, written) in change.things.iter().zip(out["things"].as_array_mut().into_iter().flatten()) {
        let kind = checkpoint.kind_of(&thing.id).and_then(|k| kinds.get(k));
        for (patch, written) in thing.patch.iter().zip(written["patch"].as_array_mut().into_iter().flatten()) {
            as_set(kind, &patch.property, &mut written["old"]);
            as_set(kind, &patch.property, &mut written["new"]);
            if change::is_taken_out(patch) {
                written["taken_out"] = json!(taken_out(&thing.id, &patch.property));
            }
        }
    }
    out
}

fn inspect(a: &Args) -> Result<Json, String> {
    let t0 = Instant::now();
    let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
    let doc = bridge::view().ok_or(crate::lang::tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared view of the drawing is not available"))?;
    let view_ms = t0.elapsed().as_millis() as u64;
    let j = read_journal()?;
    let kinds = copies::kinds()?;
    let present = deliveries()?;
    let records_ms = t0.elapsed().as_millis() as u64 - view_ms;
    let mut report = reconcile::reconcile(&doc, &j.checkpoint, &binds(&kinds, unit_factor), &present);
    levels::mark(&mut report, &doc, &kinds, unit_factor);
    let reconcile_ms = t0.elapsed().as_millis() as u64 - view_ms - records_ms;
    if let Some(tab) = bridge::target().map(|t| t.tab_id) {
        let mut index = Index::default();
        for t in &report.things {
            let hs = t.parts.iter().map(|p| &p.handle).chain(t.views.iter()).filter_map(|h| u64::from_str_radix(h, 16).ok().map(Handle::from)).collect();
            index.add(t.id, hs);
        }
        INDEX.lock().unwrap().insert(tab, index);
    }
    let detail = a.str("DETAIL").unwrap_or("all").to_ascii_lowercase();
    let recent = || j.changes.iter().rev().take(20);
    let forms = if recent().flat_map(|c| &c.things).flat_map(|t| &t.patch).any(change::is_taken_out) { copies::Drawn::read()?.forms } else { Vec::new() };
    let origins: HashMap<Uuid, &record::Origin> = report.things.iter().filter_map(|t| Some((t.id, t.record.as_ref()?.origin.as_ref()?))).collect();
    let taken_out = |id: &Uuid, property: &str| change::said_taken_out(&forms, origins.get(id).copied(), property);
    let mut headers = Vec::new();
    for d in &present {
        let header = bridge::xrecords_read(&originals::path(d), &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e));
        headers.push(json!({"id": d, "header": header}));
    }
    let views: Vec<Json> = bridge::xrecords_list(&path(place::VIEW_PATH))?
        .into_iter()
        .map(|(name, e)| json!({"id": name, "type": e.first().and_then(|v| v.value.as_string()), "frozen": e.get(1).and_then(|v| v.value.as_bool())}))
        .collect();
    let mut out = json!({
        "count": report.things.len(),
        "checkpoint": report.checkpoint,
        "unchanged": report.unchanged,
        "asks": report.asks,
        "counts": report.counts,
        "changes": j.changes.len(),
        "journal": recent().map(|c| change_as_set(&kinds, &j.checkpoint, c, &taken_out)).collect::<Vec<_>>(),
        "deliveries": headers,
        "views": views,
        "kinds": copies::kinds_here()?.iter().map(Kind::id).collect::<Vec<_>>(),
        "entities": doc.entities().count(),
        "timings": {"view_ms": view_ms, "records_ms": records_ms, "reconcile_ms": reconcile_ms},
        "followed": follow::last(),
    });
    if detail != "counts" {
        let wanted = a.str("THING").and_then(|t| Uuid::parse_str(t).ok());
        let mut things = Vec::new();
        let mut sayings = originals::Sayings::new(store::of(&doc));
        let originals_wanted = yes(a, "ORIGINALS");
        let mut rows: HashMap<(Uuid, u32), Vec<XRecordEntry>> = HashMap::new();
        let source = a.str("SOURCE");
        let from_source = |t: &&reconcile::Thing| source.is_none_or(|s| t.record.as_ref().and_then(|r| r.origin.as_ref()).and_then(|o| o.source.as_deref()).is_some_and(|id| crate::sources::meaning::names(s, id)));
        for t in report.things.iter().filter(|t| wanted.is_none_or(|w| w == t.id)).filter(from_source) {
            let mut v = serde_json::to_value(t).map_err(|e| e.to_string())?;
            if t.record.is_some() {
                record_as_set(kinds.get(&t.kind), &mut v["record"]);
            }
            if let Some(said) = t.record.as_ref().map(|r| sayings.of(r)).filter(|s| !s.is_empty()) {
                v["said"] = json!(said);
            }
            if originals_wanted {
                if let Some(o) = t.record.as_ref().and_then(|r| r.origin.as_ref()) {
                    let key = (o.delivery, originals::row_of(o.row));
                    if !rows.contains_key(&key) {
                        let found = bridge::xrecords_read(&originals::path(&o.delivery), &[&originals::row_name(key.1)])?.into_iter().next().map(|(_, e)| e).unwrap_or_default();
                        rows.insert(key, found);
                    }
                    let fields = rows.get(&key).filter(|e| !e.is_empty()).map(|e| originals::find(e, o.row)).transpose()?.flatten();
                    v["originals"] = fields.and_then(|f| serde_json::from_str::<Json>(&f).ok()).unwrap_or(Json::Null);
                }
            }
            things.push(v);
        }
        out["things"] = Json::Array(things);
    }
    Ok(out)
}

fn listed(a: &Args, key: &str) -> Vec<String> {
    a.str(key).map(|v| v.split(';').map(str::trim).filter(|k| !k.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

fn drawn(a: &Args, key: &str) -> Result<Option<Vec<crate::gis::crs::XY>>, String> {
    Ok(a.points(key)?.map(|points| points.into_iter().map(bridge::to_drawing).collect()))
}

fn section(a: &Args) -> Result<Json, String> {
    let unit_factor = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?.unit_factor;
    let line = drawn(a, "LINE")?.ok_or_else(|| tr("LINE ontbreekt: de snijlijn als x,y;x,y in projectcoördinaten", "LINE missing: the cut line as x,y;x,y in project coordinates").to_string())?;
    let spec = views::section::Spec {
        name: a.str("NAME").unwrap_or("").to_string(),
        line,
        width: a.f64("WIDTH")?.unwrap_or(2.0) * unit_factor,
        kinds: listed(a, "KINDS"),
        scale: a.f64("SCALE")?.unwrap_or(200.0),
        at: drawn(a, "AT")?.and_then(|p| p.first().copied()),
        datum: a.str("DATUM").and_then(crate::datum::Datum::declared),
    };
    views::section::Spec::of(&spec.json())?;
    views::create_section(spec, a.f64("SCALE")?.is_none())
}

struct Cut {
    first: Option<[f64; 2]>,
    args: Args,
}

impl ocs_plugin_api::host::InteractiveCommand for Cut {
    fn prompt(&self) -> String {
        match self.first {
            None => tr("Doorsnede: begin van de snijlijn", "Section: start of the cut line").into(),
            Some(_) => tr("Doorsnede: eind van de snijlijn", "Section: end of the cut line").into(),
        }
    }

    fn on_point(&mut self, pt: [f64; 3]) -> ocs_plugin_api::host::CommandStep {
        let Some(a) = self.first else {
            self.first = Some([pt[0], pt[1]]);
            return ocs_plugin_api::host::CommandStep::NeedPoint;
        };
        let line = [a, [pt[0], pt[1]]].map(bridge::from_drawing).map(|p| format!("{},{}", p[0], p[1])).join(";");
        let mut pairs: Vec<(&str, String)> = ["NAME", "WIDTH", "KINDS", "SCALE", "AT", "DATUM"].into_iter().filter_map(|k| self.args.str(k).map(|v| (k, v.to_string()))).collect();
        pairs.push(("LINE", line));
        let args = Args::of(&pairs);
        bridge::spawn_command(move || match bridge::as_one_step(tr("Open Infra: doorsnede", "Open Infra: section"), || section(&args)) {
            Ok(v) => {
                let cut = v["drawn"].as_array().map_or(0, Vec::len) + v["listed"].as_array().map_or(0, |l| l.iter().filter(|l| l["drawn"] != true).count());
                let what = match cut {
                    0 => tr("de snijlijn raakt geen objecten.", "the cut line meets no objects.").to_string(),
                    1 => tr("1 object gesneden.", "1 object cut.").to_string(),
                    n => format!("{n} {}", tr("objecten gesneden.", "objects cut.")),
                };
                let mut says = format!("{} {} {}; {what}", tr("Doorsnede", "Section"), v["name"].as_str().unwrap_or_default(), tr("getekend onder de kaart", "drawn below the map"));
                for sentence in v["datums_said"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str) {
                    says.push_str(&format!(" {sentence}."));
                }
                let unknown_ground = v["relative"] == true && cut > 0;
                if unknown_ground {
                    says.push(' ');
                    says.push_str(tr(
                        "Maaiveldhoogte onbekend: de onderkant staat op een aangenomen 0. Een maaiveld (Civiel → TIN maken, of LandXML) zet ze op hun echte hoogte.",
                        "Ground level unknown: the bottom stands on an assumed 0. A ground surface (Civil design → Create TIN, or LandXML) puts them at their real level.",
                    ));
                }
                api::note("things", v);
                bridge::info(&says);
                bridge::zoom_extents();
                crate::panel::made(None, if unknown_ground { TextStyle::Warning } else { TextStyle::Success }, says);
            }
            Err(e) => {
                bridge::error(&e);
                crate::panel::made(None, TextStyle::Danger, e);
            }
        });
        ocs_plugin_api::host::CommandStep::Done
    }

    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<ocs_plugin_api::host::PreviewWire> {
        let Some(a) = self.first else { return Vec::new() };
        vec![ocs_plugin_api::host::PreviewWire::with_color(vec![[a[0], a[1], 0.0], pt], [0.95, 0.6, 0.15, 1.0])]
    }
}

fn quantities(a: &Args) -> Result<Json, String> {
    let at = drawn(a, "AT")?.and_then(|p| p.first().copied());
    views::create_quantities(listed(a, "KINDS"), at, a.f64("SCALE")?.unwrap_or_else(crate::civiel::plot_scale), a.str("CSV").map(std::path::PathBuf::from))
}

fn view(a: &Args) -> Result<Json, String> {
    if let Some(scale) = a.f64("SCALE")? {
        let late = crate::civiel::set_plot_scale(scale)?;
        return Ok(json!({"scale": scale, "waiting": late}));
    }
    let which = a.str("VIEW");
    match (which, a.str("FROZEN")) {
        (Some(id), Some(_)) => {
            let frozen = yes(a, "FROZEN");
            let mut out = views::freeze(id, frozen)?;
            if !frozen && !views::is_plan(id) {
                out["redrawn"] = json!(views::redraw(Some(id))?);
            }
            Ok(out)
        }
        (None, Some(_)) => Err(tr("VIEW ontbreekt: de naam van de doorsnede of hoeveelhedenstaat", "VIEW missing: the name of the section or quantity table").into()),
        _ => Ok(json!({"redrawn": views::redraw(which)?})),
    }
}

pub fn marked_disused(e: &EntityType) -> bool {
    e.common().linetype.eq_ignore_ascii_case(views::DISUSED)
        && matches!(record::of(e), Some(record::Read::Thing(t)) if place::status_of(&t) == record::Status::Disused)
}
