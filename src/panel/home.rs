use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ocs_plugin_api::dialog::TextStyle;
use ocs_plugin_api::host::HostApi;
use serde_json::Value as Json;

use super::{redraw, spawn, Apply, Panel, PANEL};
use crate::sources::draft;
use crate::bridge::{self, Target};
use crate::first_look::{content_of, FirstLook, FirstLooks};
use crate::gis::globe;
use crate::gis::pointcloud::Colouring;
use crate::gis::site::Site;
use crate::lang::tr;
use crate::sources::fetch::{self, Area};
use crate::sources::form::{Delivery, Form, Op};
use crate::sources::store::{self, Kept};
use crate::sources::{heights, image, points};
use crate::things::kinds::Kind;
use crate::things::record::Reason;
use crate::things::{self, place, present};

const TYPING: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub enum Asking {
    Delete,
    Remove,
    Incomplete(Vec<String>),
    Large(String),
}

pub fn areas(panel: &Panel) -> usize {
    if panel.view_known { 2 } else { 1 }
}

fn covers(coverage: Option<[f64; 4]>, site: Option<[f64; 4]>) -> bool {
    match (coverage, site) {
        (Some(c), Some(s)) => globe::meet(c, s),
        _ => true,
    }
}

pub fn subjects(panel: &Panel) -> Vec<crate::sources::form::Subject> {
    crate::sources::form::subjects().into_iter().filter(|s| panel.mine.iter().any(|k| k.subject == Some(*s))).collect()
}

pub fn shown(panel: &Panel) -> Vec<usize> {
    let words: Vec<String> = panel.find.split_whitespace().map(str::to_lowercase).collect();
    let subject = panel.subject.checked_sub(1).and_then(|i| subjects(panel).get(i).copied());
    panel.mine.iter().enumerate().filter(|(_, k)| {
        let said = format!("{} {}", k.name.to_lowercase(), k.words);
        words.iter().all(|w| said.contains(w.as_str()))
            && subject.is_none_or(|s| k.subject == Some(s))
            && (panel.covering != 0 || covers(k.coverage, panel.site))
    }).map(|(i, _)| i).collect()
}

pub fn keep_picked(panel: &mut Panel, id: Option<String>) {
    let shown = shown(panel);
    panel.picked = id.and_then(|id| shown.iter().position(|&i| panel.mine[i].id == id)).map_or(0, |at| at + 1);
}

struct Waiting {
    site: Site,
    prepared: place::Prepared,
    words: Words,
}

static WAITING: FirstLooks<Waiting> = FirstLooks::new();
static TO_REMOVE: FirstLooks<present::Present> = FirstLooks::new();

#[derive(Clone)]
struct Words {
    name: String,
    kind: Option<Kind>,
    left_out: Vec<String>,
}

pub fn area_name(at: usize) -> &'static str {
    match at {
        0 => tr("het projectgebied", "the project area"),
        _ => tr("wat nu in beeld is", "what is in view now"),
    }
}

fn no_site() -> String {
    tr("Stel eerst de projectlocatie in (GIS_SITE): de bron wordt naar het stelsel van de tekening omgezet.", "Set the project location first (GIS_SITE): the source is turned into the drawing's coordinate system.").into()
}

fn area(at: usize, target: &Target, site: &Site) -> Result<Area, String> {
    if at == 0 {
        return Ok(Area { crs: site.crs.clone(), bbox: site.bbox() });
    }
    let [x0, y0, x1, y1] = bridge::view_rect().ok_or_else(|| tr("Open CAD Studio zegt niet wat er in beeld is. Kies het projectgebied.", "Open CAD Studio does not say what is in view. Choose the project area.").to_string())?;
    let a = site.from_drawing([x0, y0], target.unit_factor);
    let b = site.from_drawing([x1, y1], target.unit_factor);
    Ok(Area { crs: site.crs.clone(), bbox: [a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])] })
}

pub fn chosen(panel: &Panel) -> Option<store::Kept> {
    panel.picked.checked_sub(1).and_then(|i| shown(panel).get(i).copied()).and_then(|i| panel.mine.get(i)).cloned()
}

fn layers_of(form: &Form) -> Vec<String> {
    form.layers.iter().filter(|l| form.meaning(&l.name).is_some()).map(|l| l.name.clone()).collect()
}

