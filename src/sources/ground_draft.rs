use serde_json::{json, Value as Json};

use crate::civiel::api::Args;
use crate::gis::crs;
use crate::lang::tr;
use crate::sources::fetch::{self, Area, Fault, Offered, Server};
use crate::sources::find::Finder;
use crate::sources::form::{self, Check, Delivery, Evidence, Form, PropertySource, Sample, Subject};
use crate::sources::forms::{around, as_given, failed, middle_of, own_file_question, question, refused_at, said_about_the_layer, sentences, terms_question, terms_seen, with_a_key_once_refused, Failed, DATUM_WORDS};
use crate::sources::portals::Listing;
use crate::sources::recognise::Spot;
use crate::sources::techniques::{self, located::{patterned, Locator}};
use crate::sources::{draft, image_draft, people, points, store};

const CELLS: f64 = 100.0;
const SPANS: [f64; 13] = [100.0, 200.0, 250.0, 500.0, 1000.0, 1250.0, 2000.0, 2500.0, 5000.0, 10_000.0, 20_000.0, 50_000.0, 100_000.0];
const AS_IN_THE_LAS_STANDARD: &[(u8, &str)] = &[
    (1, "unclassified"), (2, "ground"), (3, "vegetation"), (4, "vegetation"), (5, "vegetation"), (6, "building"), (7, "noise"), (9, "water"), (10, "rail"), (11, "road"),
    (13, "power_line"), (14, "power_line"), (15, "power_line"), (16, "power_line"), (17, "structure"), (18, "noise"),
];

pub(super) struct Started<'a> {
    pub args: &'a Args,
    pub spot: &'a Spot,
    pub form: Form,
    pub dataset: Option<&'a Listing>,
    pub here: Option<Area>,
    pub given: Option<Area>,
    pub cancelled: &'a dyn Fn() -> bool,
}

struct Seen {
    says: Vec<String>,
    classes: Vec<u8>,
}

struct Corner {
    template: String,
    span: f64,
    beside: String,
}

pub(super) fn is_for(form: &Form) -> bool {
    form.delivery != Delivery::Objects
}

fn first_file(form: &Form, key: Option<&str>, area: &Area, cancelled: &dyn Fn() -> bool) -> Result<Option<Form>, Fault> {
    let own = form.crs.clone().unwrap_or_else(|| area.crs.clone());
    crs::ensure(&own)?;
    let Some(mut locator) = Locator::stated(form, &own, |_| true)? else { return Ok(Some(form.clone())) };
    let server = Server::new(form, &form.layers[0], key, cancelled);
    let first = locator.places(&server, area.within(&own)?)?.into_iter().next();
    Ok(first.map(|first| Form { url: first.url, find: Vec::new(), tiles: None, crs: first.crs.or_else(|| form.crs.clone()), ..form.clone() }))
}

fn by_its_corner(url: &str, sheet: [f64; 4]) -> Vec<Corner> {
    let wide = (sheet[2] - sheet[0]).max(sheet[3] - sheet[1]);
    SPANS.into_iter().filter(|span| wide <= span * 1.001 && wide > span * 0.2).filter_map(|span| with_the_corner(url, sheet, span)).collect()
}

