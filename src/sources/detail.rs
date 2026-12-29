use ocs_plugin_api::host::codec::{EntityType, Handle};
use serde::Serialize;

use crate::bridge;
use crate::civiel::heights::HeightReference;
use crate::gis::site::Site;
use crate::lang::{tr, tr_format};
use crate::sources::fetch::Area;
use crate::sources::form::{Form, Subject};
use crate::sources::{heights, image};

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unit {
    Heights,
    Pixels,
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

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let first = digits.len() % 3;
    let groups = digits.as_bytes()[first..].chunks(3).map(|c| String::from_utf8_lossy(c).into_owned());
    let head = (first > 0).then(|| digits[..first].to_owned());
    head.into_iter().chain(groups).collect::<Vec<_>>().join("\u{202f}")
}

impl Detail {
    pub fn needs_a_word(&self) -> bool {
        matches!(self.why, Why::SourceHasNoFiner | Why::FinerIsMissing) || self.lighter.is_some()
    }

    pub fn confirmed(self, large: bool) -> Result<Detail, String> {
        match self.lighter.filter(|_| !large) {
            None => Ok(self),
            Some(lighter) => Err(tr_format!("{} Dat is veel, en het is nog niet opgehaald. Alles op {} ophalen: LARGE=yes. Lichter: RESOLUTION={} ({}).", "{} That is a lot, and it has not been fetched yet. To fetch all of it at {}: LARGE=yes. Lighter: RESOLUTION={} ({}).", self.says(), size(self.used), lighter, size(lighter))),
        }
    }

    pub fn reason(&self) -> String {
        let used = size(self.used);
        let asked = self.asked.map(size).unwrap_or_default();
        match self.why {
            Why::FinestOfSource => tr_format!("Dit gebied komt op {}, het fijnste dat de bron heeft.", "This area comes at {}, the finest the source has.", used),
            Why::AsDelivered => tr_format!("Dit gebied komt op {}, zoals de dienst het levert.", "This area comes at {}, as the service delivers it.", used),
            Why::AsNamed if self.asked.is_some() => tr_format!("Gekozen is {}, maar de naam van de bron noemt niets fijners dan {}.", "{} was chosen, but the name of the source mentions nothing finer than {}.", asked, used),
            Why::AsNamed => tr_format!("Dit gebied komt op {}, het fijnste dat de naam van de bron noemt.", "This area comes at {}, the finest the name of the source mentions.", used),
            Why::OurChoice => tr_format!("Dit gebied komt op {}. Die maat kiezen wij, want de bron zegt niet hoe fijn hij is. Kies zelf een andere als die beter past.", "This area comes at {}. That size is our choice, as the source does not say how fine it is. Choose another yourself if it suits better.", used),
            Why::Asked => tr_format!("Dit gebied komt op {}, zoals gekozen.", "This area comes at {}, as chosen.", used),
            Why::SourceHasNoFiner => tr_format!("Gekozen is {}, maar fijner dan {} levert de bron niet.", "{} was chosen, but the source delivers nothing finer than {}.", asked, used),
            Why::FinerIsMissing => tr_format!("Een deel van dit gebied heeft de bron niet fijner; het beeld komt op {}.", "The source has part of this area no finer; the image comes at {}.", size(self.used)),
            Why::LargeArea => tr_format!("Dit gebied is groot en komt daarom op {}. Kies zelf een maat of een kleiner gebied voor meer detail.", "This area is large and therefore comes at {}. Choose a size yourself or a smaller area for more detail.", used),
        }
    }

    fn volume(&self) -> String {
        let what = match self.unit {
            Unit::Heights => tr("hoogtes", "heights"),
            Unit::Pixels => tr("beeldpunten", "pixels"),
        };
        let about = |megabytes: f64| if megabytes < 1.0 { tr("minder dan 1 MB", "less than 1 MB").to_owned() } else { tr_format!("ongeveer {} MB", "about {} MB", megabytes.round()) };
        let megabytes = match self.unit {
            Unit::Heights => about(self.megabytes),
            Unit::Pixels => tr_format!("{} om op te halen en {} naast de tekening", "{} to fetch and {} beside the drawing", about(self.megabytes), about(self.megabytes_kept)),
        };
        let requests = if self.requests == 1 { tr("1 verzoek", "1 request").to_owned() } else { tr_format!("{} verzoeken", "{} requests", thousands(self.requests)) };
        let parts = match (self.unit, self.parts) {
            (_, 0 | 1) => String::new(),
            (Unit::Pixels, n) => tr_format!(" in {} aansluitende beelden", " in {} adjoining images", n),
            (Unit::Heights, n) => tr_format!(" in {} aansluitende stukken grond", " in {} adjoining pieces of ground", n),
        };
        format!("{} {what}{parts}, {requests}, {megabytes}.", thousands(self.count))
    }

