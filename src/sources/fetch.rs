use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{self, AtomicBool};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value as Json};

use crate::datum::Datum;
use crate::gis::crs::{self, Accuracy, Placement, Transformer};
use crate::gis::secret::Secret;
use crate::gis::{downloads, globe, http, vector};
use crate::lang::{tr, tr_format};
use crate::sources::form::{self, AxisOrder, Filter, Form, KeyIn, Layer, Op};
use crate::sources::{columns, heights, image, meaning, near, own_file, people, store, techniques};
use crate::things::kinds::Shape;

const DEEPEST: u32 = 12;
const CUTS_OF_AN_ANSWER_WITH_ROOM_TO_SPARE: u32 = 2;
const UNDER_A_USED_NUMBER: char = '\u{1d}';
const WITHOUT_ITS_NUMBER: char = '\u{1c}';
const ATTEMPTS: u32 = 3;
const LONGEST_ADDRESS: usize = 2000;
const LONGEST_SILENCE_WORTH_REPEATING: Duration = Duration::from_secs(15);
const PAGE: u64 = 10_000;
const PROBES: usize = 2;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Area {
    pub crs: String,
    pub bbox: [f64; 4],
}

impl Area {
    pub fn given(text: &str, here: Option<&Area>) -> Result<Area, String> {
        let wrong = || format!("AREA={text}: {} AREA=4.88,52.36,4.91,52.38,EPSG:4326 ({})", tr("vier getallen met komma's, zonder spaties, en het stelsel waarin ze staan, zoals", "four numbers with commas, without spaces, and the system they are in, such as"), tr("west, zuid, oost, noord", "west, south, east, north"));
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        let numbers: Vec<f64> = parts.iter().take(4).map(|p| p.parse::<f64>()).collect::<Result<_, _>>().map_err(|_| wrong())?;
        let [x0, y0, x1, y1] = numbers[..] else { return Err(wrong()) };
        let sorted = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        let within = |crs: &str| match sorted {
            [w, s, e, n] if x0 > x1 && e - w > 180.0 && crs::is_geographic(crs) => globe::unrolled([e, s, w, n]),
            sorted => sorted,
        };
        if let Some(code) = parts.get(4).map(|code| code.to_ascii_uppercase()) {
            return Ok(Area { bbox: within(&code), crs: code });
        }
        let crs = here.map(|h| h.crs.clone()).ok_or_else(|| format!("{}: {}", wrong(), tr("geef het stelsel: de tekening heeft geen locatie", "give the CRS: the drawing has no location")))?;
        let looks_like_degrees = sorted[0] >= -180.0 && sorted[2] <= 180.0 && sorted[1] >= -90.0 && sorted[3] <= 90.0;
        if looks_like_degrees && !crs::is_geographic(&crs) {
            return Err(format!("AREA={text}: {} {crs}. {} AREA={text},EPSG:4326 {} AREA={text},{crs}", tr("deze getallen lijken lengte en breedte, maar zonder code gelden ze in het stelsel van de tekening,", "these numbers look like longitude and latitude, but without a code they are read in the drawing's system,"),
                tr("Zijn het graden, geef dan", "If they are degrees, give"), tr("en anders", "and otherwise")));
        }
        Ok(Area { bbox: within(&crs), crs })
    }

    pub fn lonlat(&self) -> Option<[f64; 4]> {
        if crs::normalize(&self.crs) == "EPSG:4326" {
            return Some(self.bbox);
        }
        globe::lonlat(self.bbox, &Transformer::new(&self.crs, "EPSG:4326").ok()?).ok()
    }

    pub fn within(&self, to: &str) -> Result<[f64; 4], String> {
        if crs::normalize(&self.crs) == crs::normalize(to) {
            return Ok(self.bbox);
        }
        crate::gis::site::envelope(self.bbox, &Transformer::new(&self.crs, to)?)
    }

    fn around(areas: &[Area]) -> Result<Area, String> {
        let crs = areas.first().map(|a| a.crs.clone()).unwrap_or_default();
        let mut bbox = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for area in areas {
            let [w, s, e, n] = area.within(&crs)?;
            bbox = [bbox[0].min(w), bbox[1].min(s), bbox[2].max(e), bbox[3].max(n)];
        }
        Ok(Area { crs, bbox })
    }

    fn grown(&self, metres: f64) -> Area {
        let Some(metres_per_unit) = crs::metres_per_unit(&self.crs) else { return self.clone() };
        let [w, s, e, n] = self.bbox;
        let up = metres / metres_per_unit;
        let across = if crs::is_geographic(&self.crs) { up / ((s + n) / 2.0).to_radians().cos().max(0.01) } else { up };
        Area { crs: self.crs.clone(), bbox: [w - across, s - up, e + across, n + up] }
    }
}

#[derive(Default)]
pub struct Together {
    layers: Vec<String>,
    answers: RefCell<BTreeMap<String, Result<Rc<Json>, Fault>>>,
    kept: Option<Kept>,
}

#[derive(Default)]
struct Kept {
    answers: RefCell<BTreeMap<String, http::Fetched>>,
    files: RefCell<BTreeSet<String>>,
}

const LARGEST_KEPT_ANSWER: usize = 4 << 20;
pub(super) const MUCH: u64 = 100_000_000;
const WORTH_TELLING: u64 = 1_000_000;

impl Together {
    pub fn of<'l>(layers: impl IntoIterator<Item = &'l String>) -> Together {
        Together { layers: layers.into_iter().cloned().collect(), ..Together::default() }
    }

    pub fn asking_once<'l>(layers: impl IntoIterator<Item = &'l String>) -> Together {
        Together { kept: Some(Kept::default()), ..Together::of(layers) }
    }
}

pub struct Request<'a> {
    pub form: &'a Form,
    pub layer: &'a str,
    pub together: &'a Together,
    pub area: Area,
    pub key: Option<&'a str>,
    pub most: Option<u64>,
    pub large: bool,
    pub cancelled: &'a dyn Fn() -> bool,
    pub progress: &'a dyn Fn(String),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum Short {
    Fewer { expected: u64, received: u64 },
    More { expected: u64, received: u64 },
    Capped { received: u64 },
    Repeated { received: u64 },
    NeverSent,
    Failed { error: Fault },
    Cancelled,
    Limit { most: u64 },
    Conflict { id: String },
    Without { file: String, error: Fault },
}

impl Short {
    fn told(self, server: &Server) -> Short {
        match self {
            Short::Without { file, error } => Short::Without { file: server.clean(&file), error: server.told(error) },
            other => other,
        }
    }