fn with_the_corner(url: &str, sheet: [f64; 4], span: f64) -> Option<Corner> {
    let corner = |middle: f64| (middle / span).floor() * span;
    let (west, south) = (corner((sheet[0] + sheet[2]) / 2.0), corner((sheet[1] + sheet[3]) / 2.0));
    let (folder, name) = url.rsplit_once('/')?;
    let (name, query) = name.split_once('?').map_or((name, String::new()), |(name, query)| (name, format!("?{query}")));
    let runs = digits_in(name);
    let written = |run: &str, value: f64| {
        let number: f64 = run.parse().ok()?;
        let divisor = [1.0, 10.0, 100.0, 1000.0].into_iter().find(|by| value % by == 0.0 && number == value / by)?;
        let padded = if run.starts_with('0') { format!("{:02}", run.len()) } else { String::new() };
        let divided = if divisor > 1.0 { format!("/{divisor}") } else { String::new() };
        Some(if padded.is_empty() && divided.is_empty() { String::new() } else { format!(":{padded}{divided}") })
    };
    let find = |value: f64, from: usize| runs.iter().enumerate().skip(from).find_map(|(n, (at, run))| written(run, value).map(|spec| (n, *at, run.len(), spec)));
    let (first, at_west, west_length, west_spec) = find(west, 0)?;
    let (_, at_south, south_length, south_spec) = find(south, first + 1)?;
    let filled = |x: &str, y: &str| format!("{folder}/{}{x}{}{y}{}{query}", &name[..at_west], &name[at_west + west_length..at_south], &name[at_south + south_length..]);
    let template = filled(&format!("{{west{west_spec}}}"), &format!("{{south{south_spec}}}"));
    let beside = techniques::located::fill(&template, west + span, south, span);
    Some(Corner { template, span, beside })
}

fn digits_in(name: &str) -> Vec<(usize, &str)> {
    let mut runs = Vec::new();
    let mut from = None;
    for (at, letter) in name.char_indices().chain([(name.len(), ' ')]) {
        match (letter.is_ascii_digit(), from) {
            (true, None) => from = Some(at),
            (false, Some(start)) => {
                runs.push((start, &name[start..at]));
                from = None;
            }
            _ => {}
        }
    }
    runs
}

fn heights_seen(form: &mut Form, key: Option<&str>, area: &Area, cancelled: &dyn Fn() -> bool) -> Result<Option<Seen>, Fault> {
    let server = Server::new(form, &form.layers[0], key, cancelled).within(Some(area.clone()));
    let mut coverage = server.coverage()?;
    let own = coverage.crs();
    let [w, s, e, n] = area.within(&own)?;
    let metres = crs::metres_per_unit(&own).unwrap_or(1.0);
    let cell = coverage.cell().unwrap_or(1.0 / metres);
    let (x, y) = ((w + e) / 2.0, (s + n) / 2.0);
    let half = |side: f64| (side / 2.0).min(CELLS * cell);
    let raws = server.heights(coverage.as_mut(), [x - half(e - w), y - half(n - s), x + half(e - w), y + half(n - s)], cell)?;
    Ok(height_range(form, &raws, cell, &own).map(|says| Seen { says: vec![says], classes: Vec::new() }))
}

pub(super) fn height_range(form: &mut Form, raws: &[super::heights::Raw], cell: f64, own: &str) -> Option<String> {
    let known: Vec<f32> = raws.iter().flat_map(|raw| &raw.z).copied().filter(|z| z.is_finite()).collect();
    let markers = crate::gis::terrain::likely_empty(&known);
    if !markers.is_empty() && form.encoding.is_none() {
        let values = markers.iter().map(|(z, count)| format!("{z} ×{count}")).collect::<Vec<_>>().join(", ");
        let empty: Vec<f64> = markers.iter().filter(|(z, _)| *z != 0.0).map(|(z, _)| f64::from(*z)).collect();
        let zero = if markers.iter().any(|(z, _)| *z == 0.0) {
            tr(" Nul telt als hoogte. Is nul leeg, zet dan ook 0 in de lijst.", " Zero counts as a height. If zero means empty, add 0 to the list.")
        } else { "" };
        form.encoding = Some(form::Encoding::Band(form::BandEncoding { index: 1, scale: 1.0, offset: 0.0, nodata: Some(form::Empty::Several(empty)) }));
        if form.personal {
            for (value, count) in markers {
                form.questions.push(super::personal::empty_question(&format!("encoding.band.nodata.{value}"), tr("hoogte", "height"), value, count));
            }
        } else {
            form.questions.push(question("encoding.band.nodata", format!("{} {values}. {}{zero}",
                tr("Welke waarden betekenen dat er niets is gemeten?", "Which values mean nothing was measured?"),
                tr("Controleer de lijst encoding.band.nodata. Haal echte hoogtes eruit.", "Check the list in encoding.band.nodata. Remove any real heights from it.")), Vec::new()));
        }
    }
    let range = known.iter().copied().reduce(f32::min).zip(known.iter().copied().reduce(f32::max));
    range.map(|(lowest, highest)| format!("{} {}, {} {cell} {own}, {} {lowest:.2} … {highest:.2} ({})", known.len(), tr("hoogtes", "heights"), tr("cel", "cell"), tr("van", "from"), tr("in de eenheid van de leverancier", "in the supplier's unit")))
}

