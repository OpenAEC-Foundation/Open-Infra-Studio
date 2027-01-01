use ocs_plugin_api::host::codec::{EntityType, Handle};
use serde::Serialize;

use crate::bridge;
use crate::civiel::heights::HeightReference;
use crate::gis::site::Site;
use crate::lang::{tr, tr_format};
use crate::sources::fetch::Area;
use crate::sources::form::{Form, Subject};
use crate::sources::{heights, image, points};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    FinestOfSource,
    Asked,
    AsDelivered,
    AsNamed,
    OurChoice,
    SourceHasNoFiner,
    LargeArea,
    FinerIsMissing,
    FinerWasBlank,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unit {
    Heights,
    Pixels,
    Points,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Detail {
    pub finest: Option<f64>,
    pub asked: Option<f64>,
    pub used: f64,
    pub why: Why,
    pub unit: Unit,
    pub count: u64,
    pub parts: u64,
    pub requests: u64,
    pub megabytes: f64,
    pub megabytes_kept: f64,
    pub lighter: Option<f64>,
    pub finest_up_to: Option<f64>,
    pub fetches_much: bool,
    pub most_here: Option<u64>,
    pub lacks_colours: bool,
    #[serde(skip)]
    pub square_metres: Option<f64>,
}

pub fn resolutions_named(name: &str) -> Vec<f64> {
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '_').map(|word| word.trim_matches(|c: char| !c.is_alphanumeric())).collect();
    let figure = |word: &str| word.split('-').next()?.replace(',', ".").parse::<f64>().ok().filter(|number| *number > 0.0);
    let apart = words.windows(2).filter_map(|pair| match pair[1] {
        "cm" => figure(pair[0]).map(|centimetres| centimetres / 100.0),
        "m" => figure(pair[0]),
        _ => None,
    });
    let together = words.iter().filter_map(|word| {
        let word = word.to_lowercase();
        figure(word.strip_suffix("cm").or_else(|| word.strip_prefix("dop"))?).map(|centimetres| centimetres / 100.0)
    });
    apart.chain(together).collect()
}

pub fn finest_named(form: &Form) -> Option<f64> {
    let names = form.name.values().chain(form.label.values()).chain(form.layers.iter().map(|layer| &layer.name));
    names.flat_map(|name| resolutions_named(name)).filter(|_| form.subject == Some(Subject::Aerial)).min_by(f64::total_cmp)
}

pub fn size(metres: f64) -> String {
    format!("{} m", crate::sources::draft::number(metres))
}

pub fn spacing(metres: f64) -> String {
    if metres > 0.0 { tr_format!("één punt per {}", "one point per {}", size(metres)) } else { tr("alle punten", "all points").to_owned() }
}

pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let first = digits.len() % 3;
    let groups = digits.as_bytes()[first..].chunks(3).map(|c| String::from_utf8_lossy(c).into_owned());
    let head = (first > 0).then(|| digits[..first].to_owned());
    head.into_iter().chain(groups).collect::<Vec<_>>().join("\u{202f}")
}

impl Detail {
    pub fn needs_a_word(&self) -> bool {
        matches!(self.why, Why::SourceHasNoFiner | Why::FinerIsMissing | Why::FinerWasBlank) || self.lighter.is_some() || self.fetches_much || self.most_here.is_some()
    }

    pub fn called(&self, metres: f64) -> String {
        if self.unit == Unit::Points { spacing(metres) } else { size(metres) }
    }

    fn takes_every_point(&self) -> bool {
        self.unit == Unit::Points && self.used == 0.0
    }

    pub fn fetching_it_all(&self) -> String {
        if self.takes_every_point() { tr("Toch alle punten ophalen", "Fetch all points anyway").to_owned() } else { format!("{} {}", tr("Toch alles op", "Fetch all of it at"), self.called(self.used)) }
    }

    pub fn too_many_here(&self) -> Option<String> {
        let most = self.most_here?;
        let fits = self.lighter.map(|lighter| tr_format!("Wat wel past: {}, met RESOLUTION={}.", "What does fit: {}, with RESOLUTION={}.", spacing(lighter), crate::sources::draft::number(lighter)));
        let [points, most] = [self.count, most].map(crate::hoogte::millions);
        Some(tr_format!(
            "Dit gebied heeft zo ongeveer {points} miljoen punten. In het vrije geheugen van deze computer passen er nu ongeveer {most} miljoen. {} Of kies een kleiner gebied, of minder soorten punten. Er is niets opgehaald.",
            "This area holds about {points} million points this way. The free memory of this computer now has room for about {most} million. {} Or choose a smaller area, or fewer kinds of points. Nothing was fetched.",
            fits.unwrap_or_default(),
        ))
    }