    pub fn says(&self) -> String {
        let fill = |text: &str, values: &[(&str, String)]| values.iter().fold(text.to_owned(), |t, (k, v)| t.replace(k, v));
        match self {
            Short::Fewer { expected, received } => fill(tr("De server telde {e} objecten; er kwamen er {r}.", "The server counted {e} objects; {r} arrived."), &[("{e}", expected.to_string()), ("{r}", received.to_string())]),
            Short::More { expected, received } => fill(tr("Er kwamen {r} objecten, maar de server telde er {e}.", "{r} objects arrived, but the server counted {e}."), &[("{e}", expected.to_string()), ("{r}", received.to_string())]),
            Short::Capped { received } => fill(tr("De server stopte na {r} objecten zonder te zeggen hoeveel er zijn.", "The server stopped after {r} objects without saying how many there are."), &[("{r}", received.to_string())]),
            Short::Repeated { received } => fill(tr("De server stuurde na {r} objecten dezelfde pagina opnieuw; hij negeert waar een pagina begint.", "The server sent the same page again after {r} objects; it ignores where a page starts."), &[("{r}", received.to_string())]),
            Short::NeverSent => tr("De server telt meer objecten dan hij stuurt, ook voor kleine stukken van het gebied. Wat hij niet stuurt, ontbreekt.", "The server counts more objects than it sends, also for small parts of the area. What it does not send is missing.").to_owned(),
            Short::Failed { error: Fault::Axes(says) } => says.clone(),
            Short::Failed { error } => format!("{} {error}", tr("Een verzoek mislukte:", "A request failed:")),
            Short::Cancelled => tr("Afgebroken.", "Cancelled.").to_owned(),
            Short::Limit { most } => fill(tr("Gestopt bij de grens van {m} objecten.", "Stopped at the limit of {m} objects."), &[("{m}", most.to_string())]),
            Short::Conflict { id } => fill(tr("Object {i} kwam twee keer met verschillende inhoud; het eerste is gehouden.", "Object {i} came twice with different content; the first is kept."), &[("{i}", id.clone())]),
            Short::Without { file, error } => format!("{file} {} {error}", tr("is niet gelezen; wat daarin staat ontbreekt.", "was not read; what it holds is missing.")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "note", rename_all = "kebab-case")]
pub enum Note {
    Split { boxes: usize },
    Duplicates { dropped: usize },
    Joined { parts: usize },
    TakenAsOne { dropped: usize },
    SamePlace { objects: usize },
    Outside { dropped: usize },
    FilteredHere { field: String, dropped: usize },
    FilteredThere { fields: Vec<String> },
    EmptyFiltered { field: String, count: Option<u64> },
    Unchecked { field: String },
    AreaApproximate { from: String, to: String },
    PageFailed { error: Fault },
    Copy { from: String, at: String, size: u64, fresh: bool },
    UpdatedUnread { error: Fault },
    PassingIds { example: String },
    NothingHere { covers: Option<[f64; 4]>, beside: usize, filtered: usize, left_out: Vec<LeftOut>, more: bool },
    EnclosingAreaUnseen,
    ReadParts { release: Option<String>, bytes: u64 },
    WithoutPosition {
        rows: u64,
        called: Vec<String>,
        #[serde(skip)]
        identifiers: BTreeSet<String>,
        #[serde(skip)]
        nameless: u64,
    },
    TwoShapes { objects: Vec<String> },
    ToldTwice { objects: Vec<ToldTwice> },
    NotListed { files: Vec<String> },
    HeightsDisagree { form: String, file: String },
    FiledInOneSquare { looked_metres: f64, absent: Vec<String>, too_many: bool, older: Vec<String> },
    CodePageAssumed { says: String },
    PersonalDescriptions { objects: usize },
    Interiors { objects: usize, called: Vec<String> },
    EarlierCompanion { says: String },
    SheetOrder { says: String },
    Scene { says: String },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ToldTwice {
    pub number: String,
    pub taken_from: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LeftOut {
    pub filter: Filter,
    pub objects: usize,
    pub empty: usize,
    pub values: Vec<(String, usize)>,
}

pub(crate) fn most_frequent(counts: impl IntoIterator<Item = (String, usize)>, most: usize) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = counts.into_iter().collect();
    counts.sort_by(|(a, m), (b, n)| n.cmp(m).then_with(|| a.cmp(b)));
    counts.truncate(most);
    counts
}

#[derive(Default)]
pub struct FilterCount {
    objects: usize,
    empty: usize,
    values: HashMap<String, usize>,
}

impl FilterCount {
    pub(crate) fn keep_before_limit(server: &Server, filters: &[&Filter], counts: &mut [Self], feature: &mut Json) -> bool {
        if filters.is_empty() {
            return true;
        }
        server.without_key_in_addresses(&mut feature["properties"]);
        filters.iter().zip(counts).all(|(filter, count)| count.keep(filter, feature))
    }

    fn keep(&mut self, filter: &Filter, feature: &Json) -> bool {
        let Some(raw) = feature["properties"].get(&filter.field).filter(|raw| !passes(filter, raw)) else { return true };
        self.objects += 1;
        if raw.is_null() {
            self.empty += 1;
        } else if filter.op != Op::Null {
            *self.values.entry(people::quoted(meaning::text(raw).unwrap_or_else(|| raw.to_string()))).or_default() += 1;
        }
        false
    }

    fn apply(mut self, filter: &Filter, features: &mut Vec<Json>) -> LeftOut {
        features.retain(|feature| self.keep(filter, feature));
        LeftOut { filter: filter.clone(), objects: self.objects, empty: self.empty, values: most_frequent(self.values, 3) }
    }
}

impl LeftOut {
    fn by(filter: &Filter, features: &mut Vec<Json>) -> Self {
        FilterCount::default().apply(filter, features)
    }

    fn says(&self) -> String {
        let field = &self.filter.field;
        if self.filter.op == Op::Null {
            return format!("{} {} «{field}»", self.objects, tr("met een waarde in", "with a value in"));
        }
        let named = self.values.iter().map(|(value, objects)| format!("{objects} {} {field} = {value}", tr("met", "with")));
        let empty = (self.empty > 0).then(|| format!("{} {} «{field}»", self.empty, tr("zonder waarde in", "without a value in")));
        let others = self.objects - self.empty - self.values.iter().map(|(_, objects)| objects).sum::<usize>();
        let others = (others > 0).then(|| format!("{others} {} «{field}»", tr("met iets anders in", "with something else in")));
        named.chain(empty).chain(others).collect::<Vec<_>>().join(", ")
    }
}

fn left_out_at_the_supplier(request: &Request) -> Option<(Vec<LeftOut>, bool)> {
    const LOOKED_AT: u64 = 1000;
    let mut form = request.form.clone();
    form.filter.clear();
    form.layers.iter_mut().filter(|layer| layer.name == request.layer).for_each(|layer| layer.filter.clear());
    let mut there = fetch_with_people(Request { form: &form, area: request.area.clone(), most: Some(LOOKED_AT), ..*request }).ok()?;
    let filters = request.form.filter.iter().chain(request.form.layer(request.layer).into_iter().flat_map(|layer| &layer.filter));
    let left_out: Vec<LeftOut> = filters.map(|filter| LeftOut::by(filter, &mut there.features)).filter(|out| out.objects > 0).collect();
    there.features.is_empty().then_some((left_out, !there.complete))
}

impl Delivery {
    pub fn scene_warning(&self) -> Option<String> {
        self.notes.iter().find_map(|note| if let Note::Scene { says } = note { Some(says.clone()) } else { None })
    }

    pub fn nothing_here(&self) -> Option<String> {
        let (covers, beside, left_out, more) = self.notes.iter().find_map(|note| match note {
            Note::NothingHere { covers, beside, left_out, more, .. } => Some((covers, *beside, left_out, *more)),
            _ => None,
        })?;
        let outside = covers.map(|[w, s, e, n]| format!("{} {w:.4}, {s:.4}, {e:.4}, {n:.4} ({}).",
            tr("Het gebied ligt buiten de bron. Die beslaat", "The area lies outside the source, which covers"), tr("west, zuid, oost, noord in graden", "west, south, east, north in degrees")));
        let filtered: usize = left_out.iter().map(|out| out.objects).sum();
        let dropped = (filtered > 0).then(|| format!("{} {}{}{}: {}.",
            tr("Na het filter van het formulier blijft niets over. De leverancier heeft in dit gebied", "Nothing is left after the form's filter. In this area the supplier has"),
            if more { tr("minstens ", "at least ") } else { "" }, filtered,
            if filtered == 1 { tr(" object", " object") } else { tr(" objecten", " objects") },
            left_out.iter().map(LeftOut::says).collect::<Vec<_>>().join(", ")));
        let sent = (beside > 0).then(|| format!("{beside} {}", tr("objecten stuurde de leverancier mee van buiten het gebied.", "objects the supplier sent along lie outside the area.")));
        let unseen = self.notes.iter().any(|note| matches!(note, Note::EnclosingAreaUnseen)).then(|| tr("Niets gevonden. Dat bewijst niet dat het er niet is: een vlak dat het hele gebied omvat, zoals een groot meer, meldt deze server niet.", "Nothing found. That does not prove it is not there: this server does not report an area that encloses the whole site, such as a large lake.").to_owned());
        let why: Vec<String> = outside.into_iter().chain(dropped).chain(sent).chain(unseen).chain(self.scene_warning()).collect();
        Some(if why.is_empty() { tr("De leverancier heeft in dit gebied geen objecten die het formulier vraagt.", "The supplier has no objects in this area that the form asks for.").to_owned() } else { why.join(" ") })
    }

    pub fn shows_only(&self) -> Option<String> {
        let there: Vec<&String> = self.notes.iter().filter_map(|note| if let Note::FilteredThere { fields } = note { Some(fields) } else { None }).flatten().collect();
        let kept: Vec<String> = self.asked.filter.iter().filter(|filter| there.contains(&&filter.field)).map(Filter::says).collect();
        (!kept.is_empty()).then(|| format!("{} {}.", tr("Deze bron toont alleen:", "This source shows only:"), kept.join("; ")))
    }

    pub fn identifiers_without_position(&self) -> impl Iterator<Item = &String> {
        self.notes.iter().filter_map(|note| if let Note::WithoutPosition { identifiers, .. } = note { Some(identifiers) } else { None }).flatten()
    }

    pub fn has_nameless_rows_without_position(&self) -> bool {
        self.notes.iter().any(|note| matches!(note, Note::WithoutPosition { nameless, .. } if *nameless > 0))
    }

    pub fn without_position(&self) -> Option<String> {
        let (mut all, mut named) = (0, Vec::new());
        for note in &self.notes {
            if let Note::WithoutPosition { rows, called, .. } = note {
                all += rows;
                named.extend(called.iter().cloned());
            }
        }
        let which = if named.is_empty() { String::new() } else { format!(" ({})", meaning::some_of(&named, all as usize)) };
        match all {
            0 => None,
            1 => Some(format!("{}{which}: {}", tr("1 rij van de leverancier is weggelaten", "1 row of the supplier was left out"), tr("de positie ontbreekt, of is een soort vorm die niet gelezen kan worden.", "its position is missing, or a kind of shape that cannot be read."))),
            rows => Some(format!("{rows} {}{which}: {}", tr("rijen van de leverancier zijn weggelaten", "rows of the supplier were left out"), tr("de positie ontbreekt, of is een soort vorm die niet gelezen kan worden.", "their position is missing, or a kind of shape that cannot be read."))),
        }
    }

    pub fn rows_left_out(&self) -> LeftOutRows {
        let mut left = LeftOutRows { outside: self.outside.clone(), ..LeftOutRows::default() };
        for note in &self.notes {
            if let Note::WithoutPosition { rows, called, .. } = note {
                left.without_position += rows;
                left.without_position_called.extend(called.iter().cloned());
            }
        }
        left
    }

    pub fn interiors(&self) -> Option<String> {
        let (mut objects, mut names) = (0, Vec::new());
        for note in &self.notes {
            if let Note::Interiors { objects: count, called } = note {
                objects += count;
                names.extend(called.iter().take(meaning::NAMED_AT_MOST - names.len()).cloned());
            }
        }
        (objects > 0).then(|| {
            let named = meaning::some_of(&names, objects);
            crate::lang::tr_format!("De gebouwvorm laat kamers en meubels weg ({objects} in totaal, waaronder {named}).", "Building geometry excludes rooms and furniture ({objects} in total, including {named}).")
        })
    }

    pub fn two_shapes(&self) -> Option<String> {
        const NAMED: usize = 3;
        self.notes.iter().find_map(|note| match note {
            Note::TwoShapes { objects } => Some(format!("{} {}{}",
                tr("Hetzelfde nummer met een andere vorm in twee bestanden, beide vormen getekend:", "The same number with a different shape in two files, both shapes drawn:"),
                objects.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", "),
                objects.len().checked_sub(NAMED).filter(|more| *more > 0).map_or(String::new(), |more| format!(" (+{more})")))),
            _ => None,
        })
    }

    pub fn told_twice(&self) -> Option<String> {
        let objects = self.notes.iter().find_map(|note| if let Note::ToldTwice { objects } = note { Some(objects) } else { None })?;
        let named: Vec<String> = objects.iter().map(|told| format!("{} ({})", told.number, told.taken_from)).collect();
        Some(format!("{} {}.",
            tr("De leverancier levert hetzelfde object in twee bestanden, niet precies gelijk. Geplaatst is dat uit het bestand dat op naam het eerst komt:", "The supplier delivers the same object in two files, not quite alike. Placed is the one from the file that comes first by name:"),
            meaning::some_of(&named, named.len())))
    }

    pub fn heights_disagree(&self) -> Option<String> {
        let (form, file) = self.notes.iter().find_map(|note| if let Note::HeightsDisagree { form, file } = note { Some((form, file)) } else { None })?;
        let called = |code: &str| {
            let name = crs::known(code).map_or_else(|| code.to_owned(), |known| format!("{} ({})", known.name, known.code));
            if crs::is_above_the_ellipsoid(code) { format!("{name}, {}", tr("boven de ellipsoïde", "above the ellipsoid")) } else { name }
        };
        Some(tr_format!(
            "Volgens het formulier staan de hoogten in {}, volgens het bestand in {}. Een van de twee klopt niet. De hoogten zijn niet omgerekend en staan in de tekening zoals het formulier ze noemt.",
            "The form says the heights are in {}, the file says {}. One of the two is wrong. The heights were not converted and stand in the drawing as the form names them.",
            called(form), called(file)
        ))
    }

    pub fn not_listed(&self) -> Option<String> {
        let files = self.notes.iter().find_map(|note| if let Note::NotListed { files } = note { Some(files) } else { None })?;
        Some(format!("{} {}.",
            tr("Een deel van dit gebied ligt in een vierkant dat niet in de index van de leverancier staat; wat daar staat, ontbreekt:", "Part of this area lies in a square that the supplier's index does not list; what stands there is missing:"),
            meaning::some_of(files, files.len())))
    }

    pub fn filed_in_one_square(&self) -> Option<String> {
        const NAMED: usize = 3;
        let (looked_metres, absent, too_many, older) = self.notes.iter().find_map(|note| match note {
            Note::FiledInOneSquare { looked_metres, absent, too_many, older } => Some((looked_metres.round(), absent, *too_many, older)),
            _ => None,
        })?;
        let mut answer = if too_many {
            tr("De leverancier zet elk object in één vierkant. Voor de vierkanten ernaast is dit gebied te groot; aan de rand kunnen objecten ontbreken die daar staan.", "The supplier files each object in one square. This area is too large to read the squares beside it as well; at the edge, objects filed there can be missing.").to_owned()
        } else {
            let looked = tr_format!("De leverancier zet elk object in één vierkant. De vierkanten tot {looked_metres} m om het gebied zijn meegelezen; een object dat vanuit een vierkant verderop tot hier reikt, kan ontbreken.", "The supplier files each object in one square. The squares up to {looked_metres} m around the area were read too; an object that reaches here from a square further away can be missing.");
            let named = absent.iter().take(NAMED).cloned().collect::<Vec<_>>().join(", ");
            let more = absent.len().checked_sub(NAMED).filter(|more| *more > 0).map_or(String::new(), |more| format!(" (+{more})"));
            if absent.is_empty() { looked } else { format!("{looked} {} {named}{more}.", tr("Hier ernaast heeft de leverancier geen bestand:", "Beside the area the supplier has no file:")) }
        };
        if !older.is_empty() {
            let count = if older.len() > meaning::NAMED_AT_MOST { format!("{} · ", older.len()) } else { String::new() };
            let names = older.iter().take(meaning::NAMED_AT_MOST).cloned().collect::<Vec<_>>().join(", ");
            answer.push_str(&format!("\n{} {count}{names}.", tr("Niet gelezen, oudere uitgave:", "Not read, older edition:")));
        }
        Some(answer)
    }

    pub fn sheet_order(&self) -> Option<&str> {
        self.notes.iter().find_map(|note| match note {
            Note::SheetOrder { says } => Some(says.as_str()),
            _ => None,
        })
    }

    pub fn earlier_companion(&self) -> Option<String> {
        self.notes.iter().find_map(|note| match note {
            Note::EarlierCompanion { says } => Some(says.clone()),
            _ => None,
        })
    }

    pub fn personal_descriptions(&self) -> Option<String> {
        let objects = self.notes.iter().find_map(|note| if let Note::PersonalDescriptions { objects } = note { Some(objects) } else { None })?;
        Some(tr_format!(
            "Dit formulier leest de kolom «description». Bij {objects} van de objecten in het bestand staan daarin gegevens van een eigenaar of contactpersoon. Die tekst is achtergehouden; wat het formulier eruit haalt, blijft leeg.",
            "This form reads the column «description». For {objects} of the objects in the file it holds owner or contact details. That text was withheld; what the form takes from it stays empty."
        ))
    }

    pub fn code_page_assumed(&self) -> Option<String> {
        self.notes.iter().find_map(|note| match note {
            Note::CodePageAssumed { says } => Some(says.clone()),
            _ => None,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Asked {
    pub area: Area,
    pub crs: String,
    pub boxes: Vec<[f64; 4]>,
    pub filter: Vec<Filter>,
    pub urls: Vec<String>,
    pub requests: usize,
}

#[derive(Debug, Serialize)]
pub struct Delivery {
    pub id: String,
    pub form: String,
    pub layer: String,
    pub crs: String,
    pub stored: Option<String>,
    pub asked: Asked,
    pub at: String,
    pub updated: Option<String>,
    pub features: Vec<Json>,
    pub count: Option<u64>,
    pub complete: bool,
    pub short: Vec<Short>,
    pub notes: Vec<Note>,
    #[serde(skip)]
    pub outside: Option<OutsideRows>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeftOutRows {
    without_position: u64,
    without_position_called: Vec<String>,
    outside: Option<OutsideRows>,
}

impl LeftOutRows {
    pub fn of_every_area(self, other: LeftOutRows) -> LeftOutRows {
        let outside = self.outside.as_ref().zip(other.outside.as_ref()).map(|(one, another)| one.outside_both(another));
        let fullest = if other.without_position > self.without_position { other } else { self };
        LeftOutRows { outside, ..fullest }
    }

    pub fn without(mut self, recognised: &HashSet<String>) -> LeftOutRows {
        if let Some(outside) = &mut self.outside {
            outside.recognised += recognised.len() as u64;
            for file in outside.files.values_mut() {
                file.called.retain(|_, called| !recognised.contains(called));
            }
        }
        self
    }

    pub fn in_short(&self) -> Option<String> {
        let said = self.naming(meaning::some_of);
        (!said.is_empty()).then(|| format!("{}: {}.", tr("Niet in de tekening", "Not in the drawing"), said.join(", ")))
    }

    pub fn in_full(&self) -> Vec<String> {
        self.naming(meaning::listed_of).into_iter().map(|said| format!("{}: {said}.", tr("Niet in de tekening", "Not in the drawing"))).collect()
    }

    fn naming(&self, named: fn(&[String], usize) -> String) -> Vec<String> {
        let counted = |rows: u64, called: &[String], one: &str, more: &str| (rows > 0).then(|| {
            let which = if called.is_empty() { String::new() } else { format!(" ({})", named(called, rows as usize)) };
            format!("{rows} {}{which}", if rows == 1 { one } else { more })
        });
        let (outside, outside_called) = self.outside.as_ref().map(|outside| (outside.count(), outside.called())).unwrap_or_default();
        [
            counted(self.without_position, &self.without_position_called, tr("rij zonder bruikbare coördinaten", "row without usable coordinates"), tr("rijen zonder bruikbare coördinaten", "rows without usable coordinates")),
            counted(outside, &outside_called, tr("rij buiten het projectgebied", "row outside the project area"), tr("rijen buiten het projectgebied", "rows outside the project area")),
        ].into_iter().flatten().collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutsideRows {
    files: BTreeMap<String, RowsOfAFile>,
    beside: u64,
    recognised: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowsOfAFile {
    at: BTreeSet<usize>,
    called: BTreeMap<usize, String>,
}

impl RowsOfAFile {
    pub fn see(&mut self, at: usize, called: impl FnOnce() -> Option<String>) {
        self.at.insert(at);
        if self.called.len() < meaning::LISTED_AT_MOST {
            self.called.extend(called().map(|called| (at, called)));
        }
    }

    pub fn of(self, file: String) -> OutsideRows {
        OutsideRows { files: BTreeMap::from([(file, self)]), ..OutsideRows::default() }
    }
}

impl OutsideRows {
    pub fn and(mut self, more: OutsideRows) -> OutsideRows {
        self.files.extend(more.files);
        self.beside += more.beside;
        self
    }

    fn outside_both(&self, other: &OutsideRows) -> OutsideRows {
        let files = self.files.iter().filter_map(|(file, one)| {
            let another = other.files.get(file)?;
            let at: BTreeSet<usize> = one.at.intersection(&another.at).copied().collect();
            let called = one.called.iter().chain(&another.called).filter(|(row, _)| at.contains(row)).map(|(row, called)| (*row, called.clone())).collect();
            Some((file.clone(), RowsOfAFile { at, called }))
        }).collect();
        OutsideRows { files, ..OutsideRows::default() }
    }

    fn count(&self) -> u64 {
        (self.files.values().map(|file| file.at.len() as u64).sum::<u64>() + self.beside).saturating_sub(self.recognised)
    }

    fn called(&self) -> Vec<String> {
        self.files.values().flat_map(|file| file.called.values().cloned()).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Field {
    pub name: String,
    pub alias: Option<String>,
    pub description: Option<String>,
    pub number: bool,
    pub values: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub date: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub rows: Vec<(Map<String, Json>, Option<u64>)>,
    pub whole: bool,
}

impl Field {
    pub fn heading(&self) -> &str {
        self.name.strip_suffix(WORD_OF_THE_CODE).unwrap_or(&self.name)
    }
}

pub const WORD_OF_THE_CODE: &str = "@name";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Offered {
    #[serde(skip)]
    pub city: Option<super::city::Measurements>,
    pub name: String,
    pub title: String,
    pub description: String,
    pub crs: Vec<String>,
    pub storage: Option<String>,
    pub extent: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objects_in: Option<[f64; 4]>,
    #[serde(skip)]
    pub sheet: Option<[f64; 4]>,
    #[serde(skip)]
    pub pixels: Option<crate::sources::techniques::geotiff::Pixels>,
    #[serde(skip)]
    pub cell: Option<f64>,
    pub fields: Vec<Field>,
    pub identifier: Option<String>,
    pub count: Option<u64>,
    pub size: Option<u64>,
    pub said: String,
}

impl Delivery {
    pub fn waits_for_a_yes(&self) -> Option<String> {
        self.notes.iter().find_map(|note| match note {
            Note::UpdatedUnread { error: Fault::Asks(says) } => Some(format!("{} {says}", tr("De dag van de laatste wijziging ontbreekt.", "The day of the last change is missing."))),
            _ => None,
        })
    }

    pub fn served(&self) -> crs::Served<'_> {
        crs::Served { crs: &self.crs, stored: self.stored.as_deref() }
    }
}

impl Offered {
    fn told(mut self, server: &Server) -> Offered {
        for text in [&mut self.title, &mut self.description, &mut self.said].into_iter().chain(self.fields.iter_mut().filter_map(|f| f.description.as_mut())) {
            *text = server.clean(text);
        }
        self
    }
}

impl Part {
    fn told(self, server: &Server) -> Part {
        match self.end {
            End::Failed(fault) => Part { end: End::Failed(server.told(fault)), ..self },
            _ => self,
        }
    }
}

pub fn said(json: &Json) -> String {
    fn gather(json: &Json, out: &mut Vec<String>) {
        match json {
            Json::String(s) if !s.trim().is_empty() => out.push(s.trim().to_owned()),
            Json::Array(items) => items.iter().for_each(|i| gather(i, out)),
            Json::Object(map) => map.values().for_each(|v| gather(v, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    gather(json, &mut out);
    out.join("\n")
}

pub struct Answer<'a> {
    pub json: &'a Json,
    pub text: &'a str,
}

#[derive(Clone, Debug, Default)]
pub struct OwnerSays {
    pub item: Option<Json>,
    pub portal: Option<Json>,
    pub words: Vec<String>,
    pub names: Vec<String>,
    pub documents: Vec<String>,
}

pub trait Technique: Sync {
    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault>;
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)>;
    fn offer(&self, server: &Server, here: Option<&Area>) -> Result<Vec<Offered>, Fault>;
    fn describe(&self, server: &Server) -> Result<Offered, Fault>;
    fn fields(&self, server: &Server) -> Result<Vec<Field>, Fault> {
        self.describe(server).map(|offered| offered.fields)
    }
    fn count(&self, _server: &Server) -> Option<Result<Counted, Fault>> {
        None
    }
    fn answers_about_a_whole_layer(&self) -> bool {
        true
    }
    fn key(&self) -> Option<form::Key> {
        None
    }
    fn own_ids_last(&self) -> bool {
        true
    }
    fn capabilities(&self) -> Option<&'static str> {
        None
    }
    fn formats(&self) -> &'static [&'static str] {
        &[]
    }
    fn request_crs(&self, _offered: &Offered, _here: &Area) -> Option<String> {
        None
    }
    fn answered(&self, _server: &Server, _address: &str) -> Result<Option<form::AnswerParts>, Fault> {
        Ok(None)
    }
    fn owner_says(&self, _form: &Form, _caller: &http::Caller) -> OwnerSays {
        OwnerSays::default()
    }
    fn grids(&self) -> Option<&dyn crate::sources::heights::Grids> {
        None
    }
    fn pictures(&self) -> Option<&dyn crate::sources::image::Pictures> {
        None
    }
}

pub trait Session {
    fn crs(&self) -> &str;
    fn area_crs(&self) -> &str {
        self.crs()
    }
    fn stored(&self) -> Option<&str> {
        None
    }
    fn north_first(&self) -> bool;
    fn filtered_there(&self) -> Vec<&Filter> {
        Vec::new()
    }
    fn count_where(&self, _bbox: [f64; 4], _filters: &[&Filter]) -> Option<u64> {
        None
    }
    fn tally(&self, _fields: &[&str], _filters: &[&Filter], _most: u64) -> Option<Result<Tally, Fault>> {
        None
    }
    fn divisible(&self) -> bool {
        true
    }
    fn misses_enclosing_areas(&self) -> bool {
        false
    }
    fn empty_is_an_omission(&self) -> bool {
        true
    }
    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part;
    fn has_the_whole_layer(&self) -> bool {
        false
    }
    fn fetch_where(&mut self, bbox: [f64; 4], room: u64, _filters: &[&Filter]) -> Part {
        self.fetch(bbox, room)
    }
    fn notes(&self) -> Vec<Note> {
        Vec::new()
    }
    fn take_filter_counts(&mut self) -> Vec<FilterCount> {
        Vec::new()
    }
    fn left_out(&self) -> Vec<Short> {
        Vec::new()
    }
    fn outside(&self) -> Option<OutsideRows> {
        None
    }
    fn updated(&self) -> Option<String> {
        None
    }
}

pub fn date(value: &Json) -> Option<String> {
    let day = match value {
        Json::Number(n) => {
            let n = n.as_i64()?;
            let ms = if n.abs() > 100_000_000_000 { n } else { n * 1000 };
            chrono::DateTime::from_timestamp_millis(ms)?.date_naive()
        }
        Json::String(s) => chrono::NaiveDate::parse_from_str(s.trim().get(..10)?, "%Y-%m-%d").ok()?,
        _ => return None,
    };
    Some(day.format("%Y-%m-%d").to_string())
}

fn updated_by_form(server: &Server, updated: &form::Updated) -> Result<String, Fault> {
    let page = server.json(&updated.at)?;
    let value = updated.path.split('.').try_fold(&page, |at, step| match step.parse::<usize>() {
        Ok(i) => at.get(i),
        Err(_) => at.get(step),
    });
    value.and_then(date).ok_or_else(|| format!("{} · {}", updated.path, tr("geen datum op deze plaats", "no date at this place")).into())
}

#[derive(Debug, Default)]
pub struct Part {
    pub features: Vec<Json>,
    pub matched: Option<u64>,
    pub end: End,
}

#[derive(Debug, Default, PartialEq)]
pub enum End {
    #[default]
    All,
    Capped,
    Repeated,
    Failed(Fault),
    Cancelled,
}

impl End {
    fn answered(&self) -> bool {
        matches!(self, End::All | End::Capped | End::Repeated)
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, End::Failed(fault) if fault.is_refusal())
    }
}

pub fn may_be_cut_off(returned: u64, asked: u64) -> bool {
    returned > 0 && (returned >= asked || returned.is_multiple_of(100))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    Cancelled,
    Keyless(String),
    Locked(String),
    Refused(String),
    Withheld(String),
    Asks(String),
    Page(String),
    Answered { status: u16, says: String, wait: Option<u64> },
    Unreachable(String),
    Axes(String),
    Renewed(String),
    OnlyWhole(String),
    Failed(String),
    Large { source: String, bytes: u64 },
    NoSystem { says: String, places: Vec<[f64; 2]> },
}

impl Fault {
    pub fn message(self) -> String {
        people::without_contacts(&self.with_contacts())
    }

    fn with_contacts(self) -> String {
        match self {
            Fault::Large { .. } => format!("{} {} LARGE=yes.", self.how_large().unwrap_or_default(), tr("Toch ophalen:", "To fetch it anyway:")),
            Fault::Cancelled => tr("Afgebroken.", "Cancelled.").to_owned(),
            Fault::Locked(says) => format!("{} {says}", tr("De leverancier laat je niet binnen: de sleutel ontbreekt of klopt niet.", "The supplier does not let you in: the key is missing or wrong.")).trim_end().to_owned(),
            Fault::Answered { says, .. } | Fault::Refused(says) | Fault::Keyless(says) | Fault::Withheld(says) | Fault::Asks(says) | Fault::Page(says) | Fault::Unreachable(says) | Fault::Axes(says) | Fault::Renewed(says) | Fault::OnlyWhole(says) | Fault::Failed(says) | Fault::NoSystem { says, .. } => says,
        }
    }

    pub fn says(&self) -> String {
        self.clone().message()
    }

    pub fn come_back(&self) -> Option<Duration> {
        if let Fault::Answered { wait, .. } = self { wait.map(Duration::from_secs) } else { None }
    }

    pub fn how_large(&self) -> Option<String> {
        let Fault::Large { source, bytes } = self else { return None };
        Some(format!("{source}: {} {}. {}", megabytes(*bytes), tr("op te halen", "to fetch"), tr("Dat is veel.", "That is a lot.")))
    }

    pub fn is_refusal(&self) -> bool {
        matches!(self, Fault::Refused(_) | Fault::Answered { status: 400 | 413 | 414 | 422 | 431, .. })
    }

    pub(crate) fn ends_the_asking(&self) -> bool {
        matches!(self, Fault::Locked(_) | Fault::Keyless(_) | Fault::Withheld(_) | Fault::Asks(_) | Fault::Page(_) | Fault::Answered { status: 401 | 403 | 407 | 429, .. })
    }

    pub fn told(self, change: impl FnOnce(&str) -> String) -> Fault {
        match self {
            Fault::Cancelled | Fault::Keyless(_) | Fault::Large { .. } => self,
            Fault::Locked(says) => Fault::Locked(change(&says)),
            Fault::Answered { status, says, wait } => Fault::Answered { status, says: change(&says), wait },
            Fault::Withheld(says) => Fault::Withheld(change(&says)),
            Fault::Asks(says) => Fault::Asks(change(&says)),
            Fault::Page(says) => Fault::Page(change(&says)),
            Fault::Refused(says) => Fault::Refused(change(&says)),
            Fault::Unreachable(says) => Fault::Unreachable(change(&says)),
            Fault::Axes(says) => Fault::Axes(change(&says)),
            Fault::Renewed(says) => Fault::Renewed(change(&says)),
            Fault::OnlyWhole(says) => Fault::OnlyWhole(change(&says)),
            Fault::Failed(says) => Fault::Failed(change(&says)),
            Fault::NoSystem { says, places } => Fault::NoSystem { says: change(&says), places },
        }
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.says())
    }
}

impl Serialize for Fault {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&self.says())
    }
}

impl From<String> for Fault {
    fn from(says: String) -> Fault {
        Fault::Failed(says)
    }
}

impl From<&str> for Fault {
    fn from(says: &str) -> Fault {
        says.to_owned().into()
    }
}

impl From<Fault> for String {
    fn from(fault: Fault) -> String {
        fault.message()
    }
}

impl From<http::Error> for Fault {
    fn from(error: http::Error) -> Fault {
        match error.status {
            _ if error.withheld => Fault::Withheld(error.in_plain_words()),
            _ if error.asks => Fault::Asks(error.in_plain_words()),
            _ if error.firewall => Fault::Page(error.in_plain_words()),
            Some(_) if error.is_locked() => Fault::Locked(error.in_plain_words()),
            Some(status) => Fault::Answered { status, wait: error.retry_after, says: error.in_plain_words() },
            None if error.unanswered => Fault::Unreachable(error.in_plain_words()),
            None => Fault::Failed(error.in_plain_words()),
        }
    }
}

impl From<Fault> for End {
    fn from(fault: Fault) -> End {
        match fault {
            Fault::Cancelled => End::Cancelled,
            fault => End::Failed(fault),
        }
    }
}

const MISSES_THAT_ARE_SILENCE: usize = 2;

#[derive(Clone, Default)]
pub(crate) struct Heard(Arc<Mutex<Answers>>);

#[derive(Default)]
struct Answers {
    any: bool,
    misses: usize,
    first_miss: Option<Fault>,
}

impl Heard {
    fn answers(&self) -> MutexGuard<'_, Answers> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn silence(&self) -> Option<Fault> {
        let answers = self.answers();
        answers.first_miss.clone().filter(|_| !answers.any && answers.misses >= MISSES_THAT_ARE_SILENCE)
    }

    fn note<T>(&self, answer: &Result<T, Fault>) {
        let mut answers = self.answers();
        match answer {
            Err(Fault::Cancelled | Fault::Failed(_)) => {}
            Err(miss @ Fault::Unreachable(_)) => {
                answers.misses += 1;
                answers.first_miss.get_or_insert_with(|| miss.clone());
            }
            Ok(_) | Err(_) => answers.any = true,
        }
    }
}

#[derive(Default)]
struct PageSilence {
    misses: usize,
    blocked: Option<Fault>,
}

pub struct Server<'a> {
    pub form: &'a Form,
    pub layer: &'a Layer,
    pub area: Option<Area>,
    together: Option<&'a Together>,
    kept: Option<&'a Kept>,
    read_by_name: BTreeSet<String>,
    mapped: BTreeSet<String>,
    caller: http::Caller,
    cancelled: &'a dyn Fn() -> bool,
    progress: Option<&'a dyn Fn(String)>,
    asks_before_much: bool,
    gap: Duration,
    last: Cell<Option<Instant>>,
    requests: Cell<usize>,
    urls: RefCell<Vec<String>>,
    heard: RefCell<Option<Heard>>,
    silent_pages: RefCell<HashMap<String, PageSilence>>,
    pub(super) sheet_order: Cell<super::find::SheetOrder>,
}

pub fn caller(form: &Form, given: Option<&str>) -> http::Caller {
    near::show_where_it_reads(form);
    with_the_key(form, given).reading(own_file::of(form)).along(near::routes(form))
}

fn with_the_key(form: &Form, given: Option<&str>) -> http::Caller {
    let Some(asked) = &form.key else { return http::Caller::ANONYMOUS };
    let given = given.map(str::trim).filter(|k| !k.is_empty()).map(str::to_owned);
    http::Caller::with(given.or_else(|| store::key_for(form).released()).map(|value| http::Credential {
        name: asked.name.clone(),
        secret: Secret::new(&value),
        in_query: asked.place == KeyIn::Query,
        origins: form.named_origins(),
    }))
}

fn origin(url: &str) -> &str {
    let rest = url.find("://").map_or(0, |i| i + 3);
    &url[..url[rest..].find('/').map_or(url.len(), |i| rest + i)]
}

impl<'a> Server<'a> {
    pub fn new(form: &'a Form, layer: &'a Layer, key: Option<&'a str>, cancelled: &'a dyn Fn() -> bool) -> Server<'a> {
        Server::asking_through(caller(form, key), form, layer, cancelled)
    }

    fn asking_through(caller: http::Caller, form: &'a Form, layer: &'a Layer, cancelled: &'a dyn Fn() -> bool) -> Server<'a> {
        let meaning = form.meaning(&layer.name);
        let filtered = || form.filter.iter().chain(&layer.filter).map(|f| f.field.clone());
        Server {
            form,
            layer,
            area: None,
            together: None,
            kept: None,
            read_by_name: meaning.map(|m| m.fields_read()).into_iter().flatten().chain(filtered()).collect(),
            mapped: meaning.map(|m| m.fields_mapped()).into_iter().flatten().chain(filtered()).collect(),
            caller,
            cancelled,
            progress: None,
            asks_before_much: false,
            gap: form.limits.requests_per_minute.filter(|r| *r > 0).map_or(Duration::ZERO, |r| Duration::from_secs_f64(60.0 / r as f64)),
            last: Cell::new(None),
            requests: Cell::new(0),
            urls: RefCell::new(Vec::new()),
            heard: RefCell::new(None),
            silent_pages: RefCell::default(),
            sheet_order: Cell::default(),
        }
    }

    pub(crate) fn ending_at_silence(self, heard: Option<Heard>) -> Self {
        Server { heard: RefCell::new(heard), ..self }
    }

    pub(crate) fn unless_silent<T>(&self, ask: impl FnOnce() -> Result<T, Fault>) -> Result<T, Fault> {
        let Some(heard) = self.heard.borrow().clone() else { return ask() };
        if let Some(silence) = heard.silence() {
            return Err(silence);
        }
        let answer = ask();
        heard.note(&answer);
        answer
    }

    pub fn shape(&self) -> Option<Shape> {
        let kinds = form::possible_kinds(self.form.meaning(&self.layer.name)?, &self.form.kinds).ok()?;
        kinds.first().map(|kind| kind.shape)
    }

    pub(super) fn repeats(&self) -> Option<Repeats<'_>> {
        self.form.personal.then(|| Repeats { kept: self.form.meaning(&self.layer.name).and_then(|m| m.keep.as_deref()).unwrap_or_default(), mapped: &self.mapped })
    }

    pub fn flat(&self, properties: Map<String, Json>) -> Map<String, Json> {
        flat_columns(properties, &self.read_by_name, self.repeats())
    }

    pub fn cancelled(&self) -> bool {
        (self.cancelled)()
    }

    pub fn within(self, area: Option<Area>) -> Self {
        Server { area, ..self }
    }

    pub(crate) fn telling(self, progress: &'a dyn Fn(String)) -> Self {
        Server { progress: Some(progress), ..self }
    }

    fn asking_before_much(self, asks_before_much: bool) -> Self {
        Server { asks_before_much, ..self }
    }

    pub fn tell(&self, text: String) {
        if let Some(progress) = self.progress {
            progress(text);
        }
    }

    pub fn will_fetch(&self, bytes: u64) -> Result<(), Fault> {
        let source = self.form.called(crate::sources::draft::language()).to_owned();
        if self.asks_before_much && bytes > MUCH {
            return Err(Fault::Large { source, bytes });
        }
        super::draft_copy::note_much(bytes);
        if bytes >= WORTH_TELLING {
            self.tell(format!("{source}: {} {}…", megabytes(bytes), tr("op te halen", "to fetch")));
        }
        Ok(())
    }

    pub fn standing(&self, url: &str) -> Result<http::Standing, Fault> {
        self.asked(url, ATTEMPTS, broke_off, || self.caller.standing(url))
    }

    pub fn standing_by_its_first_byte(&self, url: &str) -> Result<http::Standing, Fault> {
        self.asked(url, ATTEMPTS, broke_off, || self.caller.standing_by_its_first_byte(url))
    }

    pub fn parts(&self, url: &str, of: &http::Standing, asked: Vec<Vec<Range<u64>>>, mut settle: impl FnMut(Vec<Range<u64>>, http::Ranged) -> Result<Vec<Vec<Range<u64>>>, Fault>) -> Result<(), Fault> {
        const LOOK_UP: Duration = Duration::from_millis(50);
        struct Abandoned(Arc<AtomicBool>);
        impl Drop for Abandoned {
            fn drop(&mut self) {
                self.0.store(true, atomic::Ordering::Relaxed);
            }
        }
        let abandoned = Abandoned(Arc::default());
        let straight = if self.caller.has_key() || of.address.is_empty() { url } else { &of.address };
        let connections = if self.gap.is_zero() { downloads::CONNECTIONS } else { 1 };
        let (answers, answered) = mpsc::channel();
        let stop = crate::things::stop_button();
        let mut waiting: VecDeque<(Vec<Range<u64>>, u32)> = asked.into_iter().map(|spans| (spans, 1)).collect();
        let mut open = 0;
        loop {
            while open < connections {
                let Some((spans, attempt)) = waiting.pop_front() else { break };
                self.pace()?;
                self.requests.set(self.requests.get() + 1);
                if let ([first, ..], [.., last]) = (&spans[..], &spans[..]) {
                    self.urls.borrow_mut().push(self.clean(&format!("{url}#bytes={}-{}{}", first.start, last.end - 1, if spans.len() > 1 { format!("&pieces={}", spans.len()) } else { String::new() })));
                }
                let (answers, abandoned, caller, straight, url, of, stop) = (answers.clone(), abandoned.0.clone(), self.caller.clone(), straight.to_owned(), url.to_owned(), of.clone(), stop.clone());
                std::thread::spawn(move || {
                    crate::things::this_thread_heeds(stop);
                    let parts = |address: &str| caller.parts(address, &spans, &of, &|| !abandoned.load(atomic::Ordering::Relaxed));
                    let answer = catch_unwind(AssertUnwindSafe(|| match parts(&straight) {
                        Err(error) if straight != url && (error.is_locked() || matches!(error.status, Some(400 | 404 | 410))) => parts(&url),
                        answer => answer,
                    }));
                    let _ = answers.send((spans, attempt, answer));
                });
                open += 1;
            }
            if open == 0 {
                return Ok(());
            }
            let (spans, attempt, answer) = loop {
                if self.cancelled() {
                    return Err(Fault::Cancelled);
                }
                if let Ok(answer) = answered.recv_timeout(LOOK_UP) {
                    break answer;
                }
            };
            open -= 1;
            match answer.unwrap_or_else(|panic| resume_unwind(panic)) {
                Ok(given) => waiting.extend(settle(spans, given)?.into_iter().map(|spans| (spans, 1))),
                Err(error) if attempt < ATTEMPTS && broke_off(&error) && error.retry_after.is_none() => {
                    self.wait(Duration::from_millis(250 << attempt))?;
                    waiting.push_front((spans, attempt + 1));
                }
                Err(_) if self.cancelled() => return Err(Fault::Cancelled),
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub fn beside<'b>(&'b self, form: &'b Form, layer: &'b Layer, area: Area) -> Server<'b> {
        Server::asking_through(self.caller.clone(), form, layer, self.cancelled).within(Some(area))
    }

    pub fn heard_from(&self, other: &Server) {
        self.requests.set(self.requests.get() + other.requests.get());
        self.urls.borrow_mut().extend(other.urls.borrow().iter().cloned());
    }

    pub fn sharing(self, together: &'a Together) -> Self {
        Server { together: Some(together), ..self.remembering(together) }
    }

    pub fn remembering(self, together: &'a Together) -> Self {
        Server { kept: together.kept.as_ref(), ..self }
    }

    pub fn layers_together(&self) -> Vec<&'a Layer> {
        let others = self.together.into_iter().flat_map(|t| &t.layers).filter_map(|name| self.form.layer(name));
        others.filter(|layer| layer.name != self.layer.name).chain([self.layer]).collect()
    }

    pub fn shared(&self, url: &str, ask: impl FnOnce() -> Result<Json, Fault>) -> Result<Rc<Json>, Fault> {
        let Some(together) = self.together else { return ask().map(Rc::new) };
        if let Some(known) = together.answers.borrow().get(url) {
            self.urls.borrow_mut().push(self.clean(url));
            return known.clone();
        }
        let answer = ask().map(Rc::new);
        together.answers.borrow_mut().insert(url.to_owned(), answer.clone());
        answer
    }

    pub fn has_file(&self, url: &str) -> bool {
        self.kept.is_some_and(|kept| kept.files.borrow().contains(url))
    }

    pub fn keep_file(&self, url: &str) {
        if let Some(kept) = self.kept {
            kept.files.borrow_mut().insert(url.to_owned());
        }
    }

    pub fn filters(&self) -> Vec<&'a Filter> {
        self.form.filter.iter().chain(&self.layer.filter).collect()
    }

    pub fn boxes(&self, crs: &str) -> Result<Vec<[f64; 4]>, String> {
        self.area.as_ref().map_or_else(|| Ok(Vec::new()), |area| boxes_in(area, crs).map(|(boxes, _)| boxes))
    }

    pub fn north_first(&self, by_default: bool) -> bool {
        match self.form.axis_order {
            AxisOrder::Auto => by_default,
            AxisOrder::EastNorth => false,
            AxisOrder::NorthEast => true,
        }
    }

    pub fn page(&self, offered: Option<u64>) -> u64 {
        [offered, self.form.limits.page_size].into_iter().flatten().filter(|p| *p > 0).min().unwrap_or(PAGE)
    }

    pub fn identity(&self, feature: &Json) -> String {
        if let Some(id) = meaning::text(&feature["id"]) {
            return id;
        }
        let fields = self.form.meaning(&self.layer.name).map(|m| m.identifier.as_slice()).unwrap_or_default();
        let parts: Option<Vec<String>> = fields.iter().map(|f| meaning::text(&feature["properties"][f])).collect();
        match parts {
            Some(parts) if !parts.is_empty() => parts.join("\u{1f}"),
            _ => feature.to_string(),
        }
    }

    pub fn told_by(feature: &Json) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut told = DefaultHasher::new();
        feature["geometry"].to_string().hash(&mut told);
        feature["properties"].to_string().hash(&mut told);
        told.finish()
    }

    fn numbered_by(&self) -> &[String] {
        self.form.meaning(&self.layer.name).map(|m| m.identifier.as_slice()).unwrap_or_default()
    }

    pub fn number_of(&self, feature: &Json) -> Option<String> {
        let value = |field: &String| meaning::text(if field == form::OWN_ID { &feature["id"] } else { &feature["properties"][field] });
        let parts: Option<Vec<String>> = self.numbered_by().iter().map(value).collect();
        parts.filter(|parts| !parts.is_empty()).map(|parts| parts.join("\u{1f}"))
    }

    pub fn height_systems(&self) -> BTreeSet<String> {
        let stated = self.form.meaning(&self.layer.name).into_iter().flat_map(|meaning| meaning.properties.values()).filter_map(|property| property.datum.as_deref());
        stated.filter_map(|datum| Datum::written(datum)?.code()).map(|code| format!("EPSG:{code}")).collect()
    }

    pub fn numbers_by_own_id(&self) -> bool {
        self.numbered_by().iter().any(|field| field == form::OWN_ID)
    }

    fn known_as(&self, feature: &Json) -> String {
        self.number_of(feature).unwrap_or_else(|| match self.numbered_by() {
            [] => self.identity(feature),
            _ => format!("{WITHOUT_ITS_NUMBER}{}", self.identity(feature)),
        })
    }

    fn reads_the_same_in(&self, one: &Json, other: &Json) -> bool {
        let (one, other) = (&one["properties"], &other["properties"]);
        one == other || self.form.meaning(&self.layer.name).is_some_and(|meaning| {
            meaning.fields_read().iter().chain(self.filters().iter().map(|filter| &filter.field)).all(|field| one.get(field) == other.get(field))
        })
    }

    pub fn objects_only(&self) -> Result<(), String> {
        let form = self.form;
        let unused = [
            ("delivery", form.delivery != form::Delivery::Objects),
            ("layers[].asset", !self.layer.asset.is_empty()),
            ("tiles", form.tiles.is_some() && !form.names_come_from_a_list() && !form.is_a_grid_of_files()),
            ("catalogue", form.catalogue.is_some() && form.technique != "parquet"),
            ("find", !form.find.is_empty() && form.technique != "file"),
            ("encoding", form.encoding.is_some()),
            ("answer", form.answer.is_some() && form.technique != techniques::AREA_IN_ADDRESS),
            ("cell", form.cell.is_some()),
            ("limits.max_pixels", form.limits.max_pixels.is_some()),
        ];
        match unused.iter().find(|(_, set)| *set) {
            Some((field, _)) => Err(format!("{field} · {} {}", form.technique, tr("levert objecten en kan dit veld niet volgen; haal het weg.", "delivers objects and cannot follow this field; remove it."))),
            None => Ok(()),
        }
    }

    pub fn gap(&self) -> Duration {
        self.gap
    }

    pub(super) fn one_request(self) -> Self {
        Server { caller: self.caller.one_request(), ..self }
    }

    pub fn caller(&self) -> &http::Caller {
        &self.caller
    }

    pub fn clean(&self, text: &str) -> String {
        self.caller.clean(text)
    }

    fn told(&self, fault: Fault) -> Fault {
        fault.told(|says| self.clean(says))
    }

    fn technique(&self) -> Result<&'static dyn Technique, Fault> {
        let technique = techniques::find(&self.form.technique)?;
        match &self.form.key {
            Some(key) if !self.caller.has_key() => Err(Fault::Keyless(format!("{} · {}", key.name, match store::key_for(self.form) {
                store::SavedKey::ForOtherAddresses => tr("deze bron vraagt een sleutel. Je bewaarde er een voor een deel van de adressen van deze bron; hij is daarom niet meegestuurd. Vul hem opnieuw in op het paneel Bronnen", "this source needs a key. You saved one for some of the addresses of this source, so it was not sent. Fill it in again on the Sources panel"),
                _ => tr("deze bron vraagt een sleutel", "this source needs a key"),
            }))),
            _ => Ok(technique),
        }
    }

    pub fn open(&'a self) -> Result<Box<dyn Session + 'a>, Fault> {
        self.technique()?.open(self).map_err(|f| self.told(f))
    }

    pub fn open_the_whole_layer(&'a self) -> Result<Option<Box<dyn Session + 'a>>, Fault> {
        self.technique()?.answers_about_a_whole_layer().then(|| self.open()).transpose()
    }

    pub fn offer(&self, here: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let offered = self.technique()?.offer(self, here).map_err(|f| self.told(f))?;
        Ok(offered.into_iter().map(|o| o.told(self)).collect())
    }

    pub fn describe(&self) -> Result<Offered, Fault> {
        let mut offered = self.technique()?.describe(self).map(|o| o.told(self)).map_err(|f| self.told(f))?;
        people::hide_in_fields(&mut offered.fields);
        offered.description = people::without_contacts(&offered.description);
        Ok(offered)
    }

    pub fn fields(&self) -> Result<BTreeSet<String>, Fault> {
        let fields = self.technique()?.fields(self).map_err(|f| self.told(f))?;
        Ok(fields.into_iter().map(|field| field.name).collect())
    }

    pub fn coverage(&self) -> Result<Box<dyn heights::Coverage>, Fault> {
        let grids = self.technique()?.grids().ok_or_else(|| format!("{} · {}", self.form.technique, tr("levert geen hoogtes", "delivers no heights")))?;
        grids.coverage(self).map_err(|f| self.told(f))
    }

    pub fn heights(&self, coverage: &mut dyn heights::Coverage, bbox: [f64; 4], cell: f64) -> Result<Vec<heights::Raw>, Fault> {
        coverage.read(self, bbox, cell).map_err(|f| self.told(f))
    }

    pub fn heights_on(&self, tiles: &BTreeSet<heights::Tile>, coverage: &mut dyn heights::Coverage, bbox: [f64; 4], cell: f64) -> Result<Vec<heights::Raw>, Fault> {
        coverage.read_tiles(self, bbox, cell, tiles).map_err(|f| self.told(f))
    }

    pub fn pictures(&self, asked: &image::Asked) -> Result<image::Pictured, Fault> {
        let pictures = self.technique()?.pictures().ok_or_else(|| format!("{} · {}", self.form.technique, tr("levert geen beelden", "delivers no images")))?;
        pictures.pictures(self, asked).map_err(|f| self.told(f))
    }

    fn without_key_in_addresses(&self, value: &mut Json) {
        match value {
            Json::String(text) if text.contains("://") && self.caller.is_secret_in(text) => *text = self.clean(text),
            Json::Array(items) => items.iter_mut().for_each(|v| self.without_key_in_addresses(v)),
            Json::Object(fields) => fields.values_mut().for_each(|v| self.without_key_in_addresses(v)),
            _ => {}
        }
    }

    pub(crate) fn wait(&self, span: Duration) -> Result<(), Fault> {
        let until = Instant::now() + span;
        while Instant::now() < until {
            if (self.cancelled)() {
                return Err(Fault::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(50).min(until.saturating_duration_since(Instant::now())));
        }
        Ok(())
    }

    fn pace(&self) -> Result<(), Fault> {
        if let Some(last) = self.last.get() {
            self.wait(self.gap.saturating_sub(last.elapsed()))?;
        }
        self.last.set(Some(Instant::now()));
        Ok(())
    }

    fn asked<T>(&self, url: &str, attempts: u32, worth_repeating: fn(&http::Error) -> bool, ask: impl Fn() -> Result<T, http::Error>) -> Result<T, Fault> {
        self.unless_silent(|| self.tried(url, attempts, worth_repeating, ask))
    }

    fn tried<T>(&self, url: &str, attempts: u32, worth_repeating: fn(&http::Error) -> bool, ask: impl Fn() -> Result<T, http::Error>) -> Result<T, Fault> {
        self.urls.borrow_mut().push(self.clean(url));
        let mut attempt = 0;
        loop {
            self.pace()?;
            if (self.cancelled)() {
                return Err(Fault::Cancelled);
            }
            self.requests.set(self.requests.get() + 1);
            let error = match ask() {
                Ok(answer) => {
                    let mut pages = self.silent_pages.borrow_mut();
                    if !pages.is_empty() {
                        let previous = http::origin(url).and_then(|host| pages.get_mut(&host));
                        if let Some(page) = previous.filter(|p| p.misses < MISSES_THAT_ARE_SILENCE) {
                            page.blocked = None;
                        }
                    }
                    return Ok(answer);
                }
                Err(_) if (self.cancelled)() => return Err(Fault::Cancelled),
                Err(error) => error,
            };
            if let (Some(heard), Some(_)) = (&*self.heard.borrow(), error.status) {
                heard.answers().any = true;
            }
            attempt += 1;
            if attempt == attempts || super::draft_copy::refused().is_some() || !worth_repeating(&error) || error.retry_after.is_some() {
                let silent = error.unanswered && error.silence > LONGEST_SILENCE_WORTH_REPEATING;
                let fault = Fault::from(error);
                if let Some(host) = http::origin(url).filter(|_| silent) {
                    let mut pages = self.silent_pages.borrow_mut();
                    let page = pages.entry(host).or_default();
                    page.misses += 1;
                    page.blocked = Some(fault.clone());
                }
                return Err(fault);
            }
            self.wait(Duration::from_millis(250 << attempt))?;
        }
    }

    pub fn forget(&self, url: &str) {
        if let Some(kept) = self.kept {
            kept.answers.borrow_mut().remove(url);
        }
    }

    pub fn get(&self, url: &str) -> Result<http::Fetched, Fault> {
        const WANTED: &str = "application/geo+json, application/json;q=0.9, */*;q=0.1";
        if let Some(known) = self.kept.and_then(|kept| kept.answers.borrow().get(url).cloned()) {
            return Ok(known);
        }
        let answer = self.asked(url, ATTEMPTS, broke_off, || match self.caller.get(url, &[("Accept", WANTED)]) {
            Err(e) if matches!(e.status, Some(404 | 406)) => self.caller.get(url, &[("Accept", "application/json")]).map_err(|_| e),
            other => other,
        });
        if let (Some(kept), Ok(fetched)) = (self.kept, &answer) {
            if fetched.body.len() <= LARGEST_KEPT_ANSWER {
                kept.answers.borrow_mut().insert(url.to_owned(), fetched.clone());
            }
        }
        answer.map_err(|fault| match fault {
            Fault::Answered { status, says, wait } if status < 500 && status != 429 => Fault::Answered { status, says: format!("{says} · {}", self.clean(url)), wait },
            fault => fault,
        })
    }

    pub fn get_each<Job: Send>(&self, jobs: Vec<Job>, url: impl Fn(&Job) -> String + Sync, settle: impl FnMut(Job, Result<http::Fetched, Fault>) -> Result<(), Fault>) -> Result<(), Fault> {
        self.each(jobs, |server, job| server.get(&url(job)), settle)
    }

    pub fn each<Job: Send>(&self, jobs: Vec<Job>, get: impl Fn(&Server, &Job) -> Result<http::Fetched, Fault> + Sync, mut settle: impl FnMut(Job, Result<http::Fetched, Fault>) -> Result<(), Fault>) -> Result<(), Fault> {
        if !self.gap.is_zero() || jobs.len() < 2 {
            return jobs.into_iter().try_for_each(|job| {
                let answer = get(self, &job);
                settle(job, answer)
            });
        }
        let (form, layer, caller, heard, stopped) = (self.form, self.layer, &self.caller, self.heard.borrow().clone(), AtomicBool::new(false));
        let ask = |job: &Job| {
            let stopping = || stopped.load(atomic::Ordering::Relaxed);
            let server = Server { caller: caller.clone(), heard: RefCell::new(heard.clone()), ..Server::new(form, layer, None, &stopping) };
            let answer = get(&server, job);
            (answer, server.requests.get(), server.urls.take())
        };
        downloads::side_by_side(downloads::CONNECTIONS.min(jobs.len()), jobs, ask, |job, (answer, requests, urls)| {
            self.requests.set(self.requests.get() + requests);
            self.urls.borrow_mut().extend(urls);
            let settled = if self.cancelled() { Err(Fault::Cancelled) } else { settle(job, answer) };
            stopped.store(settled.is_err(), atomic::Ordering::Relaxed);
            settled.map(|()| Vec::new())
        })
    }

    pub fn once(&self, url: &str) -> Result<http::Fetched, Fault> {
        self.asked(url, 1, broke_off, || self.caller.get(url, &[("Accept", "application/json, */*;q=0.1")]))
    }

    pub(super) fn reads_column(&self, name: &str) -> bool {
        self.form.meaning(&self.layer.name).is_none() || self.read_by_name.contains(name)
    }

    pub(super) fn get_within(&self, url: &str, allowance: &atomic::AtomicU64, requests_left: &mut usize) -> Result<http::Fetched, Fault> {
        let before = self.requests.get();
        let attempts = (*requests_left).min(ATTEMPTS as usize) as u32;
        let result = self.asked(url, attempts, broke_off, || self.caller.get_within(url, &[("Accept", "application/json, */*;q=0.1")], allowance));
        *requests_left -= self.requests.get() - before;
        result
    }

    pub fn once_within(&self, url: &str, allowance: &atomic::AtomicU64) -> Result<http::Fetched, Fault> {
        self.asked(url, 1, broke_off, || self.caller.get_within(url, &[("Accept", "text/csv, application/json, */*;q=0.1")], allowance))
    }

    pub fn post_once(&self, url: &str, form: &[(&str, String)]) -> Result<http::Fetched, Fault> {
        self.asked(&http::with_params(url, form), 1, broke_off, || self.caller.post_form(url, form))
    }

    pub fn download(&self, url: &str, headers: &[(&str, &str)], to: &std::path::Path, most: Option<u64>) -> Result<http::Downloaded, Fault> {
        let on_disk = self.caller.reads_from_disk(url);
        let last = Cell::new(Instant::now());
        let cancelled = |bytes, total: Option<u64>| {
            if (self.cancelled)() {
                return true;
            }
            if last.get().elapsed() < Duration::from_secs(5) {
                return false;
            }
            last.set(Instant::now());
            let of = total.map(|n| format!(" / {}", megabytes(n))).unwrap_or_default();
            let text = format!("{} · {}{of}", tr("Gelezen", "Read"), megabytes(bytes));
            match self.progress {
                Some(tell) => tell(text),
                None => crate::bridge::post_info(&text),
            }
            false
        };
        let got = self.asked(url, ATTEMPTS, http::Error::is_passing, || {
            self.caller.download_to(url, headers, to, most.filter(|_| !on_disk), &cancelled, &|bytes| on_disk || self.will_fetch(bytes).is_ok())
        })?;
        got.held_back.map_or(Ok(()), |bytes| self.will_fetch(bytes)).map(|()| got)
    }

    pub fn json(&self, url: &str) -> Result<Json, Fault> {
        self.readable(url, self.get(url)?)
    }

    pub fn json_at_any_length(&self, url: &str) -> Result<Json, Fault> {
        if url.len() <= LONGEST_ADDRESS {
            return self.json(url);
        }
        let settled = |answer: &Result<Json, Fault>| match answer {
            Ok(json) => json.get("error").is_none(),
            Err(fault) => matches!(fault, Fault::Cancelled | Fault::Answered { status: 429, .. }),
        };
        let posted = self.asked(url, ATTEMPTS, broke_off, || self.caller.post_query(url, &[("Accept", "application/json")])).and_then(|fetched| self.readable(url, fetched));
        if settled(&posted) {
            return posted;
        }
        Some(self.json(url)).filter(settled).unwrap_or(posted)
    }

    pub fn data(&self, fetched: http::Fetched) -> Result<http::Fetched, Fault> {
        match fetched.web_page() {
            Some(said) => Err(Fault::Page(format!("{} · {}: «{said}»", origin(&self.clean(&fetched.url)), tr("de server stuurde een webpagina in plaats van gegevens", "the server sent a web page instead of data")))),
            None => Ok(fetched),
        }
    }

    pub(crate) fn readable(&self, url: &str, fetched: http::Fetched) -> Result<Json, Fault> {
        let fetched = self.data(fetched)?;
        serde_json::from_slice(&fetched.body).map_err(|e| Fault::Failed(format!("{} · {} ({e})", origin(&self.clean(url)), tr("geen leesbare JSON", "no readable JSON"))))
    }

    pub fn next(&self, from: &str, link: &str) -> Result<String, Fault> {
        let to = http::joined(from, link).ok_or_else(|| Fault::Failed(format!("{} · {}", origin(&self.clean(from)), tr("de volgende pagina heeft geen leesbaar adres", "the next page has no readable address"))))?;
        if let Some(fault) = http::origin(&to).and_then(|host| self.silent_pages.borrow().get(&host)?.blocked.clone()) {
            return Err(fault);
        }
        Ok(to)
    }
}

fn broke_off(error: &http::Error) -> bool {
    error.is_passing() && error.silence <= LONGEST_SILENCE_WORTH_REPEATING
}

fn literal(value: &Json) -> String {
    match value {
        Json::String(s) => format!("'{}'", s.replace('\'', "''")),
        Json::Bool(true) => "TRUE".into(),
        Json::Bool(false) => "FALSE".into(),
        other => other.to_string(),
    }
}

fn name(field: &str) -> String {
    let plain = field.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain { field.to_owned() } else { format!("\"{}\"", field.replace('"', "\"\"")) }
}

pub fn with_one_for_any(text: &str, special: &[char], one: char) -> String {
    text.chars().map(|c| if special.contains(&c) { one } else { c }).collect()
}

fn beginning(text: &str) -> String {
    literal(&Json::from(with_one_for_any(text, &['%', '_', '\\'], '_') + "%"))
}

pub fn askable<'a>(filters: &[&'a Filter]) -> Vec<&'a Filter> {
    filters.iter().copied().filter(|f| !matches!(f.op, Op::NotStartsWith | Op::EndsWith)).collect()
}

fn sql(filter: &Filter) -> Option<String> {
    let value = filter.value.as_ref().unwrap_or(&Json::Null);
    let field = name(&filter.field);
    Some(match filter.op {
        Op::Equal => format!("{field} = {}", literal(value)),
        Op::NotEqual => format!("({field} <> {} OR {field} IS NULL)", literal(value)),
        Op::Less => format!("{field} < {}", literal(value)),
        Op::Greater => format!("{field} > {}", literal(value)),
        Op::In => {
            let listed = format!("{field} IN ({})", filter.accepted().map(literal).collect::<Vec<_>>().join(", "));
            if filter.accepts_null() { format!("({listed} OR {field} IS NULL)") } else { listed }
        }
        Op::Null => format!("{field} IS NULL"),
        Op::NotNull => format!("{field} IS NOT NULL"),
        Op::StartsWith => format!("({})", filter.beginnings().into_iter().map(|b| format!("{field} LIKE {}", beginning(b))).collect::<Vec<_>>().join(" OR ")),
        Op::NotStartsWith | Op::EndsWith => return None,
    })
}

pub fn condition(filters: &[&Filter]) -> Option<String> {
    let parts: Vec<String> = filters.iter().filter_map(|f| sql(f)).collect();
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

fn left_out_for_being_empty(session: &dyn Session, there: &[&Filter], boxes: &[[f64; 4]]) -> Vec<Note> {
    let fields: BTreeSet<&str> = there.iter().filter(|f| f.drops_empty()).map(|f| f.field.as_str()).collect();
    fields.into_iter().filter(|field| !there.iter().any(|f| f.field == *field && f.op == Op::NotNull)).filter_map(|field| {
        let empty = Filter { field: field.to_owned(), op: Op::Null, value: None };
        let asked: Vec<&Filter> = there.iter().copied().filter(|f| f.field != field).chain([&empty]).collect();
        let count = boxes.iter().map(|b| session.count_where(*b, &asked)).sum::<Option<u64>>();
        (count != Some(0)).then(|| Note::EmptyFiltered { field: field.to_owned(), count })
    }).collect()
}

fn compare(value: Option<&Json>, raw: &Json) -> Option<Ordering> {
    match value? {
        Json::String(v) => raw.as_str().map(|r| r.cmp(v.as_str())),
        v => meaning::number(raw)?.partial_cmp(&meaning::number(v)?),
    }
}

pub(crate) fn kept(form: &Form, layer: &str, feature: &Json) -> bool {
    let mut filters = form.filter.iter().chain(form.layer(layer).into_iter().flat_map(|l| &l.filter));
    filters.all(|f| people::was_replaced(feature, &f.field) || feature["properties"].get(&f.field).is_none_or(|raw| passes(f, raw)))
}

pub(crate) fn passes(filter: &Filter, raw: &Json) -> bool {
    let value = filter.value.as_ref();
    let equal = |v: &Json| meaning::same(v, raw);
    let starts = || meaning::text(raw).is_some_and(|text| filter.beginnings().iter().any(|b| text.starts_with(b.trim_start())));
    match filter.op {
        Op::Null => raw.is_null(),
        Op::NotNull => !raw.is_null(),
        Op::Equal => value.is_some_and(equal),
        Op::NotEqual => !value.is_some_and(equal),
        Op::In => filter.accepted().any(equal) || raw.is_null() && filter.accepts_null(),
        Op::Less => compare(value, raw) == Some(Ordering::Less),
        Op::Greater => compare(value, raw) == Some(Ordering::Greater),
        Op::StartsWith => starts(),
        Op::NotStartsWith => !starts(),
        Op::EndsWith => meaning::text(raw).is_some_and(|text| filter.beginnings().iter().any(|end| text.ends_with(end.trim_end()))),
    }
}

pub(crate) fn swap(coordinates: &mut Json) {
    if let Some(items) = coordinates.as_array_mut() {
        if items.first().is_some_and(Json::is_number) {
            if items.len() >= 2 {
                items.swap(0, 1);
            }
        } else {
            items.iter_mut().for_each(swap);
        }
    }
}

fn extent(coordinates: &Json, through: &dyn Fn([f64; 2]) -> Option<[f64; 2]>, into: &mut Option<[f64; 4]>) {
    let Some(items) = coordinates.as_array() else { return };
    if let [x, y, ..] = items.as_slice() {
        if let Some([x, y]) = x.as_f64().zip(y.as_f64()).and_then(|(x, y)| through([x, y])) {
            let e = into.get_or_insert([x, y, x, y]);
            *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
            return;
        }
    }
    items.iter().for_each(|item| extent(item, through, into));
}

pub(super) fn meets(e: [f64; 4], b: [f64; 4]) -> bool {
    e[0] <= b[2] && e[2] >= b[0] && e[1] <= b[3] && e[3] >= b[1]
}

fn reaches(geometry: &Json, through: &dyn Fn([f64; 2]) -> Option<[f64; 2]>, area: [f64; 4]) -> Option<bool> {
    let line = |points: &Json| -> Option<Vec<[f64; 2]>> {
        points.as_array()?.iter().map(|p| through([p.get(0)?.as_f64()?, p.get(1)?.as_f64()?])).collect()
    };
    let lines = |many: &Json| -> Option<Vec<Vec<[f64; 2]>>> { many.as_array()?.iter().map(line).collect() };
    let crosses = |l: &Vec<[f64; 2]>| l.iter().any(|p| vector::inside(*p, area)) || !vector::clip_line(l, area).is_empty();
    let covers = |rings: Vec<Vec<[f64; 2]>>| rings.iter().any(crosses) || !vector::clip_area(&vector::oriented(&rings), area).is_empty();
    let coordinates = &geometry["coordinates"];
    match geometry["type"].as_str()? {
        "LineString" => Some(crosses(&line(coordinates)?)),
        "MultiLineString" => Some(lines(coordinates)?.iter().any(crosses)),
        "Polygon" => Some(covers(lines(coordinates)?)),
        "MultiPolygon" => Some(coordinates.as_array()?.iter().map(lines).collect::<Option<Vec<_>>>()?.into_iter().any(covers)),
        _ => None,
    }
}

fn quarters(b: [f64; 4]) -> [[f64; 4]; 4] {
    let (x, y) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
    [[b[0], b[1], x, y], [x, b[1], b[2], y], [b[0], y, x, b[3]], [x, y, b[2], b[3]]]
}

fn number_by_own_id(features: &mut [Json]) -> Result<(), Note> {
    if let Some(example) = features.iter().filter_map(|f| meaning::text(&f["id"])).find(|id| made_up_for_this_answer(id)) {
        return Err(Note::PassingIds { example });
    }
    for feature in features {
        let id = meaning::text(&feature["id"]);
        if let (Some(properties), Some(id)) = (feature["properties"].as_object_mut(), id) {
            properties.insert(form::OWN_ID.into(), Json::String(id));
        }
    }
    Ok(())
}

pub(super) fn own_id(feature: &Json) -> Option<String> {
    meaning::text(&feature["id"]).filter(|id| !made_up_for_this_answer(id)).map(people::without_address)
}

pub fn numbered(features: &[Json]) -> bool {
    let ids: Vec<String> = features.iter().filter_map(own_id).collect();
    !ids.is_empty() && ids.len() == features.len() && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
}

fn made_up_for_this_answer(id: &str) -> bool {
    let own = id.rsplit('.').next().unwrap_or(id);
    own.strip_prefix("fid-").is_some_and(|rest| rest.contains('_') && rest.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, '_' | '-')))
}