fn left_out(form: &Form) -> Vec<String> {
    form.layers.iter().flat_map(|l| l.filter.iter()).flat_map(|f| match f.op {
        Op::NotEqual => f.value.as_ref().and_then(crate::sources::meaning::text).map(|v| format!("«{v}»")).into_iter().collect(),
        Op::NotStartsWith => f.beginnings().into_iter().map(|b| format!("«{b}…»")).collect(),
        _ => Vec::new(),
    }).collect()
}

fn words(form: &Form) -> Words {
    let language = draft::language();
    let kind = form.layers.iter().find_map(|l| form.meaning(&l.name)).and_then(|m| m.kind.clone()).and_then(|k| form.kinds.get(&k).cloned());
    Words { name: form.called(language).to_owned(), kind, left_out: left_out(form) }
}

pub fn refreshed() -> Result<(), String> {
    let (target, site) = (bridge::target(), bridge::site());
    let listed = match target {
        Some(target) => bridge::with_command_context(target, site, None, things::overview::now),
        None => Ok((Vec::new(), Vec::new())),
    };
    let mut panel = PANEL.lock().unwrap();
    let (list, questions) = listed?;
    let picked = panel.present_picked.checked_sub(1).and_then(|i| panel.present.get(i)).map(|p| p.form.clone());
    panel.present_picked = picked.and_then(|f| list.iter().position(|p| p.form == f)).map_or(0, |i| i + 1);
    if list.len() == 1 {
        panel.present_picked = 1;
    }
    if panel.review.as_ref().is_some_and(|r| !list.iter().any(|p| p.form == r.form)) {
        panel.review = None;
    }
    panel.present = list;
    panel.questions = questions;
    Ok(())
}

pub fn in_centimetres(kept: &Kept) -> bool {
    kept.delivery == Delivery::Image
}

pub fn typed_as(kept: &Kept, metres: f64) -> String {
    let shown = if in_centimetres(kept) { metres * 100.0 } else { metres };
    crate::sources::draft::number((shown * 1000.0).round() / 1000.0)
}

pub fn typed_resolution(panel: &Panel) -> Result<Option<f64>, String> {
    let text = panel.resolution.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if chosen(panel).is_some_and(|kept| kept.delivery == Delivery::Points) && points::means_every_point(text) {
        return Ok(Some(0.0));
    }
    let number = text.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0);
    let number = number.ok_or_else(|| format!("«{text}» · {}", tr("typ een getal boven 0, of laat het leeg", "type a number above 0, or leave it empty")))?;
    Ok(Some(if chosen(panel).is_some_and(|k| in_centimetres(&k)) { number / 100.0 } else { number }))
}

pub fn takes_class(panel: &Panel, term: &str) -> bool {
    panel.classes.get(term).copied().unwrap_or_else(|| points::chosen_unasked(term))
}

pub fn leaves_kinds_out(panel: &Panel) -> bool {
    panel.classes.iter().any(|(term, ticked)| !ticked && points::chosen_unasked(term))
}

fn look_of_the_points(panel: &Panel, kept: &Kept) -> Result<String, String> {
    let taken: Vec<&str> = kept.classes.iter().copied().filter(|term| takes_class(panel, term)).collect();
    let classes = match taken.as_slice() {
        [] if !kept.classes.is_empty() => return Err(tr("Vink minstens één soort punten aan.", "Tick at least one kind of points.").into()),
        _ if panel.classes.is_empty() => String::new(),
        taken => format!(" CLASSES={}", taken.join(",")),
    };
    let is_there = |colouring: &Colouring| *colouring != Colouring::Rgb || !panel.detail.is_some_and(|detail| detail.lacks_colours);
    let colour = panel.colour.checked_sub(1).and_then(|at| points::COLOURINGS.get(at)).filter(|(_, colouring)| is_there(colouring)).map(|(name, _)| format!(" COLOUR={name}"));
    Ok(classes + &colour.unwrap_or_default())
}

fn refuse_detail(host: &mut dyn HostApi, why: String) {
    PANEL.lock().unwrap().counted = Some((TextStyle::Warning, why));
    redraw(Some(host));
}

#[derive(Clone)]
pub struct Seen {
    form: String,
    resolution: Option<f64>,
    area: Area,
}