fn points_seen(form: &Form, area: &Area, cancelled: &dyn Fn() -> bool) -> Result<Option<Seen>, Fault> {
    let sampled = points::sampled(form, area, cancelled)?;
    Ok((sampled.points > 0).then(|| Seen { says: sampled.says(), classes: sampled.classes.keys().copied().collect() }))
}

fn asks(form: &mut Form, seen: &Seen, described: &Offered) {
    let is_cloud = form.delivery == Delivery::Points;
    let from_the_supplier = |words: &[&str]| said_about_the_layer(described, words);
    let mut questions = Vec::new();
    let unit_at = if is_cloud { "properties.height" } else { "properties.height.unit" };
    questions.push(question("properties.height.unit", format!("{} meaning.evidence[\"{unit_at}\"]: {{\"says\": …, \"at\": \"page https://…\"}}.", tr("In welke eenheid staan de hoogtes? Zet meaning.properties.height.unit, zoals \"m\", \"cm\", \"ft\" of \"us-ft\", met de woorden van de leverancier in", "In which unit are the heights? Set meaning.properties.height.unit, such as \"m\", \"cm\", \"ft\" or \"us-ft\", with the supplier's words in")), from_the_supplier(&["unit", "metre", "meter", "feet", "foot"])));
    questions.push(question("properties.height.datum", tr("Ten opzichte van welk hoogtepeil? Zet meaning.properties.height.datum op EPSG:<code van een verticaal stelsel>, met de woorden van de leverancier in meaning.evidence[\"properties.height.datum\"]. Zegt hij het nergens, laat datum dan weg; de hoogtes komen dan zonder peil.", "Above which vertical datum? Set meaning.properties.height.datum to EPSG:<code of a vertical system>, with the supplier's words in meaning.evidence[\"properties.height.datum\"]. If it says so nowhere, leave datum out; the heights then come without a datum."), from_the_supplier(DATUM_WORDS)));
    questions.push(question("properties.height", if is_cloud {
        tr("Welke woorden van de leverancier zeggen dat dit hoogtes van gemeten punten zijn? Zet ze in meaning.evidence[\"properties.height\"].", "Which words of the supplier say that these are heights of measured points? Put them in meaning.evidence[\"properties.height\"].")
    } else {
        tr("Wat voor hoogtes zijn dit: de grond zelf, of de bovenkant van gebouwen en bomen? Zet de woorden van de leverancier in meaning.evidence[\"properties.height\"], en meaning.model op ground of surface met hetzelfde bewijs bij model.", "What are these heights: the ground itself, or the top of buildings and trees? Put the supplier's words in meaning.evidence[\"properties.height\"], and set meaning.model to ground or surface with the same evidence at model.")
    }, from_the_supplier(&["height", "elevation", "terrain", "surface", "hoogte", "höhe", "altitude"])));
    let sorted: Vec<&u8> = seen.classes.iter().filter(|number| ![0, 1].contains(*number)).collect();
    if is_cloud && !sorted.is_empty() {
        let unnamed: Vec<String> = sorted.iter().filter(|number| AS_IN_THE_LAS_STANDARD.iter().all(|(known, _)| known != **number)).map(|number| number.to_string()).collect();
        let unnamed = if unnamed.is_empty() { String::new() } else { format!(" {} {}.", tr("Zonder voorstel, omdat de standaard ze niet noemt:", "Without a proposal, because the standard does not name them:"), unnamed.join(", ")) };
        questions.push(question("properties.class", format!("{}{unnamed} {} {}.", tr("De punten zijn ingedeeld. Het voorstel in meaning.properties.class.map volgt de LAS-standaard; klopt het met wat de leverancier zegt? Zet zijn woorden in meaning.evidence[\"properties.class\"], of haal class weg.", "The points are sorted. The proposal in meaning.properties.class.map follows the LAS standard; does it hold with what the supplier says? Put its words in meaning.evidence[\"properties.class\"], or remove class."), tr("Onze soorten:", "Our kinds:"), points::CLASSES.iter().map(|class| class.term).collect::<Vec<_>>().join(", ")), from_the_supplier(&["class", "klasse"])));
    }
    form.questions.extend(questions);
}