fn others_told_the_same(features: &mut Vec<Json>, server: &Server) -> Option<Note> {
    let numbers = server.form.meaning(&server.layer.name).map(form::Meaning::mere_numbers).unwrap_or_default();
    let mut told: BTreeMap<String, usize> = BTreeMap::new();
    let mut again = vec![false; features.len()];
    let mut merged = 0;
    let mut same = 0;
    for i in 0..features.len() {
        let feature = &features[i];
        let id = meaning::text(&feature["id"]);
        let rest: Vec<(&String, &Json)> = feature["properties"].as_object().into_iter().flatten()
            .filter(|(name, value)| !numbers.contains(name) && (id.is_none() || meaning::text(value) != id)).collect();
        let first = *told.entry(serde_json::json!([feature["geometry"], rest]).to_string()).or_insert(i);
        if first == i {
            continue;
        }
        let area = matches!(feature["geometry"]["type"].as_str(), Some("Polygon" | "MultiPolygon"));
        if !area && !server.layer.one_per_place {
            same += 1;
            continue;
        }
        let key = |f: &Json| { let id = server.identity(f); (id.len(), id) };
        if key(&features[i]) < key(&features[first]) {
            features.swap(i, first);
        }
        again[i] = true;
        merged += 1;
    }
    let mut at = 0;
    features.retain(|_| { at += 1; !again[at - 1] });
    match (merged, same) {
        (0, 0) => None,
        (0, objects) => Some(Note::SamePlace { objects }),
        (dropped, _) => Some(Note::TakenAsOne { dropped }),
    }
}