impl Seen {
    fn holds_for(&self, form: &str, resolution: Option<f64>, area: &Area) -> bool {
        const ROUNDED: f64 = 1.01;
        let surface = |a: &Area| (a.bbox[2] - a.bbox[0]) * (a.bbox[3] - a.bbox[1]);
        self.form == form && self.resolution == resolution && self.area.crs == area.crs && surface(area) <= surface(&self.area) * ROUNDED
    }
}

fn see_detail(host: &mut dyn HostApi, kept: Kept, site: Site, area: Area) {
    let typed = typed_resolution(&PANEL.lock().unwrap());
    let asked = match typed {
        Ok(asked) => asked,
        Err(why) => return refuse_detail(host, why),
    };
    spawn(Some(host), tr("Vragen hoe fijn de bron is…", "Asking how fine the source is…").into(), move |cancelled| {
        std::thread::sleep(TYPING);
        if cancelled() {
            return Box::new(|_: &mut Panel| {}) as Apply;
        }
        let seen = store::open(&kept.id).and_then(|(form, _)| match kept.delivery {
            Delivery::Heights => heights::detail(&form, None, &site, &area, asked),
            Delivery::Points => points::detail(&form, &area, asked),
            _ => image::detail(&form, &site, &area, asked),
        });
        Box::new(move |panel: &mut Panel| match seen {
            Ok(detail) => {
                panel.seen = Some(Seen { form: kept.id.clone(), resolution: asked, area });
                panel.detail = Some(detail);
                panel.counted = Some((if detail.needs_a_word() { TextStyle::Warning } else { TextStyle::Normal }, detail.too_many_here().unwrap_or_else(|| detail.says())));
            }
            Err(e) => panel.counted = Some((TextStyle::Warning, e)),
        }) as Apply
    });
}

pub fn count_now(host: &mut dyn HostApi) {
    bridge::attach(host);
    let (kept, at) = {
        let mut panel = PANEL.lock().unwrap();
        panel.counted = None;
        if let Some(detail) = panel.detail.as_mut() {
            detail.lighter = None;
        }
        (chosen(&panel), panel.area)
    };
    let Some(kept) = kept.filter(store::Kept::finished) else { return redraw(Some(host)) };
    if kept.key.is_some() && store::own_key(&kept.id).released().is_none() {
        return redraw(Some(host));
    }
    let (Some(target), Some(site)) = (bridge::target(), bridge::site()) else {
        PANEL.lock().unwrap().counted = Some((TextStyle::Warning, no_site()));
        return redraw(Some(host));
    };
    let area = match area(at, &target, &site) {
        Ok(a) => a,
        Err(e) => {
            PANEL.lock().unwrap().counted = Some((TextStyle::Warning, e));
            return redraw(Some(host));
        }
    };
    if kept.delivery != Delivery::Objects {
        return see_detail(host, kept, site, area);
    }
    let key = store::own_key(&kept.id).released();
    spawn(Some(host), tr("Vragen hoeveel het er zijn…", "Asking how many there are…").into(), move |cancelled| {
        let counted = store::open(&kept.id).and_then(|(form, _)| {
            let layers = layers_of(&form);
            let counted = fetch::count_layers(&form, &layers, &area, key.as_deref(), cancelled).map_err(|e| e.message())?;
            Ok((counted, layers.len() > 1))
        });
        Box::new(move |panel: &mut Panel| {
            panel.counted = Some(match counted {
                Ok((counted, several)) => (if counted.objects.is_some() { TextStyle::Normal } else { TextStyle::Muted }, counted.told(several, area_name(at))),
                Err(e) => (TextStyle::Warning, e),
            });
        }) as Apply
    });
}

fn progress(cancel: Arc<AtomicBool>) -> impl Fn(String) {
    move |m: String| {
        {
            let mut panel = PANEL.lock().unwrap();
            if !Arc::ptr_eq(&panel.cancel, &cancel) {
                return;
            }
            panel.busy = Some(m);
        }
        redraw(None);
    }
}

fn begin(host: &mut dyn HostApi, label: String) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut panel = PANEL.lock().unwrap();
        panel.cancel.store(true, Ordering::SeqCst);
        panel.cancel = cancel.clone();
        panel.busy = Some(label);
        panel.writing = false;
        panel.outcome.clear();
        panel.asking = None;
        panel.message = None;
    }
    redraw(Some(host));
    cancel
}

