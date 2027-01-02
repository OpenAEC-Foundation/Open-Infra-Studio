use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ocs_plugin_api::dialog::TextStyle;
use ocs_plugin_api::host::HostApi;
use serde_json::{json, Value as Json};

use crate::civiel::api::{note, Args};
use crate::gis::crs::{self, Accuracy, Placement, Transformer};
use crate::gis::globe;
use crate::gis::http::{self, Caller};
use crate::gis::reach::Nearness;
use crate::gis::routes;
use crate::gis::web::{self, addresses as links};
use crate::lang::tr;
use crate::sources::fetch::{self, Area, Fault, Field, Offered, OwnerSays, Request, Server, Together};
use crate::sources::form::{self, Revisions, Check, Evidence, Expect, Form, Place, Problem, PropertySource, Question, Sample, StatusSource};
use crate::sources::portals::{self, Listing};
use crate::sources::recognise::{self, Found};
use crate::sources::rounded::{self, Rounded};
use crate::sources::strict::Judged;
use crate::sources::{apart, beyond, catalogue, draft, form_file, ground_draft, kind_help, meaning, measure, near, own_file, people, propose, series, store, strict, techniques};
use crate::things::kinds::{everyday, tokens, Kind, Kinds, Shape, ValueType};
use crate::things::moment::{self, DateFrom};
use crate::things::record::{Reason, Status};

const CHECKED: u64 = 5000;
pub(super) const SAMPLE: u64 = CHECKED;
const SAMPLE_OF_A_FILE: u64 = 20_000;

fn sampled(form: &Form) -> u64 {
    if form.technique == "file" { SAMPLE_OF_A_FILE } else { SAMPLE }
}

pub fn crs_name(code: &str) -> String {
    match crate::gis::crs::known(code) {
        Some(info) if info.name != code => format!("{} ({code})", info.name),
        _ => code.to_owned(),
    }
}

pub(crate) fn local_systems(area: &Area) -> Vec<String> {
    let mut systems = vec!["EPSG:4326".to_owned(), crs::without_height(&area.crs)];
    if let Some([w, s, e, n]) = area.lonlat() {
        let (lon, lat) = ((w + e) / 2.0, (s + n) / 2.0);
        systems.extend([crs::suggest(lon, lat), crs::utm_code_for(lon, lat)]);
    }
    let mut seen = std::collections::BTreeSet::new();
    systems.retain(|code| seen.insert(code.clone()));
    systems
}

pub struct Verdict {
    pub green: bool,
    pub lines: Vec<(TextStyle, String)>,
    pub things: Vec<Json>,
    pub count: usize,
    pub known: BTreeMap<String, usize>,
    pub seen: Vec<String>,
}

fn red(text: String) -> Verdict {
    Verdict { green: false, lines: vec![(TextStyle::Danger, text)], things: Vec::new(), count: 0, known: BTreeMap::new(), seen: Vec::new() }
}

pub fn verdict(form: &Form, area: Area, key: Option<&str>, together: &Together, apart: bool, cancelled: &dyn Fn() -> bool) -> Verdict {
    if let Err(e) = form.validate() {
        return red(e);
    }
    let mut verdict = offered(form, area, key, together, apart, cancelled);
    verdict.lines.extend(own_file::said(form).map(|said| (TextStyle::Muted, said)));
    if let Some(note) = form.reading_note() {
        verdict.lines.push((TextStyle::Warning, note.to_owned()));
    }
    if let Some(note) = form.terms_note() {
        verdict.lines.push((TextStyle::Warning, note));
    }
    verdict
}

fn offered(form: &Form, area: Area, key: Option<&str>, together: &Together, apart: bool, cancelled: &dyn Fn() -> bool) -> Verdict {
    if form.delivery == form::Delivery::Heights {
        return crate::sources::heights::verdict(form, area.bbox, &area.crs, key, apart).into();
    }
    if form.delivery == form::Delivery::Image {
        return crate::sources::image::verdict(form, &area.crs, key, cancelled);
    }
    if form.delivery == form::Delivery::Points {
        return crate::sources::points::verdict(form, &area, apart, cancelled);
    }
    if form.layers.is_empty() {
        return red(tr("Kies een laag.", "Choose a layer.").into());
    }
    let mut lines = Vec::new();
    let mut green = true;
    let mut outcomes = BTreeMap::new();
    let mut delivered = BTreeMap::new();
    for layer in form.layers.iter().map(|l| l.name.clone()) {
        let at = |text: String| if form.layers.len() > 1 { format!("{layer} · {text}") } else { text };
        let request = || Request { form, layer: &layer, together, area: area.clone(), key, most: Some(CHECKED), large: true, cancelled, progress: &|_| {} };
        let mut delivery = match fetch::fetch(request()) {
            Ok(d) => d,
            Err(e) => return red(at(e.message())),
        };
        let last_day = form.check.as_ref().and_then(|check| check.expect.last_day());
        match series::gather(&request(), &mut delivery.features, last_day) {
            Ok(read) => {
                green &= read.missing.is_empty();
                lines.extend(read.missing.into_iter().map(|said| (TextStyle::Danger, at(said))));
                lines.extend(read.says.into_iter().map(|said| (TextStyle::Muted, at(said))));
            }
            Err(e) => return red(at(e.message())),
        }
        let outcome = match meaning::objects(form, &layer, &form.kinds, &delivery.features) {
            Ok(o) => o,
            Err(e) => return red(at(e)),
        };
        let accepted: Vec<&Json> = outcome.things.iter().map(|t| &delivery.features[t.row]).collect();
        let rounded = Rounded::of(&accepted, &delivery.crs, &|i| Some(series::called(form, &layer, accepted[i])));
        let accuracy = match reaches(form, &layer, &delivery, rounded.metres, &area) {
            Ok(accuracy) => accuracy,
            Err(e) => return red(at(e)),
        };
        if rounded.worst(accuracy) > 0.0 {
            let converted = tr("Ligging omgerekend", "Position converted");
            let position = match form.meaning(&layer).and_then(|m| m.position.as_ref()) {
                Some(p) => format!("{converted} {} → {} ({} {}) → {}", delivery.crs, p.kept_in, p.published_by, tr("teruggedraaid", "undone"), area.crs),
                None if crs::normalize(&delivery.crs) == crs::normalize(&area.crs) => format!("{}, {}", tr("Ligging zoals geleverd", "Position as delivered"), area.crs),
                None => format!("{converted} {} → {}", delivery.crs, area.crs),
            };
            let position = if accuracy == Accuracy::Exact { position } else { format!("{position}: {}.", accuracy.describe()) };
            lines.push((TextStyle::Muted, at(rounded.beside(position, accuracy))));
        }
        let limited = delivery.short.iter().any(|s| matches!(s, fetch::Short::Limit { .. }));
        for short in &delivery.short {
            let ours = matches!(short, fetch::Short::Limit { .. }) || limited && matches!(short, fetch::Short::Fewer { .. });
            green &= ours;
            lines.push((if ours { TextStyle::Warning } else { TextStyle::Danger }, at(short.says())));
        }
        for refused in outcome.refused.iter().filter(|r| !r.supplier_fault).take(5) {
            green = false;
            lines.push((TextStyle::Danger, at(format!("{}: {}", refused.called(), refused.reason))));
        }
        let without_geometry: Vec<String> = outcome.refused.iter().filter(|r| r.supplier_fault).map(meaning::Refused::called).collect();
        if !without_geometry.is_empty() {
            lines.push((TextStyle::Warning, at(format!("{} {} {}", without_geometry.len(), tr("objecten van de leverancier hebben geen geometrie en komen niet in de tekening:", "of the supplier's objects have no geometry and do not come into the drawing:"), meaning::some_of(&without_geometry, without_geometry.len())))));
        }
        lines.extend(delivery.without_position().into_iter().chain(delivery.scene_warning()).chain(delivery.personal_descriptions()).chain(outcome.left_without_area()).map(|said| (TextStyle::Warning, at(said))));
        lines.extend(people::said_left_out(form, &layer, &delivery.features).into_iter().map(|said| (TextStyle::Warning, at(said))));
        for field in &outcome.absent_fields {
            green = false;
            lines.push((TextStyle::Danger, at(outcome.without(field))));
        }
        for (why, count) in outcome.without_start() {
            lines.push((TextStyle::Warning, at(why.says(count))));
        }
        for (property, words) in &outcome.unmapped {
            lines.push((TextStyle::Warning, at(format!("{property}: {} {}", most_seen(words), tr("heeft geen betekenis in het formulier en blijft onbekend.", "has no meaning in the form and stays unknown.")))));
        }
        for (property, written) in &outcome.unreadable {
            let count: usize = written.values().sum();
            let source = form.meaning(&layer).and_then(|meaning| meaning.properties.get(property));
            let days = tr("Schrijft de leverancier de datum anders, zet dan zijn patroon in date, zoals %d/%m/%Y %H:%M. Bestaat de dag niet, zoals 31 februari, dan is het een fout van de leverancier en blijft ze onbekend.", "If the supplier writes the date in another way, put its pattern in date, such as %d/%m/%Y %H:%M. A day that does not exist, such as 31 February, is the supplier's mistake and stays unknown.");
            let numbers = tr("Zijn het getallen met een komma of een duizendteken, geef dan decimal op.", "If they are numbers with a comma or a thousands separator, give decimal.");
            let counts = tr("Zo'n telling kan ook leeg betekenen, of een andere eenheid hebben. Zeg wat de leverancier zegt: missing: [0], de andere van epoch_s en epoch_ms, of around_1970: true als het echt datums rond 1970 zijn.", "Such a count could also mean empty, or have another unit. Say what the supplier says: missing: [0], the other one of epoch_s and epoch_ms, or around_1970: true if they really are dates around 1970.");
            lines.push((TextStyle::Warning, at(format!("{property}: {count} {} {}. {}", tr("waarden zijn niet te lezen en blijven onbekend:", "values cannot be read and stay unknown:"), most_seen(written), match source.and_then(|source| source.date.as_ref()) {
                Some(DateFrom::EpochS | DateFrom::EpochMs) => counts,
                Some(_) => days,
                None => numbers,
            }))));
        }
        for (property, source) in form.meaning(&layer).iter().flat_map(|meaning| &meaning.properties) {
            let Some(zone) = &source.day_in else { continue };
            let read: Vec<&str> = outcome.things.iter().filter_map(|t| match t.properties.get(property) {
                Some(crate::things::record::Value::Text(moment)) => Some(moment.as_str()),
                _ => None,
            }).collect();
            let (days, all) = (read.iter().filter(|moment| !moment.contains('T')).count(), read.len());
            let said = format!("{property}: {days} {} {all} {} {zone}.", tr("van", "of"), tr("waarden zijn het begin van een dag in", "values are the start of a day in"));
            let rest = tr("De andere houden hun tijd.", "The others keep their time.");
            green &= days > 0 || all == 0;
            lines.push(match days {
                _ if days == all => (TextStyle::Muted, at(said)),
                0 => (TextStyle::Danger, at(format!("{said} {}", tr("Zet in day_in de tijdzone van de leverancier, of haal het weg.", "Put the supplier's time zone in day_in, or leave it out.")))),
                _ => (TextStyle::Warning, at(format!("{said} {rest}"))),
            });
        }
        delivered.insert(layer.clone(), delivery.crs);
        outcomes.insert(layer, outcome);
    }
    let mut things = Vec::new();
    let mut known: BTreeMap<String, usize> = BTreeMap::new();
    for (layer, outcome) in &outcomes {
        let Some(kind) = outcome.things.first().and_then(|t| form.kinds.get(&t.kind)) else { continue };
        things.extend(outcome.things.iter().map(|t| {
            let properties: serde_json::Map<String, Json> = kind.properties.iter()
                .map(|(n, p)| (n, p, t.value(kind, n)))
                .filter(|(n, _, value)| t.properties.contains_key(*n) || !matches!(value, crate::things::record::Value::Unknown(_)))
                .map(|(n, p, value)| (n.clone(), Json::String(draft::says(&value, Some(p))))).collect();
            json!({"id": t.identifier, "status": t.status, "properties": properties})
        }));
        if let Some(meaning) = form.meaning(layer) {
            for name in meaning.properties.keys() {
                let n = outcome.things.iter().filter(|t| !matches!(t.value(kind, name), crate::things::record::Value::Unknown(_))).count();
                *known.entry(name.clone()).or_default() += n;
            }
        }
    }
    let count = things.len();
    if count == 0 {
        green = false;
        lines.push((TextStyle::Danger, tr("Hier kwam geen enkel object; controleer de laag en het gebied.", "No object came here; check the layer and the area.").into()));
    }
    if let Some(check) = &form.check {
        for failure in meaning::check(form, &form.kinds, check, &outcomes).into_iter().chain(misplaced(form, check, &outcomes, &delivered)) {
            green = false;
            lines.push((TextStyle::Danger, failure));
        }
    }
    if green {
        lines.insert(0, (TextStyle::Success, format!("✓ {count} {}", tr("objecten gelezen met dezelfde stappen als later in de tekening.", "objects read with the same steps as later in the drawing."))));
    }
    let seen = form.check.iter().filter(|_| apart).flat_map(|check| meaning::seen(form, &form.kinds, check, &outcomes, &delivered)).collect();
    Verdict { green, lines, things, count, known, seen }
}

fn misplaced(form: &Form, check: &Check, outcomes: &BTreeMap<String, meaning::Outcome>, delivered: &BTreeMap<String, String>) -> Vec<String> {
    let Some(sample) = &check.sample else { return Vec::new() };
    check.expect.values.iter().filter(|e| e.property == meaning::POSITION).filter_map(|expected| {
        let layer = expected.layer.as_ref().unwrap_or(&form.layers[0].name);
        let at = |what: String| Some(format!("{layer} · {} · position · {what}", expected.id));
        let Some(thing) = outcomes.get(layer)?.named(&expected.id) else {
            return at(tr("geen object met dit id; id is de waarde van het identifier-veld van het formulier", "no object with this id; id is the value of the form's identifier field").into());
        };
        let to_sample = match form.placing(layer, &Placement::default(), delivered[layer].as_str().into(), &sample.crs) {
            Ok(transformer) => transformer,
            Err(why) => return at(why),
        };
        let place = expected.position()?;
        let Some(ruler) = Ruler::at(place, &sample.crs) else {
            return at(format!("{} · {}", sample.crs, tr("onbekende eenheid", "unknown unit")));
        };
        let away: Vec<f64> = thing.vertices().map(|v| to_sample.probe([v.x, v.y]).map_or(f64::INFINITY, |p| ruler.metres(p, place))).collect();
        let allowed = expected.tolerance + expected.equals.as_ref().map_or(0.0, |e| ruler.rounding_of(e));
        let nearest = away.iter().copied().fold(f64::INFINITY, f64::min);
        let directed = form.meaning(layer).is_some_and(|m| m.start.is_some()) && form.kinds.get(&thing.kind).is_some_and(Kind::has_ends);
        match (away.first(), away.last()) {
            _ if nearest > allowed => at(format!("{nearest:.3} m {} ({} {} m)", tr("van de verwachte plek", "from the expected place"), tr("toegestaan", "allowed"), expected.tolerance)),
            (Some(first), Some(last)) if directed && *first > allowed && *last <= allowed => at(tr(
                "hier eindigt de lijn volgens het formulier; de verwachte plek van een lijn met een begin is haar begin. De lijn is omgedraaid of start is fout",
                "the line ends here by the form; the expected place of a line that has a start is its start. The line is reversed or start is wrong").into()),
            _ => None,
        }
    }).collect()
}

struct Ruler {
    metres_per_unit: [f64; 2],
}

const MOST_ROUNDING_IN_METRES: f64 = 0.01;

impl Ruler {
    fn at(place: [f64; 2], crs: &str) -> Option<Ruler> {
        let metres = crs::metres_per_unit(crs)?;
        let across = if crs::is_geographic(crs) { place[1].to_radians().cos() } else { 1.0 };
        Some(Ruler { metres_per_unit: [metres * across, metres] })
    }

    fn metres(&self, a: [f64; 2], b: [f64; 2]) -> f64 {
        ((a[0] - b[0]) * self.metres_per_unit[0]).hypot((a[1] - b[1]) * self.metres_per_unit[1])
    }

    fn rounding_of(&self, place: &form::Expectation) -> f64 {
        let form::Expectation::Text(place) = place else { return 0.0 };
        let decimals = place.split([' ', ',']).filter(|n| !n.is_empty()).map(|n| n.split_once('.').map_or(0, |(_, d)| d.len() as i32)).min().unwrap_or(0);
        (0.5 * 10f64.powi(-decimals) * self.metres_per_unit[0].hypot(self.metres_per_unit[1])).min(MOST_ROUNDING_IN_METRES)
    }
}

fn reaches(form: &Form, layer: &str, delivery: &fetch::Delivery, rounded: f64, project: &Area) -> Result<Accuracy, String> {
    let delivered = delivery.crs.as_str();
    let [w, s, e, n] = project.bbox;
    let centre = Transformer::new(&project.crs, delivered).and_then(|t| t.probe([(w + e) / 2.0, (s + n) / 2.0])).ok();
    let certainty = form.placing(layer, &Placement::default(), delivery.served(), &project.crs).map(|t| match centre.map(|c| t.apply(c)) {
        Some(Ok(_)) => {
            t.rounded_to(rounded);
            t.accuracy()
        }
        _ => t.certainty(),
    });
    match certainty {
        Ok(Accuracy::Unknown) | Err(_) => Err(format!("{delivered} → {} · {} {} request_crs {} {}.", project.crs,
            certainty.err().unwrap_or_else(|| tr("hoe dit stelsel zich tot dat van de tekening verhoudt is niet bekend; de ligging zou een gok zijn.", "how this system relates to the drawing's is not known; the position would be a guess.").into()),
            tr("Zet", "Set"), tr("op", "to"), project.crs)),
        Ok(accuracy) => Ok(accuracy),
    }
}

pub(super) struct Failed {
    pub(super) message: String,
    pub(super) data: Json,
}

pub(super) fn failed(message: impl Into<String>) -> Failed {
    let mut message = message.into();
    if message.contains("HTTP 404 from") {
        message.push_str(tr(". Controleer de downloadlink, het gebied en bij tegels het zoomniveau. Gebruik een link die de leverancier nu aanbiedt.", ". Check the download link, coverage and tile zoom level. Use a current link from the supplier."));
    } else if message.to_lowercase().contains("certificate") {
        message.push_str(tr(". De beveiligde verbinding is niet bevestigd. Controleer het adres en vraag de leverancier om een geldig certificaat of een andere beveiligde download.", ". The secure connection could not be verified. Check the address and ask the supplier for a valid certificate or another secure download."));
    }
    Failed { message, data: Json::Null }
}

fn wrong(problems: Vec<Problem>) -> Failed {
    Failed {
        message: form::said(&problems),
        data: json!({"problems": problems}),
    }
}

struct Loaded {
    form: Form,
    path: PathBuf,
    text: String,
    kinds_not_read: Vec<String>,
}

fn load(reference: &str) -> Result<Loaded, Failed> {
    load_with(reference, None)
}

fn load_with(reference: &str, revisions: Option<Revisions>) -> Result<Loaded, Failed> {
    let file = Path::new(reference);
    let path = if file.is_file() { file.to_owned() } else { store::path_of(reference).map_err(failed)? };
    let text = std::fs::read_to_string(&path).map_err(|e| failed(format!("{reference} · {} ({e})", tr("geen formulierbestand en geen eigen bron met deze id; GIS_FORM_LIST noemt ze", "no form file and no own source with this id; GIS_FORM_LIST names them"))))?;
    let store::Catalogue { kinds, not_read: kinds_not_read } = store::Catalogue::beside(&path, &text).map_err(failed)?;
    match form_file::read_with(&text, &kinds, revisions).map_err(wrong) {
        Ok(form) => Ok(Loaded { form: form.read_at(&path), path, text, kinds_not_read }),
        Err(mut why) => {
            why.data["kinds_not_read"] = json!(kinds_not_read);
            Err(why)
        }
    }
}