fn size(b: [f64; 4]) -> f64 {
    (b[2] - b[0]) * (b[3] - b[1])
}

fn middle(b: [f64; 4]) -> [f64; 4] {
    let (x, y, w, h) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0, (b[2] - b[0]) / 16.0, (b[3] - b[1]) / 16.0);
    [x - w, y - h, x + w, y + h]
}

fn square_metres(b: [f64; 4], crs: &str) -> Option<f64> {
    let across = if crs::is_geographic(crs) { ((b[1] + b[3]) / 2.0).to_radians().cos() } else { 1.0 };
    Some(size(b) * crs::metres_per_unit(crs)?.powi(2) * across)
}

fn reach(request: &Request, served: crs::Served) -> Area {
    let area = &request.area;
    let [w, s, e, n] = area.bbox;
    let centre = [(w + e) / 2.0, (s + n) / 2.0];
    let Some(metres_per_unit) = crs::metres_per_unit(&area.crs) else { return area.clone() };
    let Ok(at) = Transformer::new(&area.crs, served.crs).and_then(|t| t.probe(centre)) else { return area.clone() };
    let placing = request.form.placing(request.layer, &Placement::default(), served, &area.crs);
    let doubt = placing.as_ref().map_or(0.0, |t| t.doubt_near(at));
    let published = placing.and_then(|t| t.probe(at))
        .map_or(0.0, |p| (p[0] - centre[0]).hypot(p[1] - centre[1]) * metres_per_unit);
    area.grown(doubt.max(published))
}