pub(super) fn ask_about_files(form: &mut Form, spot: &Spot) {
    let mut questions = Vec::new();
    if let Some(catalogue) = &spot.catalogue {
        if catalogue.is_a_layer {
            questions.push(question("find.where", tr("Elk object van deze laag wijst een bestand aan. Op één plek kunnen er meer liggen: een oudere uitgave, een andere maat of een ander stelsel. Kies met where welke meetellen, en met newest het veld met de datum (de nieuwste ligt boven). Een rij zegt:", "Every object of this layer names a file. At one place there can be more: an older edition, another cell size or another system. Choose with where which ones count, and with newest the field with the date (the newest goes on top). A row says:"), catalogue.other_rows.iter().map(|row| Evidence::words(people::without_contacts(row), "layer")).collect()));
        } else if !catalogue.other_rows.is_empty() {
            questions.push(question("find.where", tr("Het antwoord noemt meer bestanden, en zegt niet waar ze liggen. Klopt het voorgestelde bestand? Kies anders een ander door het object in where te vervangen door een van deze regels.", "The answer names more files, and does not say where they lie. Is the proposed file right? To choose another, replace the object in where with one of these lines."), catalogue.other_rows.iter().map(|row| Evidence::words(people::without_contacts(row), "answer")).collect()));
        }
        if !catalogue.other_files.is_empty() {
            questions.push(question("find.link", format!("{} {}. {}", tr("Een rij noemt meer bestanden. Gekozen is", "A row names more files. Chosen is"), form.find.last().map_or("", |step| step.link.as_str()), tr("Is dat het goede? Anders een van deze in link, met technique cog voor hoogtes of beelden, points voor .las en .laz, file voor objecten:", "Is that the right one? If not, one of these in link, with technique cog for heights or images, points for .las and .laz, file for objects:")), catalogue.other_files.iter().map(|path| Evidence::words(people::without_contacts(path), "answer")).collect()));
        }
    }
    form.questions.extend(questions);
    form.questions.extend(may_hold_more(spot));
}

fn may_hold_more(spot: &Spot) -> Option<form::Question> {
    let rows = spot.catalogue.as_ref()?.may_hold_more?;
    Some(question("find.next", format!("{rows} {}", tr("rijen kwamen, en het antwoord zegt niet hoe de volgende pagina heet. Komen er per gebied meer, zet dan in find[].ask het grootste aantal per keer dat de dienst toestaat, of in find[].next waar het adres van de volgende pagina staat. Anders ontbreken er bestanden zonder dat iemand het ziet. Klopt het zo, haal deze vraag dan weg.", "rows came, and the answer does not name a next page. If an area can have more, put the largest number at a time that the service allows in find[].ask, or in find[].next where the address of the next page stands. Otherwise files are missing without anybody seeing it. If this is all, remove this question.")), Vec::new()))
}