fn same_person(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

pub fn checked(form: &Form, text: &str) -> bool {
    why_not_checked(form, text).is_none()
}

pub fn why_not_checked(form: &Form, text: &str) -> Option<String> {
    if form.personal {
        return Some(Form::personal_mark().into());
    }
    let check = form.check.as_ref();
    let Some(by) = check.and_then(|check| check.by.as_deref()) else {
        return Some(tr("Laat eerst GIS_FORM_CHECK draaien door iemand die het niet invulde.", "First have GIS_FORM_CHECK run by somebody who did not fill it in.").to_owned());
    };
    let digest = check.and_then(|check| check.digest.as_ref());
    if form.filled_by.as_deref().is_none_or(|filler| same_person(filler, by)) {
        Some(tr("De controle is niet gedaan door een ander dan wie het invulde.", "The check was not done by somebody other than who filled it in.").to_owned())
    } else if digest.is_none() || digest != form_file::digest(text).as_ref() {
        Some(changed())
    } else if let Some(kind) = form.missing_kind() {
        Some(match store::why_not_read(kind) {
            Some(why) => format!("{} {why}", tr("Het bestand van deze soort is er wel, maar is niet te lezen:", "The file of this kind is here, but cannot be read:")),
            None => format!("{} {kind}", tr("Het bestand van deze soort is er niet:", "The file of this kind is not here:")),
        })
    } else {
        (!form.has_the_kinds_of_its_check()).then(|| other_kinds(form))
    }
}

pub fn why_not_finished(form: &Form, text: &str, saved: bool) -> Option<String> {
    if !form.questions.is_empty() {
        if form.personal { return Some(super::personal::next(form, Path::new(&form.id))); }
        return Some(format!("{} {}", tr("Er staan nog vragen open:", "Questions are still open:"), form.questions.iter().map(|question| question.claim.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if form.personal {
        if store::is_shipped(&form.id) {
            return Some(tr("kies een eigen naam voor deze bron", "choose a name of your own for this source").into());
        }
        return form.validate().err().or_else(|| (!saved).then(|| format!(">GIS_FORM_SAVE FORM={}", form.id)));
    }
    why_not_checked(form, text).or_else(|| (!saved).then(|| format!("{} >GIS_FORM_SAVE FORM={}", tr("Gecontroleerd, maar nog niet opgeslagen:", "Checked, but not saved yet:"), form.id)))
}

pub(super) fn around(objects: Option<[f64; 4]>) -> Option<Area> {
    let [w, s, e, n] = objects?;
    Some(Area { crs: "EPSG:4326".into(), bbox: [w - 0.002, s - 0.0015, e + 0.002, n + 0.0015] })
}

pub(super) fn middle_of(extent: Option<[f64; 4]>) -> Option<Area> {
    let [w, s, e, n] = extent?;
    let (x, y) = ((w + e) / 2.0, (s + n) / 2.0);
    around(Some([x, y, x, y]))
}

pub(super) fn as_given(area: &Area) -> String {
    let bbox = if crs::is_geographic(&area.crs) { globe::rolled(area.bbox) } else { area.bbox };
    let sides: Vec<String> = bbox.iter().map(|side| format!("{side:.4}")).collect();
    format!("AREA={},{}", sides.join(","), area.crs)
}

fn normal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() {
            space = !out.is_empty();
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}

pub(crate) fn readable(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(found) = html[at..].find('<') {
        let open = at + found;
        out.push_str(&html[at..open]);
        out.push(' ');
        let tag = &lower[open..];
        let ending = if tag.starts_with("<!--") { Some("-->") } else if tag.starts_with("<script") { Some("</script") } else if tag.starts_with("<style") { Some("</style") } else { None };
        let from = match ending {
            Some(end) => match tag.find(end) {
                Some(e) => open + e + end.len(),
                None => return entities(&out),
            },
            None => open,
        };
        at = if ending == Some("-->") { from } else {
            match html[from..].find('>') {
                Some(c) => from + c + 1,
                None => return entities(&out),
            }
        };
    }
    out.push_str(&html[at..]);
    entities(&out)
}

const NAMED: &[(&str, char)] = &[("aacute", 'á'), ("agrave", 'à'), ("acirc", 'â'), ("auml", 'ä'), ("atilde", 'ã'), ("aring", 'å'), ("eacute", 'é'), ("egrave", 'è'), ("ecirc", 'ê'), ("euml", 'ë'), ("etilde", 'ẽ'), ("ecedil", 'ȩ'), ("iacute", 'í'), ("igrave", 'ì'), ("icirc", 'î'), ("iuml", 'ï'), ("itilde", 'ĩ'), ("oacute", 'ó'), ("ograve", 'ò'), ("ocirc", 'ô'), ("ouml", 'ö'), ("otilde", 'õ'), ("uacute", 'ú'), ("ugrave", 'ù'), ("ucirc", 'û'), ("uuml", 'ü'), ("utilde", 'ũ'), ("uring", 'ů'), ("yacute", 'ý'), ("ygrave", 'ỳ'), ("ycirc", 'ŷ'), ("yuml", 'ÿ'), ("ytilde", 'ỹ'), ("yring", 'ẙ'), ("Aacute", 'Á'), ("Agrave", 'À'), ("Acirc", 'Â'), ("Auml", 'Ä'), ("Atilde", 'Ã'), ("Aring", 'Å'), ("Eacute", 'É'), ("Egrave", 'È'), ("Ecirc", 'Ê'), ("Euml", 'Ë'), ("Etilde", 'Ẽ'), ("Ecedil", 'Ȩ'), ("Iacute", 'Í'), ("Igrave", 'Ì'), ("Icirc", 'Î'), ("Iuml", 'Ï'), ("Itilde", 'Ĩ'), ("Oacute", 'Ó'), ("Ograve", 'Ò'), ("Ocirc", 'Ô'), ("Ouml", 'Ö'), ("Otilde", 'Õ'), ("Uacute", 'Ú'), ("Ugrave", 'Ù'), ("Ucirc", 'Û'), ("Uuml", 'Ü'), ("Utilde", 'Ũ'), ("Uring", 'Ů'), ("Yacute", 'Ý'), ("Ygrave", 'Ỳ'), ("Ycirc", 'Ŷ'), ("Yuml", 'Ÿ'), ("Ytilde", 'Ỹ'), ("cacute", 'ć'), ("ccirc", 'ĉ'), ("ccedil", 'ç'), ("nacute", 'ń'), ("ngrave", 'ǹ'), ("ntilde", 'ñ'), ("ncedil", 'ņ'), ("Cacute", 'Ć'), ("Ccirc", 'Ĉ'), ("Ccedil", 'Ç'), ("Nacute", 'Ń'), ("Ngrave", 'Ǹ'), ("Ntilde", 'Ñ'), ("Ncedil", 'Ņ'), ("szlig", 'ß'), ("aelig", 'æ'), ("AElig", 'Æ'), ("oslash", 'ø'), ("Oslash", 'Ø'), ("ldquo", '“'), ("rdquo", '”'), ("lsquo", '‘'), ("rsquo", '’'), ("laquo", '«'), ("raquo", '»'), ("ndash", '–'), ("mdash", '—'), ("hellip", '…'), ("copy", '©'), ("reg", '®'), ("deg", '°'), ("euro", '€'), ("shy", '\u{ad}'), ("middot", '·')];

fn entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let end = tail.find(';').filter(|e| *e <= 10);
        let decoded = end.and_then(|e| {
            let name = &tail[1..e];
            match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if NAMED.iter().any(|(n, _)| *n == name) => NAMED.iter().find(|(n, _)| *n == name).map(|(_, c)| *c),
                _ if name.starts_with("#x") => u32::from_str_radix(&name[2..], 16).ok().and_then(char::from_u32),
                _ if name.starts_with('#') => name[1..].parse().ok().and_then(char::from_u32),
                _ => None,
            }
        });
        match (decoded, end) {
            (Some(c), Some(e)) => {
                out.push(c);
                rest = &tail[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn same_page(a: &str, b: &str) -> bool {
    let tidy = |s: &str| s.trim().split('#').next().unwrap_or_default().trim_end_matches('/').trim_start_matches("https://").trim_start_matches("http://").to_ascii_lowercase();
    tidy(a) == tidy(b)
}

fn pages_of(text: &str) -> Vec<String> {
    links(text).into_iter().filter(|l| {
        let format = l.split(['?', '&']).find_map(|p| p.strip_prefix("f="));
        !l.contains("opengis.net/def/") && !l.contains("json-schema.org") && format.is_none_or(|f| f.starts_with("text%2Fhtml") || f == "html") && people::leads_to_nobody(l)
    }).collect()
}

fn unmarked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let tail = &rest[open + 1..];
        let link = tail.find("](").filter(|close| !tail[..*close].contains(['[', '\n'])).and_then(|close| tail[close + 2..].find(')').map(|end| (close, close + 2 + end)));
        match link {
            Some((close, end)) => {
                out.push_str(&rest[..open]);
                out.push_str(&tail[..close]);
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace("__", " ")
}

fn pdf_text(url: &str, body: &[u8]) -> Result<(String, Vec<String>), String> {
    let unreadable = |why: String| format!("{url} · {} {why}", tr("is een PDF die we niet kunnen lezen:", "is a PDF we cannot read:"));
    let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(body)).map_err(|_| unreadable(tr("onleesbare opbouw", "unreadable structure").to_owned()))?.map_err(|e| unreadable(e.to_string()))?;
    let readable_length = text.split_whitespace().map(str::len).sum::<usize>();
    if readable_length < 120 {
        return Err(unreadable(format!("{readable_length} {}", tr("leesbare tekens; zonder tekstlaag (een scan) telt hij niet", "readable characters; without a text layer (a scan) it does not count"))));
    }
    let found = links(&text);
    Ok((text, found))
}

fn page_text(caller: &Caller, url: &str) -> Result<(String, String, Vec<String>), String> {
    let fetched = caller.get(url, &[("Accept", "text/html, application/json;q=0.9, text/plain;q=0.8, */*;q=0.1")])?;
    let kind = fetched.content_type.split(';').next().unwrap_or("").trim().to_owned();
    if fetched.body.starts_with(b"%PDF") {
        return pdf_text(url, &fetched.body).map(|(text, found)| ("application/pdf".to_owned(), text, found));
    }
    let reached = fetched.url.clone();
    let raw = caller.clean(&http::decode_text(fetched.body));
    let markup = raw.trim_start().starts_with('<');
    let html = kind.contains("html") || web::is_page(&raw);
    let mut found = links(&raw.replace("&amp;", "&"));
    if markup || html {
        let mut seen: BTreeSet<String> = found.iter().cloned().collect();
        found.extend(web::anchors(&raw, &reached).into_iter().map(|link| link.href).filter(|href| seen.insert(href.clone())));
    }
    let text = match serde_json::from_str::<Json>(&raw) {
        Ok(json) => strings_of(&json).join("\n"),
        Err(_) if html => readable(&raw),
        Err(_) if markup => format!("{}\n{}", readable(&raw), found.iter().filter(|link| people::leads_to_nobody(link)).cloned().collect::<Vec<_>>().join("\n")),
        Err(_) => unmarked(&entities(&raw)),
    };
    let readable_length = text.split_whitespace().map(str::len).sum::<usize>();
    if readable_length < 120 {
        return Err(format!("{url} · {readable_length} {}", tr("leesbare tekens: de pagina wordt door een script gebouwd of weigert geautomatiseerde lezers. Citeer het document of de gegevens die zij laadt.", "readable characters: the page is built by a script or refuses automated readers. Quote the document or data it loads.")));
    }
    Ok((kind, text, found))
}

fn strings_of(json: &Json) -> Vec<String> {
    match json {
        Json::String(s) if s.contains('<') && s.contains('>') => vec![readable(s)],
        Json::String(s) => vec![s.clone()],
        Json::Number(n) => vec![n.to_string()],
        Json::Array(items) => items.iter().flat_map(strings_of).collect(),
        Json::Object(map) => map.iter().flat_map(|(k, v)| std::iter::once(k.clone()).chain(strings_of(v))).collect(),
        _ => Vec::new(),
    }
}

fn quote(said: &str, says: &str) -> bool {
    let letters = |text: &str| normal(text).replace(' ', "");
    let stands_in = |said: &str, says: &str| !says.is_empty() && letters(said).contains(&letters(says));
    let without = people::without_contacts(says);
    stands_in(said, says) || without.contains(people::LEFT_OUT) && stands_in(&people::without_contacts(said), &without)
}

fn field_words(field: &Field) -> String {
    [Some(field.name.clone()), field.alias.clone(), field.description.clone()].into_iter().flatten().chain(field.values.iter().cloned()).collect::<Vec<_>>().join("\n")
}

fn fields_of_claim(meaning: &form::Meaning, claim: &str) -> Vec<String> {
    let property = |name: &str| meaning.properties.get(name);
    let read = |source: Option<&PropertySource>| source.map(|s| s.fields().into_iter().collect()).unwrap_or_default();
    match claim.split('.').collect::<Vec<_>>().as_slice() {
        ["kind"] => meaning.kind_from.iter().map(|k| k.field.clone()).collect(),
        ["identifier"] => meaning.identifier.clone(),
        ["status", ..] => meaning.status.iter().filter_map(|status| {
            status.rules().iter().find(|rule| status.claim(rule) == claim).map(|rule| rule.field.clone())
        }).collect(),
        ["properties", name, "otherwise"] => read(property(name).and_then(|s| s.otherwise.as_deref())),
        ["properties", name, ..] if meaning.series_of_property(name).is_some() => Vec::new(),
        ["properties", name, ..] => read(property(name)),
        ["series", name, ..] => meaning.series.get(*name).map(|s| s.fields().into_iter().collect()).unwrap_or_default(),
        ["relations", role] => meaning.relations.get(*role).map(|r| r.fields().into_iter().cloned().collect()).unwrap_or_default(),
        ["quality"] => meaning.quality.iter().filter_map(|q| q.from.clone()).collect(),
        _ => Vec::new(),
    }
}

struct Pages {
    caller: Caller,
    read: BTreeMap<String, Result<(String, Vec<String>), String>>,
}

impl Pages {
    fn read(&mut self, url: &str) -> Result<&String, &String> {
        self.read_with_links(url).map(|(text, _)| text)
    }

    fn read_with_links(&mut self, url: &str) -> Result<&(String, Vec<String>), &String> {
        let Pages { caller, read } = self;
        read.entry(url.to_owned()).or_insert_with(|| page_text(caller, url).map(|(_, t, l)| (t, l))).as_ref()
    }
}

fn can_fail(form: &Form, expected: &form::Expected) -> bool {
    if matches!(expected.equals, Some(form::Expectation::Unknown { .. })) {
        return false;
    }
    if form.delivery == form::Delivery::Image {
        return expected.property == "image" && matches!(expected.equals, Some(form::Expectation::Text(_)));
    }
    let Some(meaning) = form.layers.iter().find(|l| expected.layer.as_deref().is_none_or(|n| n == l.name)).and_then(|l| form.meaning(&l.name)) else { return false };
    match expected.property.as_str() {
        meaning::POSITION => expected.equals.is_none() || expected.position().is_some(),
        "status" => meaning.status.as_ref().is_some_and(|s| !s.rules().is_empty()),
        name => meaning.properties.get(name).is_some_and(|s| s.from.is_some() || s.geometry.is_some() || s.band.is_some() || s.template.is_some()),
    }
}

fn repeated_identifiers(form: &Form, layer: &str, meaning: &form::Meaning, sample: &[Json]) -> Option<String> {
    if meaning.identifier.is_empty() || sample.is_empty() {
        return None;
    }
    let mut seen: BTreeMap<Vec<String>, usize> = BTreeMap::new();
    let mut empty = 0;
    for feature in sample {
        let key: Option<Vec<String>> = meaning.identifier.iter().map(|f| meaning::text(&feature["properties"][f])).collect();
        match key {
            Some(key) => *seen.entry(key).or_default() += 1,
            None => empty += 1,
        }
    }
    let repeated: Vec<(String, usize)> = seen.into_iter().filter(|(_, n)| *n > 1).map(|(k, n)| (k.join("/"), n)).collect();
    let only_copies = || meaning::objects(form, layer, &form.kinds, sample).is_ok_and(|read| read.repeated.is_empty());
    if empty == 0 && (repeated.is_empty() || only_copies()) {
        return None;
    }
    let shown: Vec<String> = repeated.iter().take(3).map(|(k, n)| format!("{k} ×{n}")).collect();
    Some(format!("{} {} {}, {} {}; {}: {}", sample.len(), tr("objecten in het voorbeeld:", "objects in the sample:"), repeated.len(), tr("waarden komen vaker voor, zonder waarde:", "values repeat, without a value:"), empty, tr("een identificatie hoort één object aan te wijzen", "an identifier must point at one object"), shown.join(", ")))
}

fn shown_by_the_sample(claim: &str, evidence: &Evidence, meaning: &form::Meaning, sample: &[Json]) -> (bool, String) {
    let source = claim.strip_prefix("properties.").and_then(|rest| rest.strip_suffix(".date")).and_then(|name| meaning.properties.get(name));
    let Some((field, date)) = source.and_then(|source| source.from.as_ref().zip(source.date.as_ref())) else {
        return (false, tr("alleen voor een datum uit één veld", "only for a date from one field").into());
    };
    let seen: Vec<Json> = sample.iter().map(|feature| &feature["properties"][field]).filter(|value| !meaning::blank(value)).cloned().collect();
    if !seen.iter().filter_map(meaning::text).any(|text| text.trim() == evidence.says.trim()) {
        return (false, tr("deze waarde staat niet in het voorbeeld; geef er een zoals de leverancier die levert", "this value is not in the sample; give one as the supplier delivers it").into());
    }
    match moment::shown_by(&seen, date) {
        moment::Shown::OnlyThisWay => (true, format!("{} {} {}", tr("de leverancier zegt niet hoe de datum geschreven is; de", "the supplier does not say how the date is written; the"), seen.len(), tr("waarden van het voorbeeld zijn maar op deze manier te lezen", "values of the sample read in this way only"))),
        moment::Shown::AnotherWayToo(other) => (false, format!("{} {} {other} {}", seen.len(), tr("waarden van het voorbeeld zijn ook te lezen als", "values of the sample also read as"), tr("en dan is het een andere dag; kies een gebied met een datum na de twaalfde van de maand", "and then it is another day; choose an area with a date after the twelfth of the month"))),
        moment::Shown::NotThisWay => (false, tr("de waarden van het voorbeeld zijn niet alle zo te lezen", "not all values of the sample read this way").into()),
    }
}

fn evidence_verdict(claim: &str, evidence: &Evidence, meaning: &form::Meaning, described: &Result<Offered, String>, sample: &[Json], pages: &mut Pages) -> (bool, String) {
    match evidence.place() {
        Some(Place::Layer) => match described {
            Ok(layer) if quote(&readable(&format!("{}\n{}\n{}", layer.title, layer.description, layer.said)), &evidence.says) => (true, tr("staat in de beschrijving van de laag", "stands in the layer's description").into()),
            Ok(_) => (false, tr("staat niet in de beschrijving van de laag zoals de dienst die nu geeft", "does not stand in the layer's description as the service gives it now").into()),
            Err(e) => (false, e.clone()),
        },
        Some(Place::Field(name)) => {
            let claimed = fields_of_claim(meaning, claim);
            let names_own_id = claim == "identifier" && meaning.numbered_by_own_id() && described.as_ref().is_ok_and(|l| l.identifier.as_deref() == Some(name));
            if !names_own_id && !claimed.is_empty() && !claimed.iter().any(|f| f == name) {
                return (false, format!("{} {}", tr("de bewering leest veld", "the claim reads field"), claimed.join(", ")));
            }
            let described_field = described.as_ref().ok().and_then(|l| l.fields.iter().find(|f| f.name == name)).cloned();
            if form::is_about_writing_a_date(claim) && !described_field.as_ref().is_some_and(|field| quote(&[&field.alias, &field.description].into_iter().flatten().filter(|text| normal(text) != normal(name)).cloned().collect::<Vec<_>>().join("\n"), &evidence.says)) {
                return (false, tr("de naam van een veld of een waarde zegt niet hoe de datum geschreven is; zegt de leverancier het nergens, geef dan \"at\": \"sample\" met een waarde zoals hij die levert", "a field's name or a value does not say how the date is written; if the supplier says it nowhere, give \"at\": \"sample\" with a value as it delivers it").into());
            }
            let in_sample = sample.iter().any(|f| f["properties"].get(name).is_some());
            let delivered: Vec<String> = sample.iter().filter_map(|f| meaning::text(&f["properties"][name])).collect();
            match described_field {
                Some(field) if quote(&format!("{}\n{}", field_words(&field), delivered.join("\n")), &evidence.says) => (true, tr("staat bij dit veld in de beschrijving van de laag of in zijn waarden", "stands with this field in the layer's description or in its values").into()),
                Some(_) => (false, format!("{} {} {}", tr("dit veld bestaat, maar zijn beschrijving en zijn waarden in de", "this field exists, but neither its description nor its values in the"), sample.len(), tr("rijen van het voorbeeld zeggen dit niet; een waarde die niet in het voorbeeld staat kan het voorbeeld niet tonen: kies een gebied waar ze voorkomt", "rows of the sample say this; a value missing from the sample cannot be shown by it: choose an area where it occurs"))),
                None if in_sample && quote(&format!("{name}\n{}", delivered.join("\n")), &evidence.says) => (true, tr("is de naam van een veld in het voorbeeld of staat in zijn waarden", "is the name of a field in the sample or stands in its values").into()),
                None if in_sample => (false, tr("de dienst beschrijft dit veld niet, en zijn naam en waarden in het voorbeeld zeggen dit niet", "the service does not describe this field, and its name and values in the sample do not say this").into()),
                None => (false, tr("geen veld van deze laag", "not a field of this layer").into()),
            }
        }
        Some(Place::Page(url)) => match pages.read(url) {
            Ok(text) if quote(text, &evidence.says) => (true, tr("staat op de pagina", "stands on the page").into()),
            Ok(_) => (false, tr("staat niet op de pagina zoals die nu is", "does not stand on the page as it is now").into()),
            Err(e) => (false, e.clone()),
        },
        Some(Place::Sample) => shown_by_the_sample(claim, evidence, meaning, sample),
        Some(Place::Owner) => (true, tr("zegt wie dit bestand zelf maakte", "said by whoever made this file").into()),
        None => (false, tr("geen plaats: layer, field <naam>, page <https://…> of, bij een datum, sample", "no place: layer, field <name>, page <https://…> or, for a date, sample").into()),
    }
}

fn first_of(read: &[Json]) -> Vec<Json> {
    read.iter().take(200).cloned().collect()
}

fn check(reference: &str, by: &str, values: Option<&str>, cancelled: &dyn Fn() -> bool) -> Result<Json, Failed> {
    let Loaded { form, path, text, kinds_not_read } = load(reference)?;
    if form.personal {
        return Err(failed(format!("{} · >GIS_FORM_SAVE FORM={}", Form::personal_mark(), form.id)));
    }
    let expect = form.check.as_ref().map(|c| c.expect.clone()).unwrap_or_default();
    let apart = expect.values_apart();
    let form = if apart && values.is_none() { form } else { load_with(reference, Some(Revisions::Newest))?.form };
    let filled = match values {
        Some(_) if !apart => return Err(failed(tr("Dit formulier noemt zijn waarden zelf (equals); VALUES hoort bij een formulier zonder equals.", "This form names its values itself (equals); VALUES belongs with a form without equals."))),
        Some(file) => Some(apart::with_values(&form, file).map_err(failed)?),
        None if apart && expect.digest.is_none() => return Err(failed(format!("{} {}", tr("Dit formulier noemt geen waarden. Zoek ze buiten het formulier om, zet ze in een bestand buiten de git-map en geef dat mee met VALUES=<bestand>:", "This form names no values. Find them apart from the form, put them in a file outside the git folder and give it with VALUES=<file>:"), apart::SHAPE))),
        None => None,
    };
    let form = filled.as_ref().map_or(form, |f| f.form.clone());
    let filler = form.filled_by.clone().ok_or_else(|| failed(tr("filled_by ontbreekt: wie het formulier invulde, kan het niet controleren, dus het formulier moet zeggen wie dat was.", "filled_by is missing: whoever filled in the form cannot check it, so the form must say who that was.")))?;
    if same_person(&filler, by) {
        return Err(failed(format!("{by} {} {filler} {}", tr("vulde dit formulier zelf in en kan het dus niet controleren. Laat iemand anders dan", "filled in this form, so cannot check it. Let somebody other than"), tr("het controleren.", "check it."))));
    }
    if !form.questions.is_empty() {
        return Err(Failed { message: tr("Er staan nog vragen open; beantwoord ze in het formulier en haal ze weg.", "Questions are still open; answer them in the form and remove them.").into(), data: json!({"questions": form.questions}) });
    }
    let Some(sample) = form.check.as_ref().and_then(|c| c.sample.clone()) else {
        return Err(failed(tr("check.sample ontbreekt: het gebied van het voorbeeld.", "check.sample is missing: the area of the sample.")));
    };
    if form.check.as_ref().is_none_or(|c| c.expect.values.is_empty()) {
        return Err(failed(tr("check.expect.values is leeg: geef minstens één waarde die je buiten dit formulier om weet.", "check.expect.values is empty: give at least one value you know apart from this form: {\"id\": <identifier>, \"property\": <property, status or position>, \"equals\": <number in the kind's unit, text, term, \"x y\" in the CRS of check.sample, or {\"unknown\": <reason>}>}.")));
    }
    if !form.check.as_ref().is_some_and(|c| c.expect.values.iter().any(|v| can_fail(&form, v))) {
        return Err(failed(tr("check.expect.values kan niet mislukken: geef minstens één bekende waarde (geen unknown) van een eigenschap of status die het formulier uit een veld van de leverancier leest, of de plek van een object: {\"id\": …, \"property\": \"position\", \"equals\": \"x y\", \"tolerance\": <meter>}.", "check.expect.values cannot fail: give at least one known value (not unknown) of a property or status the form reads from a supplier's field, or the position of an object: {\"id\": …, \"property\": \"position\", \"equals\": \"x y\", \"tolerance\": <metres>}.")));
    }
    let key = store::key_for(&form).released();
    let mut pages = Pages { caller: fetch::caller(&form, key.as_deref()).to_any_page(), read: BTreeMap::new() };
    let together = Together::asking_once(form.layers.iter().map(|l| &l.name));
    let titles: Vec<String> = form.layers.iter().filter_map(|layer| {
        let server = Server::new(&form, layer, key.as_deref(), cancelled).sharing(&together);
        server.describe().ok().map(|d| d.title)
    }).collect();
    let (terms_doubts, terms_evidence, terms_warnings) = terms_verdict(&form, &titles, &mut pages);
    let area = Area { crs: sample.crs.clone(), bbox: sample.area };
    let verdict = verdict(&form, area.clone(), key.as_deref(), &together, apart, cancelled);
    let read_sample = |layer: &str| fetch::fetch(Request { form: &form, layer, together: &together, area: area.clone(), key: key.as_deref(), most: Some(CHECKED), large: true, cancelled, progress: &|_| {} }).map_err(Fault::message);
    let (first_read, delivered_crs, updated) = match read_sample(&form.layers[0].name) {
        Ok(d) => {
            let unread = d.notes.iter().find_map(|n| if let fetch::Note::UpdatedUnread { error } = n { Some(error.says()) } else { None });
            (Ok(d.features), d.crs, d.updated.ok_or_else(|| unread.unwrap_or_default()))
        }
        Err(why) => (Err(why.clone()), String::new(), Err(why)),
    };
    let sample_features = first_of(first_read.as_deref().unwrap_or_default());
    let mut evidence = Vec::new();
    let mut measured_here = Vec::new();
    let mut beyond_the_sample = Vec::new();
    let mut without_meaning = Vec::new();
    let mut left_out = Vec::new();
    let mut codes = Vec::new();
    let mut read_again = Vec::new();
    let mut copies = Vec::new();
    let clock = beyond::Clock::started();
    let stop = || cancelled() || clock.is_over();
    let mut extents = Vec::new();
    let mut findings = strict::Findings { failures: verdict.lines.iter().filter(|(s, _)| *s == TextStyle::Danger).map(|(_, l)| l.clone()).collect(), ..Default::default() };
    for chosen in &form.alternatives {
        let known = form.alternative(&chosen.name).and_then(|other| {
            let server = Server::new(&other, &other.layers[0], key.as_deref(), cancelled).remembering(&together);
            server.describe().map(|_| ()).map_err(String::from)
        });
        if let Err(why) = known {
            findings.failures.push(format!("alternatives.{} · {why}", chosen.name));
        }
    }
    match (&form.updated, &updated) {
        (Some(_), Err(why)) => findings.failures.push(format!("updated · {why}")),
        (Some(_), Ok(said)) => {
            if let Some((field, later)) = latest_past_date(&sample_features).filter(|(_, later)| later > said) {
                findings.failures.push(format!("updated · {said}: {} {field} {later}; {}", tr("het voorbeeld heeft in", "the sample holds in"), tr("de gegevens zijn dus later bijgewerkt dan de leverancier zegt", "so the data were updated later than the supplier says")));
            }
        }
        _ => {}
    }
    for layer in &form.layers {
        let server = Server::new(&form, layer, key.as_deref(), cancelled).within(Some(area.clone())).sharing(&together);
        let described = server.describe().map_err(String::from);
        extents.push((layer.name.as_str(), described.as_ref().map(|d| d.extent).map_err(String::clone)));
        let Some(meaning) = form.meaning(&layer.name) else { continue };
        let kind = form::possible_kinds(meaning, &form.kinds).ok().and_then(|k| (k.len() == 1).then(|| k[0]));
        let read = if layer.name == form.layers[0].name { first_read.clone() } else { read_sample(&layer.name).map(|d| d.features) };
        let sample_features = first_of(read.as_deref().unwrap_or_default());
        let looked = described.as_ref().and_then(|offered| Ok((offered, read.as_ref()?))).map_err(String::clone);
        let beyond = verdict.green && form.delivery == form::Delivery::Objects;
        if let Some(why) = looked.as_ref().err().filter(|_| beyond) {
            findings.take(&layer.name, Judged::NotLookedAt(why.clone()));
        }
        if let Some((offered, all_read)) = looked.ok().filter(|_| beyond) {
            let look = beyond::Look { form: &form, layer: &layer.name, offered, all_read, sample: &sample_features, area: &area, key: key.as_deref(), together: &together, stop: &stop, kind, clock: &clock, around: Default::default() };
            let answers = look.answers(meaning);
            for answer in &answers {
                findings.take(&format!("{} ({})", answer.claim, answer.field), answer.judged());
            }
            match look.left_out() {
                Some(Ok(dropped)) => left_out.push(json!({"layer": layer.name, "objects": dropped.objects, "of": dropped.of, "looked": dropped.looked, "with_an_empty": dropped.with_an_empty, "empty_not_counted": dropped.empty_not_counted})),
                Some(Err(why)) => findings.take("filter", Judged::NotLookedAt(why)),
                None => {}
            }
            let said = look.codes(meaning);
            findings.doubts.extend(look.read_otherwise(&said));
            for (claim, judged) in look.standing_for_nothing(meaning) {
                findings.take(&claim, judged);
            }
            findings.take("position", look.on_each_other());
            let (found, judged) = look.copies(meaning);
            findings.take("identifier", judged);
            copies.push(json!({"layer": layer.name, "found": found}));
            codes.push(json!({"layer": layer.name, "codes": said}));
            let one_object_each = meaning.identity == form::Identity::StableAcrossDeliveries || !kind.is_some_and(|k| k.text_only);
            if one_object_each {
                findings.take("identifier", look.repeats(meaning));
            }
            for (claim, measured) in meaning.evidence.iter().filter_map(|(claim, e)| Some((claim, e.measured.as_ref()?))) {
                for m in [Some(&measured.first), measured.repeated.as_ref()].into_iter().flatten() {
                    match look.read_again(meaning, claim, m) {
                        Some(Ok(again)) => {
                            if !again.mostly_holds() {
                                findings.failures.push(format!("{claim} · {} {}: {} {}, {} {}, {} {}", again.rows, tr("gemeten rijen opnieuw gelezen", "measured rows read again"), again.gone, tr("weg", "gone"), again.another_value, tr("met een andere waarde", "with another value"),
                                    again.left_out_by_the_filter, tr("die het eigen filter weglaat", "that the form's own filter leaves out")));
                            }
                            read_again.push(json!({"layer": layer.name, "claim": claim, "by": m.by, "rows": again}));
                        }
                        Some(Err(why)) => findings.take(&format!("{claim} ({})", tr("gemeten rijen", "measured rows")), Judged::NotLookedAt(why)),
                        None => {}
                    }
                }
            }
            without_meaning.extend(beyond::without_meaning(&answers).map(|a| format!("{} ({}): {}{}", a.claim, a.field, a.values.join(", "), if a.more { tr(", en misschien meer", ", and maybe more") } else { "" })));
            beyond_the_sample.push(json!({"layer": layer.name, "answers": answers}));
        }
        let own = kind.map(|k| measure::own(meaning, k, &sample_features)).unwrap_or_default();
        for (claim, why) in &meaning.contradicted {
            findings.failures.push(format!("{claim} · {}: {why}; {}", tr("tegengesproken", "contradicted"), tr("verbeter de bewering of haal haar weg", "correct the claim or remove it")));
        }
        let written_more_than_once = meaning.identity != form::Identity::StableAcrossDeliveries && kind.is_some_and(|k| k.text_only);
        if let Some(repeats) = repeated_identifiers(&form, &layer.name, meaning, &sample_features).filter(|_| !written_more_than_once) {
            findings.failures.push(format!("identifier · {repeats}"));
        }
        for found in &own {
            if found.contradicts && meaning.evidence.get(&found.claim).is_some_and(|e| e.measured.is_none()) {
                findings.failures.push(format!("{} · {}: {}", found.claim, tr("het voorbeeld spreekt de woorden tegen", "the sample contradicts the words"), found.says));
            }
            measured_here.push(json!({"layer": layer.name, "claim": found.claim, "says": found.says, "contradicts": found.contradicts}));
        }
        for claim in meaning.claims() {
            match meaning.evidence.get(&claim) {
                Some(e) if e.measured.as_ref().is_some_and(|m| m.rows_apart()) => {
                    evidence.push(json!({"layer": layer.name, "claim": claim, "measured": true, "found": true, "repeated_now": false, "why": tr("gemeten met rijen die we niet mogen verspreiden; de controleur zag ze, deze controle niet", "measured with rows we may not hand on; the checker saw them, this check did not")}));
                }
                Some(e) if e.measured.is_some() => {
                    let measured = e.measured.as_ref().expect("measured");
                    let mut repeated = measure::repeat(&claim, measured, meaning, kind, &own, &delivered_crs);
                    for m in [Some(&measured.first), measured.repeated.as_ref()].into_iter().flatten() {
                        if let Some(said) = &m.against.said {
                            let (found, why) = evidence_verdict(&claim, said, meaning, &described, &sample_features, &mut pages);
                            if !found {
                                repeated = measure::Repeated { holds: false, why: format!("{} {}: {why}", tr("de woorden van", "the words of"), m.against.address) };
                            }
                        }
                        if form.delivery == form::Delivery::Heights && repeated.holds {
                            match crate::sources::heights::reread(&form, &layer.name, m, key.as_deref()) {
                                Ok(said) if !said.is_empty() => repeated.why = format!("{}; {said}", repeated.why),
                                Ok(_) => {}
                                Err(why) => repeated = measure::Repeated { holds: false, why },
                            }
                        }
                    }
                    let own_service = form.url.trim_end_matches('/');
                    if claim == "identity" {
                        for m in [Some(&measured.first), measured.repeated.as_ref()].into_iter().flatten().filter(|m| m.against.address.starts_with(own_service)) {
                            repeated = measure::Repeated { holds: false, why: format!("{} {}: {}", m.by, tr("vergeleek met de eigen dienst van het formulier", "compared with the form's own service"), tr("dat toont het register van vandaag, niet dat een nummer door de tijd hetzelfde ding blijft; vergelijk met een oudere kopie", "that shows today's register, not that a number stays the same thing over time; compare with an older copy")) };
                        }
                    }
                    if !repeated.holds {
                        findings.failures.push(format!("{claim} · {} {}", tr("gemeten, maar:", "measured, but:"), repeated.why));
                    }
                    evidence.push(json!({"layer": layer.name, "claim": claim, "measured": true, "found": repeated.holds, "why": repeated.why}));
                }
                Some(e) => {
                    let (found, why) = evidence_verdict(&claim, e, meaning, &described, &sample_features, &mut pages);
                    if !found {
                        findings.failures.push(format!("{claim} · {why}"));
                    }
                    let except = e.except.as_ref().map(|m| json!({"by": m.by, "on": m.on, "against": m.against.address, "objects": m.objects, "result": m.result}));
                    evidence.push(json!({"layer": layer.name, "claim": claim, "says": e.says, "at": e.at, "found": found, "why": why, "known_exception": except}));
                }
                None => {
                    findings.failures.push(format!("{claim} · {}", tr("zonder bewijs: geef de woorden van de leverancier, of haal de bewering weg", "without evidence: give the supplier's words, or remove the claim")));
                    evidence.push(json!({"layer": layer.name, "claim": claim, "found": false, "why": "no evidence"}));
                }
            }
        }
        for (n, statement) in meaning.quality.iter().flat_map(|q| q.says.iter()).enumerate() {
            let (found, why) = evidence_verdict("quality", statement, meaning, &described, &sample_features, &mut pages);
            if !found {
                findings.failures.push(format!("quality.says[{n}] · {why}"));
            }
            evidence.push(json!({"layer": layer.name, "claim": format!("quality.says[{n}]"), "says": statement.says, "at": statement.at, "found": found, "why": why}));
        }
        let expected_unknown: BTreeSet<&str> = form.check.as_ref().map(|c| c.expect.values.iter().filter(|v| matches!(v.equals, None | Some(form::Expectation::Unknown { .. }))).map(|v| v.property.as_str()).collect()).unwrap_or_default();
        for (name, n) in &verdict.known {
            if *n == 0 && verdict.count > 0 && !expected_unknown.contains(name.as_str()) {
                findings.failures.push(format!("properties.{name} · {} {}", tr("geen enkel object in het voorbeeld heeft een bekende waarde; het voorbeeld bevestigt de bewering niet uit", "no object in the sample has a known value; the sample does not confirm the claim out of"), verdict.count));
            }
        }
    }
    let seen = apart.then(|| apart::digest(&verdict.seen));
    let as_before = filled.is_none() && seen.is_some();
    if as_before && verdict.green && seen != expect.digest {
        findings.failures.push(apart::different());
    }
    if as_before && !form.has_the_kinds_of_its_check() {
        findings.failures.push(other_kinds(&form));
    }
    let covers = form.coverage.as_ref().and_then(|promised| {
        findings.take("coverage.box", strict::sample_inside(promised.bbox, area.lonlat()));
        let (covers, judged) = strict::covers(promised.bbox, &extents);
        findings.take("coverage.box", judged);
        covers
    });
    if cancelled() {
        return Err(failed(Fault::Cancelled.message()));
    }
    let strict::Findings { failures, doubts, only_around_the_sample, not_checked } = findings;
    let passed = failures.is_empty() && verdict.green;
    let mut answer = json!({
        "form": form.id,
        "file": path,
        "filled_by": filler,
        "checked_by": by,
        "passed": passed,
        "terms": terms_evidence,
        "terms_unclear": terms_warnings,
        "terms_doubts": terms_doubts,
        "updated": updated.as_ref().ok(),
        "evidence": evidence,
        "measured_by_the_check": measured_here,
        "beyond_the_sample": beyond_the_sample,
        "without_meaning": without_meaning,
        "not_checked_beyond_the_sample": not_checked,
        "only_around_the_sample": only_around_the_sample,
        "left_out_by_the_filter": left_out,
        "codes": codes,
        "measured_rows_read_again": read_again,
        "copies": copies,
        "coverage": covers,
        "doubts": doubts,
        "kinds": form.kinds.iter().map(Kind::id).collect::<Vec<_>>(),
        "kinds_said": form.own_kinds_over_the_program(),
        "kinds_not_read": kinds_not_read,
        "sample": {"count": verdict.count, "known": verdict.known, "lines": verdict.lines.iter().map(|(_, l)| l.clone()).collect::<Vec<_>>(), "things": verdict.things.iter().take(20).cloned().collect::<Vec<_>>()},
        "worth_knowing": verdict.lines.iter().filter(|(style, _)| *style == TextStyle::Warning).map(|(_, l)| l.clone()).collect::<Vec<_>>(),
        "failures": failures,
        "stamped": passed && !as_before,
    });
    if !passed {
        return Err(Failed { message: format!("{} {}", failures.len().max(1), tr("punten kloppen niet; zie failures", "points do not hold; see failures")), data: answer });
    }
    if as_before {
        return Ok(answer);
    }
    let mut document: Json = serde_json::from_str(&text).map_err(|e| failed(e.to_string()))?;
    if let Some((filled, seen)) = filled.zip(seen) {
        filled.write_digests(&mut document, seen);
    }
    let check = &mut document["check"];
    check["kinds"] = json!(form.digests_of_its_kinds());
    if form.kinds.iter().next().is_none() {
        check.as_object_mut().map(|check| check.remove("kinds"));
    }
    let before = form_file::stored(&text, &form.kinds.clone().beneath(store::kinds())).ok().filter(|before| store::is_installed(&path) && before.check.as_ref().and_then(|check| check.digest.as_ref()) == form_file::digest(&text).as_ref());
    if before.is_some_and(|before| before.reads_as() != form.reads_as()) {
        document["revision"] = json!(form.revision + 1);
        answer["revision"] = document["revision"].clone();
        answer["revision_said"] = json!(format!("{} {}: {}", tr("dit formulier heeft nu revision", "this form now has revision"), form.revision + 1, tr("het leest de bron voortaan met een andere uitleg van de soort; GIS_UPDATE biedt de verandering aan in tekeningen met deze bron", "from now on it reads the source with another definition of the kind; GIS_UPDATE offers the change in drawings with this source")));
    }
    let digest = form_file::digest_of(&document);
    let check = &mut document["check"];
    check["by"] = json!(by.trim());
    check["checked"] = json!(chrono::Local::now().to_rfc3339());
    check["result"] = json!(format!("{} {}, {} {}", verdict.count, tr("objecten", "objects"), evidence.len(), tr("bewijzen gevonden", "pieces of evidence found")));
    check["digest"] = json!(digest);
    if std::fs::read_to_string(&path).map_err(|e| failed(e.to_string()))? != text {
        return Err(failed(changed()));
    }
    store::write(&path, &document).map_err(failed)?;
    Ok(answer)
}

fn latest_past_date(sample: &[Json]) -> Option<(String, String)> {
    let today = chrono::Utc::now().date_naive();
    sample
        .iter()
        .filter_map(|f| f["properties"].as_object())
        .flat_map(|properties| properties.iter())
        .filter_map(|(field, value)| {
            let day = chrono::NaiveDate::parse_from_str(value.as_str()?.trim().get(..10)?, "%Y-%m-%d").ok()?;
            (day <= today).then(|| (field.clone(), day.format("%Y-%m-%d").to_string()))
        })
        .max_by(|a, b| a.1.cmp(&b.1))
}

fn terms_verdict(form: &Form, titles: &[String], pages: &mut Pages) -> (Vec<String>, Vec<Json>, Vec<String>) {
    let Some(terms) = &form.terms else {
        return (form.terms_note().into_iter().collect(), Vec::new(), Vec::new());
    };
    let mut failures: Vec<String> = form.terms_note().into_iter().collect();
    let mut found = Vec::new();
    if terms.applies.is_empty() {
        failures.push(unshown_licence());
    }
    let mut before: Option<&Evidence> = None;
    for (step, e) in terms.applies.iter().enumerate() {
        let (holds, why) = applies_step(form, titles, pages, before, e);
        if !holds {
            failures.push(format!("terms.applies[{step}] · {why}"));
        }
        found.push(json!({"asked": format!("applies[{step}]"), "says": e.says, "at": e.at, "found": holds, "why": why}));
        before = Some(e);
    }
    let limits = terms.limits.iter().enumerate().map(|(at, limit)| (format!("limits[{at}]"), &limit.evidence));
    for (asked, e) in terms.evidence.iter().map(|(asked, e)| (asked.clone(), e)).chain(limits) {
        let (holds, why) = match e.place() {
            Some(Place::Page(url)) => match pages.read(url) {
                Ok(text) if quote(text, &e.says) => (true, tr("staat op de pagina", "stands on the page").to_owned()),
                Ok(_) => (false, tr("staat niet op de pagina zoals die nu is", "does not stand on the page as it is now").to_owned()),
                Err(why) => (false, why.clone()),
            },
            Some(Place::Layer) => (true, tr("in de beschrijving van de laag, gelezen bij het invullen", "in the layer's description, read when filling in").to_owned()),
            _ => (false, tr("voorwaarden staan op een pagina of in de laag", "terms stand on a page or in the layer").to_owned()),
        };
        if !holds {
            failures.push(format!("terms.{asked} · {why}"));
        }
        found.push(json!({"asked": asked, "answer": form::Terms::ASKED.contains(&asked.as_str()).then(|| terms.answer(&asked)), "says": e.says, "at": e.at, "found": holds, "why": why}));
    }
    let unclear = terms.unclear().into_iter().filter(|a| *a != "commercial" && *a != form::Terms::APPLIES).map(|a| match a {
        "automated" => format!("terms.{a}: {}", tr("onduidelijk; de licentie geeft gebruik in het algemeen, de gebruiker krijgt een waarschuwing", "unclear; the licence grants use in general, the user gets a warning")),
        _ => format!("terms.{a}: {}", tr("onduidelijk; het programma handelt alsof het antwoord nee is", "unclear; the program acts as if the answer is no")),
    }).collect();
    (failures, found, unclear)
}

fn applies_step(form: &Form, titles: &[String], pages: &mut Pages, before: Option<&Evidence>, e: &Evidence) -> (bool, String) {
    let url = match (e.place(), before) {
        (Some(Place::Layer), None) => return (true, tr("in de beschrijving van de laag, gelezen bij het invullen", "in the layer's description, read when filling in").to_owned()),
        (Some(Place::Page(url)), _) => url,
        _ => return (false, tr("de eerste stap staat op een pagina of in de laag, elke volgende op een pagina", "the first step stands on a page or in the layer, every next one on a page").to_owned()),
    };
    let linked = match before.map(|b| (b, b.place())) {
        None => None,
        Some((_, Some(Place::Page(previous)))) if same_page(previous, url) => Some(true),
        Some((b, Some(Place::Page(previous)))) => Some(match pages.read_with_links(previous) {
            Ok((_, found)) => found.iter().any(|l| same_page(l, url)) || links(&b.says).iter().any(|l| same_page(l, url)),
            Err(_) => false,
        }),
        Some((b, _)) => Some(links(&b.says).iter().any(|l| same_page(l, url))),
    };
    let text = match pages.read(url) {
        Ok(text) => text.clone(),
        Err(why) => return (false, why.clone()),
    };
    if !quote(&text, &e.says) {
        return (false, tr("staat niet op de pagina zoals die nu is", "does not stand on the page as it is now").to_owned());
    }
    match linked {
        Some(true) => (true, tr("staat op de pagina waarop de vorige stap staat of waarnaar hij verwijst", "stands on the page the step before stands on or links to").to_owned()),
        Some(false) => (false, tr("de vorige stap verwijst niet naar deze pagina", "the step before does not link to this page").to_owned()),
        None if same_page(url, &form.url) => (true, tr("staat in de dienst zelf", "stands in the service itself").to_owned()),
        None => match dataset_named(&pages.caller, form, titles, url, &text) {
            Some(mark) if form.same_owner(url) => (true, format!("{} «{mark}»", tr("staat op een pagina op het domein van de dienst, die deze dataset noemt:", "stands on a page on the service's domain that names this dataset:"))),
            Some(mark) => (true, format!("{} «{mark}»; {}", tr("staat op een pagina buiten het domein van de dienst, die deze dataset noemt:", "stands on a page outside the service's domain that names this dataset:"), tr("de controleur bevestigt dat het de eigenaar is", "the checker confirms it is the owner"))),
            None => (false, tr("de eerste pagina noemt deze dataset niet: niet het adres van de dienst, niet de naam of titel van de laag en niet het item of de titel van de eigenaar; een pagina over een andere dataset bewijst niets", "the first page does not name this dataset: not the service's address, not the layer's name or title, not the owner's item or title; a page about another dataset proves nothing").to_owned()),
        },
    }
}

fn dataset_named(caller: &Caller, form: &Form, titles: &[String], page: &str, text: &str) -> Option<String> {
    let text = normal(text);
    let bare = |address: &str| address.trim().trim_end_matches('/').trim_start_matches("https://").trim_start_matches("http://").to_owned();
    let service = bare(&form.url);
    let service = if bare(page).starts_with(&service) { String::new() } else { service };
    let layers = form.layers.iter().map(|l| l.name.clone()).chain(titles.iter().cloned()).filter(|n| n.len() >= 6 && n.chars().any(char::is_alphabetic));
    let item = techniques::find(&form.technique).map(|t| t.owner_says(form, caller).names).unwrap_or_default();
    std::iter::once(service).chain(layers).chain(item).find(|mark| !mark.trim().is_empty() && text.contains(&normal(mark)))
}

fn unshown_licence() -> String {
    tr("terms.applies ontbreekt: de woorden van de eigenaar dat deze licentie voor deze dataset geldt, of voor alle data daar, in stappen vanaf de dienst zelf: elke stap {says, at}, de eerste bij de dienst, zijn metadata of de datasetpagina van de eigenaar, die deze dataset noemt, elke volgende op een pagina waarnaar de vorige verwijst. Zonder die woorden zijn de voorwaarden onduidelijk en worden er geen rijen gelezen",
        "terms.applies is missing: the owner's words that this licence applies to this dataset, or to all data there, in steps from the service itself: each step {says, at}, the first at the service, its metadata or the owner's dataset page, naming this dataset, each next one on a page the step before links to. Without them the terms are unclear and no rows are read").to_owned()
}

fn changed() -> String {
    tr("De controle past niet meer bij dit formulier: het is daarna veranderd, of dit is een nieuwere versie van het programma die het anders leest. Laat het opnieuw controleren.", "The check no longer fits this form: it was changed afterwards, or this is a newer version of the program that reads it differently. Have it checked again.").to_owned()
}

fn other_kinds(form: &Form) -> String {
    let unlike = match form.kinds_unlike_its_check() {
        Some((then, now)) => format!("{} {then}, {} {now}.", tr("De controle is gedaan met", "The check was done with"), tr("nu is het", "now it is")),
        None => tr("De controle zegt niet met welke eigen soort zij is gedaan.", "The check does not say with which own kind it was done.").to_owned(),
    };
    format!("{unlike} {}", tr("Laat het formulier opnieuw controleren, met VALUES=<bestand> als het zijn waarden niet zelf noemt.", "Have the form checked again, with VALUES=<file> if it does not name its values itself."))
}

fn answer_draft(id: &str, args: &Args) -> Result<Json, Failed> {
    if !args.words.is_empty() || args.keys().any(|key| !matches!(key, "FORM" | "QUESTION" | "ANSWER")) {
        return Err(failed(tr("Gebruik komma's tussen kolomnummers, bijvoorbeeld 3,5,8. Zet een antwoord met spaties tussen dubbele aanhalingstekens.",
            "Separate column numbers with commas, for example 3,5,8. Put an answer with spaces in double quotes.")));
    }
    let (Some(claim), Some(value)) = (args.str("QUESTION"), args.str("ANSWER")) else {
        return Err(failed(format!("GIS_FORM_SAVE FORM={id} QUESTION=… ANSWER=…")));
    };
    let in_a_saved_source = value == "no" && claim.contains(".missing.") && store::draft_at(id).is_err();
    let (form, path) = if in_a_saved_source { store::keep_as_measured(id, claim) } else { store::answer_draft(id, claim, value) }.map_err(failed)?;
    let form = form.without_names_of_people();
    Ok(json!({
        "form": id, "personal": true, "file": path, "questions": form.questions,
        "meaning": form.meaning, "notice": form.terms_note(), "summary": super::personal::summary(&form),
        "next": super::personal::next(&form, &path),
    }))
}

pub(super) fn save(reference: &str, confirm_units: bool) -> Result<Json, Failed> {
    let draft = store::personal_draft(reference);
    let Loaded { form, text, .. } = load(draft.as_deref().and_then(Path::to_str).unwrap_or(reference))?;
    if let Some(why) = why_not_finished(&form, &text, true) {
        return Err(failed(why));
    }
    if let Some(http::OwnFile { place: Err(why), .. }) = own_file::of(&form) {
        return Err(failed(why));
    }
    if form.personal && !confirm_units {
        let conflicts = super::personal::conflicting_units(&form);
        if !conflicts.is_empty() {
            return Err(failed(format!("{} {} >GIS_FORM_SAVE FORM=\"{reference}\" CONFIRM_UNITS=yes", conflicts.join(" "),
                tr("Verbeter de eenheid of bevestig je keuze met", "Correct the unit or confirm your choice with"))));
        }
    }
    let saved = store::save(&form, &text).map_err(failed)?;
    super::draft_copy::finish(&form.id);
    Ok(json!({
        "personal": form.personal, "notice": form.terms_note(),
        "form": form.id, "revision": saved.form.revision, "saved": saved.path.display().to_string(), "checked_by": form.check.as_ref().and_then(|check| check.by.as_ref()), "filled_by": form.filled_by, "reads_from": near::hosts(&form),
        "kinds": saved.kinds.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "kinds_said": saved.said,
    }))
}

fn kind_json(kind: &Kind) -> Json {
    let properties: serde_json::Map<String, Json> = kind.properties.iter().map(|(name, p)| {
        let mut said = json!({"type": p.value_type()});
        if let Some(q) = p.quantity {
            said["quantity"] = json!(q);
            said["units"] = json!(p.units_it_reads());
        }
        if !p.terms.is_empty() {
            said["terms"] = json!(p.terms);
        }
        if !p.sum_of.is_empty() {
            said["computed_from"] = json!(p.sum_of);
        }
        if let Some(name) = p.name.get("en") {
            said["name"] = json!(name);
        }
        if let Some(unit) = &p.unit {
            said["unit"] = json!(unit);
        }
        if let Some([lo, hi]) = p.possible {
            said["possible"] = json!(format!("{lo} to {hi} m; a value outside is unknown (out-of-range)"));
        }
        if let Some((of, by)) = &p.times {
            said["times"] = json!(format!("{of} × {by}"));
        }
        if let Some(rule) = &p.at_least {
            said["at_least"] = json!({"rule": format!("{} × {}^{} m; below it the value is unknown (conflict)", rule.times, rule.of, rule.power), "ground": rule.ground.get("en")});
        }
        if let Some(end) = p.end {
            said["at_line_end"] = json!(end);
        }
        if let Some(defined) = p.defined.get("en") {
            said["defined"] = json!(format!("{defined}. Evidence properties.{name}.defined must show the supplier means exactly this."));
        }
        (name.clone(), said)
    }).collect();
    let mut said = json!({"kind": kind.kind, "revision": kind.revision, "name": kind.name, "shape": kind.shape, "properties": properties, "relations": kind.relations});
    let ends: serde_json::Map<String, Json> = kind.roles.iter().filter_map(|(role, r)| Some((role.clone(), json!(r.end?)))).collect();
    if !ends.is_empty() {
        said["relations_at_line_end"] = json!(ends);
    }
    if let Some(defined) = kind.geometry_defined.get("en") {
        said["geometry_defined"] = json!(format!("{defined}. Evidence geometry must show the supplier draws exactly this."));
    }
    if kind.has_ends() {
        said["start"] = json!("first_vertex | last_vertex | {\"field\": <field>, \"map\": {<value>: first_vertex | last_vertex}}: which end of each line is this kind's start. Without it, values at a line end stay unknown.");
    }
    said
}

fn most_seen(words: &BTreeMap<String, usize>) -> String {
    let mut listed: Vec<(&String, &usize)> = words.iter().collect();
    listed.sort_by(|a, b| b.1.cmp(a.1));
    listed.iter().take(5).map(|(word, count)| format!("«{word}» ×{count}")).collect::<Vec<_>>().join(", ")
}

fn unknown_because(reason: Reason) -> &'static str {
    match reason {
        Reason::Absent => "no value: the field is empty, or the form takes no field for this property",
        Reason::Sentinel => "the value is one of the form's missing values, a marker such as -999",
        Reason::DeclaredEmpty => "a missing.when field says there is no value",
        Reason::Conflict => "two values for it disagree",
        Reason::Placeholder => "a stand-in drawn in place of a value",
        Reason::Unmapped => "a term the form's map does not cover",
        Reason::OutOfRange => "outside what the form or the kind allows for the property",
        Reason::Unreadable => "the field's value cannot be read as the property's type",
        Reason::Unproven => "the form gives no evidence in the supplier's own words for it",
    }
}

fn files_help() -> Json {
    json!({
        "start_here": ">GIS_FORM_DRAFT ADDRESS=<a file, one sheet of many, or a catalogue> writes a personal form (add BY=<author> for independent checking), with url, find, tiles and crs filled in from what it reads there, and asks what it cannot read. Photos, heights and point clouds need no KIND. See >GIS_FORM_KINDS KIND=image for a photo. For a catalogue it proposes find; from the address of one sheet with its corner in the name it proposes the address of every sheet",
        "heights": {
            "what": "a grid of heights. Three things differ from a form for objects: delivery is heights, meaning holds only properties.height with a band (and model: ground or surface), and there is no kind, identifier or status",
            "example": {
                "technique": "cog", "url": "https://files.example/dtm_{west:/1000}_{south:/1000}.tif", "delivery": "heights", "crs": "EPSG:25832", "tiles": {"span": 1000}, "layers": [{"name": "file"}], "subject": "height",
                "meaning": {"properties": {"height": {"band": 1, "unit": "m", "datum": "EPSG:7837"}}, "model": "ground", "evidence": {
                    "properties.height": {"says": "<its words for what was measured>", "at": "page https://…"}, "properties.height.unit": {"says": "…", "at": "page https://…"}, "properties.height.datum": {"says": "…", "at": "page https://…"}, "model": {"says": "…", "at": "page https://…"}}},
                "check": {"sample": {"area": [561200, 5929100, 561600, 5929500], "crs": "EPSG:25832"}, "expect": {"values": [{"id": "561300,5929200", "property": "height", "equals": 7.42, "tolerance": 0.05}]}},
            },
            "encoding": "only when the numbers in the file are not the heights themselves: {\"band\": {\"index\": 1, \"scale\": 0.01, \"offset\": 0, \"nodata\": -9999}}. nodata only where the file names no marker for empty itself",
        },
        "points": {
            "what": "a point cloud in .laz, .las or COPC files, or a zip of them. technique and delivery are both points; meaning holds properties.height with geometry z and, where the supplier sorts its points, properties.class. The user chooses the area, the spacing, the classes and the colours; the form does not",
            "example": {
                "technique": "points", "url": "https://files.example/AHN5_C_{west:06}_{south:06}.COPC.LAZ", "delivery": "points", "crs": "EPSG:28992", "tiles": {"span": 1000, "edition": "AHN5", "otherwise": [{"name": "AHN4", "url": "https://files.example/AHN4_C_{west:06}_{south:06}.COPC.LAZ"}]}, "layers": [{"name": "points"}], "subject": "height",
                "meaning": {"properties": {"height": {"geometry": "z", "unit": "m", "datum": "EPSG:5709"}, "class": {"from": "classification", "map": {"2": "ground", "6": "building", "9": "water"}}}, "evidence": {
                    "properties.height": {"says": "…", "at": "page https://…"}, "properties.height.datum": {"says": "…", "at": "page https://…"}, "properties.class": {"says": "<its list of class numbers>", "at": "page https://…"}}},
                "check": {"sample": {"area": [155200, 463200, 155300, 463300], "crs": "EPSG:28992"}, "expect": {"values": [{"id": "155250,463250", "property": "height", "equals": 3.16, "tolerance": 0.15}]}},
            },
            "unit": "the evidence of properties.height covers the unit too. A file that names its own unit is read in that unit; GIS_FORM_CHECK says when the files name none",
            "class_terms": crate::sources::points::CLASSES.iter().map(|class| (class.term, class.explained().unwrap_or(class.name()))).collect::<BTreeMap<_, _>>(),
            "tiles.edition": "the name of the edition url gives, such as AHN5; the drawing says it",
            "tiles.otherwise": "older editions for a place where url has no file, the newest first. The drawing says which edition each part came from",
            "check.expect": "choose places in open, hard ground, such as a road or a square: under trees and on slopes the lowest points of a cloud lie apart, and a value that just holds today fails after the next delivery",
            "sizes": "COPC is read in parts: only what the area and the spacing need. A plain .laz comes in whole, is kept and is used again for a neighbouring area. Above 200 MB the user is asked first",
            "crs": "the system the files name goes before crs in the form; crs is needed for {west} and {south}, for find, and for files that name none",
        },
        "name_with_the_corner": "one file per map sheet, for heights or photos (cog), points and objects (file): url with the sheet's corner in it, such as https://…/dgm_{west:/1000}_{south:/1000}.tif ({west:/1000} is the west side divided by 1000, {west:06} is padded with zeros to 6 digits, {west:04/100} does both), tiles.span = the width of a sheet, and crs. Where a name holds something no corner gives, such as a year, put a * there and give tiles.index: the address of the supplier's list of file names. Objects also with tiles.index where only some squares have a file: a square the list does not name is then no fault",
        "find": "a source where the file has to be asked for first: an index that says which file covers which area, a service that hands out a link, a file named in an answer. url = where the search starts, technique = how the file itself is read (cog for heights, points for point clouds, file for objects), and \"find\": [steps]. The link of a step is the address of the next one; the link of the last step is the file. Examples: {\"find\": [{\"technique\": \"file\", \"link\": \"url\", \"newest\": \"year\"}]} for an index of outlines; {\"find\": [{\"rows\": \"result.resources\", \"where\": [{\"field\": \"name\", \"op\": \"=\", \"value\": \"trees.gpkg\"}], \"link\": \"url\"}]} for one file named in an answer; {\"find\": [{\"link\": \"data.url\", \"wait\": true}]} for a file the supplier first prepares; {\"find\": [{\"ask\": \"https://…/items?bbox={west},{south},{east},{north}\", \"rows\": \"features\", \"link\": \"assets[type=image/tiff].href\", \"extent\": \"bbox\", \"next\": \"links[rel=next].href\"}]} for a catalogue asked per area",
        "index_example": {
            "form": 1, "id": "tree-index", "revision": 1, "name": {"en": "Trees by district"}, "attribution": "Example municipal tree register",
            "technique": "file", "url": "http://127.0.0.1:38196/feed", "delivery": "objects", "layers": [{"name": "trees"}], "subject": "vegetation",
            "find": [{"as": "xml", "rows": "entry", "link": "link[rel=enclosure].href", "next": "link[rel=next].href"}],
            "meaning": {"kind": "tree", "identifier": ["id"], "status": {"all": "existing"}, "evidence": {
                "kind": {"at": "layer", "says": "trees"}, "identifier": {"at": "field id", "says": "id"}, "status": {"at": "layer", "says": "existing trees"}
            }}
        },
        "index_example_use": "This example reads an Atom feed from a test server on your own computer. Start with a form made here. For your supplier, replace url with the feed address and use their attribution, fields and evidence. Each entry needs an enclosure link to a file such as trees.geojson.",
        "find_step": {
            "as": "Leave out for JSON. xml reads the root element. Attributes and children use their local names. Repeated children form a list. A plain leaf is its text, otherwise use text for the content. GeoRSS boxes and polygons also give bbox. html reads one row per link, with href, name (file name), text, after (text up to the next link) and date (on the same line, before or after the link). JavaScript cannot run. csv uses the header for field names and recognises commas, semicolons, tabs, pipes and double quotes. lines gives line and words, starting with words.0. For html, csv and lines omit rows.",
            "ask": "the address to ask; without it: url for the first step, the link of the step before for a later one. It may hold the area ({west} {south} {east} {north}, or {x} {y} {radius}, or {polygon}, in degrees unless crs says otherwise) and, from the second step on, {field} of the row before",
            "technique": "only for an index that is a layer of objects, one per file, each lying where its file lies: how that layer is read (file, wfs, arcgis_layer, ogcapi_features …). Without it the answer is read as JSON unless as says otherwise",
            "layers": ["with technique: the layers of the index, such as one per year; not needed for a file with one layer"],
            "rows": "where the list of rows is in the answer, such as features or result.resources; without it the answer itself is the row or the list",
            "where": ["which rows count, written as filter elsewhere: to choose a name, a resolution, a system or an edition. Use ends on name to select a suffix such as .laz"],
            "link": "the field of a row with the address, or an address with {field} in it. A path goes through objects and lists: assets[type=image/tiff].href takes the first one whose type is image/tiff, and assets[type=image/tiff][gsd=0.5].href the one for which both hold, and assets[].href the first there is",
            "extent": "where the file lies: a field with west, south, east, north or with an outline (also WKT), or four fields with commas between them in that order. Only files that touch the area are read",
            "crs": "the system of the area in ask and of extent when that is not degrees; with technique only where the index does not say it",
            "newest": "a field with a date or year. The newest file goes on top. Use date on an HTML page. Dates can be ISO, 04-Jan-2024, numeric, Unix seconds or milliseconds. For intervals the end counts. Sheets without readable dates go last in supplier order. Only dated sheets that overlap in the area need a clear order.",
            "next": "where the answer names the address of its next page, or an address with {field} from the answer, such as ?marker={NextMarker}. An empty or missing field ends the search",
            "wait": "true where the supplier first has to prepare the file: as long as the answer holds no link, it is asked again, 2 minutes at most",
            "link_crs": "only for .asc and .xyz grids in more than one system: {\"field\": \"<field of the row>\", \"map\": {\"<its word>\": \"EPSG:<code>\"}}"
        },
        "files_found": "GeoTIFF photos use technique cog, delivery image and subject aerial. Give a folder listing or catalogue with a link to each file, or the address of one sheet. For a list without coordinates, check the selected file. Heights need crs, the system the heights are given in; a file in another one is turned into it. A GeoTIFF names its own system. A file may be a GeoTIFF, an .asc or .xyz grid, or a zip of them; the same holds for the files of tiles.span. When a file is on a server of another owner, name that address in follows",
        "files_from_a_list": "objects in many files of one supplier, one per state or region, or in one file with a date or a version in its name: technique file, url with a * in the file name for the text that differs per file and {newest} for the date or the version, such as https://…/roads_*_{newest}.gpkg, and tiles.index = the address where the names are listed: the folder itself, a page or a feed. Of each file the newest is read. tiles.areas says where each file lies: {\"<the text at the *>\": [west, south, east, north] in degrees}; without it every file is looked into, at most 40. An object with the same identifier and the same shape in two files is drawn once. A file that cannot be read is named, and the delivery is then incomplete",
        "buildings_with_a_body": "CityGML and CityJSON with technique file or ogcapi_features, and 3DObject and Building scene layers with technique i3s (SceneServer): the drawing gets the outline and the body in 3D (roof, walls, ground, underside of a passage) when the kind has a body. Read body.lowest and body.highest as elevations with their unit and datum: they say how high the body stands. body.ceiling is the underside above a passage, body.volume the volume in the unit of the coordinates, only for a body that is closed. The other fields are the names of the supplier, such as roofType",
        "many_files_in_one": "objects: a layer name with # stands for every file whose name differs only in its numbers (sheet_#.shp reads sheet_1.shp, sheet_2.shp …), in one zip or over the files a find names",
        "one_file_in_a_zip": "layers[].name says which file of the zip is read, for objects and for heights: its whole name, or a name with * for any text, such as *_Building.shp, *_dtm.tif or Data/*.gpkg/<layer>. Capitals make no difference. A name with * must fit exactly one file; if it fits none or more, the answer lists the names. The .dbf, .shx, .prj and .cpg beside a .shp come along. Heights from every grid in the zip together: any name that is no file name, such as file. From a large zip on a server that sends parts, only the chosen file is fetched",
    })
}

fn series_help() -> Json {
    json!({
        "what": "a value computed from the measurements that hang on an object, such as the last groundwater level of a tube: meaning.series.<name>. The program fetches the series of each object in the area, keeps only the results and never puts the series in the drawing",
        "example": {"series": {"level": {
            "addresses": ["{series_assessed_url}", "{series_preliminary_url}"], "origin": "https://service.example",
            "rows": {"format": "csv", "columns": ["time", "value", "status", "reason", "limit"]},
            "time": "time", "value": "value", "status": "status",
            "use_only": [{"field": "status", "op": "in", "value": ["approved", "preliminary"]}],
            "limits": {"reason": "reason", "value": "limit", "below": ["below limit"], "above": ["above limit"]},
        }}, "properties": {"last_level": {"from": "@level.last", "unit": "m", "datum": "EPSG:5709"}, "last_measured": {"from": "@level.last_time"}}},
        "addresses": "the best series first. \"{field}\" is a field with the whole address and needs origin, the server it may lead to; https://service.example/{number}/readings fills a field in. An object without the field has no such series. A moment that stands in two series counts once, as the first one says",
        "rows": "format csv (first line is the header, or columns names them; separator when it is not a comma) or json (path: the way to the list of rows, such as items or value.0.values; columns when a row is a list). In JSON a field inside a field is written with dots",
        "time": "ISO 8601 with or without time zone, a date, or seconds or milliseconds since 1970 (one of the two for a whole series)",
        "decimal": "\",\" where the supplier writes 1,25",
        "use_only": "filters as on a layer: which rows count. A row they leave out at one moment also keeps out the same moment of the series after it",
        "limits": "for a tube that ran dry or over: the words in reason that say so, and the column with the limit. The last or lowest level is then unknown, and below holds the limit",
        "results": series::RESULTS,
        "searched": "last, highest and lowest are searched by time and value; the order of the rows does not matter. When one series holds two values for one moment, the status that use_only names first counts, and with equal status the lowest value; the answer says how often. A row without a value is no measurement, nor is a row in the future",
        "most_objects, most_megabytes": "50 objects and 200 MB at a time when left out. With more objects in the area no series is fetched and the objects come without measured values",
        "check.expect.until": "yyyy-mm-dd: in GIS_FORM_CHECK only rows up to this day count, so that expected values stay true while the supplier keeps measuring",
        "evidence": "series.<name>: the supplier's words for what a row means; .use_only: for its status words; .limits: for the words of a dry or overflowing tube",
    })
}

fn area_in_the_address_help() -> Json {
    json!({
        "what": "a service of its own making that answers with JSON: technique area_in_address, url = the whole address with the area in it. >GIS_FORM_DRAFT ADDRESS=<an address that works, with an area filled in> writes the form for bbox=, POLYGON((…)) and lon/lat/radius",
        "url": {
            "{west} {south} {east} {north}": "the sides of the box, in the order the service wants them",
            "{x} {y} {radius}": "the centre and a radius in metres that reaches the corners; what it brings outside the area is left out",
            "{polygon}": "the box as WKT, east first; {polygon:yx} writes north first",
            "{layer}": "layers[].name, so that one form can ask for several datasets",
            "{limit}": "limits.page_size, the number of objects on a page",
            "{offset} | {page} | {cursor}": "where the next page starts: the number of objects read so far, the number of the page ({page:0} where the first is 0), or the word the answer gives at answer.next. Without any of these, answer.next holds the address of the next page",
            "written": "{west:.5} has five decimals, {radius:/1000} is divided by 1000, {west:/1000,.3} does both. Sides are rounded outwards",
        },
        "systems": "the area is written in request_crs, the answer is read in crs; both are EPSG:4326 when left out, and request_crs follows crs",
        "answer": {
            "objects": "where the list of objects stands: a dotted path such as result.items, or . when the answer is the list itself; features when left out",
            "geometry": "for objects that are not GeoJSON: the field with the shape, as WKT or GeoJSON",
            "x, y": "or the two fields with the coordinates of a point",
            "next": "the address or cursor of the next page, such as links.next or links[rel=next].href",
            "total": "how many objects there are in all pages together; the program says so when it receives another number",
            "total_is_capped": "the field that is true when the total stops counting at a limit",
        },
        "limits.page_size": "give it when the service has a most per answer, also without {limit}: a full answer without a next page then has the area divided",
    })
}

fn following_objects_help() -> Json {
    json!({
        "identifier": "a list with the field that numbers the objects at the supplier: [\"asset_id\"]. When one field is not enough, the fields that do so together: [\"station\", \"number\"]. Such an object is called WAAF/41: the values in that order with a / between them, also in check.expect.values[].id",
        "identity": {
            "stable_across_deliveries": "the supplier says that an object keeps this identifier in every delivery; needs evidence at identity. GIS_UPDATE then follows the object by it, also when it moved",
            "unique_in_delivery": "no two objects have the same identifier in one delivery, and nothing is said about the next one",
            "unknown": "nobody says so (the same as leaving it out). GIS_UPDATE follows by content and place; an object that moved can then stand twice",
        },
        "complete": {
            "yes": "the supplier says that every delivery holds all there is; needs evidence at complete. Only then does GIS_UPDATE report as gone what no longer comes",
            "no": "the supplier says it delivers a part, such as the last week or its own objects only; needs evidence at complete",
            "unknown": "nobody says so (the same as leaving it out)",
        },
    })
}

fn levels_and_numbers() -> Json {
    json!({
        "datum": "of an elevation: EPSG:<vertical code>, or for a datum only the supplier has its name and whose it is, such as \"Cero Wharton (Montevideo)\", with the words in which the supplier names it. Levels stand together in a section only in one datum, or where a conversion between the two is published. An own datum never counts as an EPSG one: to claim the code, prove it by measuring, against terrain or a sibling layer",
        "decimal": "for a number written as text: \",\" or \".\", the sign before the decimals. 1.234,56 with \",\" is 1234.56; the other sign, a space or an apostrophe separates thousands, always three digits; 2.5 therefore stays 2.5, for a supplier who mixes the two. Left out, 1.234 is read as 1.234 and 1.234,56 is unreadable",
        "classes": "for a number the supplier gives as a class, such as «6 to 9 m»: \"from\": \"<field>\", \"classes\": {\"6 to 9 m\": 6, \"above 24 m\": 24} with unit. Use it twice, once for the property that holds the least and once for the one that holds the most, such as height_least and height_most of a tree; null where the class is open on that side. Never put the middle of a class in height",
        "scale": "for a number delivered in tenths or packed: \"scale\": 0.1 and, where the supplier says so, \"offset\": 150. The value is delivered number × scale + offset, in unit; missing holds the number as delivered. Give the supplier's words at properties.<name>.scale",
        "third_coordinate": "for a number of a point or a line, such as the depth of an earthquake: \"geometry\": \"z\" instead of from, with unit, and sign: same when a positive third coordinate is a positive value of the property, opposite when it counts the other way. Give the supplier's words at properties.<name>.unit and properties.<name>.sign",
        "date": "for a property of type date: \"date\": \"iso\" for 2026-12-28T13:33:26Z, 2026-12-28 13:33 or 2026-12-28, \"epoch_s\" or \"epoch_ms\" for seconds or milliseconds since 1970, or a pattern for another way of writing: \"%d/%m/%Y %H:%M:%S\" (%y for two digits of the year, %b for Jan, %I with %p for a clock of 12 hours, %z for an offset, %Z for UTC, GMT or Z written out), with the supplier's words at properties.<name>.date, or, when it says nothing about it, \"at\": \"sample\" with a value as delivered. A pattern must keep all that is written: an hour with its minutes, %I with %p. A date in more than one field is \"template\": \"{day_field} {time_field:04}\" instead of from, with a pattern for the two together (\"%Y-%m-%d %H%M\"); :04 fills 412 up to 0412. A count that could as well mean empty or another unit, such as 0 or seconds in epoch_ms, stays unknown; around_1970: true says that such a count is a date near 1 January 1970. A time without an offset stays without one. An expected value is written as iso",
        "day_in": "for a date that the supplier means as a day but delivers as a moment, such as 1998-07-31T22:00:00Z for 1 August 1998 in Norway: \"day_in\": \"Europe/Oslo\", the time zone in which each value is the start of a day (summer time counts), or \"UTC\". The drawing then holds 1998-08-01. A value that is not the start of a day there keeps its time, and GIS_FORM_CHECK says how many are. GIS_FORM_DRAFT proposes it when all values of the sample fit one zone, and asks. The supplier's words for it can stand at properties.<name>.day_in",
        "level_in_the_geometry": "for an elevation of a point or a line: \"geometry\": \"z\" instead of from, with unit and datum: the height that stands in the coordinates themselves. A line gets it only when all its points have the same height, such as a contour; otherwise it stays unknown",
    })
}

fn pictures_help() -> Json {
    let mut example: Json = serde_json::from_str(include_str!("../../assets/forms/pdok-luchtfoto-rd.json")).unwrap();
    example["id"] = json!("my-aerial-photo");
    example["revision"] = json!(1);
    example["check"] = json!({"sample": example["check"]["sample"], "expect": example["check"]["expect"]});
    json!({
        "start": ">GIS_FORM_DRAFT ADDRESS=<service address> writes a personal form. Answer its questions, remove them and use >GIS_FORM_SAVE FORM=<id>. To prepare a separate form for independent checking, add BY=<your name> when drafting. If it lists layers, run it again with LAYER=<name>, copying name from beside the title you want. Supply AREA=west,south,east,north,EPSG:code for a particular place, or set GIS_SITE first.",
        "choose": "Use KIND=aerial for a photo, KIND=map for a drawn map and KIND=heights for measured heights. A TIFF can contain any of these. For an ArcGIS MapServer use KIND=map LAYER=map for the whole map, or a layer number. For objects, give their kind instead.",
        "services": "For WMS and WMTS give the service or GetCapabilities address. STYLE selects a named style and MATRIX_SET selects a WMTS grid. The program reads the axis order and request size limits. Write boxes in the form as west, south, east, north even when the service asks for north first.",
        "tiles": "For XYZ use the supplier's template with {z}, {x}, {y}. For TMS use {-y} instead of {y}. Give MAX_ZOOM=<highest level> and a sample AREA. For GeoTIFF photos give the file or a catalogue of files, as in files.find.",
        "detail": "The drawing uses the finest available level that fits the area. For a photo without levels, finest is the original metres per pixel if the supplier gives it. Leave it out if unknown. >GIS_SOURCE FORM=<path to your file> RESOLUTION=0.5 asks for half a metre per pixel.",
        "finish": "Read the credit and licence, fill in unanswered fields and remove the questions. For check.expect.values choose a box with recognisable lines. Give its four coordinates in check.sample.crs as id and the direct address of an independent image covering exactly that box as equals. Tolerance is the mean colour difference on a scale of 0 to 255. Ask another person to run GIS_FORM_CHECK, then use GIS_FORM_SAVE.",
        "try": "Copy example to a JSON file. In the command window include the leading > and run these two lines separately. Replace the path with the location of your file.\n>GIS_SITE 4.359632 52.010923 20 20 EPSG:28992\n>GIS_SOURCE FORM=\"<full path to the file>\"",
        "example": example,
    })
}

fn kind_named<'a>(kinds: &'a Kinds, name: &str) -> Option<&'a Kind> {
    if let Some(kind) = kinds.get(name) {
        return Some(kind);
    }
    let wanted = tokens(name).concat();
    if wanted.is_empty() || name.contains('@') {
        return None;
    }
    let same = |word: &str| tokens(word).concat() == wanted;
    let ids = kinds.ids();
    let mut matching = ids.iter().filter_map(|id| kinds.get(id)).filter(|kind| {
        same(&kind.kind) || ["en", "nl"].iter().any(|&language| {
            kind.name.get(language).is_some_and(|word| same(word)) || everyday(&kind.kind, language).any(same)
        })
    });
    let kind = matching.next()?;
    matching.next().is_none().then_some(kind)
}

fn another_shape(kind: &Kind, sample: &[Json]) -> Option<Failed> {
    let drawn: Vec<&Json> = sample.iter().map(|feature| &feature["geometry"]).filter(|geometry| !geometry.is_null()).collect();
    if drawn.is_empty() || drawn.iter().any(|geometry| meaning::fits(kind, geometry)) {
        return None;
    }
    let told = |kind: &Kind| kind.name.get(draft::language()).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone());
    let called = |shape: Shape| match shape {
        Shape::Point => tr("punten", "points"),
        Shape::Line => tr("lijnen", "lines"),
        Shape::Area => tr("vlakken", "areas"),
        Shape::Surface => tr("een oppervlak", "a surface"),
    };
    let kinds = store::kinds();
    let others: Vec<&Kind> = kinds.ids().iter().filter_map(|id| kinds.get(id)).filter(|other| drawn.iter().all(|geometry| meaning::fits(other, geometry))).collect();
    let Some(shape) = others.first().map(|other| other.shape) else {
        return Some(failed(crate::lang::tr_format!("Deze bron past niet bij «{0}»: die soort heeft {1} nodig.", "This source does not fit «{0}»: that kind needs {1}.", told(kind), called(kind.shape))));
    };
    let listed = others.iter().map(|other| told(other)).collect::<Vec<_>>().join(", ");
    let message = crate::lang::tr_format!("Deze bron bevat {0}, maar «{1}» heeft {2} nodig. Wat wel past: {3}.",
        "This source holds {0}, but «{1}» needs {2}. What does fit: {3}.", called(shape), told(kind), called(kind.shape), listed);
    Some(Failed { message, data: json!({"kinds_that_fit": others.iter().map(|other| &other.kind).collect::<Vec<_>>()}) })
}

fn unknown_kind(kinds: &Kinds, name: &str) -> Failed {
    let wanted = tokens(name.split('@').next().unwrap_or(name)).concat();
    let categories = crate::gis::catalog::categories_for(&wanted);
    let mut near = Vec::new();
    for id in kinds.ids() {
        let Some(kind) = kinds.get(&id) else { continue };
        let title = kind.name.get(draft::language()).or_else(|| kind.name.get("en")).unwrap_or(&id);
        let distance = |word: &str| form_file::distance(&wanted, &tokens(word).concat());
        let mut score = distance(&id);
        for lang in ["en", "nl"] {
            if let Some(label) = kind.name.get(lang) {
                score = score.min(distance(label));
            }
            score = everyday(&id, lang).map(distance).fold(score, usize::min);
        }
        let related = json!(kind.subject).as_str().is_some_and(|s| s == wanted || categories.contains(&s))
            || kind.properties.values().any(|p| p.terms.iter().any(|term| tokens(term).concat() == wanted));
        near.push((if related { score.min(1) } else { score }, format!("{title} (KIND={id})")));
    }
    near.sort();
    let limit = near.first().map_or(0, |&(best, _)| best.max(1));
    let choices = near.into_iter().take(3).take_while(|(score, _)| *score <= limit).map(|(_, choice)| choice).collect::<Vec<_>>().join(", ");
    failed(format!("KIND={name} · {} {choices}? {} GIS_FORM_KINDS", tr("Bedoel je misschien", "Did you mean"), tr("Alle soorten:", "All kinds:")))
}

fn about_kind(named: &str) -> Result<Json, Failed> {
    if matches!(named.to_ascii_lowercase().as_str(), "image" | "aerial" | "map") {
        return Ok(pictures_help());
    }
    let kinds = store::kinds();
    match kind_named(&kinds, named) {
        _ if named.eq_ignore_ascii_case("new") || named.eq_ignore_ascii_case("nieuw") => kind_help::written_as().map_err(failed),
        Some(kind) => Ok(kind_help::one(kind)),
        None => Err(unknown_kind(&kinds, named)),
    }
}

fn kinds_answer() -> Json {
    let own = store::Catalogue::own();
    let mut answer = json!({
        "kinds": own.kinds.iter().map(kind_json).collect::<Vec<_>>(),
        "subject": {"when": "only in a form for images or heights; a source of objects has the subject of its kind", "one_of": form::subjects()},
        "statuses": {
            "existing": "there now, and the design keeps it",
            "planned": "not there yet: the supplier or the design means to build it",
            "under_construction": "construction has started and is still in progress",
            "removed": "still there now, but the supplier or the design takes it away (to be removed). What the supplier says is already gone (removed, demolished) is no thing: leave it out with a filter on the layer, so an update reports it as gone",
            "disused": "still there, out of use (abandoned in place)",
            "temporary": "there for a time only, such as a site fence",
            "unknown": "the supplier does not say",
        },
        "status_mapping": "Use {all}, {field, map} or an ordered list of {field, map, optional?}. For a list, cite status.<field> once per field. The first matching value wins, including unknown. Missing required values or unproven rules leave the status unknown. Set optional to true to skip an absent or blank value.",
        "text_on_the_map": "kind map_text: one name may stand at several places under one identifier; leave identity out (or \"unknown\") for such a source, because a lasting identifier must point at one object",
        "alternatives": "images only: [{\"name\": \"2016\", \"layer\": \"<layer>\", \"url\": \"<other address>\", \"tiles\": {…}, \"finest\": <metres per pixel, only where the service does not state it>}]: other editions of the same source, such as other years. Give only what differs from the form. A user asks for one with >GIS_SOURCE FORM=<id> ALTERNATIVE=<name>",
        "shown_to_people": "\"countries\": [\"NL\"] (ISO 3166-1, or \"world\") and the label of a layer or an alternative: {\"en\": …, \"nl\": …}. They change no object, so they may be added to a checked form",
        "second_field": "for text or a term: \"otherwise\": {\"from\": \"<second field>\", \"map\": {…}} beside from and map. It is read only where the first field is empty or holds one of its missing values, and needs evidence of its own at properties.<name>.otherwise",
        "composed_text": "for text: \"template\": \"{number}[/{part}]\" instead of from. A piece between [ ] is left out where its field is empty; without brackets one empty field makes the whole value unknown",
        "empty_heights": "encoding.band.nodata is a number or a list of numbers that mean nothing was measured here; they are added to the marker the file or service names itself",
        "own_id": "when the only number is the feature's own id (the id beside properties in GeoJSON, gml:id in a WFS, the row number :id of a Socrata portal), write identifier: [\"@id\"], with evidence at \"field @id\" or at the field the service names as its id. A Socrata portal renumbers its rows when the supplier replaces the dataset: there it is unique_in_delivery at most",
        "delivered_twice": "areas that equal another one in all but the identifier are taken as one by themselves. For points and lines the answer notes how many lie on an equal one (same-place); say layers[].one_per_place: true only when the supplier delivers one thing twice, not where two things can stand on one place, such as two lamps on a mast",
        "beyond_the_sample": "GIS_FORM_CHECK asks the service, outside the sample too, which words the mapped fields and the filters hold and which numbers and days lie below or above those of the sample. Give a word that means something its place in the map; a number that stands for nothing (999, 1900-01-01) belongs in missing. A word that stays out of the form stays unknown in the drawing",
        "large_areas": "the program splits an area by itself when the service refuses it, cuts it off or stays silent. limits.max_area (m2) is only needed when a service leaves things out of a large area without a sign",
        "files": files_help(),
        "techniques": techniques::names(),
        "updated": "{\"at\": \"https://… a JSON page of the supplier\", \"path\": \"dotted.path.0.to.the.date\"}: where the supplier gives the date of the data's last update, for sources whose service does not say it itself (ArcGIS and Socrata do). The credit line shows that date; without one it shows the day of fetching and calls it that",
        "reasons_for_unknown": Reason::ALL.iter().map(|r| (serde_json::to_value(r).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default(), json!(unknown_because(*r)))).collect::<serde_json::Map<_, _>>(),
        "evidence": {
            "claims": "kind, identifier, identity, complete, status, status.<field>, start, geometry, properties.<name>.defined, properties.<name>, properties.<name>.unit, properties.<name>.datum, properties.<name>.sign, properties.<name>.date, properties.<name>.day_in, properties.<name>.scale, properties.<name>.missing, properties.<name>.otherwise, series.<name>, series.<name>.use_only, series.<name>.limits, relations.<role>",
            "at": "layer | field <field name> | page <https://…> | owner (only with own_file: true) | sample (only for properties.<name>.date, when the supplier says nowhere how the date is written: says is then a value as it delivers it, and all values of the sample must read in that one way)",
            "says": "the supplier's own words, verbatim, as they stand at that place",
            "measured": {
                "when": "only where the supplier is silent; instead of says and at. The drawing then says measured, never stated by the supplier",
                "shape": {"accuracy": "metres within which a level, datum or position holds; required for a level. For a position people see it, on top of the conversion's own accuracy: widen it when the data could also be in a neighbouring system", "first": "<measurement>", "repeated": "<measurement by somebody else, in another area or on other objects>"},
                "measurement": {"by": "who", "on": "YYYY-MM-DD", "against": {"address": "https://… the other source", "unit": "its unit", "datum": "EPSG:<its vertical datum>, or a supplier's own datum as the claim writes it", "said": {"says": "its owner's words for that unit and datum", "at": "page https://…"}}, "sample": {"area": [0, 0, 0, 0], "crs": "EPSG:<code>"}, "objects": 0, "result": "what was found, in numbers", "rows": [{"id": "<identifier>", "value": "<the supplier's number as delivered>", "reference": "<the other source at that object, metres; for an angle, the direction measured in degrees clockwise from north>", "at": "[x, y] in the CRS of sample; needed where against.datum is another than the claimed one: the check then converts the reference by the published conversion at that place"}], "expect": "[low, high]: reference minus value in metres, for a row that fits; for an angle in degrees, compared modulo 180° when zero is north or east, so a rectangle fits either way round, and all the way round when zero is south or west; every other unit, direction and zero must fit at most half as well", "alternatives": [{"name": "another datum", "offset": "metres from the claimed one"}], "points": [{"id": "<identifier>", "value": "[x, y] of a point as delivered", "reference": "[x, y] of the same point in the supplier's own copy, in meaning.position.kept_in"}]},
                "recomputed": "the check recomputes rows and points. For position: at least 20 points, 80% within expect metres after undoing published_by, while copied numbers and the usual conversion fit at most half as well. For rows: at least 20, 80% within expect, every other length unit and every alternative at most half as good. For a missing value (properties.<name>.missing): at least 20 rows holding it and 20 holding other values; the others fit 80% within expect, the missing value at most half as well. Each marker with 20 rows or more is judged alone. A marker that means empty only together with another field is {\"value\": 0, \"where\": {\"other_field\": [0, 0]}} (from and to) or {\"other_field\": [\"a text\", null]}, null meaning empty; give only its rows where that holds. Without rows it tests what the sample itself shows: a size against the kind's plausible range, the line's start by where neighbouring lines meet",
            },
            "except": "beside the supplier's words, where a measurement showed some objects do not follow them: {says, at, except: <measurement>}. The claim stays; the next checker sees what was found and does not fail the form for it again",
        },
        "steps": [
            ">GIS_FORM_FIND ADDRESS=<data portal> SEARCH=<words>: its datasets and the addresses that can be read",
            ">GIS_FORM_FIND ADDRESS=<address>: what the address is, its layers and counts",
            ">GIS_FORM_DRAFT ADDRESS=<address> creates a personal source. It stays marked as unchecked when saved, shared or exported. Use >GIS_FORM_SAVE FORM=<id> once its questions are answered.",
            ">GIS_FORM_DRAFT ADDRESS=<address> LAYER=<layer> KIND=<kind> BY=<you>: writes the form with proposals, evidence and questions, and shows rows and the owner's terms. For pictures see pictures or >GIS_FORM_KINDS KIND=image. For heights and point clouds see files",
            "fill in terms (read, commercial, automated, copies, public_sample, evidence, limits); they are shown with the source and block nothing; >GIS_FORM_TERMS FORM=<id> shows the terms of an existing form",
            ">GIS_FORM_PAGE URL=<supplier page>: the words on a page, for evidence",
            "edit the file: answer and remove every question, give evidence for every claim, check.expect.values from outside the form",
            ">GIS_FORM_CHECK FORM=<id or file> BY=<somebody else>: reads every piece of evidence again and the sample",
            ">GIS_FORM_SAVE FORM=<id or file>: only a checked form, unchanged since",
        ],
    });
    answer["pictures"] = pictures_help();
    answer["own_file"] = json!("a file on this computer: >GIS_FORM_DRAFT ADDRESS=<its whole path>. The form then holds only the file's name as url; it lies beside the form, or >GIS_FORM_FILE FORM=<id or form file> FILE=<path> says where it is: for that one form, and that stays on this computer. A form with the same name from somebody else does not read it. own_file: true says you may do with it as you like: terms and attribution are not needed and evidence may be at: owner. GIS_UPDATE sees when the file changed");
    answer["units"] = json!("of a number: \"unit\" beside from, as the supplier writes it. The program knows many units and converts them to that of the property. A unit it does not know is read when the kind names the same one, and shown as it stands");
    answer["own_kinds"] = json!("a kind that is not in this list is a file of your own; >GIS_FORM_KINDS KIND=new gives a filled-in example with every key explained, KIND=<kind> shows how a kind in this list is written. It stands at kinds/<kind>@1.json beside the form file, or KIND=<that file> with GIS_FORM_DRAFT. GIS_FORM_SAVE puts it with your own sources; to give somebody the form, give the kinds folder along. A revision never changes: an improvement is the next revision. A checked form stays with the revision it was checked with until it is checked again");
    answer["own_kinds_not_read"] = json!(own.not_read);
    if let (Json::Object(answer), Json::Object(more)) = (&mut answer, levels_and_numbers()) {
        answer.extend(more);
    }
    answer["over_the_180_degree_line"] = json!("coverage.box and AREA may run over the line: west is then larger than east, such as [177, -40, -177, -29] or AREA=177,-40,-177,-29,EPSG:4326. A request is split there");
    answer["files_read_in_parts"] = json!("technique parquet reads GeoParquet by range requests: url is one .parquet file, or a STAC catalogue (catalog.json or collection.json) with layers[].name the names of its folders, such as buildings/building. catalogue.newest names the mark on the link of the newest release, such as latest; catalogue.extent names the column that holds the box around each object, only where the file does not say it. A field may point into nested data: names.primary, or sources[property=/properties/height].dataset for the first entry whose property holds that text; != turns it round and null stands for empty, as in road_surface[between=null].value. Several conditions on the same entry stand behind each other: access_restrictions[when.heading=backward][between=null].access_type; a condition on a list holds when the list contains the word: road_flags[values=is_bridge][between=null].values[=is_bridge]. A missing rule {\"field\": \"road_surface[between!=null].value\"} without values makes the value unknown as soon as that field holds anything");
    answer["area_in_the_address"] = area_in_the_address_help();
    answer["following_objects"] = following_objects_help();
    answer["series"] = series_help();
    answer["heights_in_files_by_place"] = json!("technique cog with an address that holds {west} and {south} (or {east}, {north}; {west:/1000} divides, {south:04} pads with zeros): one file per square, tiles.span is its side in the units of crs. Squares count from 0,0; where they do not, such as 2 km squares on odd kilometres, give tiles.origin: [x, y], a corner of any one of them. Several grids beside each other in one zip are read together");
    answer["credit_with_a_year"] = json!("write {year} in attribution where the supplier wants the year the data was fetched, such as © Supplier {year}. The drawing shows the year of the delivery; the form keeps {year}");
    answer["follows"] = json!("a source that hands its files out from another owner's server, such as a storage service, needs that address in follows: [\"https://storage.example/data/\"]. Every address beneath it may then be read; nothing else outside the addresses the form names. GIS_FORM_DRAFT fills it in where it sees it happen. A server on the user's own network needs the user's yes on this computer: after a refusal the user types GIS_FORM_ALLOW and answers the window, or presses the button on the Objects panel. A script the user runs may give it with >GIS_FORM_ALLOW FORM=<id or form file> HOST=<full name>; the tools of an assistant may not");
    answer["values_file"] = json!(apart::SHAPE);
    answer["limits_on_use"] = json!("terms.limits: [{\"name\": {\"en\": \"Only for own use\", \"nl\": \"Alleen voor eigen gebruik\"}, \"evidence\": {\"says\": …, \"at\": \"page https://…\"}}]: what the owner limits, other than commercial use, which commercial: no already says. A person reads it before placing; it blocks nothing");
    answer["values_apart"] = json!("when no words of the owner allow copies: leave equals out of every expected value and keep id, property, layer, tolerance and datum. The checker finds the values apart from the form, writes them in a file outside the git folder (shape in values_file; rows of a measurement go there too, never in the form) and gives >GIS_FORM_CHECK VALUES=<file>; the program then writes check.expect.digest and measured.<round>.rows_digest. Without the file the check says whether the values are still the same as the checker saw. Images keep equals: that is an address, not a value");
    answer
}

fn keyed_as(technique: &str) -> Result<form::Key, String> {
    Ok(techniques::find(technique)?.key().unwrap_or_else(|| form::Key { name: recognise::KEY_NAME.into(), place: form::KeyIn::Query, origins: Vec::new() }))
}

fn needs_key(address: &str, spot: Option<recognise::Spot>, refusal: Option<String>) -> Failed {
    let technique = spot.as_ref().map(|s| s.technique);
    Failed {
        message: if store::key_was_refused_at(address) { format!("{} {}", recognise::key_refused(), refusal.unwrap_or_default()).trim_end().to_owned() } else { Found::NeedsKey { spot, refusal }.says() },
        data: json!({"found": "needs_key", "technique": technique, "next": tr("Vraag de gebruiker de sleutel in te vullen op het paneel Bronnen (GIS_SOURCE); geef daarna dezelfde opdracht opnieuw. Vraag niet om de sleutel zelf.", "Ask the person to fill in the key on the Sources panel (GIS_SOURCE); then give the same command again. Do not ask for the key itself.")}),
    }
}

pub(super) fn with_a_key_once_refused<T>(form: &mut Form, ask: impl Fn(&Form, Option<&str>) -> Result<T, Fault>) -> Result<T, Fault> {
    let saved = store::key_for(form).released();
    let answer = ask(form, saved.as_deref());
    if form.key.is_some() || saved.is_none() || !matches!(answer, Err(Fault::Locked(_))) {
        return answer;
    }
    let keyed = Form { key: Some(keyed_as(&form.technique)?), ..form.clone() };
    let answer = ask(&keyed, store::key_for(&keyed).released().as_deref())?;
    form.key = keyed.key;
    Ok(answer)
}

pub(super) fn column_sample(form: &Form, sample: &Sample, field: &str) -> Result<(Field, Vec<Json>), String> {
    let _draft = super::draft_copy::Draft::continuing(form);
    let source = Form { meaning: None, ..form.clone() };
    let layer = source.layers.first().ok_or_else(|| tr("Kies eerst een laag.", "Choose a layer first.").to_owned())?;
    let area = Area { bbox: sample.area, crs: sample.crs.clone() };
    let key = store::key_for(&source).released();
    let server = Server::new(&source, layer, key.as_deref(), &|| false).within(Some(area.clone()));
    let described = server.describe().map_err(|f| f.says())?;
    let column = described.fields.into_iter().find(|f| f.name == field).unwrap_or_else(|| Field { name: field.into(), ..Field::default() });
    let delivery = fetched(Request { form: &source, layer: &layer.name, together: &Together::default(), area,
        key: key.as_deref(), most: Some(sampled(&source)), large: true, cancelled: &|| false, progress: &|_| {} }).map_err(|f| f.says())?;
    if let Some(why) = delivery.nothing_here() { return Err(why.to_string()); }
    Ok((column, delivery.features))
}

fn fetched(request: Request) -> Result<fetch::Delivery, Fault> {
    let delivery = fetch::fetch_with_people(request)?;
    let locked = delivery.short.iter().find_map(|short| match short {
        fetch::Short::Failed { error: error @ Fault::Locked(_) } => Some(error.clone()),
        _ => None,
    });
    locked.map_or(Ok(delivery), Err)
}

pub(super) fn refused_at(spot: &recognise::Spot, fault: Fault) -> Failed {
    match fault {
        Fault::Locked(says) => locked_at(&spot.url, Some(spot.clone()), says),
        Fault::NoSystem { says, places } => Failed { data: json!({"places": places}), ..failed(says) },
        fault => failed(fault),
    }
}

fn locked_at(address: &str, spot: Option<recognise::Spot>, says: String) -> Failed {
    store::ask_for_key(address);
    needs_key(address, spot, Some(people::without_contacts(&says)))
}

fn find(address: &str, search: Option<&str>, here: Option<Area>, by_a_person: bool) -> Result<Json, Failed> {
    let up_to = typed(address, by_a_person)?;
    let caller = Caller::no_nearer_than(up_to).guessing();
    let found = recognise::recognise(&caller, address);
    let spot = match &found {
        Found::Recognised(spot) => spot.clone(),
        Found::NeedsKey { spot, refusal } => return Err(needs_key(address, spot.clone(), refusal.clone())),
        Found::Choose(spots) => {
            return Err(Failed { message: found.says(), data: json!({"found": "choose", "addresses": spots.iter().map(|s| json!({"url": s.url, "technique": s.technique, "layer": s.layer})).collect::<Vec<_>>()}) });
        }
        Found::Dataset(listing) => return Ok(listed(listing, search)),
        other => {
            return match portals::search(&caller, address, &words_of(search)) {
                Some(listing) => Ok(listed(&listing, search)),
                None => Err(Failed { data: json!({"found": "not_usable"}), ..failed(other.says()) }),
            };
        }
    };
    let (spot, mut form) = started(spot, up_to, &|| false)?;
    let here = here.or_else(|| middle_of(spot.catalogue.as_ref().and_then(|catalogue| catalogue.lies)));
    if spot.catalogue.is_some() && ground_draft::is_for(&form) {
        let delivers = if spot.technique == "cog" { json!(["image", "heights"]) } else { json!(form.delivery) };
        return Ok(json!({
            "found": "recognised", "technique": spot.technique, "url": spot.url, "find": form.find, "delivers": delivers,
            "next": ">GIS_FORM_DRAFT ADDRESS=<this address> AREA=<west,south,east,north,EPSG:code>; pictures, heights and point clouds need no KIND",
        }));
    }
    let layer = form::Layer { name: spot.layer.clone().unwrap_or_default(), ..form::Layer::default() };
    form.layers = vec![layer.clone()];
    let technique = techniques::find(spot.technique).map_err(failed)?;
    form.answer = with_a_key_once_refused(&mut form, |form, key| technique.answered(&Server::new(form, &layer, key, &|| false), address)).map_err(|fault| refused_at(&spot, fault))?;
    let offered = with_a_key_once_refused(&mut form, |form, key| Server::new(form, &layer, key, &|| false).within(here.clone()).offer(here.as_ref())).map_err(|fault| refused_at(&spot, fault))?;
    let words = words_of(search);
    let all = offered.len();
    let offered: Vec<Offered> = offered.into_iter().filter(|o| {
        let said = normal(&format!("{} {}", o.name, o.title));
        words.iter().all(|w| said.contains(w.as_str()))
    }).collect();
    let matched = offered.len();
    let count_here = |o: &Offered| -> Json {
        if form.delivery != form::Delivery::Objects {
            return Json::Null;
        }
        if let Some(n) = o.count {
            return json!(n);
        }
        let Some(area) = here.clone().filter(|_| matched <= COUNTED || spot.layer.as_deref() == Some(o.name.as_str())) else { return Json::Null };
        let mut probe = form.clone();
        probe.layers = vec![form::Layer { name: o.name.clone(), ..form::Layer::default() }];
        match with_a_key_once_refused(&mut probe, |form, key| fetched(Request { form, layer: &o.name, together: &Together::default(), area: area.clone(), key, most: Some(COUNT_UP_TO), large: true, cancelled: &|| false, progress: &|_| {} })) {
            Ok(d) if d.features.len() as u64 >= COUNT_UP_TO => json!(format!("{COUNT_UP_TO}+")),
            Ok(d) => json!(d.features.len()),
            Err(e) => json!(format!("? {e}")),
        }
    };
    let layers: Vec<Json> = offered.iter().take(LISTED).map(|o| json!({"layer": o.name, "title": o.title, "count_here": count_here(o)})).collect();
    let uncounted = layers.iter().any(|l| l["count_here"].is_null());
    let mut answer = json!({
        "found": "recognised",
        "technique": spot.technique,
        "url": spot.url,
        "layer": spot.layer,
        "layers": layers,
        "layers_offered": all,
        "counted_in": here.as_ref().map(|h| json!(h)),
        "next": ">GIS_FORM_DRAFT ADDRESS=<url> LAYER=<layer> KIND=<kind from GIS_FORM_KINDS>; for pictures use KIND=aerial or KIND=map, or leave KIND out for files with photos, heights or points",
    });
    if matched > LISTED || (form.delivery == form::Delivery::Objects && here.is_some() && uncounted) {
        answer["narrow"] = json!(format!("{matched} {} {COUNTED} {} {LISTED}. {}", tr("lagen passen. Geteld wordt alleen bij", "layers match. Counted is only at"), tr("of minder, getoond worden er hoogstens", "or fewer, listed are at most"), tr("SEARCH=<woorden uit naam of titel> maakt de lijst korter; de laag waarop het adres eindigt, wordt altijd geteld.", "SEARCH=<words from name or title> makes the list shorter; the layer the address ends at is always counted.")));
    }
    Ok(answer)
}

fn started(spot: recognise::Spot, up_to: Nearness, cancelled: &dyn Fn() -> bool) -> Result<(recognise::Spot, Form), Failed> {
    let form = draft::start(&spot, up_to);
    if spot.technique != "file" || !form.find.is_empty() || spot.own.is_some() {
        return Ok((spot, form));
    }
    let unnamed = form::Layer::default();
    let reader = techniques::file::reader_of_the_zip(&Server::new(&form, &unnamed, None, cancelled), &spot.url).ok().flatten().filter(|reader| *reader != spot.technique);
    let Some(technique) = reader else { return Ok((spot, form)) };
    let spot = recognise::Spot { technique, layer: Some("file".into()), ..spot };
    let form = draft::start(&spot, up_to);
    Ok((spot, form))
}

fn words_of(search: Option<&str>) -> Vec<String> {
    search.unwrap_or_default().split_whitespace().map(normal).collect()
}

fn listed(listing: &Listing, search: Option<&str>) -> Json {
    let searched = search.is_some_and(|s| !s.trim().is_empty());
    let next = if searched || listing.about.is_some() { portals::next(listing.portal) } else { ">GIS_FORM_FIND ADDRESS=<this address> SEARCH=<words for what you look for>" };
    json!({
        "found": if listing.about.is_some() { "dataset" } else { "portal" },
        "portal": listing.portal,
        "matched": listing.matched,
        "entries": people::said_without_contacts(json!(listing.entries)),
        "about": people::said_without_contacts(json!(listing.about)),
        "next": next,
    })
}

pub(super) fn question(claim: impl Into<String>, ask: impl Into<String>, seen: Vec<Evidence>) -> Question {
    Question { multiple: false, claim: claim.into(), ask: ask.into(), seen, choices: Vec::new(), codes: Vec::new() }
}

const LISTED: usize = 40;
const COUNTED: usize = 8;
const COUNT_UP_TO: u64 = 1000;

pub(super) fn said_about_the_layer(described: &Offered, words: &[&str]) -> Vec<Evidence> {
    sentences(&people::without_contacts(&described.said), words).into_iter().map(|said| Evidence::words(said, "layer")).collect()
}

pub(super) const DATUM_WORDS: &[&str] = &["datum", "navd", "ngvd", "ahd", "nap", "msl", "sea level", "ngf", "ign69", "evrf", "dhhn", "odn", "cgvd", "egm", "geoid", "altitude", "elevation", "peil", "höhe", "hauteur", "nivel"];

pub(super) fn sentences(text: &str, words: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines().flat_map(|l| l.split(". ")) {
        let lower = line.to_lowercase();
        if words.iter().any(|w| starts_a_word(&lower, w)) && line.trim().len() > 2 && !found.contains(&line.trim().to_owned()) {
            found.push(line.trim().chars().take(300).collect());
        }
    }
    found.truncate(8);
    found
}

fn starts_a_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| text[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

struct Drafted {
    form: Form,
    described: Offered,
    sample: Vec<Json>,
    area: Area,
    count: Option<u64>,
}

fn field_evidence(field: &Field) -> Evidence {
    let described = field.description.as_deref().map(|d| d.split(". ").next().unwrap_or(d).trim().to_owned()).filter(|d| !d.is_empty());
    Evidence::words(described.or_else(|| field.alias.clone()).unwrap_or_else(|| field.name.clone()), format!("field {}", field.name))
}

pub(super) fn sample_z(sample: &[Json]) -> Option<f64> {
    fn first_z(coordinates: &Json) -> Option<f64> {
        let items = coordinates.as_array()?;
        match items.first() {
            Some(Json::Number(_)) => items.get(2).and_then(Json::as_f64).filter(|z| *z != 0.0),
            _ => items.iter().find_map(first_z),
        }
    }
    sample.iter().find_map(|f| first_z(&f["geometry"]["coordinates"]))
}

fn days_in_a_zone(seen: &[Json], date: Option<&DateFrom>, near: Option<[f64; 2]>) -> Option<moment::DaysIn> {
    let read: Vec<String> = seen.iter().map(|raw| match date? {
        from @ (DateFrom::EpochS | DateFrom::EpochMs) => moment::since_1970(raw.as_f64()?, from, false),
        DateFrom::Pattern(pattern) => moment::by_pattern(raw.as_str()?, pattern),
        DateFrom::Iso => moment::iso(raw.as_str()?),
    }).collect::<Option<_>>()?;
    moment::zone_of_the_days(&read, near?)
}

fn propose_meaning(d: &mut Drafted, kind: &Kind, whole: bool) {
    let fields = {
        let mut fields = d.described.fields.clone();
        for feature in &d.sample {
            for (name, value) in feature["properties"].as_object().into_iter().flatten() {
                if !fields.iter().any(|f| &f.name == name) {
                    fields.push(Field { name: name.clone(), number: value.is_number(), ..Field::default() });
                }
            }
        }
        let private: BTreeSet<String> = fields.iter().filter(|field| super::columns::private(field, &d.sample)).map(|field| field.name.clone()).collect();
        people::hide(&mut d.sample);
        people::hide_in_fields(&mut fields);
        fields.retain(|field| {
            if d.form.personal && field.name == super::gml::OTHER_GEOMETRIES { return false; }
            let private = private.contains(&field.name);
            if d.form.personal {
                let excluded = if private { Some(form::DraftColumn { private, ..Default::default() }) } else { super::columns::keep_only(field, &d.sample) };
                if let Some(info) = excluded {
                    d.form.draft_columns.insert(field.name.clone(), info);
                    return false;
                }
                if whole && d.sample.iter().all(|row| meaning::text(&row["properties"][&field.name]).is_none()) {
                    let reason = Some(tr("leeg in het hele gebied", "empty throughout this area").into());
                    let info = form::DraftColumn { alias: field.alias.clone(), reason, ..Default::default() };
                    d.form.draft_columns.insert(field.name.clone(), info);
                    return false;
                }
            }
            !private
        });
        super::columns::explained_beside(&mut fields, &d.sample);
        if d.sample.iter().any(|row| row.get(super::city::BODY).is_some()) {
            for field in &mut fields {
                if let Some(alias) = super::city::measurement(&field.name) {
                    field.alias = Some(alias.into());
                }
            }
        }
        fields
    };
    let centre = crate::gis::crs::Transformer::new(&d.area.crs, "EPSG:4326").and_then(|t| {
        let [w, s, e, n] = d.area.bbox;
        t.probe([(w + e) / 2.0, (s + n) / 2.0])
    }).ok();
    let form = &mut d.form;
    let personal = form.personal;
    let mut questions = Vec::new();
    let meaning = form.meaning.get_or_insert_with(Default::default);
    meaning.kind = Some(kind.kind.clone());
    meaning.evidence.insert("kind".into(), Evidence::words(d.described.title.clone(), "layer"));
    let mut taken: Vec<String> = Vec::new();
    if personal {
        let columns = super::columns::propose(kind, &fields, &d.sample, d.described.city.as_ref(), meaning, &mut questions);
        if let Some(vertical) = d.described.storage.as_deref().and_then(crs::vertical_part) {
            for choice in questions.iter_mut().flat_map(|q| &mut q.choices) {
                if let Some(source) = choice.source.as_mut().filter(|s| s.geometry.is_some()) {
                    source.datum = Some(vertical.into());
                    choice.then.retain(|q| !q.claim.ends_with(".datum"));
                }
            }
        }
        form.draft_columns.extend(columns);
        taken.extend(meaning.fields_read());
    }
    let to_document = if personal { Vec::new() } else { draft::shown_properties(kind) };
    for name in to_document {
        let property = kind.property(&name).expect("shown");
        let number = property.value_type() == ValueType::Number;
        let refs: Vec<&str> = taken.iter().map(String::as_str).collect();
        let Some(found) = propose::field(kind, &name, number, &fields, &refs) else {
            let tied = propose::tied(kind, &name, number, &fields, &refs);
            let z = sample_z(&d.sample).filter(|_| tied.is_empty() && kind.shape != crate::things::kinds::Shape::Area);
            let ask = if let Some(z) = z.filter(|_| property.quantity == Some(crate::things::kinds::Quantity::Length)) {
                format!("{} «{name}»? {} {z}. {}", tr("Welk veld geeft", "Which field gives"), tr("Geen veldnaam zegt het, maar de coördinaten hebben een derde getal, zoals", "No field name says so, but the coordinates carry a third number, such as"), tr("Zegt de leverancier dat dit het is? Schrijf dan \"geometry\": \"z\" met unit en sign (same of opposite), en zijn woorden als bewijs voor alle drie.", "Does the supplier say this is it? Then write \"geometry\": \"z\" with unit and sign (same or opposite), and its words as evidence for all three."))
            } else if let Some(z) = z.filter(|_| property.quantity == Some(crate::things::kinds::Quantity::Elevation)) {
                format!("{} «{name}»? {} {z}. {}", tr("Welk veld geeft", "Which field gives"), tr("Geen veldnaam zegt het, maar de geometrie van de leverancier heeft een z, zoals", "No field name says so, but the supplier's geometry carries a z, such as"), tr("Zegt de leverancier dat die z deze hoogte is? Schrijf dan \"geometry\": \"z\" met zijn woorden als bewijs.", "Does the supplier say that z is this elevation? Then write \"geometry\": \"z\" with its words as evidence."))
            } else if tied.is_empty() {
                format!("{} «{name}»? {}", tr("Welk veld geeft", "Which field gives"), tr("Geen veldnaam zegt het. Laat het weg als de bron het niet heeft.", "No field name says so. Leave it out if the source does not have it."))
            } else {
                format!("{} «{name}»: «{}». {}", tr("Deze velden passen even goed bij", "These fields fit equally well for"), tied.join("», «"), tr("Kies er één met de woorden van de leverancier, of laat het weg.", "Choose one with the supplier's words, or leave it out."))
            };
            questions.push(question(format!("properties.{name}"), ask, tied.iter().filter_map(|n| fields.iter().find(|f| &f.name == n)).map(field_evidence).collect()));
            continue;
        };
        let Some(field) = fields.iter().find(|f| f.name == found.field) else { continue };
        if number && !d.sample.iter().any(|row| meaning::figures(&row["properties"][&field.name]).is_some()) {
            continue;
        }
        let mut source = PropertySource { from: Some(field.name.clone()), ..PropertySource::default() };
        meaning.evidence.insert(format!("properties.{name}"), field_evidence(field));
        if number && property.quantity.is_some() {
            match propose::unit(field, property) {
                Some((unit, _)) => {
                    let words = [field.alias.as_deref(), field.description.as_deref()].into_iter().flatten().find(|t| quote(t, unit.text()));
                    source.unit = Some(unit.clone());
                    meaning.evidence.insert(format!("properties.{name}.unit"), Evidence::words(words.map_or_else(|| field.name.clone(), str::to_owned), format!("field {}", field.name)));
                }
                None => {
                    let plain = crate::things::units::Unit::known("1").filter(|unit| property.reads(unit)).map(|_| tr(" Is het een getal zonder eenheid, zoals een niveau of een aantal, schrijf dan \"unit\": \"1\"; dat betekent: geen eenheid.", " If it is a number without a unit, such as a level or a count, write \"unit\": \"1\"; that means: no unit.")).unwrap_or_default();
                    questions.push(question(format!("properties.{name}.unit"), format!("{} «{}» ({name})? {}{plain}", tr("In welke eenheid geeft de leverancier", "In what unit does the supplier give"), field.name, tr("De naam en beschrijving van het veld zeggen het niet.", "The field's name and description do not say.")), Vec::new()));
                }
            }
            if property.quantity == Some(crate::things::kinds::Quantity::Elevation) {
                let seen = said_about_the_layer(&d.described, DATUM_WORDS);
                questions.push(question(format!("properties.{name}.datum"), format!("{} «{}»? {}", tr("Ten opzichte van welk peil is", "Relative to which datum is"), field.name, tr("Geef een verticale EPSG-code met de woorden van de leverancier; een eigen peil met naam en van wie, zoals Cero Wharton (Montevideo); of laat de hoogte zonder peil.", "Give a vertical EPSG code with the supplier's words; its own datum by name and whose it is, such as Cero Wharton (Montevideo); or leave the elevation without a datum.")), seen));
            }
            let empties = propose::empties(&d.sample, &field.name, property.quantity == Some(crate::things::kinds::Quantity::Elevation));
            if !empties.is_empty() {
                let listed: Vec<String> = empties.iter().map(|(v, n)| format!("«{v}» ×{n}")).collect();
                questions.push(question(format!("properties.{name}.missing"), format!("{} {} {}", tr("Betekent", "Does"), listed.join(", "), tr("in het voorbeeld «leeg»? Zet ze dan in missing, met de woorden van de leverancier of een meting als evidence voor properties.{name}.missing.", "in the sample mean «empty»? Then put them in missing, with the supplier's words or a measurement as evidence for properties.{name}.missing.").replace("{name}", &name)), Vec::new()));
            }
        }
        if property.value_type() == ValueType::Date {
            let seen: Vec<Json> = d.sample.iter().map(|feature| &feature["properties"][&field.name]).filter(|value| !meaning::blank(value)).cloned().collect();
            source.date = moment::guess(&seen);
            if let Some(found) = days_in_a_zone(&seen, source.date.as_ref(), centre) {
                let clocks = found.clocks.iter().map(|(clock, n)| format!("{n} × {clock}")).collect::<Vec<_>>().join(", ");
                let counted: usize = found.clocks.values().sum();
                questions.push(question(format!("properties.{name}.day_in"), format!("{} «{}» {} {counted} {} {} ({clocks}). {}", tr("Bedoelt de leverancier met", "Does the supplier mean a day by"), field.name, tr("een dag, zonder tijd? In het voorbeeld zijn alle", "without a time? In the sample all"), tr("waarden precies middernacht in", "values are exactly midnight in"), found.zone,
                    tr("Daarom staat day_in op die tijdzone en komt er alleen een dag in de tekening. Vergelijk één object met de pagina van de leverancier. Klopt de dag, haal deze vraag dan weg: een andere stad met dezelfde klok geeft dezelfde dagen. Is het een andere tijdzone, zet die dan in day_in; is het een tijdstip, haal day_in dan weg.", "That is why day_in names that time zone and only a day comes into the drawing. Compare one object with the supplier's page. If the day is right, remove this question: another city with the same clock gives the same days. If it is another time zone, put that in day_in; if it is a moment, remove day_in.")), Vec::new()));
                source.day_in = Some(found.zone);
            }
            if source.date != Some(DateFrom::Iso) {
                let example = seen.first().map(Json::to_string).unwrap_or_default();
                let shown = seen.first().and_then(meaning::text).filter(|_| source.date.is_some()).map(|value| Evidence::words(value, "sample")).into_iter().collect();
                questions.push(question(format!("properties.{name}.date"), format!("{} «{}», {} {example}? {}", tr("Hoe schrijft de leverancier", "How does the supplier write"), field.name, tr("zoals", "such as"), tr("date is iso, epoch_s of epoch_ms (seconden of milliseconden sinds 1970), of een patroon zoals %d/%m/%Y %H:%M; geef zijn woorden als bewijs. Zegt hij er niets over, zeg dat dan eerlijk: \"at\": \"sample\" met zo'n waarde als says; de controle kijkt of alle waarden maar op één manier te lezen zijn.", "date is iso, epoch_s or epoch_ms (seconds or milliseconds since 1970), or a pattern such as %d/%m/%Y %H:%M; give its words as evidence. If it says nothing about it, say so honestly: \"at\": \"sample\" with such a value as says; the check sees whether all values read in one way only.")), shown));
            }
        }
        if property.value_type() == ValueType::Term {
            for value in draft::distinct(&d.sample, &field.name, &field.values) {
                if let Some(term) = propose::term(&value, property) {
                    source.map.insert(value, term);
                }
            }
            let open: Vec<String> = draft::distinct(&d.sample, &field.name, &field.values).into_iter().filter(|v| !source.map.contains_key(v)).collect();
            if !open.is_empty() {
                questions.push(question(format!("properties.{name}.map"), format!("{}: {}. {} {}", tr("Waarden zonder term", "Values without a term"), open.join(" | "), tr("Terms:", "Terms:"), property.terms.join(", ")), Vec::new()));
            }
        }
        taken.push(field.name.clone());
        meaning.properties.insert(name, source);
    }
    for role in kind.relations.keys() {
        let refs: Vec<&str> = taken.iter().map(String::as_str).collect();
        if let Some(found) = propose::relation(kind, role, &fields, &refs) {
            if let Some(field) = fields.iter().find(|f| f.name == found.field) {
                meaning.evidence.insert(format!("relations.{role}"), field_evidence(field));
            }
            taken.push(found.field.clone());
            meaning.relations.insert(role.clone(), form::Relation::Field(found.field));
        }
    }
    if !personal {
        match propose::status_field(&fields, &d.sample) {
            Some(found) => {
                let offered = fields.iter().find(|f| f.name == found.field).map(|f| f.values.clone()).unwrap_or_default();
                let counted = draft::counted(&d.sample, &found.field, &offered);
                let map: BTreeMap<String, Status> = counted.iter().filter_map(|(v, _)| propose::status(v).map(|s| (v.clone(), s))).collect();
                let open: Vec<String> = counted.iter().filter(|(v, _)| !map.contains_key(v)).map(|(v, n)| format!("«{v}» ×{n}")).collect();
                if !open.is_empty() {
                    questions.push(question("status", format!("{}: {}", tr("Welke status hebben", "Which status do these have"), open.join(", ")), Vec::new()));
                }
                if let Some(field) = fields.iter().find(|f| f.name == found.field) {
                    meaning.evidence.insert("status".into(), field_evidence(field));
                }
                meaning.status = Some(StatusSource::Field(form::StatusMapping { field: found.field, map, optional: false }));
            }
            None => questions.push(question("status", tr("Bestaan de objecten? Schrijf dan \"status\": {\"all\": \"existing\"} in meaning, met de woorden van de leverancier in evidence.status. Of zegt een veld het? Dan \"status\": {\"field\": \"<veld>\", \"map\": {\"<woord van de leverancier>\": \"existing\"}}. Zegt niemand het, laat status dan weg: de objecten komen dan binnen als niet vermeld. Geen veld heet status of toestand.", "Do the objects exist? Then write \"status\": {\"all\": \"existing\"} in meaning, with the supplier's words in evidence.status. Or does a field say so? Then \"status\": {\"field\": \"<field>\", \"map\": {\"<the supplier's word>\": \"existing\"}}. If nobody says it, leave status out: the objects then come in as not stated. No field is called status or condition."), said_about_the_layer(&d.described, &["exist", "current", "status", "inventory", "inventaire", "bestaand"]))),
        }
    }
    if let Some(defined) = kind.geometry_defined.get("en") {
        questions.push(question("geometry", format!("{} «{defined}». {}", tr("De soort tekent", "The kind draws"), tr("Zegt de leverancier dat zijn geometrie precies dat is? Zet zijn woorden in evidence.geometry, of kies een andere soort.", "Does the supplier say its geometry is exactly that? Put its words in evidence.geometry, or choose another kind.")), Vec::new()));
    }
    for (name, source) in &meaning.properties {
        if let Some(defined) = kind.property(name).and_then(|p| p.defined.get("en")) {
            questions.push(question(format!("properties.{name}.defined"), format!("{name} {} «{defined}». {} «{}» {}", tr("is", "is"), tr("Betekent", "Does"), source.from.clone().unwrap_or_default(), tr("precies dat volgens de leverancier? Zet zijn woorden in evidence, of laat de eigenschap weg.", "mean exactly that, by the supplier's words? Put them in evidence, or leave the property out.")), Vec::new()));
        }
    }
    if kind.has_ends() {
        let ends: Vec<String> = kind.properties.iter().filter(|(_, p)| p.end.is_some()).map(|(n, p)| format!("{n} ({})", serde_json::to_value(p.end).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()))
            .chain(kind.roles.iter().filter(|(_, r)| r.end.is_some()).map(|(n, r)| format!("relations.{n} ({})", serde_json::to_value(r.end).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()))).collect();
        questions.push(question("start", format!("{} {}. {}", tr("Welk eind van elke lijn is het begin? Waarden horen bij een eind:", "Which end of each line is the start? Values belong to an end:"), ends.join(", "),
            tr("Zet start op first_vertex, last_vertex of {field, map}, met de woorden van de leverancier. Meet het ook: liggen de beginwaarden bij het eerste punt van de lijn? Zonder start blijven waarden bij een eind onbekend.", "Set start to first_vertex, last_vertex or {field, map}, with the supplier's words. Measure it too: do the start values sit at the line's first vertex? Without start, values at an end stay unknown.")),
            said_about_the_layer(&d.described, &["direction", "flow", "upstream", "downstream", "digiti", "stroom", "richting", "amont", "aval", "sens"])));
    }
    let declared = d.described.identifier.as_deref().filter(|&name| fields.iter().any(|f| f.name == name));
    match propose::identifier(&fields, &d.sample, declared) {
        Some(found) => {
            if let Some(field) = fields.iter().find(|f| f.name == found.field) {
                meaning.evidence.insert("identifier".into(), field_evidence(field));
            }
            meaning.identifier = vec![found.field];
        }
        None if fetch::numbered(&d.sample) => {
            let named = declared.unwrap_or(form::OWN_ID);
            meaning.evidence.insert("identifier".into(), Evidence::words(named, format!("field {named}")));
            meaning.identifier = vec![form::OWN_ID.into()];
        }
        None => questions.push(question("identifier", tr("Welk veld nummert de objecten bij de leverancier? Geen veld is uniek en heet zo.", "Which field numbers the objects at the supplier? No field is unique and named so."), Vec::new())),
    }
    let numbered = match meaning.identifier.as_slice() {
        [] => tr("het kenmerk in identifier", "the identifier").to_owned(),
        fields => format!("«{}»", fields.join("» + «")),
    };
    questions.push(question("identity", format!("{} {numbered} {} {}", tr("Houdt een object", "Does an object keep"), tr("in elke volgende levering?", "in every later delivery?"),
        tr("Zegt de leverancier dat, zet identity dan op stable_across_deliveries met zijn woorden als bewijs: GIS_UPDATE volgt het object dan ook als het verplaatst is. unique_in_delivery is alleen: nu geen twee dezelfde. Bij unknown volgt GIS_UPDATE op inhoud en plaats, en kan een object dat verplaatst is na een update dubbel staan: op de oude en op de nieuwe plek. Nummert één veld niet genoeg, geef er dan twee: \"identifier\": [\"<station>\", \"<nummer>\"].",
           "If the supplier says so, set identity to stable_across_deliveries with its words as evidence: GIS_UPDATE then follows the object when it has moved too. unique_in_delivery only says: no two alike now. With unknown GIS_UPDATE follows by content and place, and an object that moved can stand twice after an update: at its old and at its new place. If one field does not number them, give two: \"identifier\": [\"<station>\", \"<number>\"].")), Vec::new()));
    questions.push(question("complete", tr("Levert de bron altijd alles wat bestaat? Zegt de leverancier dat, zet complete dan op yes met zijn woorden als bewijs: wat bij een update niet meer komt, wordt dan als verdwenen gemeld. Is het een deel, zoals alleen de laatste week of alleen de eigen objecten, zet complete dan op no, ook met bewijs. Weet je het niet, haal deze vraag dan weg en blijft het unknown.", "Does the source always deliver all there is? If the supplier says so, set complete to yes with its words as evidence: what no longer comes at an update is then reported as gone. If it is a part, such as the last week only or only its own objects, set complete to no, with evidence too. If you do not know, remove this question and it stays unknown."), Vec::new()));
    form.questions.extend(questions);
}

const LICENCE_WORDS: &[&str] = &["licen", "terms", "conditions", "copyright", "©", "open data", "creative commons", "cc-by", "cc by", "public domain", "etalab", "odbl", "ogl", "gebruik", "nutzung", "artificial intelligence", "commercial", "rights reserved"];

pub(super) fn licence(form: &mut Form, about: Option<&Json>, described: &Offered, owner: &OwnerSays) {
    if !form.personal { return; }
    super::image_draft::from_owner(form, owner);
    if form.terms.is_some() { return; }
    for term in about.and_then(|a| a["terms"].as_array()).into_iter().flatten() {
        let Some(text) = term["says"].as_str().filter(|s| !s.trim().is_empty()) else { continue };
        let Some(page) = term["at"].as_str().and_then(|s| s.strip_prefix("page ")) else { continue };
        if term["of"].as_str().is_some_and(|s| s.starts_with("licen")) {
            form.terms = Some(form::Terms { read: vec![page.into()], applies: vec![Evidence::words(text, format!("page {page}"))], ..Default::default() });
            return;
        }
    }
    const LONGEST_STATEMENT: usize = 200;
    const NAMES: &[&str] = &["licen", "creative commons", "cc-by", "cc by", "public domain", "odbl"];
    let readable_lines = described.said.lines().map(plain_text).collect::<Vec<_>>().join("\n");
    let words: Vec<String> = sentences(&readable_lines, NAMES).into_iter().filter(|shown| shown.chars().count() <= LONGEST_STATEMENT && NAMES.iter().any(|name| starts_a_word(&shown.to_lowercase(), name))).collect();
    if let [text] = words.as_slice() {
        form.terms = Some(form::Terms { read: vec![form.url.clone()], applies: vec![Evidence::words(text, "layer")], ..Default::default() });
    }
}

fn plain_text(text: &str) -> String {
    readable(&readable(text)).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn terms_seen(described: &Offered, owner: &OwnerSays, dataset: Option<&Listing>) -> Json {
    let mut said = std::iter::once(&described.said).chain(&owner.words).cloned().collect::<Vec<_>>().join("\n");
    let about = dataset.and_then(|d| d.about.as_ref());
    for term in about.and_then(|a| a["terms"].as_array()).into_iter().flatten().filter_map(|t| t["says"].as_str()) {
        said.push('\n');
        said.push_str(term);
    }
    let mut documents: Vec<String> = links(&said).into_iter().filter(|l| {
        let lower = l.to_lowercase();
        ["licen", "terms", "condition", "legal", "copyright", "rights", "nutzung", "gebruik", "cgu", "disclaimer", "use"].iter().any(|w| lower.contains(w))
    }).chain(owner.documents.iter().cloned()).filter(|link| people::leads_to_nobody(link)).collect();
    documents.sort();
    documents.dedup();
    json!({
        "words": sentences(&people::without_contacts(&said), LICENCE_WORDS),
        "documents": documents,
        "portal": people::said_without_contacts(json!(owner.portal)),
        "item": people::said_without_contacts(json!(owner.item)),
        "dataset": people::said_without_contacts(json!(about)),
        "asked": {
            "commercial": "may a customer use it in commercial work?",
            "automated": "may it be read by software, including AI?",
            "copies": "may a copy stay in the customer's drawing and be handed on?",
            "public_sample": "may a sample of it stand in a public repository?",
        },
    })
}

fn terms_of(reference: &str, cancelled: &dyn Fn() -> bool) -> Result<Json, Failed> {
    let Loaded { form, path, .. } = load(reference)?;
    let layer = form.layers.first().ok_or_else(|| failed(tr("Kies een laag.", "Choose a layer.")))?;
    let key = store::key_for(&form).released();
    let server = Server::new(&form, layer, key.as_deref(), cancelled);
    let described = server.describe().map_err(failed)?;
    let owner = techniques::find(&form.technique).map(|t| t.owner_says(&form, &server.caller().to_any_page())).unwrap_or_default();
    Ok(json!({"form": form.id, "file": path, "terms": form.terms, "note": form.terms_note(), "terms_first": terms_seen(&described, &owner, None)}))
}

pub(super) fn terms_question() -> Question {
    question("terms", tr(
        "Lees de voorwaarden van de eigenaar: het licentieveld van de portal en elk licentiedocument dat de datasetpagina noemt, ook een PDF. Een portal die alleen «other» of «custom» zegt is het gevaarlijkst: lees het document erachter. Vul terms in: read (de adressen die je las), applies (een lijst stappen, elk {says, at}: de eerste bij de dienst zelf, zijn metadata of de datasetpagina of het catalogusrecord van de eigenaar, elke volgende op een pagina waarnaar de vorige verwijst, de laatste die deze licentie voor deze dataset of voor alle data daar noemt), commercial, automated, copies, public_sample (yes, no of unclear) met evidence per yes of no.",
        "Read the owner's terms: the portal's licence field and every licence document the dataset page links, a PDF too. A portal that says only «other» or «custom» is the most dangerous: read the document behind it. Fill in terms: read (the addresses you read), applies (a list of steps, each {says, at}: the first at the service itself, its metadata or the owner's dataset page or catalogue record, naming this dataset, each next one on a page the step before links to, the last naming this licence for this dataset or for all data there), commercial, automated, copies, public_sample (yes, no or unclear) with evidence for every yes or no."), Vec::new())
}

pub(super) fn own_file_question() -> Question {
    question("own_file", tr(
        "Heb je dit bestand zelf gemaakt, of mag je ermee doen wat je wilt? Zet dan \"own_file\": true in het formulier; terms en attribution hoeven dan niet, en een bewijs mag at: owner zijn met jouw eigen woorden. Komt het van een ander, vul dan terms en attribution in zoals bij een dienst. Het formulier noemt alleen de naam van het bestand: geef je het door, geef het bestand er dan naast mee.",
        "Did you make this file yourself, or may you do with it as you like? Then put \"own_file\": true in the form; terms and attribution are not needed then, and evidence may be at: owner with your own words. Is it somebody else's, then fill in terms and attribution as for a service. The form names only the name of the file: if you pass the form on, pass the file on beside it."), Vec::new())
}

fn typed(address: &str, by_a_person: bool) -> Result<Nearness, Failed> {
    let addresses = recognise::clean(address).0;
    if let Some(why) = addresses.iter().find_map(|address| recognise::key_in_the_address(address)) {
        return Err(failed(why));
    }
    let found = addresses.iter().filter_map(|address| Nearness::of_the_host_in(address)).min().unwrap_or_default();
    if by_a_person || found == Nearness::Internet {
        return Ok(found);
    }
    Err(failed(format!("{address} · {}", tr("dit adres ligt op het eigen netwerk of op deze computer. Dat mag alleen als de gebruiker zelf deze opdracht op de opdrachtregel typt; vraag dat.", "this address is on the user's own network or on this computer. That may only be when the user types this command on the command line; ask for that."))))
}

fn allow_host(args: &Args, by_a_person: bool) -> Result<Json, Failed> {
    if !by_a_person {
        return Err(failed(tr("GIS_FORM_ALLOW · dit ja geeft alleen de gebruiker zelf: door GIS_FORM_ALLOW op de opdrachtregel te typen, met de knop in het paneel, of in een script van zichzelf. Via het gereedschap van een assistent kan het niet; vraag het de gebruiker.", "GIS_FORM_ALLOW · only the user gives this yes: by typing GIS_FORM_ALLOW on the command line, with the button in the panel, or in a script of their own. The tools of an assistant cannot give it; ask the user.")));
    }
    let (Some(reference), Some(host)) = (args.str("FORM"), args.str("HOST")) else {
        return Err(failed(tr("Er wacht nu geen formulier op een ja. In een script: FORM=<id of formulierbestand> HOST=<de hele naam van de host>", "No form is waiting for a yes now. In a script: FORM=<id or form file> HOST=<the full name of the host>")));
    };
    let own = load(reference).map(|loaded| loaded.form).or_else(|why| store::in_this_program(reference).cloned().ok_or(why));
    let drawn = drawn_with_the_id(reference);
    if let (Err(why), true) = (&own, drawn.is_empty()) {
        return Err(failed(why.message.clone()));
    }
    let forms: Vec<&Form> = drawn.iter().chain(own.as_ref().ok()).collect();
    let host = near::allow(&forms, host).map_err(failed)?;
    Ok(json!({"form": forms[0].id, "may_read": host}))
}

fn drawn_with_the_id(reference: &str) -> Vec<Form> {
    let drawn = if Path::new(reference).is_file() { Vec::new() } else { crate::things::copies::Drawn::read().map(|drawn| drawn.forms).unwrap_or_default() };
    drawn.into_iter().filter(|form| form.id == reference).collect()
}

fn point_at_file(args: &Args) -> Result<Json, Failed> {
    let (Some(reference), Some(file)) = (args.str("FORM"), args.str("FILE")) else {
        return Err(failed(tr("FORM=<id of formulierbestand> FILE=<het hele pad van jouw bestand>", "FORM=<id or form file> FILE=<the whole path of your file>")));
    };
    let own = load(reference).map(|loaded| loaded.form);
    let drawn = drawn_with_the_id(reference);
    let in_the_drawing: Vec<&Form> = drawn.iter().collect();
    let (forms, whose) = match own.as_ref() {
        Err(why) if in_the_drawing.is_empty() => return Err(failed(why.message.clone())),
        Ok(own) if in_the_drawing.iter().all(|drawn| own_file::read_the_same(own, drawn)) => (in_the_drawing.into_iter().chain([own]).collect::<Vec<_>>(), "form"),
        _ => (in_the_drawing, "drawing"),
    };
    let (path, changed) = own_file::point(&forms, file).map_err(failed)?;
    crate::things::update::file_selected();
    Ok(json!({"form": forms[0].id, "reads_own_file": path, "for": whose, "drawing_changed": changed}))
}

fn kind_asked(args: &Args, spot: &recognise::Spot) -> Result<(Kind, String), Failed> {
    let kinds = store::kinds();
    let one_of = || format!("{} {}", tr("één van", "one of"), kinds.ids().join(", "));
    let name = args.str("KIND").ok_or_else(|| {
        if spot.technique == "arcgis_layer" && spot.url.to_ascii_lowercase().ends_with("/mapserver") {
            return failed(format!("{}\n{}\n{} {}", tr("Wil je de kaart, een luchtfoto of de objecten?", "Do you want the map, an aerial photo or the objects?"), super::image_draft::picture_choices(args), tr("Kies voor objecten een KIND uit", "For objects choose a KIND from"), kinds.ids().join(", ")));
        }
        failed(format!("KIND=… {}. {}", one_of(), tr("Zonder KIND kan alleen een laag waarvan elk object een bestand met hoogtes of punten noemt", "Without KIND only a layer of which each object names a file with heights or points")))
    })?;
    if Path::new(name).is_file() {
        let kind = store::read_kind(Path::new(name)).map_err(|e| failed(format!("{name}: {e}")))?;
        let id = kind.id();
        return Ok((kind, id));
    }
    let kind = kind_named(&kinds, name).cloned().ok_or_else(|| unknown_kind(&kinds, name))?;
    let canonical = if name.contains('@') { name.to_owned() } else { kind.kind.clone() };
    Ok((kind, canonical))
}

pub struct Table {
    pub text: String,
    pub lists_files: bool,
}

impl Table {
    fn has_the_column(&self, name: &str) -> bool {
        crate::gis::files::point_columns(&self.text).is_some_and(|table| table.columns.iter().any(|column| column.eq_ignore_ascii_case(name)))
    }
}

pub fn table_for_draft(address: &str, by_a_person: bool, cancelled: &dyn Fn() -> bool) -> Result<Option<Table>, String> {
    use std::io::Read;
    const HEAD: usize = 128 << 10;
    if cancelled() {
        return Err(crate::things::place::cancelled_text().into());
    }
    let (bytes, lists_files) = if let Some(path) = own_file::pointed_at(address) {
        if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csv")) {
            return Ok(None);
        }
        own_file::name_of(&path)?;
        let mut bytes = Vec::new();
        http::Place::picked(&path).open().and_then(|f| f.take(HEAD as u64).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
        (bytes, false)
    } else {
        let up_to = typed(address, by_a_person).map_err(|e| e.message)?;
        let addresses = recognise::clean(address).0;
        let [url] = addresses.as_slice() else { return Ok(None) };
        if recognise::technique_of(url).is_some() && !url.split('?').next().unwrap_or("").to_ascii_lowercase().ends_with(".csv") {
            return Ok(None);
        }
        let _draft = super::draft_copy::Draft::starting(address);
        let caller = Caller::no_nearer_than(up_to).guessing();
        let asked = |key: Option<&str>| recognise::carrying(&caller, url, key).get_start(url, &[("Accept", recognise::ACCEPTED)], 8 << 20);
        let answer = match asked(None) {
            Err(error) if recognise::asks_for_a_key(&error) => store::key_at(url).map_or(Err(error), |key| asked(Some(&key))),
            answer => answer,
        };
        let mut answer = match answer {
            Ok(answer) => answer,
            Err(error) if recognise::asks_for_a_key(&error) => return Ok(None),
            Err(error) if recognise::may_still_be_a_service(&error) => return Ok(None),
            Err(error) => return Err(error.in_plain_words()),
        };
        let lists_files = match recognise::list_of_files(url, &http::decode_text(answer.body.clone())) {
            Some(list) if list.says_where_files_lie() => return Ok(None),
            list => list.is_some(),
        };
        answer.body.truncate(HEAD);
        (answer.body, lists_files)
    };
    let text = http::decode_text(bytes);
    Ok((super::answers::Shape::of(&text) == Some(super::answers::Shape::Csv)).then_some(Table { text, lists_files }))
}

pub fn resume_sample(form: &mut Form, area: Area, cancelled: &dyn Fn() -> bool) -> Result<(fetch::Delivery, Option<u64>), String> {
    let mut copy = super::draft_copy::Draft::continuing(form);
    let layer = form.layers.first().ok_or_else(|| tr("Kies eerst een laag.", "Choose a layer first.").to_owned())?.name.clone();
    let was_open = form.key.is_none();
    let delivery = with_a_key_once_refused(form, |form, key| fetched(Request { form, layer: &layer, together: &Together::default(), area: area.clone(), key, most: Some(sampled(form)), large: true, cancelled, progress: &|_| {} })).map_err(|fault| match fault {
        Fault::Locked(says) => locked_at(&form.url, None, says).message,
        fault => fault.message(),
    })?;
    if was_open && form.key.is_some() {
        store::keep(form)?;
    }
    if let Some(copy) = &mut copy {
        copy.named(form, &area, if delivery.complete { Some(delivery.features.len() as u64) } else { delivery.count });
    }
    Ok((delivery, super::draft_copy::much()))
}

#[derive(Default)]
pub(super) struct Preview {
    pub total: Option<u64>,
    pub rows: Vec<Json>,
    pub crs: String,
    pub left_out: Vec<String>,
    pub much: Option<u64>,
}

pub(super) fn draft_form(args: &Args, here: Option<Area>, by_a_person: bool, cancelled: &dyn Fn() -> bool, preview: Option<&mut Preview>) -> Result<Json, Failed> {
    let address = args.str("ADDRESS").ok_or_else(|| failed("ADDRESS=…"))?;
    if here.is_none() && args.str("AREA").is_none() && args.str("BY").is_none_or(|by| by.trim().is_empty()) {
        return Err(failed(tr("Je hebt nog geen projectlocatie ingesteld. Gebruik eerst GIS_SITE of geef AREA=… op.", "You have not set a project location. Use GIS_SITE first, or give AREA=…")));
    }
    let up_to = typed(address, by_a_person)?;
    if preview.is_none() && by_a_person && args.str("AREA").is_none() && args.str("X").is_none() && args.str("Y").is_none() && args.str("CRS").is_none() {
        let table = table_for_draft(address, by_a_person, cancelled).map_err(failed)?.filter(|table| !table.lists_files);
        if let Some(hint) = here.as_ref().zip(table).and_then(|(area, table)| super::coordinates::Coordinates::read(&table, area)).and_then(|c| c.hint()) {
            return Err(failed(hint));
        }
    }
    let mut copy = super::draft_copy::Draft::starting(address);
    let asking = |address: &str| typed(address, by_a_person).map(|up_to| Caller::no_nearer_than(up_to).guessing());
    let caller = asking(address)?;
    let by = args.str("BY").map(str::trim).filter(|b| !b.is_empty());
    let holds_points = |address: &str| args.str("X").is_some_and(|x| matches!(table_for_draft(address, by_a_person, cancelled), Ok(Some(table)) if table.has_the_column(x)));
    let recognised = |address: &str| match recognise::recognise(&caller, address) {
        Found::Recognised(spot) if spot.is_a_table_of_files() && holds_points(address) => Found::Recognised(recognise::Spot { technique: "file", url: spot.url, ..Default::default() }),
        found => found,
    };
    let mut dataset = match args.str("DATASET") {
        Some(page) => Some(match (portals::holding(&asking(page)?, page), asking(page)?) {
            (Some(listing), _) => listing,
            (None, caller) => match recognise::recognise(&caller, page) {
                Found::Dataset(listing) => listing,
                other => return Err(failed(format!("DATASET · {}", other.says()))),
            },
        }),
        None => None,
    };
    let mut found = recognised(address);
    if let Found::Dataset(listing) = found {
        let readable: Vec<&str> = listing.entries.iter().filter(|e| e["technique"].is_string()).filter_map(|e| e["url"].as_str()).collect();
        let [only] = readable[..] else {
            let mut message = if readable.is_empty() {
                tr("Geen leesbare download. Geef een directe link naar een kaartdienst of bestand.", "No readable download. Give a direct link to a map service or file.").to_owned()
            } else {
                tr("Kies een bestand en voeg zo nodig KIND=… toe.", "Choose a file and add KIND=… if needed.").to_owned()
            };
            for url in readable {
                message.push_str(&format!("\n>GIS_FORM_DRAFT ADDRESS={} DATASET={}", crate::civiel::api::quoted(url), crate::civiel::api::quoted(address)));
            }
            return Err(Failed { message, data: listed(&listing, None) });
        };
        found = recognised(only);
        dataset = Some(listing);
    }
    let chosen_from_a_catalogue = |spot: recognise::Spot, layer: &str| match recognised(&format!("{}/collections/{layer}", spot.url)) {
        Found::Recognised(found) if found.catalogue.is_some() => found,
        _ => spot,
    };
    let mut spot = match (found, args.str("LAYER")) {
        (Found::Recognised(spot), Some(layer)) if spot.lists_collections() => chosen_from_a_catalogue(spot, layer),
        (Found::Recognised(spot), _) => spot,
        (Found::NeedsKey { spot, refusal }, _) => return Err(needs_key(address, spot, refusal)),
        (other, _) => return Err(failed(other.says())),
    };
    super::image_draft::select(args, &mut spot);
    if let Some(why) = recognise::key_in_the_address(&spot.url) {
        return Err(failed(why));
    }
    if spot.technique == "arcgis_layer" && spot.url.to_ascii_lowercase().ends_with("/mapserver") && spot.layer.is_none() && args.str("KIND").is_none() && args.str("LAYER").is_none() {
        let mut candidate = draft::start(&spot, up_to);
        let unnamed = form::Layer::default();
        let layers = with_a_key_once_refused(&mut candidate, |form, key| Server::new(form, &unnamed, key, cancelled).offer(None)).map_err(|fault| refused_at(&spot, fault))?;
        if layers.is_empty() {
            spot.technique = "arcgis_map";
        }
    }
    let dataset = dataset.or_else(|| portals::holding(&caller, address));
    let (spot, mut form) = started(spot, up_to, cancelled)?;
    form.crs = args.str("CRS").map(|text| crs::code_for_name(text).unwrap_or_else(|| text.to_owned()));
    form.csv_columns = crate::gis::files::csv_columns(args.str("X"), args.str("Y")).map_err(failed)?;
    if form.csv_columns.is_some() && form.technique != "file" {
        return Err(failed(tr("X= en Y= zijn voor een CSV-bestand.", "X= and Y= are for a CSV file.")));
    }
    form.filled_by = by.map(str::to_owned);
    form.personal = by.is_none();
    let given = args.str("AREA").map(|text| Area::given(text, here.as_ref())).transpose().map_err(failed)?;
    if ground_draft::is_for(&form) {
        let layer = match (&spot.layer, args.str("LAYER")) {
            (Some(layer), None) => layer.clone(),
            (_, Some(layer)) if spot.catalogue.is_none() => layer.to_owned(),
            (Some(layer), _) => layer.clone(),
            (None, None) => only_layer(&spot, &mut form, here.as_ref(), cancelled)?,
            (None, Some(layer)) => layer.to_owned(),
        };
        form.layers = vec![form::Layer { name: layer, ..form::Layer::default() }];
        return ground_draft::draft(ground_draft::Started { args, spot: &spot, form, dataset: dataset.as_ref(), here, given, cancelled });
    }
    let (kind, named) = match kind_asked(args, &spot) {
        Err(no_kind) if args.str("KIND").is_none() => {
            let index = Index { args, spot: &spot, up_to, dataset: dataset.as_ref(), here, given, cancelled };
            return index.drafted(form).and_then(|drafted| drafted.ok_or(no_kind));
        }
        asked => asked?,
    };
    let here = here.or_else(|| middle_of(spot.catalogue.as_ref().and_then(|catalogue| catalogue.lies)));
    let technique = techniques::find(spot.technique).map_err(failed)?;
    let layer_name = match args.str("LAYER").map(str::to_owned).or(spot.layer.clone()) {
        Some(name) => name,
        None => only_layer(&spot, &mut form, here.as_ref(), cancelled)?,
    };
    form.layers = vec![form::Layer { name: layer_name.clone(), ..form::Layer::default() }];
    ground_draft::ask_about_files(&mut form, &spot);
    form.answer = with_a_key_once_refused(&mut form, |form, key| technique.answered(&Server::new(form, &form.layers[0], key, cancelled), address)).map_err(|fault| refused_at(&spot, fault))?;
    let described = with_a_key_once_refused(&mut form, |form, key| Server::new(form, &form.layers[0], key, cancelled).within(given.clone().or(here.clone())).describe()).map_err(|fault| refused_at(&spot, fault))?;
    draft::choose_layer(&mut form, &described, here.as_ref());
    form.id = match args.str("FORM") {
        Some(id) if store::is_shipped(id) => return Err(failed(format!("{id} · {} FORM={}", tr("deze bron zit al in het programma; geef het nieuwe formulier een eigen naam, bijvoorbeeld", "this source already comes with the program; give the new form a name of its own, such as"), store::free(id)))),
        Some(id) => id.to_owned(),
        None => store::free(&draft::slug(match spot.own.as_ref().and_then(|path| path.file_stem()?.to_str()) {
            Some(file) => file,
            None if described.title.is_empty() => &described.name,
            None => &described.title,
        })),
    };
    let earlier = store::open(&form.id).ok().map(|(earlier, _)| earlier).filter(|earlier| !form.personal || earlier.personal && earlier.url == form.url);
    form.terms = earlier.as_ref().and_then(|e| e.terms.clone());
    form.own_file = spot.own.is_some() && earlier.as_ref().is_some_and(|earlier| earlier.own_file);
    if form.terms.is_none() && !form.own_file {
        form.questions.push(if spot.own.is_some() { own_file_question() } else { terms_question() });
    }
    let about = dataset.as_ref().and_then(|d| d.about.as_ref());
    let words = |key: &str| about.and_then(|a| a[key].as_str()).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    form.provider = earlier.as_ref().and_then(|e| e.provider.clone()).or_else(|| words("publisher"));
    if let Some(title) = words("title") {
        form.name.insert("en".into(), title);
    }
    let area = match given {
        Some(area) => area,
        None => here.clone().or_else(|| around(described.objects_in)).or_else(|| middle_of(described.extent)).ok_or_else(|| failed(tr("Geen gebied: geef AREA=…, of zet de locatie van de tekening.", "No area: give AREA=…, or set the drawing's location.")))?,
    };
    let mut delivery = with_a_key_once_refused(&mut form, |form, key| fetched(Request { form, layer: &layer_name, together: &Together::default(), area: area.clone(), key, most: Some(sampled(form)), large: true, cancelled, progress: &|_| {} })).map_err(|fault| refused_at(&spot, fault))?;
    let key = store::key_at(&spot.url);
    if let Some((grid, sharper)) = draft::written_sharper(Request { form: &form, layer: &layer_name, together: &Together::default(), area: area.clone(), key: key.as_deref(), most: Some(sampled(&form)), large: true, cancelled, progress: &|_| {} }, &delivery) {
        form.request_crs = Some(grid);
        delivery = sharper;
    }
    if let Some(why) = delivery.nothing_here() {
        let there = around(described.objects_in).map(|area| format!(" {} {}.", tr("Objecten liggen bijvoorbeeld in", "There are objects in, for example,"), as_given(&area))).unwrap_or_default();
        return Err(Failed { message: format!("{why} {}{there}", tr("Geef met AREA=… een gebied waar objecten liggen: het formulier wordt uit een voorbeeld geschreven.", "Give an area with objects by AREA=…: the form is written from a sample.")), data: json!({"area": area, "extent": described.extent}) });
    }
    if let Some(refusal) = another_shape(&kind, &delivery.features) {
        return Err(refusal);
    }
    if let Some(short) = delivery.short.iter().find(|s| matches!(s, fetch::Short::Failed { error: fetch::Fault::Axes(_) })) {
        form.questions.push(question("axis_order", short.says(), Vec::new()));
    }
    if let Err(e) = reaches(&form, &layer_name, &delivery, rounded::metres(&delivery.features, &delivery.crs), &area) {
        form.questions.push(question("request_crs", format!("{e} {}", tr("als de leverancier in dat stelsel kan leveren, en draai GIS_FORM_DRAFT dan opnieuw met dezelfde FORM.", "if the supplier can deliver in that CRS, and run GIS_FORM_DRAFT again with the same FORM.")), Vec::new()));
    }
    let owner = technique.owner_says(&form, &fetch::caller(&form, key.as_deref()).to_any_page());
    licence(&mut form, about, &described, &owner);
    let [w, s, e, n] = area.bbox;
    let doubt = Transformer::new(&area.crs, &delivery.crs).and_then(|t| t.probe([(w + e) / 2.0, (s + n) / 2.0]))
        .and_then(|c| Transformer::new(&delivery.crs, &area.crs).map(|t| t.doubt_near(c))).unwrap_or(0.0);
    if crs::is_geographic(&delivery.crs) && crs::normalize(&delivery.crs) != crs::normalize(&area.crs) && doubt >= 0.005 && form.meaning.as_ref().is_none_or(|m| m.position.is_none()) {
        let seen = said_about_the_layer(&described, &["coordinate", "projection", "state plane", "published", "datum", "nad83", "nad 83", "wgs", "epsg", "spatial reference", "collected"]);
        form.questions.push(question("position", format!("{} {}. {} {} {}",
            tr("De ligging komt in lengte en breedte", "The positions come in longitude and latitude"), delivery.crs,
            tr("Dat zegt niet hoe de leverancier daar kwam. In welk stelsel houdt hij de gegevens bij, en welke omzetting paste zijn publicatie toe? Zet meaning.position: {\"kept_in\": \"EPSG:…\", \"published_by\": \"<EPSG- of ESRI-code>\" of \"none\" als de getallen zonder verschuiving zijn overgenomen}, met bewijs: de woorden van de leverancier (page …), of measured: jouw meting tegen de kopie in zijn eigen stelsel, die een ander herhaalt (measured.repeated). Zonder dit verschillen de mogelijke omzettingen hier tot",
               "That does not say how the supplier got there. In which system does it keep the data, and which operation did its publishing apply? Set meaning.position: {\"kept_in\": \"EPSG:…\", \"published_by\": \"<EPSG or ESRI code>\" or \"none\" when the numbers were copied without a shift}, with evidence: the supplier's words (page …), or measured: your measurement against the copy in its own system, which somebody else repeats (measured.repeated). Without it, the possible operations here differ by up to"),
            format!("{doubt:.2}"), tr("m, en zo onzeker blijft de ligging.", "m, and the position stays that uncertain.")),
            seen));
    }
    let whole = delivery.complete && delivery.count.is_none_or(|n| n <= delivery.features.len() as u64);
    let left_out = delivery.rows_left_out().in_full();
    let mut d = Drafted { form, described, sample: delivery.features, area, count: delivery.count };
    propose_meaning(&mut d, &kind, whole);
    let Drafted { mut form, described, sample, area, count } = d;
    let said = described.said.clone();
    let attribution = sentences(&said, &["©", "copyright", "credit", "source:", "bron:", "attribution"]);
    if form.attribution.is_empty() && spot.own.is_none() {
        form.questions.push(question("attribution", tr("Hoe wil de leverancier genoemd worden?", "How does the supplier want to be credited?"), attribution.iter().map(|s| Evidence::words(s.clone(), "layer")).collect()));
    }
    form.questions.push(question("check.expect.values", tr("Reken voor één object uit het voorbeeld met de hand uit wat er in de tekening moet komen (eenheid, leeg, term) en zet dat in check.expect.values.", "Work out by hand, for one object of the sample, what must come into the drawing (unit, empty, term) and put it in check.expect.values."), Vec::new()));
    let n = sample.len();
    form.check = Some(Check { sample: Some(Sample { area: area.bbox, crs: area.crs.clone() }), expect: Expect { count: count.map(|c| [c as usize; 2]).or(whole.then_some([n, n])), ..Expect::default() }, ..Check::default() });
    draft::meaning_mut(&mut form).kind = Some(named);
    form.kinds = Kinds::default().with(vec![kind]).map_err(failed)?;
    draft::finish_search(&mut form);
    super::personal::prepare(&mut form, &sample, here.as_ref().unwrap_or(&area));
    let store::Saved { form, path, said: kinds_said, .. } = store::keep(&form).map_err(failed)?;
    if let Some(copy) = &mut copy {
        copy.named(&form, &area, if whole { Some(n as u64) } else { count });
    }
    if let Some(preview) = preview {
        preview.total = count;
        preview.crs = delivery.crs;
        preview.rows = sample;
        preview.left_out = left_out;
        preview.much = super::draft_copy::much();
        return Ok(json!({"form": form.id, "sample":{"complete": whole}}));
    }
    let form = form.without_names_of_people();
    let fields: Vec<Json> = described.fields.iter().filter(|f| form.draft_columns.get(&f.name).is_none_or(|c| c.selectable(&f.name))).map(|f| {
        let seen = if form.personal { Vec::new() } else { draft::distinct(&sample, &f.name, &[]) };
        json!({"name": f.name, "alias": f.alias, "description": f.description, "number": f.number, "values": f.values.iter().take(if form.personal { 0 } else { 30 }).collect::<Vec<_>>(), "sample": seen.iter().take(8).collect::<Vec<_>>()})
    }).collect();
    Ok(json!({
        "form": form.id,
        "file": path.display().to_string(),
        "questions": form.questions,
        "kinds_said": kinds_said,
        "summary": super::personal::summary(&form),
        "personal": form.personal, "notice": form.terms_note(),
        "meaning": form.meaning,
        "layer": {"name": described.name, "title": described.title, "description": described.description, "crs": described.crs, "extent": described.extent.map(globe::rolled), "links": pages_of(&said)},
        "terms_first": terms_seen(&described, &owner, dataset.as_ref()),
        "fields": fields,
        "sample": {"area": area, "count_at_supplier": count, "fetched": n, "complete": whole, "rows": sample.iter().take(if form.personal { 0 } else { 5 }).map(|f| f["properties"].clone()).collect::<Vec<_>>()},
        "next": super::personal::next(&form, &path),
    }))
}

struct Index<'a> {
    args: &'a Args,
    spot: &'a recognise::Spot,
    up_to: Nearness,
    dataset: Option<&'a Listing>,
    here: Option<Area>,
    given: Option<Area>,
    cancelled: &'a dyn Fn() -> bool,
}

impl Index<'_> {
    fn drafted(self, mut form: Form) -> Result<Option<Json>, Failed> {
        const LOOKED_AT: u64 = 10;
        let Index { args, spot, up_to, dataset, here, given, cancelled } = self;
        let layer = match args.str("LAYER").map(str::to_owned).or_else(|| spot.layer.clone()) {
            Some(name) => name,
            None => only_layer(spot, &mut form, here.as_ref(), cancelled)?,
        };
        form.layers = vec![form::Layer { name: layer.clone(), ..form::Layer::default() }];
        let looked_in = given.clone().or_else(|| here.clone());
        let described = with_a_key_once_refused(&mut form, |form, key| Server::new(form, &form.layers[0], key, cancelled).within(looked_in.clone()).describe()).map_err(|fault| refused_at(spot, fault))?;
        let somewhere = [around(described.objects_in), middle_of(described.extent)].into_iter().flatten().filter(|_| given.is_none());
        for area in looked_in.into_iter().chain(somewhere) {
            let mut sample = with_a_key_once_refused(&mut form, |form, key| fetched(Request { form, layer: &layer, together: &Together::default(), area: area.clone(), key, most: Some(LOOKED_AT), large: true, cancelled, progress: &|_| {} })).map_err(|fault| refused_at(spot, fault))?;
            people::hide(&mut sample.features);
            let rows: Vec<&Json> = sample.features.iter().map(|feature| &feature["properties"]).collect();
            if rows.is_empty() {
                continue;
            }
            let Some(catalogue) = catalogue::of_a_layer(&spot.url, spot.technique, &layer, &rows) else { return Ok(None) };
            let title = [&described.title, &layer].into_iter().find(|title| !title.is_empty()).cloned();
            let catalogue = catalogue::Catalogue { title, covers: described.extent, ..catalogue };
            let spot = recognise::Spot { technique: catalogue.technique, layer: Some("file".into()), catalogue: Some(catalogue), ..spot.clone() };
            let started = Form { crs: form.crs.clone(), personal: form.personal, filled_by: form.filled_by.clone(), layers: vec![form::Layer { name: "file".into(), ..form::Layer::default() }], ..draft::start(&spot, up_to) };
            if !ground_draft::is_for(&started) {
                let link = started.find[0].link.clone();
                return Err(failed(format!("{layer} · {} {link}. {}", tr("elk object van deze laag wijst een bestand aan, in", "every object of this layer names a file, in"), tr("Voor die bestanden vul je find in, met deze laag als index; GIS_FORM_KINDS zegt hoe. Voor de omtrekken zelf geef je KIND.", "For those files fill in find, with this layer as the index; GIS_FORM_KINDS says how. For the outlines themselves give KIND."))));
            }
            return ground_draft::draft(ground_draft::Started { args, spot: &spot, form: started, dataset, here: None, given: Some(area), cancelled }).map(Some);
        }
        Ok(None)
    }
}

fn only_layer(spot: &recognise::Spot, form: &mut Form, here: Option<&Area>, cancelled: &dyn Fn() -> bool) -> Result<String, Failed> {
    let unnamed = form::Layer::default();
    let offered = with_a_key_once_refused(form, |form, key| Server::new(form, &unnamed, key, cancelled).within(here.cloned()).offer(here)).map_err(|fault| refused_at(spot, fault))?;
    match offered.as_slice() {
        [] => Err(failed(tr("Geen lagen gevonden. Controleer het gebied of geef het adres van een laag met GIS_FORM_DRAFT ADDRESS=…", "No layers found. Check the area or give the address of a layer using GIS_FORM_DRAFT ADDRESS=…"))),
        [only] => Ok(only.name.clone()),
        [whole, _] if form.technique == "arcgis_map" && whole.name == "map" => Ok(whole.name.clone()),
        several => {
            let names = several.iter().take(12).map(|l| format!("{} (LAYER={})", l.title, crate::civiel::api::quoted(&l.name))).collect::<Vec<_>>().join(", ");
            let more = if several.len() > 12 { " … >GIS_FORM_FIND ADDRESS=… SEARCH=…" } else { "" };
            let map = if spot.url.to_ascii_lowercase().ends_with("/mapserver") && form.technique == "arcgis_layer" {
                tr(" Voor het hele beeld geef je LAYER=map en KIND=map of KIND=aerial.", " For the whole picture use LAYER=map and KIND=map or KIND=aerial.")
            } else { "" };
            Err(Failed {
                message: format!("{} {names}{more}{map}", tr("Kies een laag met LAYER=…", "Choose a layer with LAYER=…")),
                data: json!({"layers": several.iter().take(LISTED).map(|l| json!({"name": l.name, "title": l.title})).collect::<Vec<_>>()}),
            })
        }
    }
}

const PAGE_PART: usize = 20_000;

fn page(url: &str, from: usize, by_a_person: bool) -> Result<Json, Failed> {
    let (kind, text, found) = page_text(&Caller::no_nearer_than(typed(url, by_a_person)?), url).map_err(failed)?;
    let text = people::without_contacts(&text).split_whitespace().collect::<Vec<_>>().join(" ");
    let total = text.chars().count();
    let shown: String = text.chars().skip(from).take(PAGE_PART).collect();
    let mut answer = json!({"url": url, "type": kind, "characters": total, "from": from, "text": shown, "to_pages": found.into_iter().filter(|link| people::leads_to_nobody(link)).take(80).collect::<Vec<_>>()});
    if from + PAGE_PART < total {
        answer["more"] = json!(format!(">GIS_FORM_PAGE URL={url} FROM={}", from + PAGE_PART));
    }
    Ok(answer)
}

fn list() -> Json {
    json!(store::listed().into_iter().map(|(k, form)| {
        json!({
            "form": k.id,
            "name": k.name,
            "finished": k.finished(),
            "personal": form.personal,
            "why_not_finished": k.unfinished,
            "terms": k.terms,
            "note": k.note,
            "subject": k.subject,
            "coverage": form.coverage,
            "filled_by": form.filled_by,
            "checked_by": form.check.as_ref().and_then(|c| c.by.as_ref()),
            "questions": form.questions.len(),
            "kinds": form.kinds.iter().map(Kind::id).collect::<Vec<_>>(),
            "reads_from": near::hosts(&form),
            "reads_own_file": own_file::of(&form).map(|own| own.place.map_or_else(|why| why, |place| place.name())),
            "file": k.own.then(|| store::path_of(&k.id).ok()).flatten().map(|p| p.display().to_string()),
        })
    }).collect::<Vec<_>>())
}

fn told(verb: &str, data: &Json) -> String {
    let of_the_kinds = data["kinds_said"].as_array().into_iter().flatten().filter_map(Json::as_str).map(|said| format!(". {said}")).collect::<String>();
    told_of_the_form(verb, data) + &of_the_kinds
}

fn told_of_the_form(verb: &str, data: &Json) -> String {
    let text = |key: &str| data[key].as_str().unwrap_or("").to_owned();
    let count = |key: &str| data[key].as_array().map_or(0, Vec::len);
    match verb {
        _ if data["written"].is_object() && data["kind"].is_string() => format!("KIND={} · {}", text("kind"), data["written"]["name"][draft::language()].as_str().unwrap_or_default()),
        "GIS_FORM_KINDS" => tr("Soorten en woorden van het formulier", "Kinds and words of the form").into(),
        "GIS_FORM_FIND" if data["portal"].is_string() => format!("{} {} · {} {}, {} {}", tr("Een portaal:", "A portal:"), text("portal"), data["matched"].as_u64().map_or("?".to_owned(), |n| n.to_string()), tr("gevonden", "found"), count("entries"), tr("getoond", "listed")),
        "GIS_FORM_FIND" => format!("{} · {} {}, {} {}", text("technique"), data["layers_offered"], tr("lagen", "layers"), count("layers"), tr("getoond", "listed")),
        "GIS_FORM_DRAFT" | "GIS_FORM_SAVE" if data["personal"] == true && data["questions"].is_array() => {
            let mut lines = vec![text("file"), text("notice")];
            if data["sample"]["complete"] == false {
                let n = &data["sample"]["fetched"];
                lines.push(format!("{} {n} {}", tr("Voor de vragen zijn", "The questions are based on"), tr("rijen bekeken, een deel van de bron.", "rows, only part of the source.")));
            }
            lines.extend(data["summary"].as_array().into_iter().flatten().filter_map(|line| line.as_str().map(str::to_owned)));
            for (i, q) in data["questions"].as_array().into_iter().flatten().enumerate() {
                let Some(ask) = q["ask"].as_str() else { continue };
                lines.push(format!("{}. {ask}", i + 1));
                if let Some(codes) = q["codes"].as_array() {
                    for code in codes {
                        lines.push(format!("  «{}» ×{}", code[0].as_str().unwrap_or_default(), code[1]));
                    }
                    lines.push(tr("Geef per waarde één keuzenummer in deze volgorde, gescheiden door komma's. Kies none om de hele eigenschap weg te laten.",
                        "Give one choice number per value in this order, separated by commas. Choose none to leave out the whole property.").into());
                }
                if q["multiple"] == true {
                    lines.push(tr("Kies kolomnummers of reeksen zoals 3,5,8-12, of kies een van de woorden hieronder.",
                        "Choose column numbers or ranges such as 3,5,8-12, or choose one of the words below.").into());
                }
                let mut row = String::new();
                for (j, choice) in q["choices"].as_array().into_iter().flatten().enumerate() {
                    let value = choice["value"].as_str().unwrap_or_default();
                    let name = choice["label"].as_str().unwrap_or(value);
                    let samples = choice["samples"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join(", ");
                    if q["multiple"] == true && value.parse::<usize>().is_ok() {
                        let item = format!("{value} · {name}  {samples}");
                        if !row.is_empty() && row.chars().count() + item.chars().count() > 90 {
                            lines.push(std::mem::take(&mut row));
                        }
                        row.push_str(if row.is_empty() { "  " } else { "   |   " });
                        row.push_str(item.trim_end());
                    } else {
                        let key = if q["multiple"] == true { value.to_owned() } else { (j + 1).to_string() };
                        lines.push(format!("  {key} · {name}  {samples}").trim_end().to_owned());
                    }
                }
                if !row.is_empty() { lines.push(row); }
                if q["claim"] == "assign" { break; }
            }
            lines.push(text("next"));
            lines.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
        }
        "GIS_FORM_DRAFT" => format!("{} {} · {} {}", tr("Formulier geschreven:", "Form written:"), text("file"), count("questions"), tr("vragen open", "questions open")),
        "GIS_FORM_CHECK" => format!("{} {} · {}", text("form"), if data["stamped"] == true { tr("klopt; de controle staat in het formulier", "holds; the check is written in the form") } else { tr("klopt, en de waarden zijn dezelfde als de controleur zag; het formulier is niet veranderd", "holds, and the values are the same as the checker saw; the form was not changed") }, text("checked_by"))
            + &data["worth_knowing"].as_array().into_iter().flatten().filter_map(Json::as_str).map(|said| format!(". {}", said.trim_end_matches('.'))).collect::<String>()
            + &if count("without_meaning") == 0 { String::new() } else {
                format!(". {} {}", tr("Bij de leverancier staan ook woorden die het formulier niet kent en die onbekend blijven:", "The supplier also has words the form does not know and that stay unknown:"),
                    data["without_meaning"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join("; "))
            }
            + &if count("not_checked_beyond_the_sample") == 0 { String::new() } else {
                format!(". {} {}", tr("Niet nagekeken, met de reden; hier kunnen fouten zitten die deze controle niet zag:", "Not checked, with the reason; it may hold faults this check did not see:"),
                    data["not_checked_beyond_the_sample"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join("; "))
            }
            + &if count("only_around_the_sample") == 0 { String::new() } else {
                format!(". {} {}", tr("Alleen rond het voorbeeld nagekeken, want deze dienst kan de hele laag niet doorzoeken:", "Checked only around the sample, because this service cannot search the whole layer:"),
                    data["only_around_the_sample"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join(", "))
            }
            + &data["left_out_by_the_filter"].as_array().into_iter().flatten().map(|l| format!(". {} {} {} {}{}", tr("Het filter laat weg:", "The filter leaves out"), l["objects"], tr("van de", "of"), l["of"],
                if l["looked"] == "around-the-sample" { tr(" objecten rond het voorbeeld", " objects around the sample") } else { tr(" objecten in de hele laag", " objects in the whole layer") })).collect::<String>()
            + &data["doubts"].as_array().into_iter().flatten().filter_map(Json::as_str).map(|d| format!(". {} {d}", tr("Twijfel:", "Doubt:"))).collect::<String>(),
        "GIS_FORM_SAVE" => format!("{} {} {}", text("form"), tr("staat bij de eigen bronnen:", "is with the own sources:"), text("saved"))
            + &if data["personal"] == true { format!(" · {}", text("notice")) } else { String::new() }
            + &if count("reads_from") == 0 { String::new() } else { format!(". {} {}", tr("Het leest van:", "It reads from:"), data["reads_from"].as_array().into_iter().flatten().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")) }
            + &format!("\n{} >GIS_SOURCE FORM={}", tr("Teken met", "Draw it with"), text("form"))
            + &if data["personal"] == true {
                tr("\nAntwoord verbeteren? Herhaal >GIS_FORM_DRAFT met FORM={} erbij, bewaar opnieuw en controleer de wijzigingen met >GIS_UPDATE.",
                   "\nTo correct an answer, repeat >GIS_FORM_DRAFT with FORM={} added, save again and review the changes with >GIS_UPDATE.").replace("{}", &text("form"))
            } else { String::new() },
        "GIS_FORM_FILE" => {
            let effect = if data["drawing_changed"] == true {
                tr("De tekening bevat nu een koppeling die je ongedaan kunt maken. Het pad blijft op deze computer.", "The drawing now has a file link you can undo. The path stays on this computer.")
            } else {
                tr("Het pad blijft op deze computer. De tekening is niet veranderd.", "The path stays on this computer. The drawing is unchanged.")
            };
            format!("{} {} {}. {effect}", text("form"), tr("leest op deze computer", "reads on this computer"), text("reads_own_file"))
        }
        "GIS_FORM_ALLOW" => format!("{} {} {}. {}", text("form"), tr("mag op deze computer lezen van", "may read, on this computer, from"), text("may_read"), tr("Dat staat niet in het formulier en niet in de tekening.", "That stands neither in the form nor in the drawing.")),
        "GIS_FORM_TERMS" => format!("{} · {}", text("form"), tr("de voorwaarden van de eigenaar; vul terms in het formulier in", "the owner's terms; fill in terms in the form")),
        "GIS_FORM_PAGE" => format!("{} {} {}", data["characters"], tr("tekens van", "characters from"), text("url")),
        "GIS_FORM_LIST" => {
            let (own, supplied): (Vec<&Json>, Vec<&Json>) = data.as_array().into_iter().flatten().partition(|kept| kept["file"].is_string());
            let named: Vec<String> = own.iter().filter_map(|kept| Some(format!("{}{}{}", kept["form"].as_str()?, if kept["personal"] == true { format!(" ({})", Form::personal_mark()) } else { String::new() }, if kept["finished"] == true { "" } else { tr(" (niet af)", " (not finished)") }))).collect();
            format!("{} {}. {} {}", tr("Eigen bronnen:", "Own sources:"), if named.is_empty() { tr("nog geen", "none yet").to_owned() } else { named.join(", ") }, supplied.len(), tr("bronnen komen met het programma mee", "sources come with the program"))
        }
        _ => verb.to_owned(),
    }
}

fn answer(outcome: Result<Json, Failed>, says: &str) {
    match outcome {
        Ok(data) => {
            let says = told(says, &data);
            note("form", data);
            crate::bridge::info(&says);
        }
        Err(Failed { message, data }) => {
            if !data.is_null() {
                note("form", data);
            }
            if matches!(says, "GIS_FORM_FIND" | "GIS_FORM_DRAFT" | "GIS_FORM_KINDS") {
                crate::bridge::error(&format!("{}\n{message}", tr("Er is niets toegevoegd.", "Nothing was added.")));
            } else {
                crate::bridge::error(&message);
            }
        }
    }
}

fn reading_source<T>(read: impl FnOnce() -> T) -> T {
    let Some(target) = crate::bridge::target() else { return read() };
    while_reading(read, move |seconds| target.post_info(&format!("{} · {seconds} s…", tr("Bron lezen", "Reading source"))))
}

pub(super) fn while_reading<T>(read: impl FnOnce() -> T, waiting: impl Fn(u64) + Send) -> T {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::{Duration, Instant};

    let started = Instant::now();
    std::thread::scope(|scope| {
        let (done, wait) = channel::<()>();
        scope.spawn(move || {
            while let Err(RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_secs(5)) {
                waiting(started.elapsed().as_secs());
            }
        });
        let result = read();
        drop(done);
        result
    })
}

pub fn command(host: &mut dyn HostApi, cmd: &str, by_a_person: bool) {
    let (verb, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let verb = verb.to_ascii_uppercase();
    let args = Args::parse(rest);
    let here = crate::bridge::site().map(|site| Area { crs: site.crs.clone(), bbox: site.bbox() });
    if let Err(refused) = store::no_key_in(&args) {
        return answer(Err(failed(refused)), &verb);
    }
    match verb.as_str() {
        "GIS_FORM_KINDS" => answer(args.str("KIND").map_or_else(|| Ok(kinds_answer()), about_kind), &verb),
        "GIS_FORM_FILE" => answer(point_at_file(&args), &verb),
        "GIS_FORM_ALLOW" => match routes::waiting_for_a_yes().pop().filter(|_| by_a_person && rest.trim().is_empty()) {
            Some(asked) => crate::typed::ask_whether_it_may_read(host, asked),
            None => answer(allow_host(&args, by_a_person), &verb),
        },
        "GIS_FORM_LIST" => answer(Ok(list()), &verb),
        "GIS_FORM_FIND" | "GIS_FORM_DRAFT" | "GIS_FORM_TERMS" | "GIS_FORM_CHECK" | "GIS_FORM_SAVE" | "GIS_FORM_PAGE" => {
            crate::bridge::spawn_command(move || {
                let closed = crate::bridge::works_for_a_closed_drawing;
                let outcome = match verb.as_str() {
                    "GIS_FORM_FIND" => match args.str("ADDRESS") {
                        Some(address) => reading_source(|| find(address, args.str("SEARCH"), here, by_a_person)),
                        None => Err(failed("ADDRESS=…")),
                    },
                    "GIS_FORM_DRAFT" => reading_source(|| draft_form(&args, here, by_a_person, &closed, None)),
                    "GIS_FORM_CHECK" => match (args.str("FORM"), args.str("BY").filter(|b| !b.trim().is_empty())) {
                        (Some(reference), Some(by)) => check(reference, by, args.str("VALUES"), &closed),
                        _ => Err(failed(tr("FORM=<id of bestand> BY=<wie controleert>", "FORM=<id or file> BY=<who checks>"))),
                    },
                    "GIS_FORM_TERMS" => match args.str("FORM") {
                        Some(reference) => terms_of(reference, &closed),
                        None => Err(failed("FORM=<id or file>")),
                    },
                    "GIS_FORM_SAVE" => match args.str("FORM") {
                        Some(reference) if args.str("ANSWER").is_some() || args.str("QUESTION").is_some() => answer_draft(reference, &args),
                        Some(reference) => save(reference, args.str("CONFIRM_UNITS").is_some_and(|s| s.eq_ignore_ascii_case("yes"))),
                        None => Err(failed("FORM=<id or file>")),
                    },
                    _ => match args.str("URL") {
                        Some(url) => page(url, args.str("FROM").and_then(|f| f.parse().ok()).unwrap_or(0), by_a_person),
                        None => Err(failed("URL=https://…")),
                    },
                };
                if outcome.is_ok() && matches!(verb.as_str(), "GIS_FORM_DRAFT" | "GIS_FORM_CHECK" | "GIS_FORM_SAVE") {
                    crate::panel::own_sources_changed();
                }
                answer(outcome, &verb);
            });
        }
        _ => {
            host.push_error(&format!("[Open Infra] {verb}: GIS_FORM_KINDS, GIS_FORM_FIND, GIS_FORM_DRAFT, GIS_FORM_PAGE, GIS_FORM_CHECK, GIS_FORM_SAVE, GIS_FORM_FILE, GIS_FORM_LIST"));
            crate::bridge::reply(false, &verb);
        }
    }
}