fn boxes_in(area: &Area, to: &str) -> Result<(Vec<[f64; 4]>, bool), String> {
    let round = if crs::is_geographic(to) { Some(360.0) } else if crs::is_web_mercator(to) { Some(2.0 * 20_037_508.342_789_244) } else { None };
    if round.is_none() || !crs::is_geographic(&area.crs) {
        return box_in(area, to, round);
    }
    let halves = globe::halves(area.bbox).into_iter().map(|bbox| box_in(&Area { crs: area.crs.clone(), bbox }, to, None)).collect::<Result<Vec<_>, _>>()?;
    let approximate = halves.iter().any(|(_, approximate)| *approximate);
    Ok((halves.into_iter().flat_map(|(boxes, _)| boxes).collect(), approximate))
}

fn box_in(area: &Area, to: &str, round: Option<f64>) -> Result<(Vec<[f64; 4]>, bool), String> {
    let [w, s, e, n] = area.bbox;
    if !(area.bbox.iter().all(|v| v.is_finite()) && w < e && s < n) {
        return Err(tr("Gebied: [minx, miny, maxx, maxy] met min onder max.", "Area: [minx, miny, maxx, maxy] with min below max.").into());
    }
    let t = Transformer::new(&area.crs, to)?;
    let approximate = t.certainty() == Accuracy::Unknown;
    const N: usize = 16;
    let mut points = Vec::with_capacity(4 * (N + 1));
    for i in 0..=N {
        let f = i as f64 / N as f64;
        for p in [[w + (e - w) * f, s], [w + (e - w) * f, n], [w, s + (n - s) * f], [e, s + (n - s) * f]] {
            let q = t.apply(p).ok().filter(|q| q[0].is_finite() && q[1].is_finite())
                .ok_or_else(|| format!("{} {} {p:?} → {to}", area.crs, tr("valt buiten wat dit stelsel kan omzetten:", "falls outside what this CRS can convert:")))?;
            points.push(q);
        }
    }
    let span = |values: &mut dyn Iterator<Item = f64>| values.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let (mut y0, mut y1) = span(&mut points.iter().map(|p| p[1]));
    if crs::is_geographic(to) {
        (y0, y1) = (y0.max(-90.0), y1.min(90.0));
    }
    let (x0, x1) = span(&mut points.iter().map(|p| p[0]));
    let boxes = match round {
        Some(p) if x1 - x0 > p / 2.0 => {
            let (lo, hi) = span(&mut points.iter().map(|q| if q[0] < 0.0 { q[0] + p } else { q[0] }));
            if hi > p / 2.0 { vec![[lo, y0, p / 2.0, y1], [-p / 2.0, y0, hi - p, y1]] } else { vec![[lo, y0, hi, y1]] }
        }
        _ => vec![[x0, y0, x1, y1]],
    };
    Ok((boxes, approximate))
}