fn finish(cancel: &Arc<AtomicBool>, apply: impl FnOnce(&mut Panel)) {
    {
        let mut panel = PANEL.lock().unwrap();
        if Arc::ptr_eq(&panel.cancel, cancel) {
            panel.busy = None;
            panel.writing = false;
        }
        apply(&mut panel);
    }
    redraw(None);
    super::changed();
}

pub fn place_now(host: &mut dyn HostApi, large: bool) {
    bridge::attach(host);
    let (kept, at) = {
        let panel = PANEL.lock().unwrap();
        (chosen(&panel), panel.area)
    };
    let Some(kept) = kept else { return };
    let fail = |host: &mut dyn HostApi, text: String| {
        PANEL.lock().unwrap().message = Some((TextStyle::Warning, text));
        redraw(Some(host));
    };
    let (Some(target), Some(site)) = (bridge::target(), bridge::site()) else { return fail(host, no_site()) };
    if kept.delivery != Delivery::Objects {
        let typed = typed_resolution(&PANEL.lock().unwrap());
        let metres = match typed {
            Ok(metres) => metres,
            Err(why) => return fail(host, why),
        };
        let resolution = metres.map(|metres| format!(" RESOLUTION={metres}")).unwrap_or_default();
        let confirmed = if large { " LARGE=yes" } else { "" };
        let looks = {
            let panel = PANEL.lock().unwrap();
            match kept.delivery {
                Delivery::Points => look_of_the_points(&panel, &kept),
                _ if panel.legend => Ok(" LEGEND=yes".to_owned()),
                _ => Ok(String::new()),
            }
        };
        let looks = match looks {
            Ok(looks) => looks,
            Err(why) => return fail(host, why),
        };
        let asked = bridge::with_command_context(target.clone(), Some(site.clone()), None, || area(at, &target, &site));
        let seen = PANEL.lock().unwrap().seen.clone();
        return match asked {
            Ok(area) if large && !seen.is_some_and(|seen| seen.holds_for(&kept.id, metres, &area)) => {
                count_now(host);
                fail(host, tr("Het gebied is groter geworden sinds de maat werd bepaald. Kijk naar de nieuwe hoeveelheid en klik dan opnieuw.", "The area has grown since its size was worked out. Look at the new amount and click again.").into());
            }
            Ok(Area { crs, bbox: [w, s, e, n] }) => {
                things::dispatch(host, &format!("GIS_SOURCE FORM={} AREA={w},{s},{e},{n},{crs}{resolution}{confirmed}{looks}", kept.id));
                PANEL.lock().unwrap().message = Some((TextStyle::Normal, tr("Wordt opgehaald; de opdrachtregel zegt hoe ver het is.", "Being fetched; the command line says how far it is.").into()));
                redraw(Some(host));
            }
            Err(e) => fail(host, e),
        };
    }
    let prepared = bridge::with_command_context(target.clone(), Some(site.clone()), None, || {
        let area = area(at, &target, &site)?;
        let form = store::open_finished(&kept.id)?;
        let layers = layers_of(&form);
        let words = words(&form);
        let request = place::Request { incomplete: true, large, ..place::Request::of(&form, layers, area)? };
        Ok((request, things::setting(&target, &site)?, words))
    });
    let (request, setting, words) = match prepared {
        Ok(p) => p,
        Err(e) => return fail(host, e),
    };
    let Some(placing) = things::placing() else {
        return fail(host, tr("Er wordt al een bron geplaatst. Wacht tot die klaar is, of stop hem.", "A source is already being placed. Wait until it is done, or stop it.").into());
    };
    let cancel = begin(host, format!("{}: {}", words.name, tr("beginnen…", "starting…")));
    std::thread::spawn(move || {
        things::this_thread_heeds(Some(cancel.clone()));
        let stop = cancel.clone();
        let cancelled = move || stop.load(Ordering::SeqCst) || things::stopped();
        let said = progress(cancel.clone());
        let outcome = bridge::with_command_context(target.clone(), Some(site.clone()), None, || place::prepare(request, setting, &cancelled, &said));
        drop(placing);
        match outcome {
            Err(e) => finish(&cancel, |panel| match e.how_large() {
                _ if cancelled() => panel.message = Some((TextStyle::Warning, tr("Gestopt; de tekening is niet veranderd.", "Stopped; the drawing is unchanged.").into())),
                Some(how_large) => panel.asking = Some(Asking::Large(how_large)),
                None => panel.message = Some((TextStyle::Danger, e.message())),
            }),
            Ok(_) if cancelled() => finish(&cancel, |panel| panel.message = Some((TextStyle::Warning, tr("Gestopt; de tekening is niet veranderd.", "Stopped; the drawing is unchanged.").into()))),
            Ok(prepared) => {
                let incomplete = prepared.incomplete();
                if incomplete.is_empty() {
                    write(target, site, prepared, words, cancel);
                } else {
                    let kept = place_of(&target, &site).map(|content| WAITING.keep(&target, content, Waiting { site, prepared, words }));
                    finish(&cancel, |panel| match kept {
                        Ok(()) => panel.asking = Some(Asking::Incomplete(incomplete)),
                        Err(e) => panel.message = Some((TextStyle::Danger, e)),
                    });
                }
            }
        }
    });
}