    pub fn confirmed(self, large: bool, leaves_kinds_out: bool) -> Result<Detail, String> {
        if let Some(too_many) = self.too_many_here().filter(|_| !leaves_kinds_out) {
            return Err(too_many);
        }
        match self.lighter.filter(|_| !large) {
            None if self.fetches_much && !large => Err(tr_format!("{} Dat is veel om op te halen, en het is nog niet gebeurd. Toch ophalen: LARGE=yes.", "{} That is a lot to fetch, and it has not been done yet. To fetch it anyway: LARGE=yes.", self.says())),
            None => Ok(self),
            Some(lighter) => Err(tr_format!("{} Dat is veel, en het is nog niet opgehaald. {}: LARGE=yes. Lichter: RESOLUTION={} ({}).", "{} That is a lot, and it has not been fetched yet. {}: LARGE=yes. Lighter: RESOLUTION={} ({}).", self.says(), self.fetching_it_all(), lighter, self.called(lighter))),
        }
    }

    pub fn reason(&self) -> String {
        let used = self.called(self.used);
        let asked = self.asked.map(size).unwrap_or_default();
        match self.why {
            Why::FinestOfSource => tr_format!("Dit gebied komt op {}, het fijnste dat de bron heeft.", "This area comes at {}, the finest the source has.", used),
            Why::AsDelivered => tr_format!("Dit gebied komt op {}, zoals de dienst het levert.", "This area comes at {}, as the service delivers it.", used),
            Why::AsNamed if self.asked.is_some() => tr_format!("Gekozen is {}, maar de naam van de bron noemt niets fijners dan {}.", "{} was chosen, but the name of the source mentions nothing finer than {}.", asked, used),
            Why::AsNamed => tr_format!("Dit gebied komt op {}, het fijnste dat de naam van de bron noemt.", "This area comes at {}, the finest the name of the source mentions.", used),
            Why::OurChoice if self.unit == Unit::Points => tr_format!("Dit gebied komt op {}. Dat kiezen wij. Kies zelf een andere afstand, of 0 voor alle punten.", "This area comes at {}. That is our choice. Choose another distance yourself, or 0 for all points.", used),
            Why::OurChoice => tr_format!("Dit gebied komt op {}. Die maat kiezen wij, want de bron zegt niet hoe fijn hij is. Kies zelf een andere als die beter past.", "This area comes at {}. That size is our choice, as the source does not say how fine it is. Choose another yourself if it suits better.", used),
            Why::Asked if self.takes_every_point() => tr("Alle punten in dit gebied, zoals gekozen.", "All points in this area, as chosen.").to_owned(),
            Why::Asked if self.unit == Unit::Points && self.asked.is_some_and(|asked| asked > self.used) => tr_format!("Gekozen is één punt per {}. De bestanden zijn in stappen opgeslagen; de stap die daaraan voldoet geeft {}.", "One point per {} was chosen. The files are stored in steps; the step that meets it gives {}.", asked, used),
            Why::Asked => tr_format!("Dit gebied komt op {}, zoals gekozen.", "This area comes at {}, as chosen.", used),
            Why::SourceHasNoFiner => tr_format!("Gekozen is {}, maar fijner dan {} levert de bron niet.", "{} was chosen, but the source delivers nothing finer than {}.", asked, used),
            Why::FinerWasBlank => tr_format!("Het fijnere beeld was leeg. De tweede poging was op {} per pixel.", "The finer picture was empty. The second attempt used {} per pixel.", used),
            Why::FinerIsMissing => tr_format!("Een deel van dit gebied heeft de bron niet fijner; het beeld komt op {}.", "The source has part of this area no finer; the image comes at {}.", size(self.used)),
            Why::LargeArea => tr_format!("Dit gebied is groot en komt daarom op {}. Kies zelf een maat of een kleiner gebied voor meer detail.", "This area is large and therefore comes at {}. Choose a size yourself or a smaller area for more detail.", used),
        }
    }