#[derive(Clone, Copy)]
pub(super) struct Repeats<'a> {
    kept: &'a [String],
    mapped: &'a BTreeSet<String>,
}

pub(super) fn append_property(out: &mut Map<String, Json>, name: String, value: Json, repeats: Option<Repeats>) {
    let Some(Repeats { kept, .. }) = repeats.filter(|repeats| !repeats.mapped.contains(&name)) else {
        out.insert(name, value);
        return;
    };
    let Some(previous) = out.get_mut(&name) else {
        out.insert(name, value);
        return;
    };
    if meaning::blank(&value) { return; }
    if meaning::blank(previous) {
        *previous = value;
        return;
    }
    if !kept.contains(&name) {
        if !previous.is_array() { *previous = Json::Array(vec![previous.take()]); }
        if let Json::Array(values) = previous { values.push(value); }
        return;
    }
    let text = |v: &Json| meaning::text(v).unwrap_or_else(|| v.to_string());
    if !previous.is_string() { *previous = Json::String(text(previous)); }
    if let Json::String(existing) = previous {
        existing.push_str("; ");
        existing.push_str(&text(&value));
    }
}

fn records(value: &Json) -> bool {
    value.as_array().is_some_and(|rows| rows.iter().any(Json::is_object) && rows.iter().all(|row| row.is_null() || row.is_object()))
}

pub fn flat(properties: Map<String, Json>, read_by_name: &BTreeSet<String>) -> Map<String, Json> {
    flat_columns(properties, read_by_name, None)
}

fn flat_columns(properties: Map<String, Json>, read_by_name: &BTreeSet<String>, repeats: Option<Repeats>) -> Map<String, Json> {
    fn inside(name: &str, nested: Map<String, Json>, read_by_name: &BTreeSet<String>, repeats: Option<Repeats>) -> Map<String, Json> {
        flat_columns(nested.into_iter().map(|(inner, value)| (format!("{name}.{inner}"), value)).collect(), read_by_name, repeats)
    }
    let mut out = Map::new();
    for (name, value) in properties {
        match value {
            Json::Object(whole) if read_by_name.contains(&name) => {
                out.extend(inside(&name, whole.clone(), read_by_name, repeats).into_iter().filter(|(inner, _)| read_by_name.contains(inner)));
                out.insert(name, Json::Object(whole));
            }
            Json::Object(nested) if repeats.is_none() && nested.contains_key("coordinates") => {}
            Json::Object(mut nested) => {
                if nested.remove("coordinates").is_some() && nested.get("type").and_then(Json::as_str).and_then(super::gml::shape_named).is_some() {
                    nested.remove("type");
                }
                out.extend(inside(&name, nested, read_by_name, repeats));
            }
            mut rows if repeats.is_some() && records(&rows) && !read_by_name.contains(&name) => {
                for row in rows.as_array_mut().into_iter().flatten().filter_map(Json::as_object_mut) {
                    for (field, value) in inside(&name, std::mem::take(row), read_by_name, repeats) {
                        append_property(&mut out, field, value, repeats);
                    }
                }
            }
            value => {
                out.insert(name, value);
            }
        }
    }
    out
}

enum Joined {
    Already(usize),
    Added,
}

fn parts(geometry: &Json) -> Option<(&'static str, Vec<Json>)> {
    let coordinates = &geometry["coordinates"];
    match geometry["type"].as_str()? {
        "LineString" => Some(("MultiLineString", vec![coordinates.clone()])),
        "MultiLineString" => Some(("MultiLineString", coordinates.as_array()?.clone())),
        "Polygon" => Some(("MultiPolygon", vec![coordinates.clone()])),
        "MultiPolygon" => Some(("MultiPolygon", coordinates.as_array()?.clone())),
        _ => None,
    }
}

fn joinable(one: &Json, other: &Json) -> bool {
    parts(&one["geometry"]).zip(parts(&other["geometry"])).is_some_and(|((kind, _), (other_kind, _))| kind == other_kind) && one["properties"] == other["properties"]
}

fn join(held: &mut Json, other: &Json) -> Option<Joined> {
    let ((kind, mut all), (other_kind, more)) = (parts(held)?, parts(other)?);
    if kind != other_kind || more.is_empty() {
        return None;
    }
    let missing: Vec<Json> = more.iter().filter(|part| !all.contains(part)).cloned().collect();
    if missing.is_empty() {
        return all.iter().position(|part| *part == more[0]).map(Joined::Already);
    }
    all.extend(missing);
    *held = serde_json::json!({"type": kind, "coordinates": all});
    Some(Joined::Added)
}

struct Held {
    at: usize,
    answer: usize,
    called: String,
}

struct Apart {
    number: String,
    first: usize,
    at: usize,
}

struct Run<'s> {
    server: &'s Server<'s>,
    north_first: bool,
    most: u64,
    features: Vec<Json>,
    seen: BTreeMap<String, Held>,
    copies: BTreeMap<String, usize>,
    told: BTreeMap<String, Vec<Option<String>>>,
    crowded: BTreeSet<String>,
    apart: Vec<Apart>,
    renumbers: bool,
    whole_answer: Option<HashSet<String>>,
    answers: usize,
    sent_twice: bool,
    reads_whole_file: bool,
    conflicts: BTreeSet<String>,
    duplicates: usize,
    joined: usize,
    splits: usize,
    full_without_gain: u32,
    fullest: usize,
    largest_answered: f64,
    answered: bool,
    silent: bool,
    failed: Option<Fault>,
    short: Vec<Short>,
    stopped: bool,
}