pub fn place_anyway(host: &mut dyn HostApi) {
    bridge::attach(host);
    let (Some(target), Some(site)) = (bridge::target(), bridge::site()) else { return };
    let waiting = WAITING.take(&target).filter(|waiting| place_of(&target, &site).is_ok_and(|content| waiting.still_shows(content)));
    let Some(waiting) = waiting else {
        PANEL.lock().unwrap().message = Some((TextStyle::Warning, tr("De tekening of de projectlocatie is veranderd sinds de bron werd opgehaald; plaats de bron opnieuw. Er is niets geplaatst.", "The drawing or the project location changed since the source was fetched; place the source again. Nothing was placed.").into()));
        return redraw(Some(host));
    };
    let Some(placing) = things::placing() else {
        WAITING.keep_again(waiting);
        PANEL.lock().unwrap().message = Some((TextStyle::Warning, tr("Er wordt al een bron geplaatst. Wacht tot die klaar is.", "A source is already being placed. Wait until it is done.").into()));
        return redraw(Some(host));
    };
    let cancel = begin(host, format!("{}: {}", waiting.shown.words.name, tr("in de tekening zetten…", "putting them in the drawing…")));
    std::thread::spawn(move || {
        let Waiting { site, prepared, words } = waiting.shown;
        write(target, site, prepared, words, cancel);
        drop(placing);
    });
}

fn place_of(target: &Target, site: &Site) -> Result<u64, String> {
    content_of(&(site, target.unit_factor))
}

pub fn forget() {
    if let Some(target) = bridge::target() {
        WAITING.take(&target);
    }
}

pub fn ask_to_remove(panel: &mut Panel) {
    let picked = panel.present_picked.checked_sub(1).and_then(|i| panel.present.get(i));
    let (Some(present), Some(target)) = (picked, bridge::target()) else { return };
    if let Ok(content) = present.content() {
        TO_REMOVE.keep(&target, content, present.clone());
        panel.asking = Some(Asking::Remove);
    }
}

fn remove_as_asked(asked: &FirstLook<present::Present>) -> Result<present::Present, String> {
    let (list, _) = things::overview::now()?;
    let present = list.into_iter().find(|present| present.form == asked.shown.form && present.content().is_ok_and(|content| asked.still_shows(content)));
    let present = present.ok_or_else(|| tr("De objecten van deze bron zijn veranderd sinds de vraag; kijk opnieuw en kies dan Weghalen. Er is niets weggehaald.", "The objects of this source changed since the question; look again and then choose Remove. Nothing was removed.").to_string())?;
    present::remove(&present)?;
    Ok(present)
}

fn write(target: Target, site: Site, prepared: place::Prepared, words: Words, cancel: Arc<AtomicBool>) {
    {
        let mut panel = PANEL.lock().unwrap();
        if Arc::ptr_eq(&panel.cancel, &cancel) {
            panel.writing = true;
            panel.busy = Some(format!("{}: {}", words.name, tr("in de tekening zetten…", "putting them in the drawing…")));
        }
    }
    redraw(None);
    watch_for_silence(cancel.clone());
    let tab = target.tab_id;
    let written = bridge::with_command_context(target.clone(), Some(site.clone()), None, || things::write(tab, prepared));
    let listed = bridge::with_command_context(target, Some(site), None, things::overview::now).map(|(list, _)| list);
    finish(&cancel, |panel| {
        match written {
            Ok(report) => {
                panel.message = None;
                panel.outcome = outcome(&report, &words, listed.as_deref().unwrap_or_default());
                let form = report["form"].as_str().unwrap_or_default().split('@').next().unwrap_or_default().to_owned();
                if let Ok(list) = listed {
                    panel.present_picked = list.iter().position(|p| p.form == form).map_or(panel.present_picked, |i| i + 1);
                    panel.present = list;
                }
            }
            Err(e) => panel.message = Some((TextStyle::Danger, format!("{} {e}", tr("Niet geplaatst:", "Not placed:")))),
        }
    });
}