    fn volume(&self) -> String {
        if self.unit == Unit::Points {
            let files = if self.parts == 1 { tr("1 bestand", "1 file").to_owned() } else { tr_format!("{} bestanden", "{} files", self.parts) };
            let fetched = match self.megabytes {
                0.0 => tr("dat al op deze computer staat", "already on this computer").to_owned(),
                megabytes => tr_format!("{} MB om op te halen", "{} MB to fetch", megabytes.ceil()),
            };
            return tr_format!("Ongeveer {} punten uit {files}, {fetched}.", "About {} points from {files}, {fetched}.", thousands(self.count));
        }
        let what = match self.unit {
            Unit::Heights => tr("hoogtes", "heights"),
            Unit::Points => tr("punten", "points"),
            Unit::Pixels => tr("beeldpunten", "pixels"),
        };
        let about = |megabytes: f64| if megabytes < 1.0 { tr("minder dan 1 MB", "less than 1 MB").to_owned() } else { tr_format!("ongeveer {} MB", "about {} MB", megabytes.round()) };
        let megabytes = match self.unit {
            Unit::Heights | Unit::Points => about(self.megabytes),
            Unit::Pixels => tr_format!("{} om op te halen en {} naast de tekening", "{} to fetch and {} beside the drawing", about(self.megabytes), about(self.megabytes_kept)),
        };
        let requests = if self.requests == 1 { tr("1 verzoek", "1 request").to_owned() } else { tr_format!("{} verzoeken", "{} requests", thousands(self.requests)) };
        let parts = match (self.unit, self.parts) {
            (_, 0 | 1) => String::new(),
            (Unit::Pixels, n) => tr_format!(" in {} aansluitende beelden", " in {} adjoining images", n),
            (Unit::Heights | Unit::Points, n) => tr_format!(" in {} aansluitende stukken grond", " in {} adjoining pieces of ground", n),
        };
        format!("{} {what}{parts}, {requests}, {megabytes}.", thousands(self.count))
    }

    pub fn denser_than_told(&self) -> Option<String> {
        const PLAINLY_MORE: f64 = 2.0;
        let per_square_metre = self.count as f64 / self.square_metres.filter(|ground| *ground > 0.0)?;
        (per_square_metre * self.used * self.used > PLAINLY_MORE).then(|| tr_format!("Dat zijn er ongeveer {} per m², meer dan die afstand zegt.", "That is about {} per m², more than that distance suggests.", crate::sources::draft::number(if per_square_metre < 1.0 { per_square_metre } else { per_square_metre.round() })))
    }

    pub fn finer_than_named(&self) -> Option<String> {
        self.finest.filter(|finest| self.used < finest * 0.999).map(|finest| tr_format!("De leverancier noemt {} als het fijnste.", "The supplier names {} as the finest.", size(finest)))
    }

    pub fn says(&self) -> String {
        if self.unit == Unit::Points {
            return [Some(self.reason()), Some(self.volume()), self.denser_than_told()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        }
        let finest = self.finer_than_named().unwrap_or_else(|| match self.finest {
            Some(finest) => tr_format!("De bron is op zijn fijnst {}.", "The source is at its finest {}.", size(finest)),
            None => tr("Hoe fijn de bron is, is niet bekend.", "How fine the source is, is not known.").to_owned(),
        });
        format!("{finest} {} {}", self.reason(), self.volume())
    }
}

const FORM: &str = "oi.source.v1.form";
const LAYER: &str = "oi.source.v1.layer";
const ALTERNATIVE: &str = "oi.source.v1.alternative";
const AREA: &str = "oi.source.v1.area";
const RESOLUTION: &str = "oi.source.v1.resolution";
const USED: &str = "oi.source.v1.used";
const FADE: &str = "oi.source.v1.fade";
const LEGEND: &str = "oi.source.v1.legend";
const CLASSES: &str = "oi.source.v1.classes";
const COLOUR: &str = "oi.source.v1.colour";
const FILES: &str = "oi.source.v1.files";

const TO_SUIT: &str = "auto";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfPoints {
    pub classes: Option<String>,
    pub colour: Option<String>,
    pub files: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub form: String,
    pub layer: Option<String>,
    pub alternative: Option<String>,
    pub area: Area,
    pub resolution: Option<f64>,
    pub used: f64,
    pub fade: u8,
    pub legend: bool,
    pub points: Option<OfPoints>,
}

impl Placed {
    pub fn pairs(&self) -> Vec<(&'static str, String)> {
        let [w, s, e, n] = self.area.bbox;
        let mut pairs = vec![
            (FORM, self.form.clone()),
            (AREA, format!("{w},{s},{e},{n},{}", self.area.crs)),
            (RESOLUTION, self.resolution.map_or_else(|| TO_SUIT.to_owned(), |r| r.to_string())),
            (USED, self.used.to_string()),
        ];
        pairs.extend(self.layer.clone().map(|l| (LAYER, l)));
        pairs.extend(self.alternative.clone().map(|a| (ALTERNATIVE, a)));
        if self.fade > 0 {
            pairs.push((FADE, self.fade.to_string()));
        }
        if self.legend {
            pairs.push((LEGEND, "yes".to_owned()));
        }
        if let Some(of) = self.points.clone() {
            pairs.push((FILES, of.files));
            pairs.extend(of.classes.map(|classes| (CLASSES, classes)));
            pairs.extend(of.colour.map(|colour| (COLOUR, colour)));
        }
        pairs
    }