impl Run<'_> {
    fn room(&self) -> u64 {
        self.most.saturating_sub(self.features.len() as u64)
    }

    fn stop(&mut self, why: Short) {
        self.stopped = true;
        self.short.push(why);
    }

    fn read(&self, mut feature: Json) -> Json {
        self.server.without_key_in_addresses(&mut feature);
        if let Some(properties) = feature["properties"].as_object_mut().filter(|p| p.values().any(|v| v.is_object() || self.server.form.personal && records(v))) {
            *properties = self.server.flat(std::mem::take(properties));
        }
        if self.north_first {
            if let Some(coordinates) = feature.get_mut("geometry").and_then(|g| g.get_mut("coordinates")) {
                swap(coordinates);
            }
        }
        feature
    }

    fn notice_shared_numbers(&mut self, answer: &[Json]) {
        let mut first: BTreeMap<String, &Json> = BTreeMap::new();
        for feature in answer.iter().filter(|f| !f["id"].is_null()) {
            let number = self.server.known_as(feature);
            match first.get(&number) {
                Some(other) if other["id"] != feature["id"] && (other["geometry"] != feature["geometry"] || other["properties"] != feature["properties"]) => {
                    self.crowded.insert(number);
                }
                Some(_) => {}
                None => {
                    first.insert(number, feature);
                }
            }
        }
    }

    fn is_told_again(&self, held: &Held, feature: &Json) -> bool {
        let first = &self.features[held.at];
        let same_id = first["id"] == feature["id"];
        let lasting = same_id && !feature["id"].is_null() && !self.renumbers;
        let in_another_answer = held.answer != self.answers && (same_id || self.renumbers);
        (lasting || in_another_answer) && self.server.reads_the_same_in(first, feature)
    }

    fn held_under(&self, number: &str, feature: &Json, own: Option<&str>) -> String {
        let with_id = own.filter(|_| !self.apart.is_empty()).map(|own| format!("{number}\u{1e}{own}"));
        with_id.filter(|key| self.seen.get(key).is_some_and(|held| self.features[held.at]["properties"] == feature["properties"] || self.is_told_again(held, feature))).unwrap_or_else(|| number.to_owned())
    }

    fn take(&mut self, mut feature: Json) -> String {
        let number = self.server.known_as(&feature);
        let own = meaning::text(&feature["id"]);
        self.renumbers |= own.as_deref().is_some_and(made_up_for_this_answer);
        let key = self.held_under(&number, &feature, own.as_deref());
        if let Some(held) = self.seen.get(&key).filter(|held| self.is_told_again(held, &feature)) {
            feature["properties"] = self.features[held.at]["properties"].clone();
        }
        let Some(known) = self.seen.get_mut(&key) else {
            self.seen.insert(key, Held { at: self.features.len(), answer: self.answers, called: number.clone() });
            self.features.push(feature);
            return number;
        };
        let (first, id) = (known.at, known.called.clone());
        let held = &mut self.features[first];
        let another_row_of_the_file = self.reads_whole_file && known.answer == self.answers && *held == feature;
        if another_row_of_the_file {
            self.features.push(feature);
            return format!("{number}\u{1e}row {}", self.features.len());
        }
        let rounded_anew = known.answer != self.answers && crate::sources::city::is_the_same_but_for_rounding(held, &feature);
        if (*held == feature || rounded_anew) && !self.crowded.contains(&number) {
            known.answer = self.answers;
            self.duplicates += 1;
            return id;
        }
        let told_as = own.clone().filter(|_| !self.sent_twice);
        let holds_this = held["geometry"] == feature["geometry"] && held["properties"] == feature["properties"];
        let another_id = own.is_some() && held["id"] != feature["id"] && !held["id"].is_null();
        if holds_this && another_id {
            let gone = meaning::text(&held["id"]).zip(self.whole_answer.as_ref()).is_some_and(|(id, here)| !here.contains(&id));
            self.renumbers |= gone;
        }
        let piece = format!("{number}\u{1e}{}\u{1e}{}", feature["geometry"], feature["properties"]);
        let told = self.told.entry(piece.clone()).or_default();
        if holds_this && told.is_empty() && known.answer == self.answers {
            told.push(meaning::text(&held["id"]).filter(|_| !self.sent_twice));
        }
        let nth = told.iter().position(|o| *o == told_as).unwrap_or_else(|| {
            told.push(told_as);
            told.len() - 1
        });
        let copies = self.copies.entry(piece.clone()).or_insert(usize::from(holds_this));
        let called = match nth {
            0 if holds_this => id.clone(),
            0 => piece.clone(),
            nth => format!("{piece}\u{1e}{nth}"),
        };
        if nth < *copies {
            self.duplicates += 1;
            return called;
        }
        if nth > 0 || another_id && (self.crowded.contains(&number) || !joinable(held, &feature)) {
            *copies += 1;
            self.crowded.insert(number);
            self.features.push(feature);
            return called;
        }
        if let Some(own) = own.filter(|_| another_id && !self.renumbers) {
            *copies = 1;
            let at = self.features.len();
            self.seen.insert(format!("{number}\u{1e}{own}"), Held { at, answer: self.answers, called: piece.clone() });
            self.apart.push(Apart { number, first, at });
            self.features.push(feature);
            return piece;
        }
        let joined = if held["properties"] == feature["properties"] { join(&mut held["geometry"], &feature["geometry"]) } else { None };
        match joined {
            Some(Joined::Already(0)) => {
                self.duplicates += 1;
                id
            }
            Some(Joined::Already(part)) => {
                self.duplicates += 1;
                format!("{id}\u{1e}{part}")
            }
            Some(Joined::Added) => {
                self.joined += 1;
                *copies = 1;
                piece
            }
            None => {
                if self.conflicts.insert(number.clone()) {
                    let (form, layer) = (self.server.form, self.server.layer.name.as_str());
                    let id = match meaning::identifier_of(form, layer, &feature) {
                        Some(_) => meaning::named_or_row(meaning::shown_name(form, layer, &feature).as_deref(), first),
                        None if columns::has_address(&number) => meaning::named_or_row(None, first),
                        None => number.trim_start_matches(WITHOUT_ITS_NUMBER).replace('\u{1f}', "/"),
                    };
                    self.short.push(Short::Conflict { id });
                }
                format!("{UNDER_A_USED_NUMBER}{feature}")
            }
        }
    }

    fn join_what_was_renumbered(&mut self) {
        if !self.renumbers {
            return;
        }
        let mut gone = BTreeSet::new();
        for Apart { number, first, at } in std::mem::take(&mut self.apart) {
            if self.crowded.contains(&number) {
                continue;
            }
            let piece = self.features[at]["geometry"].take();
            match join(&mut self.features[first]["geometry"], &piece) {
                Some(Joined::Added) => self.joined += 1,
                Some(Joined::Already(_)) => self.duplicates += 1,
                None => {
                    self.features[at]["geometry"] = piece;
                    continue;
                }
            }
            gone.insert(at);
        }
        let mut at = 0;
        self.features.retain(|_| {
            at += 1;
            !gone.contains(&(at - 1))
        });
    }

    fn cutting_helps(&mut self, room_to_spare: bool, barren: u32) -> bool {
        let helps = if room_to_spare {
            barren <= CUTS_OF_AN_ANSWER_WITH_ROOM_TO_SPARE
        } else {
            self.full_without_gain += 1;
            self.full_without_gain <= DEEPEST
        };
        if !helps && !self.short.contains(&Short::NeverSent) {
            self.short.push(Short::NeverSent);
        }
        helps
    }

    fn split(&mut self, session: &mut dyn Session, bbox: [f64; 4], depth: u32, barren: u32, counted: bool, ids: &mut BTreeSet<String>) {
        self.splits += 1;
        for quarter in quarters(bbox) {
            ids.extend(self.gather(session, quarter, depth + 1, barren, counted).1);
            if self.stopped {
                break;
            }
        }
    }

    fn smaller_answers(&mut self, session: &mut dyn Session, bbox: [f64; 4], well: fn(&Part) -> bool) -> bool {
        let mut inner = bbox;
        for _ in 0..PROBES {
            inner = middle(inner);
            if well(&session.fetch(inner, 1)) {
                self.largest_answered = self.largest_answered.max(size(inner));
                return true;
            }
        }
        false
    }

    fn silent_about(&mut self, session: &mut dyn Session, bbox: [f64; 4]) -> bool {
        if size(bbox) <= self.largest_answered || self.server.form.limits.max_area.is_some() {
            return false;
        }
        self.silent = self.silent || self.smaller_answers(session, bbox, |part| !part.features.is_empty());
        self.silent
    }

    fn refused_for_size(&mut self, session: &mut dyn Session, bbox: [f64; 4]) -> bool {
        self.answered = self.answered || self.smaller_answers(session, bbox, |part| part.end.answered());
        self.answered
    }

    fn gather(&mut self, session: &mut dyn Session, bbox: [f64; 4], depth: u32, barren: u32, counted: bool) -> (Option<u64>, BTreeSet<String>) {
        let mut ids = BTreeSet::new();
        if self.room() == 0 {
            self.stop(Short::Limit { most: self.most });
            return (None, ids);
        }
        let too_large = self.server.form.limits.max_area.zip(square_metres(bbox, session.area_crs())).is_some_and(|(most, asked)| asked > most);
        if too_large && depth < DEEPEST {
            self.split(session, bbox, depth, barren, counted, &mut ids);
            return (None, ids);
        }
        let divisible = depth < DEEPEST && session.divisible();
        let part = session.fetch(bbox, self.room()).told(self.server);
        self.north_first = session.north_first();
        self.reads_whole_file = session.has_the_whole_layer();
        self.answers += 1;
        self.told.clear();
        let room_to_spare = part.end == End::All && part.features.len() < self.fullest;
        self.fullest = self.fullest.max(part.features.len());
        self.sent_twice = part.matched.is_some_and(|counted| part.features.len() as u64 > counted);
        let whole = part.end == End::All && part.matched.is_none_or(|counted| part.features.len() as u64 == counted);
        let features: Vec<Json> = part.features.into_iter().map(|f| self.read(f)).collect();
        self.whole_answer = whole.then(|| features.iter().filter_map(|f| meaning::text(&f["id"])).collect());
        self.notice_shared_numbers(&features);
        let known = self.features.len() + self.joined;
        for feature in features {
            ids.insert(self.take(feature));
        }
        let gained = self.features.len() + self.joined > known;
        if gained {
            self.full_without_gain = 0;
        }
        let barren = if gained { 0 } else { barren + 1 };
        let received = ids.len() as u64;
        self.answered |= part.end.answered();
        if received > 0 {
            self.largest_answered = self.largest_answered.max(size(bbox));
        }
        let empty = received == 0 && part.matched.unwrap_or_default() == 0;
        let matched = part.matched.filter(|_| !empty);
        let short_of_count = matched.is_some_and(|n| received < n);
        let repeated = part.end == End::Repeated;
        let split = match part.end {
            End::Cancelled => {
                self.stop(Short::Cancelled);
                false
            }
            End::Failed(error) if error.is_refusal() => {
                let smaller = divisible && self.refused_for_size(session, bbox);
                if !smaller {
                    self.stop(Short::Failed { error });
                }
                smaller
            }
            End::Failed(error) if received == 0 || !divisible || error.ends_the_asking() => {
                self.stop(Short::Failed { error });
                false
            }
            End::All if empty => divisible && self.silent_about(session, bbox),
            End::All if !short_of_count => false,
            _ if self.room() == 0 => {
                self.stop(Short::Limit { most: self.most });
                false
            }
            End::Failed(error) => {
                self.failed.get_or_insert(error);
                true
            }
            _ if divisible => true,
            _ if matched.is_some() => false,
            _ if repeated => {
                self.short.push(Short::Repeated { received });
                false
            }
            _ => {
                self.short.push(Short::Capped { received });
                false
            }
        };
        let split = split && (empty || gained || self.cutting_helps(room_to_spare, barren));
        if split {
            self.split(session, bbox, depth, barren, counted || matched.is_some(), &mut ids);
        }
        let received = ids.len() as u64;
        let conflicting = ids.iter().filter(|id| id.starts_with(UNDER_A_USED_NUMBER)).count() as u64;
        match matched.filter(|_| !counted) {
            Some(expected) if received < expected => self.short.push(Short::Fewer { expected, received }),
            Some(expected) if received - conflicting > expected => self.short.push(Short::More { expected, received }),
            _ => {}
        }
        (if empty && !split { part.matched } else { matched }, ids)
    }
}

pub(crate) fn server<'a>(request: &Request<'a>) -> Result<Server<'a>, Fault> {
    let form = request.form;
    let layer = form.layer(request.layer).ok_or_else(|| {
        let names: Vec<&str> = form.layers.iter().map(|l| l.name.as_str()).collect();
        format!("{} · {} {}", request.layer, tr("geen laag van dit formulier; het kent", "not a layer of this form; it knows"), names.join(", "))
    })?;
    Ok(Server::new(form, layer, request.key, request.cancelled).within(Some(request.area.clone())).sharing(request.together).telling(request.progress).asking_before_much(!request.large))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counted {
    pub objects: Option<u64>,
    pub before_filter: bool,
    pub bytes: Option<u64>,
    pub coming: Option<u64>,
}

impl Counted {
    pub fn with(self, other: Counted) -> Counted {
        let sum = |a: Option<u64>, b: Option<u64>| a.zip(b).map(|(a, b)| a + b);
        Counted { objects: sum(self.objects, other.objects), before_filter: self.before_filter || other.before_filter, bytes: sum(self.bytes, other.bytes), coming: sum(self.coming, other.coming) }
    }

    pub fn size_says(&self) -> Option<String> {
        let (bytes, coming) = self.bytes.zip(self.coming)?;
        Some(format!("{} {}, {} {}", megabytes(bytes), tr("uit de bron nodig", "needed from the source"), tr("waarvan nog op te halen:", "still to fetch:"), megabytes(coming)))
    }

    pub fn says(&self) -> String {
        let objects = self.objects.map(|n| format!("{n} {}", tr("objecten", "objects")));
        objects.into_iter().chain(self.size_says()).collect::<Vec<_>>().join("; ")
    }

    pub fn told(&self, several: bool, area: &str) -> String {
        let only_when_fetched = tr("Hoeveel het er zijn, zegt deze bron pas bij het ophalen.", "This source tells how many there are only when they are fetched.");
        let still_to_fetch = tr("nodig; nog op te halen:", "from the source; still to fetch:");
        match (self.objects, self.bytes.zip(self.coming)) {
            (Some(n), Some((whole, coming))) => format!("{n} {} {area}. {} {}{}, {still_to_fetch} {}.", tr("objecten in", "objects in"), tr("Daarvoor is", "That takes"), if several { tr("hoogstens ", "at most ") } else { "" }, megabytes(whole), megabytes(coming)),
            (Some(n), None) => format!("{} {n} {} {area}{}.", tr("De leverancier meldt", "The supplier reports"), tr("objecten in", "objects in"),
                if self.before_filter { tr(", geteld vóór het filter van de bron; er kunnen er minder in de tekening komen", ", counted before the source's filter; fewer may come into the drawing") } else { "" }),
            (None, Some((whole, coming))) => format!("{only_when_fetched} {} {} {still_to_fetch} {}.", tr("Daarvoor is minstens", "That takes at least"), megabytes(whole), megabytes(coming)),
            (None, None) => only_when_fetched.into(),
        }
    }
}

pub fn megabytes(bytes: u64) -> String {
    let text = format!("{:.1} MB", bytes as f64 / 1e6);
    if crate::lang::current() == crate::lang::Lang::Nl { text.replace('.', ",") } else { text }
}

pub const LOOKED_AROUND_METRES: f64 = 100.0;

pub type Sought = BTreeMap<String, Vec<Json>>;

pub struct Traced {
    pub features: Vec<Json>,
    pub anywhere: bool,
    pub unasked: BTreeSet<String>,
}

pub fn trace(request: &Request, areas: &[Area], sought: &Sought, delivered: Option<&Json>) -> Result<Traced, Fault> {
    let named = |f: &Json| meaning::identifier_of(request.form, request.layer, f);
    let is_sought = |f: &Json| named(f).is_some_and(|id| sought.contains_key(&id));
    let mut around = Vec::new();
    let delivered = match delivered {
        Some(delivered) => delivered.clone(),
        None => {
            around = delivered_around(request, areas)?;
            around.iter().find(|f| named(f).is_some()).cloned().ok_or_else(|| tr("de bron leverde ook rondom het gebied niets met een kenmerk", "the source delivered nothing with an identifier around the area either"))?
        }
    };
    if let Some(Answered { mut features, unasked }) = asked_by_identifier(request, areas, sought, &delivered)? {
        features.retain(is_sought);
        return Ok(Traced { features, anywhere: true, unasked });
    }
    if around.is_empty() {
        around = delivered_around(request, areas)?;
    }
    around.retain(is_sought);
    Ok(Traced { features: around, anywhere: false, unasked: BTreeSet::new() })
}