fn reason_words(reason: &str) -> String {
    serde_json::from_value::<Reason>(Json::String(reason.to_owned())).map(|r| draft::reason(&r).to_owned()).unwrap_or_else(|_| reason.to_owned())
}

const SILENT: std::time::Duration = std::time::Duration::from_secs(120);

fn watch_for_silence(cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        std::thread::sleep(SILENT);
        {
            let mut panel = PANEL.lock().unwrap();
            if !Arc::ptr_eq(&panel.cancel, &cancel) || !panel.writing {
                return;
            }
            panel.busy = None;
            panel.writing = false;
            panel.message = Some((
                TextStyle::Warning,
                tr(
                    "Open CAD Studio antwoordt al twee minuten niet op het plaatsen. Je kunt verder werken: een bron komt heel in de tekening of helemaal niet, en wat er staat verschijnt hier zodra de tekening weer antwoordt. Blijft het stil, sla dan op en start Open CAD Studio opnieuw.",
                    "Open CAD Studio has not answered the placing for two minutes. You can go on working: a source lands in the drawing whole or not at all, and what is there shows here as soon as the drawing answers again. If it stays silent, save and restart Open CAD Studio.",
                )
                .into(),
            ));
        }
        redraw(None);
    });
}

fn day(time: &str) -> String {
    use chrono::Datelike;
    const NL: [&str; 12] = ["januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september", "oktober", "november", "december"];
    const EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    chrono::DateTime::parse_from_rfc3339(time).map_or_else(|_| time.to_owned(), |t| {
        let t = t.with_timezone(&chrono::Local);
        let month = t.month0() as usize;
        format!("{} {}", t.day(), if draft::language() == "nl" { NL[month] } else { EN[month] })
    })
}

fn already_from(report: &Json, present: &[present::Present]) -> String {
    let from: Vec<String> = report["already_from"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            let form = d["form"].as_str().unwrap_or_default().split('@').next().unwrap_or_default();
            let name = present.iter().find(|p| p.form == form).map_or(form, |p| p.name.as_str());
            match d["time"].as_str() {
                Some(time) => format!("{name}, {}", day(time)),
                None => name.to_owned(),
            }
        })
        .filter(|w| !w.is_empty())
        .collect();
    if from.is_empty() { String::new() } else { format!(" ({})", from.join("; ")) }
}