    pub fn read(e: &EntityType) -> Option<Placed> {
        let value = |key: &str| crate::object_data::value(e, key).map(str::to_owned);
        let area = value(AREA)?;
        let mut parts = area.splitn(5, ',');
        let mut number = || parts.next()?.parse::<f64>().ok();
        let bbox = [number()?, number()?, number()?, number()?];
        Some(Placed {
            form: value(FORM)?,
            layer: value(LAYER),
            alternative: value(ALTERNATIVE),
            area: Area { crs: parts.next()?.to_owned(), bbox },
            resolution: value(RESOLUTION).and_then(|r| r.parse().ok()),
            used: value(USED)?.parse().ok()?,
            fade: value(FADE).and_then(|f| f.parse().ok()).unwrap_or(0),
            legend: value(LEGEND).is_some(),
            points: value(FILES).map(|files| OfPoints { files, classes: value(CLASSES), colour: value(COLOUR) }),
        })
    }

    fn id(&self) -> &str {
        self.form.split('@').next().unwrap_or_default()
    }

    pub fn variant(&self) -> String {
        [Some(self.id()), self.layer.as_deref(), self.alternative.as_deref()].map(Option::unwrap_or_default).join("|")
    }
}

#[derive(Default)]
struct PlacedWhole {
    maps: Vec<Placed>,
    clouds: Vec<points::Standing>,
}

fn placed_whole() -> Result<PlacedWhole, String> {
    let mut found = PlacedWhole::default();
    bridge::visit_query_pages(serde_json::json!({"layer": "GIS-*"}), 500, |e| {
        match Placed::read(&e) {
            Some(placed) if placed.points.is_some() => found.clouds.push(points::Standing { cloud: e.common().handle, placed }),
            Some(placed) if !found.maps.contains(&placed) => found.maps.push(placed),
            _ => {}
        }
        Ok(())
    })?;
    Ok(found)
}

pub(super) fn image_stands(form: &crate::sources::form::Form, alternative: Option<&str>, area: &Area) -> bool {
    const ROUNDED: f64 = 0.01;
    let [w, s, e, n] = area.bbox;
    let near = ROUNDED * (e - w).max(n - s);
    placed_whole().is_ok_and(|placed| {
        placed.maps.iter().any(|p| {
            let [west, south, east, north] = p.area.bbox;
            p.id() == form.id && p.alternative.as_deref() == alternative && p.area.crs == area.crs && west <= w + near && south <= s + near && east >= e - near && north >= n - near
        })
    })
}

struct Ground {
    pieces: Vec<Handle>,
    placed: Placed,
    reference: HeightReference,
}

struct Standing {
    ground: Vec<Ground>,
    images: Vec<Placed>,
    clouds: Vec<points::Standing>,
}

impl Standing {
    fn read() -> Result<Standing, String> {
        let doc = crate::civiel::document_without_selection(&["tin"], &[])?;
        let mut ground: Vec<Ground> = Vec::new();
        for e in doc.model_space_entities().filter(|e| crate::civiel::terrein::terrain_status(e) == Some('B')) {
            let Some(placed) = Placed::read(e) else { continue };
            let id = crate::object_data::value(e, crate::civiel::terrein::TERRAIN_ID);
            let known = |h: &Handle| doc.get_entity(*h).is_some_and(|k| crate::object_data::value(k, crate::civiel::terrein::TERRAIN_ID) == id);
            if ground.iter().flat_map(|of| &of.pieces).any(known) {
                continue;
            }
            match ground.iter_mut().find(|of| of.placed == placed) {
                Some(of) => of.pieces.push(e.common().handle),
                None => ground.push(Ground { pieces: vec![e.common().handle], placed, reference: HeightReference::from_object(e) }),
            }
        }
        let PlacedWhole { maps: images, clouds } = placed_whole()?;
        Ok(Standing { ground, images, clouds })
    }