fn whole(answer: Delivery) -> Result<Vec<Json>, Fault> {
    match answer.short.first() {
        Some(short) => Err(short.says().into()),
        None if !answer.complete => Err(tr("het antwoord van de bron was niet compleet", "the source's answer was not complete").into()),
        None => Ok(answer.features),
    }
}

fn delivered_around(request: &Request, areas: &[Area]) -> Result<Vec<Json>, Fault> {
    let mut features = Vec::new();
    for area in areas {
        features.extend(whole(fetch_with_people(Request { area: area.grown(LOOKED_AROUND_METRES), ..*request })?)?);
    }
    Ok(features)
}

fn filters_there(request: &Request, fields: &[String]) -> Result<bool, Fault> {
    let server = server(request)?;
    let session = server.open()?;
    let there = session.filtered_there();
    Ok(session.divisible() && fields.iter().all(|field| there.iter().any(|f| f.field == *field)))
}

fn written_like(value: &Json, delivered: &Json) -> Option<Json> {
    match (value.is_number(), delivered.is_number()) {
        (false, true) => serde_json::from_str(&meaning::id(value)?).ok().filter(Json::is_number),
        (true, false) => meaning::id(value).map(Json::from),
        _ => (!value.is_null()).then(|| value.clone()),
    }
}

struct Answered {
    features: Vec<Json>,
    unasked: BTreeSet<String>,
}

fn asked_by_identifier(request: &Request, areas: &[Area], sought: &Sought, delivered: &Json) -> Result<Option<Answered>, Fault> {
    const FAR_METRES: f64 = 100_000.0;
    const AT_ONCE: usize = 50;
    let named = |f: &Json| meaning::identifier_of(request.form, request.layer, f);
    let fields = request.form.meaning(request.layer).map(|m| m.identifier.clone()).unwrap_or_default();
    if request.form.limits.max_area.is_some() || fields.iter().any(|field| field == form::OWN_ID) {
        return Ok(None);
    }
    let control: Vec<Json> = fields.iter().map(|field| delivered["properties"][field].clone()).collect();
    let mut unasked = BTreeSet::new();
    let mut askable: Vec<Vec<Json>> = Vec::new();
    for (identifier, parts) in sought {
        let as_sent = parts.iter().filter_map(Json::as_str).all(|part| !people::stands_for_an_address(part));
        let stored = as_sent && parts.len() == fields.len() && meaning::identifier_from(parts).as_ref() == Some(identifier);
        match parts.iter().zip(&control).map(|(part, delivered)| written_like(part, delivered)).collect::<Option<Vec<_>>>().filter(|_| stored) {
            Some(parts) => askable.push(parts),
            None => {
                unasked.insert(identifier.clone());
            }
        }
    }
    let asking_for = |some: &[Vec<Json>]| {
        let mut form = request.form.clone();
        form.filter.extend(fields.iter().enumerate().map(|(at, field)| {
            let mut values: Vec<Json> = Vec::new();
            for value in some.iter().chain([&control]).map(|parts| &parts[at]) {
                if !values.contains(value) {
                    values.push(value.clone());
                }
            }
            Filter { field: field.clone(), op: Op::In, value: Some(Json::Array(values)) }
        }));
        form
    };
    let area = Area::around(areas)?.grown(FAR_METRES);
    if !filters_there(&Request { form: &asking_for(&[]), area: area.clone(), ..*request }, &fields)? {
        return Ok(None);
    }
    let mut features = Vec::new();
    for some in askable.chunks(AT_ONCE) {
        let answer = whole(fetch_with_people(Request { form: &asking_for(some), area: area.clone(), ..*request })?)?;
        if !answer.iter().any(|f| named(f) == named(delivered)) {
            return Err(tr("de bron gaf een object dat net geleverd is niet terug toen ernaar gevraagd werd", "the source did not return an object it had just delivered when asked for it").into());
        }
        features.extend(answer);
    }
    Ok(Some(Answered { features, unasked }))
}

pub fn count(request: Request) -> Result<Counted, Fault> {
    match counted(request) {
        Err(Fault::Large { bytes, .. }) => Ok(Counted { bytes: Some(bytes), coming: Some(bytes), ..Counted::default() }),
        counted => counted,
    }
}

pub fn count_layers(form: &Form, layers: &[String], area: &Area, key: Option<&str>, cancelled: &dyn Fn() -> bool) -> Result<Counted, Fault> {
    let draft = super::draft_copy::Draft::counting(form);
    if let Some(n) = draft.as_ref().and_then(|draft| draft.count(layers, area)) {
        return Ok(Counted { objects: Some(n), ..Counted::default() });
    }
    let together = Together::of(layers);
    let mut total: Option<Counted> = None;
    for layer in layers {
        let counted = count(Request { form, layer, together: &together, area: area.clone(), key, most: None, large: false, cancelled, progress: &|_| {} })?;
        total = Some(total.map_or(counted, |sum| sum.with(counted)));
    }
    Ok(total.unwrap_or_default())
}

fn counted(request: Request) -> Result<Counted, Fault> {
    let server = server(&request)?;
    match server.technique()?.count(&server) {
        Some(counted) => counted.map_err(|fault| server.told(fault)),
        None => fetch_with_people(Request { most: Some(1), ..request }).map(|delivery| {
            let there = |filter: &Filter| delivery.notes.iter().any(|n| matches!(n, Note::FilteredThere { fields } if fields.contains(&filter.field)));
            let counted_all = !delivery.short.iter().any(|s| matches!(s, Short::Limit { .. }));
            Counted { objects: delivery.count, before_filter: !counted_all && !delivery.asked.filter.iter().all(there), ..Counted::default() }
        }),
    }
}

pub fn fetch(request: Request) -> Result<Delivery, Fault> {
    let (form, layer) = (request.form, request.layer);
    let mut delivery = fetch_with_people(request)?;
    people::leave_out(form, layer, &mut delivery.features);
    Ok(delivery)
}

pub fn fetch_with_people(request: Request) -> Result<Delivery, Fault> {
    let at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let form = request.form;
    let server = server(&request)?;
    let layer = server.layer;
    let mut session = server.open()?;
    let crs = form.crs.clone().unwrap_or_else(|| session.crs().to_owned());
    let area_crs = form.crs.clone().filter(|_| form.request_crs.is_none()).unwrap_or_else(|| session.area_crs().to_owned());
    let stored = session.stored().map(str::to_owned);
    let served = crs::Served { crs: &crs, stored: stored.as_deref() };
    let reach = reach(&request, served);
    let (boxes, approximate) = boxes_in(&reach, &area_crs)?;
    let (keep, approximately) = if area_crs == crs { (boxes.clone(), approximate) } else { boxes_in(&reach, &crs)? };
    let mut run = Run {
        server: &server,
        north_first: session.north_first(),
        most: [request.most, form.limits.max_objects].into_iter().flatten().min().unwrap_or(u64::MAX),
        features: Vec::new(),
        seen: BTreeMap::new(),
        copies: BTreeMap::new(),
        told: BTreeMap::new(),
        crowded: BTreeSet::new(),
        apart: Vec::new(),
        renumbers: false,
        whole_answer: None,
        answers: 0,
        sent_twice: false,
        reads_whole_file: false,
        conflicts: BTreeSet::new(),
        duplicates: 0,
        joined: 0,
        splits: 0,
        full_without_gain: 0,
        fullest: 0,
        largest_answered: 0.0,
        answered: false,
        silent: false,
        failed: None,
        short: Vec::new(),
        stopped: false,
    };
    let mut count = Some(0);
    for &b in &boxes {
        let (matched, _) = run.gather(session.as_mut(), b, 0, 0, false);
        count = count.zip(matched).map(|(a, b)| a + b);
        if run.stopped {
            break;
        }
    }
    let failed = run.short.iter().find_map(|short| if let Short::Failed { error } = short { Some(error) } else { None });
    if let Some(error) = failed.filter(|error| !session.divisible() || matches!(error, Fault::Asks(_))) {
        return Err(error.clone());
    }
    run.join_what_was_renumbered();
    run.short.extend(session.left_out().into_iter().map(|short| short.told(&server)));
    let mut notes = Vec::new();
    let mut counted = session.take_filter_counts().into_iter();
    let there = session.filtered_there();
    if !there.is_empty() {
        notes.push(Note::FilteredThere { fields: there.iter().map(|f| f.field.clone()).collect() });
    }
    for (approximate, to) in [(approximate, &area_crs), (approximately && area_crs != crs, &crs)] {
        if approximate {
            notes.push(Note::AreaApproximate { from: request.area.crs.clone(), to: to.clone() });
        }
    }
    notes.extend(session.notes());
    notes.extend(server.sheet_order.get().note().map(|says| Note::SheetOrder { says }));
    let updated = match &form.updated {
        Some(by_form) => updated_by_form(&server, by_form).map_err(|error| notes.push(Note::UpdatedUnread { error: server.told(error) })).ok(),
        None => session.updated(),
    };
    let struggled = run.failed.is_some();
    if let Some(error) = run.failed.take() {
        notes.push(Note::PageFailed { error });
    }
    if run.splits > 0 {
        notes.push(Note::Split { boxes: run.splits });
    }
    if run.duplicates > 0 {
        notes.push(Note::Duplicates { dropped: run.duplicates });
    }
    if run.joined > 0 {
        notes.push(Note::Joined { parts: run.joined });
    }
    let mut features = run.features;
    let place = |feature: &Json, flip: bool| {
        let mut e = None;
        extent(&feature["geometry"]["coordinates"], &Some, &mut e);
        e.map(|[a, b, c, d]| if flip { [b, a, d, c] } else { [a, b, c, d] })
    };
    let inside = |e: Option<[f64; 4]>| e.is_none_or(|e| keep.iter().any(|b| meets(e, *b)));
    let fits = features.iter().filter(|f| inside(place(f, false))).count();
    let flipped = features.iter().filter(|f| inside(place(f, true))).count();
    if !features.is_empty() && fits == 0 && flipped > 0 {
        return Err(Fault::Axes(format!("{crs} · {}", tr(
            "De coördinaten komen met omgedraaide assen: geen enkel object ligt in het gebied, omgedraaid wel. Zet axis_order in het formulier.",
            "The coordinates come with swapped axes: no object lies in the area, swapped they do. Set axis_order in the form."))));
    }
    let into_area = request.form.placing(request.layer, &Placement::default(), served, &request.area.crs).ok().filter(|t| t.certainty() != Accuracy::Unknown);
    let on_the_globe = crs::is_geographic(&request.area.crs);
    let around_the_globe = if on_the_globe { globe::every_turn(request.area.bbox) } else { vec![request.area.bbox] };
    let is_bent_onto_the_globe = on_the_globe && !crs::is_geographic(served.crs);
    let in_area = |feature: &Json| match &into_area {
        Some(t) => {
            let (mut e, first) = (None, Cell::new(None));
            let through = |p| t.probe(p).ok().map(|p| if is_bent_onto_the_globe { globe::beside(first.get().unwrap_or_else(|| { first.set(Some(p)); p }), p) } else { p });
            extent(&feature["geometry"]["coordinates"], &through, &mut e);
            e.is_none_or(|e| around_the_globe.iter().any(|area| meets(e, *area) && reaches(&feature["geometry"], &through, *area).unwrap_or(true)))
        }
        None => inside(place(feature, false)),
    };
    let before = features.len();
    features.retain(in_area);
    let beside = before - features.len();
    if beside > 0 {
        notes.push(Note::Outside { dropped: beside });
    }
    let mut cut = run.joined + beside;
    let mut left_out = Vec::new();
    if let Some(note) = others_told_the_same(&mut features, &server) {
        cut += if let Note::TakenAsOne { dropped } = note { dropped } else { 0 };
        notes.push(note);
    }
    for filter in server.filters() {
        let unchecked = features.iter().any(|f| f["properties"].get(&filter.field).is_none());
        let before = features.len();
        let out = counted.next().unwrap_or_default().apply(filter, &mut features);
        cut += before - features.len();
        if filter.drops_empty() && out.empty > 0 {
            notes.push(Note::EmptyFiltered { field: filter.field.clone(), count: Some(out.empty as u64) });
        }
        if out.objects > 0 {
            notes.push(Note::FilteredHere { field: filter.field.clone(), dropped: out.objects });
            left_out.push(out);
        }
        if unchecked {
            notes.push(Note::Unchecked { field: filter.field.clone() });
        }
    }
    let filtered: usize = left_out.iter().map(|out| out.objects).sum();
    let honoured = !notes.iter().any(|n| matches!(n, Note::FilteredHere { field, .. } if there.iter().any(|f| f.field == *field)));
    let asks_on = !struggled && !run.stopped && session.empty_is_an_omission();
    let (mut more, mut known) = (!there.is_empty() || !run.short.is_empty(), false);
    if asks_on && features.is_empty() && !there.is_empty() && run.short.is_empty() && request.most.is_none() {
        if let Some((out, unfinished)) = left_out_at_the_supplier(&request) {
            (left_out, more, known) = (out, unfinished, true);
        }
    }
    if features.is_empty() && (known || !left_out.is_empty()) {
        notes.retain(|note| !matches!(note, Note::EmptyFiltered { .. }));
    } else if asks_on && honoured {
        notes.extend(left_out_for_being_empty(session.as_ref(), &there, &boxes));
    }
    features.iter_mut().for_each(people::number_without_address);
    if form.meaning(&layer.name).is_some_and(form::Meaning::numbered_by_own_id) {
        notes.extend(number_by_own_id(&mut features).err());
    }
    if features.is_empty() && (run.short.is_empty() || beside + filtered > 0) {
        let covers = form.coverage.as_ref().map(|c| c.bbox);
        let covers = covers.filter(|covers| request.area.lonlat().is_some_and(|asked| !globe::meet(asked, *covers)));
        let unseen = covers.is_none() && run.short.is_empty() && session.misses_enclosing_areas();
        notes.push(Note::NothingHere { covers, beside, filtered, left_out, more });
        notes.extend(unseen.then_some(Note::EnclosingAreaUnseen));
    }
    let read_once = boxes.len() == 1 && run.splits == 0 && run.short.iter().all(|short| matches!(short, Short::Limit { .. }));
    let outside = session.outside().filter(|_| read_once).map(|outside| outside.and(OutsideRows { beside: beside as u64, ..OutsideRows::default() }));
    let asked = Asked {
        area: request.area,
        crs: area_crs,
        boxes,
        filter: server.filters().into_iter().cloned().collect(),
        urls: server.urls.take(),
        requests: server.requests.get(),
    };
    Ok(Delivery {
        id: uuid::Uuid::new_v4().to_string(),
        form: form.key(),
        layer: layer.name.clone(),
        crs,
        stored,
        asked,
        at,
        updated,
        features,
        count: count.filter(|_| cut == 0 || !run.short.iter().any(|s| matches!(s, Short::Limit { .. }))).map(|n| n.saturating_sub(cut as u64)),
        complete: run.short.is_empty(),
        short: run.short,
        notes,
        outside,
    })
}