fn outcome(report: &Json, words: &Words, present: &[present::Present]) -> Vec<(TextStyle, String)> {
    let n = |k: &str| report[k].as_u64().unwrap_or(0);
    let mut lines = Vec::new();
    let already = (n("already") > 0).then(|| format!("{} {}{} {}", n("already"), tr("stonden er al", "were already there"), already_from(report, present), tr("en zijn niet nog eens geplaatst.", "and were not placed again.")));
    match (n("placed"), already) {
        (0, Some(already)) => lines.push((TextStyle::Warning, already)),
        (0, None) => lines.push((TextStyle::Warning, format!("{} «{}».", tr("Er is niets nieuws in de tekening gezet van", "Nothing new was put in the drawing from"), words.name))),
        (placed, already) => {
            lines.push((TextStyle::Success, format!("✓ {placed} {} «{}» {}", tr("objecten van", "objects from"), words.name, tr("staan nu in de tekening.", "now stand in the drawing."))));
            lines.extend(already.map(|a| (TextStyle::Normal, a)));
        }
    }
    lines.extend(crate::things::place::unfinished(report).into_iter().map(|said| (TextStyle::Warning, said)));
    lines.extend(crate::things::place::nothing_here(report).into_iter().chain(crate::things::place::said_of_the_file(report)).map(|why| (TextStyle::Warning, why)));
    lines.extend(crate::things::place::said_of_the_kinds(report).into_iter().map(|said| (TextStyle::Normal, said)));
    lines.extend(crate::things::place::measured_series(report).into_iter().map(|said| (TextStyle::Normal, said)));
    if let Some(late) = report["views_follow"].as_str() {
        lines.push((TextStyle::Warning, format!("{late}.")));
    }
    if let Some(says) = report["levels_conflict"]["says"].as_str().filter(|s| !s.is_empty()) {
        lines.push((TextStyle::Warning, format!("{says}.")));
    }
    let layers = report["layers"].as_array().cloned().unwrap_or_default();
    let counts_untold: Vec<&Json> = layers.iter().filter(|l| l["nothing_here"].is_null()).collect();
    let left: u64 = counts_untold.iter().filter_map(|l| l["left_out"].as_u64()).sum();
    if left > 0 {
        let what = words.kind.as_ref().map(|k| k.name.get(draft::language()).or_else(|| k.name.get("en")).cloned().unwrap_or_else(|| k.kind.clone()).to_lowercase());
        let why = match (what, words.left_out.is_empty()) {
            (Some(what), false) => format!("{} {what}: {}", tr("omdat je zei dat dit geen", "because you said these are not a"), words.left_out.join(", ")),
            _ => tr("door het filter van de bron", "by the source's filter").to_owned(),
        };
        lines.push((TextStyle::Normal, format!("{left} {} {why}.", tr("weggelaten,", "left out,"))));
    }
    let dropped = |layer: &Json, which: &str| -> u64 { layer["notes"].as_array().into_iter().flatten().filter(|n| n["note"] == which).filter_map(|n| n["dropped"].as_u64()).sum() };
    let noted = |which: &str| -> u64 { layers.iter().map(|l| dropped(l, which)).sum() };
    let outside: u64 = counts_untold.iter().map(|l| dropped(l, "outside")).sum();
    if outside > 0 {
        lines.push((TextStyle::Normal, format!("{outside} {}", tr("objecten vielen buiten het gebied; de leverancier stuurde ze mee, ze zijn niet geplaatst.", "objects fell outside the area; the supplier sent them along, they were not placed."))));
    }
    if noted("duplicates") > 0 {
        lines.push((TextStyle::Normal, format!("{} {}", noted("duplicates"), tr("objecten kwamen dubbel binnen en staan er één keer in.", "objects arrived twice and are placed once."))));
    }
    if noted("taken-as-one") > 0 {
        lines.push((TextStyle::Normal, format!("{} {}", noted("taken-as-one"), tr("objecten zijn op hun nummer na gelijk aan een ander en staan er één keer in.", "objects equal another one in all but their number and are placed once."))));
    }
    lines.extend(crate::things::place::shows_only(report).into_iter().map(|only| (TextStyle::Normal, only)));
    lines.extend(crate::things::place::left_out_for_being_empty(report).into_iter().map(|why| (TextStyle::Warning, why)));
    lines.extend(crate::things::place::refused(report).map(|why| (TextStyle::Danger, format!("{why}."))));
    lines.extend(crate::things::place::beyond_the_area(report).into_iter().chain(crate::things::place::updated(report)).map(|said| (TextStyle::Normal, format!("{said}."))));
    let mut unknown: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for layer in &layers {
        for (property, reasons) in layer["unknown"].as_object().into_iter().flatten() {
            for (reason, count) in reasons.as_object().into_iter().flatten() {
                *unknown.entry(property.clone()).or_default().entry(reason.clone()).or_default() += count.as_u64().unwrap_or(0);
            }
        }
    }
    if !unknown.is_empty() {
        let said: Vec<String> = unknown.iter().map(|(property, reasons)| {
            let called = words.kind.as_ref().map_or_else(|| property.clone(), |k| draft::property_name(k, property));
            let why: Vec<String> = reasons.iter().map(|(r, k)| format!("{k}× {}", reason_words(r))).collect();
            format!("{called} ({})", why.join(", "))
        }).collect();
        lines.push((TextStyle::Muted, format!("{} {}", tr("Onbekend gelaten:", "Left unknown:"), said.join("; "))));
    }
    lines.extend(layers.iter().find_map(|l| l["status_unstated"].as_str()).map(|said| (TextStyle::Muted, said.to_owned())));
    for layer in &layers {
        lines.extend(layer["reads_own_file"].as_str().map(|said| (TextStyle::Muted, said.to_owned())));
        for said in ["reading", "caution", "use_answered_by"].into_iter().filter_map(|k| layer[k].as_str()) {
            lines.push((TextStyle::Warning, said.to_owned()));
        }
        if let Some(terms) = layer["terms"].as_str() {
            lines.push((TextStyle::Warning, terms.to_owned()));
        }
        if let Some(k) = layer["repeated_identifiers"].as_u64() {
            lines.push((TextStyle::Warning, format!("{k} {}", tr("objecten delen een objectnummer met een ander: een latere update kan ze niet uit elkaar houden.", "objects share an identifier with another: a later update cannot tell them apart."))));
        }
        if let Some(k) = layer["without_identifier"].as_u64() {
            lines.push((TextStyle::Muted, format!("{k} {}", tr("zonder objectnummer van de leverancier: een latere update kan ze niet volgen.", "without an identifier from the supplier: a later update cannot follow them."))));
        }
        if layer["all_fetched"] == false {
            for s in layer["short"].as_array().into_iter().flatten().filter_map(Json::as_str) {
                lines.push((TextStyle::Warning, format!("{} {s}", tr("Onvolledig, en zo gemarkeerd:", "Incomplete, and marked so:"))));
            }
        }
        if let Some(position) = layer["position"]["says"].as_str().filter(|_| layer["position"]["system_within_metres"] != 0.0) {
            lines.push((TextStyle::Muted, position.to_owned()));
        }
        let datum = &layer["datum"];
        let (differs, missing) = (datum["differs"].as_u64().unwrap_or(0), datum["missing"].as_u64().unwrap_or(0));
        if differs > 0 {
            lines.push((TextStyle::Warning, format!("{differs} {}", tr("hoogtes zijn in een ander peil dan dat van het project.", "heights are in another datum than the project's."))));
        }
        if missing > 0 {
            lines.push((TextStyle::Warning, format!("{missing} {}", tr("hoogtes zonder peil.", "heights without a datum."))));
        }
    }
    if n("placed") > 0 {
        lines.push((TextStyle::Muted, tr("Ongedaan maken haalt ze in één stap weg.", "Undo takes them away in one step.").into()));
    }
    lines
}