fn described_by_the_file(spot: &Spot, form: &mut Form, area: Option<&Area>, cancelled: &dyn Fn() -> bool) -> Result<Offered, Failed> {
    let technique = techniques::find(spot.technique).map_err(failed)?;
    if form.find.is_empty() && !patterned(&form.url) {
        return with_a_key_once_refused(spot, form, |form, key| technique.describe(&Server::new(form, &form.layers[0], key, cancelled).within(area.cloned()))).map_err(|fault| refused_at(spot, fault));
    }
    let anywhere = Area { crs: form.crs.clone().unwrap_or_else(|| "EPSG:4326".into()), bbox: [0.0; 4] };
    let needs_an_area = form.find.is_empty() || Finder::stated(form, "").depends_on_the_area();
    let area = area.or((!needs_an_area).then_some(&anywhere)).ok_or_else(|| failed(tr("Geen gebied: geef AREA=…, of zet de locatie van de tekening.", "No area: give AREA=…, or set the drawing's location.")))?;
    let first = with_a_key_once_refused(spot, form, |form, key| first_file(form, key, area, cancelled)).map_err(|fault| refused_at(spot, fault))?;
    let lies = middle_of(spot.catalogue.as_ref().and_then(|catalogue| catalogue.lies)).map(|there| format!(" {} {}.", tr("Er liggen bestanden in bijvoorbeeld", "There are files in, for example,"), as_given(&there))).unwrap_or_default();
    let first = first.ok_or_else(|| failed(format!("{} {}.{lies}", tr("De leverancier noemt geen bestand in", "The supplier names no file in"), as_given(area))))?;
    let key = store::key_at(&spot.url);
    technique.describe(&Server::new(&first, &first.layers[0], key.as_deref(), cancelled)).map_err(|fault| refused_at(spot, fault))
}

fn sample_for(form: &mut Form, area: &Area, own: &str) -> Result<Sample, String> {
    if matches!(form.technique.as_str(), "arcgis_image" | "arcgis_map") && !form::horizontal(own) {
        form.crs = None;
        return Ok(Sample { area: area.within("EPSG:4326")?, crs: "EPSG:4326".into() });
    }
    let there = if crs::is_geographic(own) { area.bbox } else { area.within(own)?.map(f64::round) };
    Ok(Sample { area: there, crs: if crs::is_geographic(own) { area.crs.clone() } else { own.to_owned() } })
}

pub(super) fn sample_area(given: Option<&Area>, here: Option<&Area>, extent: Option<[f64; 4]>) -> Option<Area> {
    let touches = |area: &&Area| extent.is_none_or(|extent| area.within("EPSG:4326").is_ok_and(|b| fetch::meets(extent, b)));
    given.or_else(|| here.filter(touches)).cloned().or_else(|| middle_of(extent))
}