    fn forms(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.ground.iter().map(|of| &of.placed).chain(&self.images).chain(self.clouds.iter().map(|of| &of.placed)).map(|p| p.id().to_owned()).collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

pub fn updated_by_name() -> Option<String> {
    let forms = Standing::read().ok()?.forms();
    (!forms.is_empty()).then(|| tr_format!("Grond, beelden en puntenwolken haal je opnieuw op met hun naam: {}.", "Ground, images and point clouds are fetched again by name: {}.", forms.iter().map(|id| format!("GIS_UPDATE FORM={id}")).collect::<Vec<_>>().join(", ")))
}

pub fn strips(from: f64, to: f64, most: f64) -> Vec<[f64; 2]> {
    let count = ((to - from) / most - 1e-6).ceil().max(1.0) as usize;
    (0..count).map(|i| [from + i as f64 * most, if i + 1 == count { to } else { from + (i + 1) as f64 * most }]).collect()
}

pub fn delivers(name: &str) -> bool {
    heights::delivers(name) || image::delivers(name) || points::delivers(name)
}

pub(crate) fn update(target: bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args) {
    let refuse = |why: &str| bridge::with_command_context(target.clone(), site.clone(), reply.clone(), || bridge::error(why));
    let Some(here) = site.clone() else {
        return refuse(tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE)."));
    };
    let name = a.str("FORM").unwrap_or_default().to_owned();
    let resolution = match if points::delivers(&name) { points::spacing(a) } else { image::resolution(a) } {
        Ok(resolution) => resolution,
        Err(why) => return refuse(&why),
    };
    let Some(placing) = crate::things::placing() else {
        return refuse(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it."));
    };
    let asked = Again { resolution, large: image::large(a), estimate: crate::things::estimate(a) };
    let target = target.clone();
    std::thread::spawn(move || {
        bridge::with_command_context(target, Some(here.clone()), reply, || {
            let outcome = again(&here, &name, &asked);
            drop(placing);
            match outcome {
                Ok(says) => bridge::info(&says),
                Err(why) => bridge::error(&why),
            }
        });
    });
}

pub enum StandsThere {
    Terrain,
    Objects,
}

pub fn another_reference(source: &str, now: &dyn std::fmt::Display, before: &dyn std::fmt::Display, there: StandsThere, anyway: &str) -> String {
    match there {
        StandsThere::Terrain => tr_format!("{source} geeft nu hoogtes ten opzichte van {now}, en het terrein in de tekening staat ten opzichte van {before}. Het blijft zoals het is. Toch vervangen: {anyway}.", "{source} now gives heights relative to {now}, and the terrain in the drawing is relative to {before}. It stays as it is. To replace it anyway: {anyway}."),
        StandsThere::Objects => tr_format!("{source} geeft nu hoogtes ten opzichte van {now}, en de objecten in de tekening staan ten opzichte van {before}. Ze blijven zoals ze zijn. Toch vervangen: {anyway}.", "{source} now gives heights relative to {now}, and the objects in the drawing are relative to {before}. They stay as they are. To replace them anyway: {anyway}."),
    }
}

struct Again {
    resolution: Option<f64>,
    large: bool,
    estimate: bool,
}

impl Again {
    fn agreed(&self, placed: &Placed) -> bool {
        self.large || self.resolution.is_none_or(|asked| asked >= placed.used * 0.999)
    }
}

enum Wish {
    Ground { replaces: Vec<Handle>, reference: HeightReference, wish: heights::Wish },
    Image(image::Wish),
    Cloud(points::Standing, points::Wish),
}

impl Wish {
    fn detail(&self, site: &Site) -> Result<Detail, String> {
        match self {
            Wish::Ground { wish, .. } => wish.detail(site),
            Wish::Image(wish) => wish.detail(site),
            Wish::Cloud(_, wish) => wish.detail(),
        }
    }

    fn lay(self, site: &Site) -> Result<String, String> {
        match self {
            Wish::Ground { replaces, reference, wish } => {
                crate::gis::terrain::forget_heights(&wish.form);
                let arriving = crate::gis::terrain::Source::of_form(&wish.form, wish.layer.as_deref(), site)?;
                if !reference.datum.is_empty() && arriving.datum.is_some() && reference.datum != arriving.datum() {
                    let anyway = format!("GIS_SOURCE FORM={} REPLACES={}", wish.form.id, replaces.first().copied().map(crate::civiel::api::handle_text).unwrap_or_default());
                    return Err(another_reference(&heights::form_name(&wish.form), &arriving.datum(), &reference.datum, StandsThere::Terrain, &anyway));
                }
                let pieces: Vec<String> = replaces.into_iter().map(crate::civiel::api::handle_text).collect();
                heights::lay(site, wish, &crate::civiel::levering::Choice::Replaces(pieces.join(";")))
            }
            Wish::Image(wish) => image::lay(site, wish, &|m| bridge::post_info(&m)),
            Wish::Cloud(standing, wish) => points::lay(site, &wish, Some(&standing), &|m| bridge::post_info(&m)),
        }
    }
}

fn again(site: &Site, name: &str, asked: &Again) -> Result<String, String> {
    let standing = Standing::read()?;
    let mut wishes = Vec::new();
    if let Some(form) = heights::named(name)? {
        wishes.extend(standing.ground.into_iter().filter(|of| of.placed.id() == form.id).map(|Ground { pieces: replaces, placed, reference }| {
            let agreed = asked.agreed(&placed);
            (agreed, Wish::Ground { replaces, reference, wish: heights::Wish { form: form.clone(), layer: placed.layer, area: placed.area, resolution: asked.resolution.or(placed.resolution), large: true } })
        }));
    } else if let Some(form) = image::named(name)? {
        wishes.extend(standing.images.into_iter().filter(|p| p.id() == form.id).map(|placed| {
            let agreed = asked.agreed(&placed);
            let resolution = asked.resolution.or(placed.resolution).or(Some(placed.used));
            (agreed, Wish::Image(image::Wish { form: form.clone(), alternative: placed.alternative, area: placed.area, resolution, fade: placed.fade, legend: placed.legend, large: true, whole: true }))
        }));
    } else if let Some(form) = points::named(name)? {
        for standing in standing.clouds.into_iter().filter(|of| of.placed.id() == form.id) {
            let wish = points::Wish::again(form.clone(), &standing.placed, asked.resolution, asked.large)?;
            wishes.push((asked.agreed(&standing.placed), Wish::Cloud(standing, wish)));
        }
    }
    if wishes.is_empty() {
        return Err(tr_format!("{} staat niet in deze tekening, of is geplaatst toen het gebied nog niet werd bewaard. Plaats hem met GIS_SOURCE FORM={}.", "{} is not in this drawing, or was placed when the area was not kept yet. Place it with GIS_SOURCE FORM={}.", name, name));
    }
    if asked.estimate {
        return Ok(wishes.iter().map(|(_, wish)| wish.detail(site).map(|detail| detail.says())).collect::<Result<Vec<_>, _>>()?.join(" "));
    }
    for (_, wish) in wishes.iter().filter(|(agreed, _)| !agreed) {
        wish.detail(site)?.confirmed(false, false)?;
    }
    let all = wishes.len();
    let (mut replaced, mut kept) = (Vec::new(), Vec::new());
    for (_, wish) in wishes {
        match wish.lay(site) {
            Ok(says) => replaced.push(says),
            Err(why) => kept.push(why),
        }
        if crate::things::stopping() {
            break;
        }
    }
    match (replaced.len(), kept.is_empty()) {
        (n, _) if n == all => Ok(replaced.join(" ")),
        (0, false) => Err(kept.join(" ")),
        (n, _) => Err([tr_format!("Vernieuwd: {n} van de {all} geplaatste stukken. De rest staat er nog zoals het was.", "Renewed: {n} of the {all} placed pieces. The rest stands as it was."), kept.join(" "), tr("Over wat vernieuwd is:", "About what was renewed:").to_owned(), replaced.join(" ")].iter().filter(|said| !said.is_empty()).cloned().collect::<Vec<_>>().join(" ")),
    }
}