    pub fn finer_than_named(&self) -> Option<String> {
        self.finest.filter(|finest| self.used < finest * 0.999).map(|finest| tr_format!("De leverancier noemt {} als het fijnste.", "The supplier names {} as the finest.", size(finest)))
    }

    pub fn says(&self) -> String {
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

const TO_SUIT: &str = "auto";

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
        })
    }

    fn id(&self) -> &str {
        self.form.split('@').next().unwrap_or_default()
    }

    pub fn variant(&self) -> String {
        [Some(self.id()), self.layer.as_deref(), self.alternative.as_deref()].map(Option::unwrap_or_default).join("|")
    }
}

fn placed_maps() -> Result<Vec<Placed>, String> {
    let mut found = Vec::new();
    bridge::visit_query_pages(serde_json::json!({"layer": "GIS-*"}), 500, |e| {
        if let Some(placed) = Placed::read(&e).filter(|placed| !found.contains(placed)) {
            found.push(placed);
        }
        Ok(())
    })?;
    Ok(found)
}

pub(super) fn image_stands(form: &crate::sources::form::Form, alternative: Option<&str>, area: &Area) -> bool {
    const ROUNDED: f64 = 0.01;
    let [w, s, e, n] = area.bbox;
    let near = ROUNDED * (e - w).max(n - s);
    placed_maps().is_ok_and(|placed| {
        placed.iter().any(|p| {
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
        Ok(Standing { ground, images: placed_maps()? })
    }

    fn forms(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.ground.iter().map(|of| &of.placed).chain(&self.images).map(|p| p.id().to_owned()).collect();
        ids.sort();
        ids.dedup();
        ids
    }
}

pub fn updated_by_name() -> Option<String> {
    let forms = Standing::read().ok()?.forms();
    (!forms.is_empty()).then(|| tr_format!("Grond en beelden haal je opnieuw op met hun naam: {}.", "Ground and images are fetched again by name: {}.", forms.iter().map(|id| format!("GIS_UPDATE FORM={id}")).collect::<Vec<_>>().join(", ")))
}

pub fn strips(from: f64, to: f64, most: f64) -> Vec<[f64; 2]> {
    let count = ((to - from) / most - 1e-6).ceil().max(1.0) as usize;
    (0..count).map(|i| [from + i as f64 * most, if i + 1 == count { to } else { from + (i + 1) as f64 * most }]).collect()
}

pub fn delivers(name: &str) -> bool {
    heights::delivers(name) || image::delivers(name)
}

pub(crate) fn update(target: bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args) {
    let refuse = |why: &str| bridge::with_command_context(target.clone(), site.clone(), reply.clone(), || bridge::error(why));
    let Some(here) = site.clone() else {
        return refuse(tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE)."));
    };
    let resolution = match image::resolution(a) {
        Ok(resolution) => resolution,
        Err(why) => return refuse(&why),
    };
    let Some(placing) = crate::things::placing() else {
        return refuse(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it."));
    };
    let name = a.str("FORM").unwrap_or_default().to_owned();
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
}

impl Wish {
    fn detail(&self, site: &Site) -> Result<Detail, String> {
        match self {
            Wish::Ground { wish, .. } => wish.detail(site),
            Wish::Image(wish) => wish.detail(site),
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
    }
    if wishes.is_empty() {
        return Err(tr_format!("{} staat niet in deze tekening, of is geplaatst toen het gebied nog niet werd bewaard. Plaats hem met GIS_SOURCE FORM={}.", "{} is not in this drawing, or was placed when the area was not kept yet. Place it with GIS_SOURCE FORM={}.", name, name));
    }
    if asked.estimate {
        return Ok(wishes.iter().map(|(_, wish)| wish.detail(site).map(|detail| detail.says())).collect::<Result<Vec<_>, _>>()?.join(" "));
    }
    for (_, wish) in wishes.iter().filter(|(agreed, _)| !agreed) {
        wish.detail(site)?.confirmed(false)?;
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