pub(super) fn draft(started: Started) -> Result<Json, Failed> {
    let Started { args, spot, mut form, dataset, here, given, cancelled } = started;
    let looked_in = given.clone().or_else(|| here.clone()).or_else(|| middle_of(spot.catalogue.as_ref().and_then(|catalogue| catalogue.lies)));
    let (mut described, mut sample) = if matches!(spot.technique, "wms" | "wmts" | "xyz" | "arcgis_map" | "arcgis_image") {
        let (surveyed, offered, sample) = with_a_key_once_refused(spot, &mut form, |form, key| {
            image_draft::survey(&Server::new(form, &form.layers[0], key, cancelled), args, given.as_ref(), here.as_ref())
        }).map_err(|fault| refused_at(spot, fault))?;
        form = surveyed;
        (offered, sample)
    } else {
        (described_by_the_file(spot, &mut form, looked_in.as_ref(), cancelled)?, None)
    };
    if let Some(catalogue) = spot.catalogue.as_ref().filter(|catalogue| !catalogue.said.is_empty()) {
        described.said = format!("{}\n{}", catalogue.said, described.said);
    }
    if let Some(pixels) = &described.pixels {
        image_draft::classify(args, &mut form, &described, Some(pixels)).map_err(|fault| refused_at(spot, fault))?;
        if form.delivery == Delivery::Image {
            pixels.require_picture().map_err(failed)?;
            sample = Some(format!("GeoTIFF · {} × {} bit", pixels.bands, pixels.bits));
        }
    }
    if form.delivery == Delivery::Heights && matches!(image_draft::subject(args), Some(Subject::Aerial | Subject::Basemap)) {
        return Err(failed(tr("Geef het adres van een afbeelding of een lijst met links naar GeoTIFF-foto’s.", "Give the address of a picture or a list of links to GeoTIFF photos.")));
    }
    let said_by_the_file = described.storage.clone().or_else(|| described.crs.first().cloned()).filter(|code| !code.is_empty());
    let own = form.crs.clone().or(said_by_the_file).ok_or_else(|| failed(tr("Het bestand zegt niet in welk stelsel het staat. Zoek dat bij de leverancier en geef CRS=EPSG:<code>.", "The file does not say which coordinate system it is in. Look that up at the supplier and give CRS=EPSG:<code>.")))?;
    crs::ensure(&own).map_err(failed)?;
    form.crs = Some(own.clone());
    let area = sample_area(given.as_ref(), here.as_ref(), described.extent).or(looked_in)
        .ok_or_else(|| failed(tr("Geen gebied: geef AREA=…, of zet de locatie van de tekening.", "No area: give AREA=…, or set the drawing's location.")))?;
    let key = store::key_at(&spot.url);
    let one_of_many = described.sheet.filter(|_| form.find.is_empty() && spot.own.is_none() && form.tiles.is_none() && !crs::is_geographic(&own));
    let mut corners = one_of_many.map(|sheet| by_its_corner(&form.url, sheet)).unwrap_or_default();
    let there = {
        let server = Server::new(&form, &form.layers[0], key.as_deref(), cancelled);
        corners.iter().position(|corner| server.standing(&corner.beside).is_ok())
    };
    let is_there = there.is_some();
    if !corners.is_empty() {
        let Corner { template, span, beside } = corners.swap_remove(there.unwrap_or(0));
        let seen = if is_there { tr("Het blad ernaast bestaat:", "The sheet beside it exists:") } else { tr("Het blad ernaast is er niet; dit kan de rand zijn, of het patroon klopt niet:", "The sheet beside it is not there; this may be the edge, or the pattern does not hold:") };
        let single = std::mem::replace(&mut form.url, template);
        form.tiles = Some(form::Tiles { span: Some(span), ..Default::default() });
        if form.personal {
            form.questions.push(super::personal::ask("tiles", format!("{seen} {beside} · {}", tr("Welke bladen wil je gebruiken?", "Which sheets should be used?")), vec![
                super::personal::choice("all", tr("Alle bladen", "All sheets")), super::personal::choice(&single, &single)]));
        } else {
            form.questions.push(question("tiles", format!("{} {span}. {seen} {beside}. {} {single}", tr("De naam van het bestand noemt zijn hoek, dus url leest nu elk blad: {west} en {south} zijn de hoek, tiles.span de breedte", "The name of the file gives its corner, so url now reads every sheet: {west} and {south} are the corner, tiles.span is the width"), tr("Klopt dat? Anders terug naar dit ene bestand, zonder tiles:", "Is that so? If not, back to this one file, without tiles:")), Vec::new()));
        }
    } else {
        let catalogue = spot.catalogue.as_ref();
        let title = catalogue.and_then(|catalogue| catalogue.title.clone()).unwrap_or_else(|| described.title.clone());
        let extent = catalogue.map_or(described.extent, |catalogue| catalogue.covers);
        draft::choose_layer(&mut form, &Offered { title, extent, ..described.clone() }, None);
    }
    if form.delivery == Delivery::Image {
        form.name.entry("en".into()).or_insert_with(|| if described.title.is_empty() { described.name.clone() } else { described.title.clone() });
        if !crs::is_geographic(&own) && !crs::is_web_mercator(&own) {
            form.finest = form.finest.or_else(|| Some(described.cell? * crs::metres_per_unit(&own)?));
        }
        form.finest = form.finest.or_else(|| super::detail::finest_named(&form));
    }
    if form.delivery == Delivery::Heights && (!form.find.is_empty() || form.tiles.is_some()) {
        form.cell = described.cell;
    }
    let seen = match sample {
        Some(says) => Ok(Some(Seen { says: vec![says], classes: Vec::new() })),
        None if form.delivery == Delivery::Points => points_seen(&form, &area, cancelled),
        _ => heights_seen(&mut form, key.as_deref(), &area, cancelled),
    };
    let seen = match seen {
        Err(fault @ Fault::Failed(_)) if spot.catalogue.as_ref().is_some_and(|catalogue| catalogue.is_a_layer) => {
            let said = fault.message();
            form.questions.push(question("find", format!("{} {said}", tr("Het bestand van het eerste object kon nog niet gelezen worden:", "The file of the first object could not be read yet:")), Vec::new()));
            Some(Seen { says: vec![said], classes: Vec::new() })
        }
        seen => seen.map_err(|fault| refused_at(spot, fault))?,
    };
    let there = around(described.extent.and_then(|extent| middle_of(Some(extent))).map(|area| area.bbox)).map(|area| format!(" {} {}.", tr("Er ligt bijvoorbeeld iets in", "There is something in, for example,"), as_given(&area))).unwrap_or_default();
    let seen = seen.ok_or_else(|| failed(format!("{} {}.{there}", tr("De leverancier heeft niets in", "The supplier has nothing in"), as_given(&area))))?;
    let of_the_layer = spot.catalogue.as_ref().filter(|catalogue| catalogue.is_a_layer).and_then(|catalogue| catalogue.title.as_deref());
    let of_the_file = described.title.rsplit('/').next().filter(|title| !title.is_empty()).unwrap_or(&described.name);
    let name = of_the_layer.unwrap_or(of_the_file);
    form.name.entry("en".into()).or_insert_with(|| name.to_owned());
    form.id = store::free(&draft::slug(name));
    if let Some(id) = args.str("FORM") {
        if store::is_shipped(id) {
            return Err(failed(format!("{id} · {} FORM={}", tr("deze bron zit al in het programma; geef het nieuwe formulier een eigen naam, bijvoorbeeld", "this source already comes with the program; give the new form a name of its own, such as"), store::free(id))));
        }
        form.id = id.to_owned();
    }
    let about = dataset.and_then(|dataset| dataset.about.as_ref());
    let words = |key: &str| about.and_then(|about| about[key].as_str()).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
    let technique = techniques::find(spot.technique).map_err(failed)?;
    let owner = if form.delivery == Delivery::Image && !matches!(form.read_from, crate::sources::reader::ReadFrom::Typed { up_to: crate::gis::reach::Nearness::Internet, .. }) {
        fetch::OwnerSays::default()
    } else {
        technique.owner_says(&form, &fetch::caller(&form, key.as_deref()).to_any_page())
    };
    if !form.personal && form.delivery == Delivery::Image {
        image_draft::from_owner(&mut form, &owner);
    }
    let earlier = store::open(&form.id).ok().map(|(earlier, _)| earlier).filter(|earlier| !form.personal || earlier.personal && earlier.url == form.url);
    let existing_terms = earlier.as_ref().and_then(|earlier| earlier.terms.clone());
    let needs_terms = existing_terms.is_none();
    form.terms = existing_terms.or(form.terms);
    super::forms::licence(&mut form, about, &described, &owner);
    form.own_file = spot.own.is_some() && earlier.as_ref().is_some_and(|earlier| earlier.own_file);
    form.provider = earlier.as_ref().and_then(|earlier| earlier.provider.clone()).or(form.provider).or_else(|| words("publisher"));
    form.subject.get_or_insert(Subject::Height);
    if let Some(title) = words("title") {
        form.name.insert("en".into(), title);
    }
    if needs_terms && form.terms.is_some() {
        form.questions.push(question("terms", tr("De voorwaarden van de leverancier staan in terms.applies. Welke toepassingen zijn toegestaan? Vul commercial, automated, copies en public_sample in met bewijs voor elk yes of no. Laat onbekende rechten op unclear.", "The supplier’s words are in terms.applies. Which uses are allowed? Fill in commercial, automated, copies and public_sample with evidence for each yes or no. Leave unknown rights unclear."), Vec::new()));
    } else if needs_terms && !form.own_file {
        form.questions.push(if spot.own.is_some() { own_file_question() } else { terms_question() });
    }
    ask_about_files(&mut form, spot);
    if form.attribution.is_empty() && spot.own.is_none() {
        form.questions.push(question("attribution", tr("Hoe wil de leverancier genoemd worden?", "How does the supplier want to be credited?"), sentences(&described.said, &["©", "copyright", "credit", "attribution"]).into_iter().map(|said| Evidence::words(said, "layer")).collect()));
    }
    if form.delivery == Delivery::Image {
        if spot.technique == "wms" && args.str("CRS").is_some() {
            form.request_crs.get_or_insert_with(|| own.clone());
        }
        image_draft::questions(&mut form);
    } else {
        let height = if form.delivery == Delivery::Points { PropertySource { geometry: Some(form::Axis::Z), ..Default::default() } } else { PropertySource { band: Some(1), ..Default::default() } };
        let meaning = draft::meaning_mut(&mut form);
        meaning.properties.insert("height".into(), height);
        let map: std::collections::BTreeMap<String, String> = AS_IN_THE_LAS_STANDARD.iter().filter(|(number, _)| seen.classes.contains(number)).map(|(number, term)| (number.to_string(), (*term).to_owned())).collect();
        if map.keys().any(|number| number != "1") {
            meaning.properties.insert("class".into(), PropertySource { from: Some("classification".into()), map, ..Default::default() });
        }
        asks(&mut form, &seen, &described);
        form.questions.push(question("check.expect.values", tr("Zoek voor drie plekken in check.sample de hoogte op langs een andere weg dan dit programma, zoals de kaart van de leverancier, en zet ze in check.expect.values: {\"id\": \"<x>,<y>\", \"property\": \"height\", \"equals\": <hoogte in meters>, \"tolerance\": 0.05}. De plek staat in het stelsel van check.sample.", "Look up the height at three places within check.sample by another way than this program, such as the supplier's own viewer, and put them in check.expect.values: {\"id\": \"<x>,<y>\", \"property\": \"height\", \"equals\": <height in metres>, \"tolerance\": 0.05}. The place is in the system of check.sample."), Vec::new()));
    }
    let sample = sample_for(&mut form, &area, &own).map_err(failed)?;
    if !form.personal {
        form.check = Some(Check { sample: Some(sample.clone()), ..Check::default() });
    }
    draft::finish_search(&mut form);
    super::personal::prepare(&mut form, &[], here.as_ref().unwrap_or(&area));
    let store::Saved { form, path, .. } = store::keep(&form).map_err(failed)?;
    Ok(json!({
        "form": form.id,
        "file": path.display().to_string(),
        "technique": form.technique,
        "url": form.url,
        "find": form.find,
        "encoding": form.encoding,
        "tiles": form.tiles,
        "crs": own,
        "questions": form.questions,
        "summary": super::personal::summary(&form),
        "meaning": form.meaning,
        "terms_first": terms_seen(&described, &owner, dataset),
        "personal": form.personal, "notice": form.terms_note(),
        "sample": {"area": sample, "says": seen.says, "classes": seen.classes},
        "delivery": form.delivery,
        "subject": form.subject,
        "finest": form.finest,
        "attribution": form.attribution,
        "coverage": form.coverage,
        "kind": tr("niet nodig voor beelden, hoogtes en puntenwolken", "not needed for images, heights or point clouds"),
        "next": super::personal::next(&form, &path),
    }))
}