pub fn zoom_now(host: &mut dyn HostApi) {
    bridge::attach(host);
    let picked = {
        let panel = PANEL.lock().unwrap();
        panel.present_picked.checked_sub(1).and_then(|i| panel.present.get(i)).cloned()
    };
    let (Some(present), Some(target)) = (picked, bridge::target()) else { return };
    let site = bridge::site();
    std::thread::spawn(move || {
        if let Err(e) = bridge::with_command_context(target, site, None, || present::zoom(&present)) {
            PANEL.lock().unwrap().message = Some((TextStyle::Warning, e));
            redraw(None);
        }
    });
}

pub fn remove_now(host: &mut dyn HostApi) {
    bridge::attach(host);
    let Some(target) = bridge::target() else { return };
    let Some(asked) = TO_REMOVE.take(&target) else { return redraw(Some(host)) };
    let site = bridge::site();
    let Some(placing) = things::placing() else {
        PANEL.lock().unwrap().message = Some((TextStyle::Warning, tr("Er wordt nog een bron geplaatst. Wacht tot die klaar is.", "A source is still being placed. Wait until it is done.").into()));
        return redraw(Some(host));
    };
    let cancel = begin(host, format!("{}: {}", asked.shown.name, tr("weghalen…", "removing…")));
    PANEL.lock().unwrap().writing = true;
    std::thread::spawn(move || {
        let removed = bridge::with_command_context(target.clone(), site.clone(), None, || remove_as_asked(&asked));
        let listed = bridge::with_command_context(target, site, None, things::overview::now).map(|(list, _)| list);
        drop(placing);
        finish(&cancel, |panel| {
            match removed {
                Ok(present) => panel.message = Some((TextStyle::Success, format!("{} {} «{}» {} {}", present.count, tr("objecten van", "objects from"), present.name,
                    tr("zijn weggehaald.", "were removed."), tr("Ongedaan maken zet ze terug.", "Undo puts them back.")))),
                Err(e) => panel.message = Some((TextStyle::Danger, e)),
            }
            if let Ok(list) = listed {
                panel.present = list;
                panel.present_picked = 0;
            }
        });
    });
}
