use std::collections::{BTreeMap, BTreeSet, HashSet};

use ocs_plugin_api::dialog::TextStyle;
use ocs_plugin_api::host::codec::Handle;
use serde_json::json;

use crate::bridge;
use crate::gis::crs::{self, Transformer};
use crate::gis::pointcloud::{self, Colouring, Sample, POINT_LIMIT};
use crate::gis::site::Site;
use crate::gis::vector;
use crate::lang::{tr, tr_format};
use crate::sources::apart;
use crate::sources::detail::{Detail, OfPoints, Placed, Unit, Why};
use crate::sources::fetch::{megabytes, Area, Fault, Server};
use crate::sources::form::{Delivery, Expectation, Expected, Form};
use crate::sources::forms::Verdict;
use crate::sources::heights;
use crate::sources::techniques::points::{Clouds, Sheet};

pub struct Class {
    pub term: &'static str,
    nl: &'static str,
    en: &'static str,
    colour: [u8; 3],
}

impl Class {
    pub fn name(&self) -> &'static str {
        tr(self.nl, self.en)
    }

    pub fn explained(&self) -> Option<&'static str> {
        match self.term {
            "structure" => Some(tr("Bruggen, viaducten en andere kunstwerken.", "Bridges, viaducts and other structures.")),
            "unclassified" => Some(tr("Wat de leverancier niet verder indeelt; vaak zit de begroeiing hierin.", "What the supplier does not sort any further; the vegetation is often in it.")),
            NOISE => Some(tr("Meetfouten: losse punten in de lucht of onder de grond.", "Measuring errors: stray points in the air or below ground.")),
            OTHER => Some(tr("Klassen die het formulier van deze bron niet noemt.", "Classes the form of this source does not name.")),
            _ => None,
        }
    }
}

const NOISE: &str = "noise";
const OTHER: &str = "other";

pub const CLASSES: &[Class] = &[
    Class { term: "ground", nl: "Maaiveld", en: "Ground", colour: [196, 160, 100] },
    Class { term: "building", nl: "Gebouwen", en: "Buildings", colour: [214, 86, 64] },
    Class { term: "water", nl: "Water", en: "Water", colour: [64, 128, 224] },
    Class { term: "vegetation", nl: "Begroeiing", en: "Vegetation", colour: [60, 140, 60] },
    Class { term: "structure", nl: "Kunstwerken", en: "Structures", colour: [170, 90, 200] },
    Class { term: "road", nl: "Wegen", en: "Roads", colour: [120, 120, 132] },
    Class { term: "rail", nl: "Spoor", en: "Rail", colour: [110, 84, 72] },
    Class { term: "power_line", nl: "Hoogspanning", en: "Power lines", colour: [240, 200, 40] },
    Class { term: "unclassified", nl: "Overig", en: "Other", colour: [86, 170, 72] },
    Class { term: NOISE, nl: "Ruis", en: "Noise", colour: [230, 60, 200] },
    Class { term: OTHER, nl: "Niet benoemd", en: "Not named", colour: [160, 160, 160] },
];

const FIRST_SPACING: f64 = 0.25;
const CLOSEST_SPACING: f64 = 0.05;
const SAMPLED_SPACING: f64 = 1.0;
const BYTES_PER_POINT: u64 = 60;
const BYTES_PER_POINT_WHILE_THINNING: u64 = 100;
const FETCHED_UNASKED: u64 = 200 * 1024 * 1024;

pub fn class(term: &str) -> Option<&'static Class> {
    CLASSES.iter().find(|class| class.term == term)
}

struct Sorting([&'static Class; 256]);

impl Sorting {
    fn of(form: &Form) -> Option<Sorting> {
        let named = &form.layers.iter().find_map(|layer| form.meaning(&layer.name))?.properties.get("class")?.map;
        let other = class(OTHER)?;
        let mut all = [other; 256];
        for (number, term) in named {
            if let Some((number, class)) = number.parse::<u8>().ok().zip(class(term)) {
                all[usize::from(number)] = class;
            }
        }
        Some(Sorting(all))
    }

    fn class(&self, sample: &Sample) -> &'static Class {
        self.0[usize::from(sample.class.unwrap_or(0))]
    }
}

pub fn classes_of(form: &Form) -> Vec<&'static str> {
    let named: BTreeSet<&String> = form.layers.iter().filter_map(|layer| form.meaning(&layer.name)?.properties.get("class")).flat_map(|class| class.map.values()).collect();
    let mut found: Vec<&'static str> = CLASSES.iter().map(|class| class.term).filter(|term| named.iter().any(|named| named == term)).collect();
    if !found.is_empty() && !found.contains(&OTHER) {
        found.push(OTHER);
    }
    found
}

pub fn chosen_unasked(term: &str) -> bool {
    term != NOISE
}

pub fn delivers(name: &str) -> bool {
    named(name).is_ok_and(|form| form.is_some())
}

pub fn named(name: &str) -> Result<Option<Form>, String> {
    if !heights::any_form() {
        return Ok(None);
    }
    let file = std::path::Path::new(name);
    if file.is_file() {
        let form = crate::sources::store::from_file(file)?;
        return Ok((form.delivery == Delivery::Points).then_some(form));
    }
    Ok(crate::sources::store::delivering(Delivery::Points).into_iter().find(|form| form.id == name))
}

pub fn means_every_point(text: &str) -> bool {
    ["0", "all", "alles"].contains(&text.trim().to_lowercase().as_str())
}

pub fn spacing(a: &crate::civiel::api::Args) -> Result<Option<f64>, String> {
    let every = ["RESOLUTION", "RESOLUTIE", "SPACING", "AFSTAND"].into_iter().find_map(|name| a.str(name)).is_some_and(means_every_point);
    if every { Ok(Some(0.0)) } else { crate::sources::image::resolution(a) }
}

pub struct Wish {
    pub form: Form,
    pub area: Area,
    pub spacing: Option<f64>,
    pub classes: Option<BTreeSet<String>>,
    pub colouring: Option<Colouring>,
    pub large: bool,
    pub thins_past_the_limit: bool,
}

pub const COLOURINGS: [(&str, Colouring); 3] = [("class", Colouring::Classification), ("height", Colouring::Height), ("rgb", Colouring::Rgb)];

fn colouring_named(name: &str) -> Result<Colouring, String> {
    COLOURINGS.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, colouring)| *colouring).ok_or_else(|| format!("COLOUR={name} · {} class, height, rgb", tr("één van", "one of")))
}

fn classes_named(form: &Form, text: &str) -> Result<BTreeSet<String>, String> {
    let known = classes_of(form);
    if known.is_empty() {
        return Err(format!("CLASSES={text} · {}", tr("deze bron deelt zijn punten niet in", "this source does not sort its points")));
    }
    let chosen: BTreeSet<String> = text.split([',', ';']).map(|term| term.trim().to_lowercase()).filter(|term| !term.is_empty()).collect();
    match chosen.iter().find(|term| !known.contains(&term.as_str())) {
        Some(unknown) => Err(format!("CLASSES={unknown} · {} {}", tr("deze bron kent", "this source knows"), known.join(", "))),
        None if chosen.is_empty() => Err(format!("CLASSES · {} {}", tr("kies er minstens één:", "choose at least one:"), known.join(", "))),
        None => Ok(chosen),
    }
}

impl Wish {
    fn asked(form: Form, a: &crate::civiel::api::Args, site: &Site) -> Result<Wish, String> {
        Ok(Wish {
            classes: a.str("CLASSES").or(a.str("KLASSEN")).map(|text| classes_named(&form, text)).transpose()?,
            colouring: a.str("COLOUR").or(a.str("COLOR")).or(a.str("KLEUR")).map(colouring_named).transpose()?,
            area: crate::things::area(a, site)?,
            spacing: spacing(a)?,
            large: crate::sources::image::large(a),
            thins_past_the_limit: !crate::sources::image::large(a),
            form,
        })
    }

    pub fn again(form: Form, placed: &Placed, spacing: Option<f64>, large: bool) -> Result<Wish, String> {
        let of = placed.points.clone().unwrap_or_default();
        Ok(Wish {
            classes: of.classes.as_deref().map(|text| classes_named(&form, text)).transpose()?,
            colouring: of.colour.as_deref().map(colouring_named).transpose()?,
            area: placed.area.clone(),
            spacing: spacing.or(placed.resolution).or(Some(placed.used)),
            large: true,
            thins_past_the_limit: !large && placed.resolution.is_none_or(|asked| placed.used > spacing.map_or(asked, |now| now.min(asked))),
            form,
        })
    }

    pub fn detail(&self) -> Result<Detail, String> {
        detail(&self.form, &self.area, self.spacing)
    }

    fn leaves_kinds_out(&self) -> bool {
        self.classes.as_ref().is_some_and(|chosen| classes_of(&self.form).into_iter().any(|term| chosen_unasked(term) && !chosen.contains(term)))
    }

    fn keeps(&self, class: Option<&Class>) -> bool {
        match (&self.classes, class) {
            (Some(chosen), Some(class)) => chosen.contains(class.term),
            (None, Some(class)) => chosen_unasked(class.term),
            (_, None) => true,
        }
    }
}

fn server<'a>(form: &'a Form, cancelled: &'a dyn Fn() -> bool, progress: &'a dyn Fn(String)) -> Result<Server<'a>, String> {
    let layer = form.layers.first().ok_or_else(|| tr("de bron heeft geen laag", "the source has no layer").to_string())?;
    Ok(Server::new(form, layer, None, cancelled).telling(progress))
}

fn nothing_here(clouds: &Clouds) -> Option<String> {
    clouds.sheets.is_empty().then(|| match clouds.missing {
        0 => tr("De leverancier heeft hier geen punten.", "The supplier has no points here.").into(),
        1 if clouds.touched == 1 => tr("De leverancier heeft hier geen punten: het bestand dat hier zou liggen is er niet.", "The supplier has no points here: the file that would lie here is not there.").into(),
        missing => tr_format!("De leverancier heeft hier geen punten: {missing} van de {} bestanden die hier zouden liggen zijn er niet.", "The supplier has no points here: {missing} of the {} files that would lie here are not there.", clouds.touched),
    })
}

pub fn detail(form: &Form, area: &Area, asked: Option<f64>) -> Result<Detail, String> {
    let clouds = Clouds::open(&server(form, &crate::things::stopping, &|_| {})?, area)?;
    nothing_here(&clouds).map_or_else(|| Ok(planned(&clouds, asked)), Err)
}

fn closest_within(clouds: &Clouds, from: f64, most: u64) -> f64 {
    const COARSEST: f64 = 1000.0;
    let mut spacing = from;
    while clouds.count(spacing) > most && spacing < COARSEST {
        spacing *= 2.0;
    }
    spacing
}

fn most_points_here(clouds: &Clouds, spacing: f64) -> Option<u64> {
    let is_thinning = spacing > 0.0 && clouds.sheets.iter().any(Sheet::is_whole);
    crate::cores::free_memory().map(|bytes| bytes / if is_thinning { BYTES_PER_POINT_WHILE_THINNING } else { BYTES_PER_POINT })
}

fn planned(clouds: &Clouds, asked: Option<f64>) -> Detail {
    let wanted = asked.unwrap_or_else(|| closest_within(clouds, FIRST_SPACING, POINT_LIMIT));
    let used = clouds.stored_step(wanted);
    let count = clouds.count(used);
    let most = most_points_here(clouds, used).filter(|most| count > *most);
    let limit = most.map_or(POINT_LIMIT, |most| if count > POINT_LIMIT && most > POINT_LIMIT { most } else { most.min(POINT_LIMIT) });
    let lighter = (count > limit).then(|| closest_within(clouds, used.max(CLOSEST_SPACING), limit)).filter(|lighter| *lighter > used);
    let bytes = clouds.bytes(used);
    Detail {
        finest: None,
        asked,
        used,
        why: match asked {
            Some(_) => Why::Asked,
            None if wanted > FIRST_SPACING => Why::LargeArea,
            None => Why::OurChoice,
        },
        unit: Unit::Points,
        count,
        parts: clouds.sheets.len() as u64,
        requests: clouds.sheets.len() as u64,
        megabytes: bytes as f64 / 1e6,
        megabytes_kept: count as f64 * 20.0 / 1e6,
        lighter,
        finest_up_to: None,
        fetches_much: clouds.fetched_whole() > FETCHED_UNASKED,
        most_here: most,
        lacks_colours: clouds.lacks_colours(),
        square_metres: clouds.square_metres(),
    }
}

struct Cells {
    side: f64,
    taken: HashSet<[i32; 3]>,
}

impl Cells {
    fn of(side: f64) -> Cells {
        Cells { side, taken: HashSet::new() }
    }

    fn takes(&mut self, at: [f64; 3]) -> bool {
        self.taken.insert(at.map(|v| (v / self.side).floor() as i32))
    }
}

#[derive(Default)]
struct Newer {
    dated: Option<String>,
    cells: HashSet<[i32; 2]>,
    grounds: Vec<[f64; 4]>,
    this: (HashSet<[i32; 2]>, Vec<[f64; 4]>),
}

impl Newer {
    const CELL: f64 = 2.0;

    fn turn_to(&mut self, dated: &str) {
        if self.dated.as_deref() != Some(dated) {
            let (cells, grounds) = std::mem::take(&mut self.this);
            self.cells.extend(cells);
            self.grounds.extend(grounds);
            self.dated = Some(dated.to_owned());
        }
        self.this.1.push([f64::MAX, f64::MAX, f64::MIN, f64::MIN]);
    }

    fn cell(at: [f64; 3]) -> [i32; 2] {
        [at[0], at[1]].map(|v| (v / Self::CELL).floor() as i32)
    }

    fn covers(&self, at: [f64; 3]) -> bool {
        let within = |b: &[f64; 4]| (b[0]..=b[2]).contains(&at[0]) && (b[1]..=b[3]).contains(&at[1]);
        !self.cells.is_empty() && self.cells.contains(&Self::cell(at)) && self.grounds.iter().any(within)
    }

    fn note(&mut self, at: [f64; 3]) {
        self.this.0.insert(Self::cell(at));
        if let Some(b) = self.this.1.last_mut() {
            *b = [b[0].min(at[0]), b[1].min(at[1]), b[2].max(at[0]), b[3].max(at[1])];
        }
    }
}

struct Gathered {
    xyz: Vec<[f64; 3]>,
    colour: Vec<[u8; 3]>,
    intensity: Vec<u16>,
    spacing: f64,
    any_rgb: bool,
    noise: u64,
}

impl Gathered {
    fn keep_one_per_cell(&mut self, cells: &mut Cells, per_metre: f64) {
        let mut kept = 0;
        for n in 0..self.xyz.len() {
            if cells.takes(self.xyz[n].map(|v| v / per_metre)) {
                self.xyz[kept] = self.xyz[n];
                self.colour[kept] = self.colour[n];
                self.intensity[kept] = self.intensity[n];
                kept += 1;
            }
        }
        self.xyz.truncate(kept);
        self.colour.truncate(kept);
        self.intensity.truncate(kept);
    }
}

fn gather(server: &Server, clouds: &Clouds, wish: &Wish, site: &Site, unit_factor: f64, plan: &Detail, progress: &dyn Fn(String)) -> Result<Gathered, String> {
    const TOLD_PER: u64 = 500_000;
    const HEEDS_A_STOP_PER: u64 = 4096;
    let sorting = Sorting::of(&wish.form);
    let colouring = colouring(wish, sorting.is_some());
    let most = most_points_here(clouds, plan.used).unwrap_or(u64::MAX);
    let per_metre = unit_factor * site.drawing_metres_per_unit() / site.crs_unit_in_metres();
    let name = wish.form.called(crate::sources::draft::language());
    let mut all = Gathered { xyz: Vec::new(), colour: Vec::new(), intensity: Vec::new(), spacing: plan.used, any_rgb: false, noise: 0 };
    let room = plan.count.min(most) as usize;
    if clouds.sheets.iter().all(|sheet| !sheet.is_whole()) && !wish.leaves_kinds_out() {
        all.xyz.reserve_exact(room);
        all.colour.reserve_exact(room);
        all.intensity.reserve_exact(room);
    }
    let mut cells = Cells::of(plan.used);
    let mut newer = clouds.sheets.iter().any(|sheet| sheet.dated != clouds.sheets[0].dated).then(Newer::default);
    let mut read = 0u64;
    let mut too_many = false;
    for (n, sheet) in clouds.sheets.iter().enumerate() {
        let to_site = vector::data_to_site(site, &sheet.crs, &[])?;
        let to_drawing = |[x, y, z]: [f64; 3]| to_site([x, y]).map(|q| site.to_drawing(q, unit_factor)).map(|[x, y]| [x, y, z * unit_factor]);
        if let Some(newer) = &mut newer {
            newer.turn_to(&sheet.dated);
            if sheet.is_whole() && is_covered(sheet, newer, &to_drawing, per_metre) {
                continue;
            }
        }
        let told = |said: String| progress(format!("{name} {}/{}: {said}", n + 1, clouds.sheets.len()));
        let thinned = sheet.is_whole() && plan.used > 0.0;
        let went_on = sheet.read(server, all.spacing, &told, &mut |sample| {
            read += 1;
            if read.is_multiple_of(HEEDS_A_STOP_PER) && server.cancelled() {
                return false;
            }
            if read.is_multiple_of(TOLD_PER) {
                told(tr_format!("{} punten…", "{} points…", all.xyz.len()));
            }
            let class = sorting.as_ref().map(|sorting| sorting.class(sample));
            if sample.withheld || !wish.keeps(class) {
                all.noise += u64::from(class.is_some_and(|class| class.term == NOISE) && wish.classes.is_none());
                return true;
            }
            let Some(at) = to_drawing(sample.xyz) else { return true };
            let metres = at.map(|v| v / per_metre);
            if newer.as_ref().is_some_and(|newer| newer.covers(metres)) || thinned && !cells.takes(metres) {
                return true;
            }
            if let Some(newer) = &mut newer {
                newer.note(metres);
            }
            all.any_rgb |= sample.rgb.is_some_and(|colour| colour != [0; 3]);
            all.colour.push(match colouring {
                Colouring::Rgb => sample.rgb,
                _ => class.map(|class| class.colour),
            }.unwrap_or(CLASSES[CLASSES.len() - 1].colour));
            all.xyz.push(at);
            all.intensity.push(sample.intensity);
            if thinned && wish.thins_past_the_limit && all.xyz.len() as u64 > POINT_LIMIT {
                all.spacing *= 2.0;
                cells = Cells::of(all.spacing);
                all.keep_one_per_cell(&mut cells, per_metre);
            }
            too_many = all.xyz.len() as u64 > most;
            !too_many
        })?;
        if too_many {
            let fits = closest_within(clouds, plan.used.max(CLOSEST_SPACING), most / 2);
            return Err(tr_format!(
                "Gestopt: het vrije geheugen van deze computer was vol bij {} miljoen punten uit {} van de {} bestanden. Er is niets geplaatst. Kies een kleiner gebied, minder soorten punten, of RESOLUTION={}.",
                "Stopped: the free memory of this computer was full at {} million points from {} of the {} files. Nothing was placed. Choose a smaller area, fewer kinds of points, or RESOLUTION={}.",
                crate::hoogte::millions(most), n + 1, clouds.sheets.len(), crate::sources::draft::number(fits)
            ));
        }
        if !went_on || server.cancelled() {
            return Err(Fault::Cancelled.message());
        }
    }
    if all.xyz.is_empty() {
        return Err(format!("{name}: {}", match wish.classes {
            Some(_) => tr("geen punten van de gekozen klassen in dit gebied", "no points of the chosen classes in this area"),
            None => tr("geen punten in dit gebied", "no points in this area"),
        }));
    }
    if colouring == Colouring::Height || colouring == Colouring::Rgb && !all.any_rgb {
        all.colour = pointcloud::by_height(&all.xyz);
    }
    Ok(all)
}

fn colouring(wish: &Wish, is_sorted: bool) -> Colouring {
    match wish.colouring {
        Some(Colouring::Classification) if !is_sorted => Colouring::Rgb,
        Some(chosen) => chosen,
        None if is_sorted => Colouring::Classification,
        None => Colouring::Rgb,
    }
}

fn is_covered(sheet: &Sheet, newer: &Newer, to_drawing: &dyn Fn([f64; 3]) -> Option<[f64; 3]>, per_metre: f64) -> bool {
    const PLACES: usize = 40;
    let [w, s, e, n] = sheet.ground();
    let part = |from: f64, to: f64, i: usize| from + (to - from) * (i as f64 + 0.5) / PLACES as f64;
    let covered = |i: usize| to_drawing([part(w, e, i % PLACES), part(s, n, i / PLACES), 0.0]).is_some_and(|at| newer.covers(at.map(|v| v / per_metre)));
    (0..PLACES * PLACES).all(covered)
}

pub(crate) fn place(target: bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args) {
    let refuse = |why: &str| bridge::with_command_context(target.clone(), site.clone(), reply.clone(), || bridge::error(why));
    let Some(here) = site.clone() else {
        return refuse(tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE)."));
    };
    let Some(placing) = crate::things::placing() else {
        return refuse(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it."));
    };
    let form = named(a.str("FORM").unwrap_or_default()).and_then(|form| form.ok_or_else(|| tr("geen puntenwolk", "no point cloud").to_string()));
    let wish = match form.and_then(|form| Wish::asked(form, a, &here)) {
        Ok(wish) => wish,
        Err(why) => {
            drop(placing);
            return refuse(&why);
        }
    };
    let estimate = crate::things::estimate(a);
    let target = target.clone();
    std::thread::spawn(move || {
        bridge::with_command_context(target, Some(here.clone()), reply, || {
            let outcome = if estimate {
                wish.detail().map(|detail| {
                    crate::civiel::api::note("detail", json!(detail));
                    detail.says()
                })
            } else {
                lay(&here, &wish, None, &|said| bridge::post_info(&said))
            };
            drop(placing);
            match outcome {
                Ok(says) => bridge::info(&says),
                Err(why) => bridge::error(&why),
            }
        });
    });
}

pub struct Standing {
    pub cloud: Handle,
    pub placed: Placed,
}

pub fn lay(site: &Site, wish: &Wish, replaces: Option<&Standing>, progress: &dyn Fn(String)) -> Result<String, String> {
    let form = &wish.form;
    let name = form.called(crate::sources::draft::language()).to_owned();
    let unit_factor = crate::hoogte::target_factor()?;
    let server = server(form, &crate::things::stopping, progress)?;
    let clouds = Clouds::open(&server, &wish.area)?;
    if let Some(nothing) = nothing_here(&clouds) {
        return Err(format!("{name}: {nothing}"));
    }
    let versions = clouds.versions();
    let standing = replaces.map(|standing| &standing.placed);
    if standing.is_some_and(|placed| placed.points.as_ref().is_some_and(|of| of.files == versions) && wish.spacing.is_none_or(|asked| asked == placed.resolution.unwrap_or(placed.used))) {
        return Ok(tr_format!("{name}: de bestanden van de leverancier zijn niet veranderd; de puntenwolk blijft zoals hij is.", "{name}: the files of the supplier have not changed; the point cloud stays as it is."));
    }
    if wish.colouring == Some(Colouring::Rgb) && clouds.lacks_colours() {
        return Err(format!("COLOUR=rgb · {name}: {}", no_colours()));
    }
    let detail = planned(&clouds, wish.spacing).confirmed(wish.large, wish.leaves_kinds_out())?;
    progress(format!("{name}: {}", detail.says()));
    let gathered = gather(&server, &clouds, wish, site, unit_factor, &detail, progress)?;
    let came = Detail { used: gathered.spacing, count: gathered.xyz.len() as u64, ..detail };
    crate::civiel::api::note("detail", json!(came));
    let out_dir = bridge::image_dir();
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    progress(tr_format!("{name}: puntenwolk schrijven ({} MB)…", "{name}: writing the point cloud ({} MB)…", gathered.xyz.len() * 20 / 1_000_000));
    let file = pointcloud::write_rcs(&out_dir, &form.id, &gathered.xyz, &gathered.colour, &gathered.intensity)?;
    crate::things::unless_stopping()?;
    let placed = Placed {
        form: format!("{}@{}", form.id, form.revision),
        layer: None,
        alternative: None,
        area: wish.area.clone(),
        resolution: wish.spacing,
        used: gathered.spacing,
        fade: 0,
        legend: false,
        points: Some(OfPoints {
            classes: wish.classes.as_ref().map(|chosen| chosen.iter().cloned().collect::<Vec<_>>().join(",")),
            colour: wish.colouring.and_then(|chosen| COLOURINGS.iter().find(|(_, colouring)| *colouring == chosen)).map(|(name, _)| (*name).to_owned()),
            files: versions,
        }),
    };
    let editions = clouds.editions();
    let credit = form.credit();
    let position = crs::position(&clouds.sheets[0].crs, &site.crs);
    let cloud = bridge::ImportedCloud { path: &file.to_string_lossy(), layer: &bridge::gis_layer("GIS", form.lasting_name()), group: &format!("FORM-{}", form.id), credit: Some(credit.clone()), position, data: placed.pairs(), replaces: replaces.map(|standing| standing.cloud) };
    let attached = bridge::attach_cloud(cloud)?;
    let mut says = vec![tr_format!("{name}: {} punten uit {} bestand(en), {}.", "{name}: {} points from {} file(s), {}.", crate::sources::detail::thousands(gathered.xyz.len() as u64), clouds.sheets.len(), crate::sources::detail::spacing(gathered.spacing))];
    says.extend(came.denser_than_told());
    says.extend(server.sheet_order.get().note());
    says.extend((gathered.spacing > detail.used).then(|| tr_format!("Dat is grover dan {}, om onder {} miljoen punten te blijven.", "That is coarser than {}, to stay under {} million points.", crate::sources::detail::size(detail.used), POINT_LIMIT / 1_000_000)));
    says.extend((wish.colouring == Some(Colouring::Rgb) && !gathered.any_rgb).then(|| tr_format!("{} Ze staan nu op hoogte gekleurd.", "{} They are coloured by height now.", no_colours())));
    says.extend(match editions.as_slice() {
        [] => None,
        [(edition, files)] if *files == clouds.sheets.len() => Some(tr_format!("Uitgave: {edition}.", "Edition: {edition}.")),
        several => Some(tr_format!("Niet overal ligt hier de nieuwste uitgave: {}.", "The newest edition does not cover all of this: {}.", several.iter().map(|(edition, files)| format!("{files} × {edition}")).collect::<Vec<_>>().join(", "))),
    });
    says.extend((clouds.missing > 0).then(|| tr_format!("{} bestand(en) die hier zouden liggen zijn er niet.", "{} file(s) that would lie here are not there.", clouds.missing)));
    says.extend((gathered.noise > 0).then(|| tr_format!("{} punten die de leverancier ruis noemt zijn weggelaten.", "{} points the supplier calls noise were left out.", crate::sources::detail::thousands(gathered.noise))));
    says.extend(datum_said(form));
    says.push(format!("{credit}."));
    says.extend(form.reading_note().map(str::to_owned));
    Ok(attached.tell(says.join(" ")))
}

fn no_colours() -> &'static str {
    tr("Deze punten hebben zelf geen kleur; kies naar soort of naar hoogte.", "These points have no colour of their own; choose by kind or by height.")
}

fn datum_said(form: &Form) -> Option<String> {
    let datum = form.layers.iter().find_map(|layer| form.meaning(&layer.name)?.properties.get("height")?.datum.clone())?;
    let name = crate::sources::form::epsg(&datum).and_then(heights::datum_name).unwrap_or(datum);
    Some(tr_format!("Hoogtes ten opzichte van {name}.", "Heights relative to {name}."))
}

const AROUND: f64 = 1.0;

struct Seen {
    heights: Vec<f64>,
    ground: Vec<f64>,
}

fn point_of(id: &str) -> Option<[f64; 2]> {
    let parts: Vec<f64> = id.split([' ', ',', ';']).filter(|p| !p.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    <[f64; 2]>::try_from(parts).ok()
}

fn median(heights: &mut [f64]) -> Option<f64> {
    heights.sort_unstable_by(f64::total_cmp);
    heights.get(heights.len() / 2).copied()
}

pub fn verdict(form: &Form, area: &Area, apart: bool, cancelled: &dyn Fn() -> bool) -> Verdict {
    let mut verdict = Verdict { green: false, lines: Vec::new(), things: Vec::new(), count: 0, known: BTreeMap::new(), seen: Vec::new() };
    if let Err(why) = looked_at(form, area, apart, cancelled, &mut verdict) {
        verdict.lines.push((TextStyle::Danger, why));
    }
    verdict.green = !verdict.lines.iter().any(|(style, _)| *style == TextStyle::Danger);
    verdict
}

#[derive(Default)]
pub struct Sampled {
    pub points: u64,
    pub classes: BTreeMap<u8, u64>,
    files: usize,
    systems: BTreeSet<String>,
    range: Option<(f64, f64)>,
}

impl Sampled {
    fn note(&mut self, sample: &Sample) {
        let z = sample.xyz[2];
        self.points += 1;
        *self.classes.entry(sample.class.unwrap_or(0)).or_default() += 1;
        self.range = Some(self.range.map_or((z, z), |(lowest, highest)| (lowest.min(z), highest.max(z))));
    }

    fn listed(&self, is_wanted: impl Fn(&u8) -> bool) -> String {
        self.classes.iter().filter(|(number, _)| is_wanted(number)).map(|(number, points)| format!("{number} ({})", crate::sources::detail::thousands(*points))).collect::<Vec<_>>().join(", ")
    }

    fn read(&self) -> String {
        format!("{} {} {}, {}", crate::sources::detail::thousands(self.points), tr("punten gelezen uit", "points read from"), self.files, self.systems.iter().map(String::as_str).collect::<Vec<_>>().join(", "))
    }

    fn heights(&self) -> Option<String> {
        self.range.map(|(lowest, highest)| format!("{} {lowest:.2} … {highest:.2} m", tr("Hoogtes", "Heights")))
    }

    pub fn says(&self) -> Vec<String> {
        [self.read()].into_iter().chain(self.heights()).chain([format!("{} {}", tr("Klassen in dit gebied:", "Classes in this area:"), self.listed(|_| true))]).collect()
    }
}

pub fn sampled(form: &Form, area: &Area, cancelled: &dyn Fn() -> bool) -> Result<Sampled, Fault> {
    let server = server(form, cancelled, &|_| {})?;
    let clouds = Clouds::open(&server, area)?;
    if let Some(why) = nothing_here(&clouds) {
        return Err(why.into());
    }
    read_through(&server, &clouds, SAMPLED_SPACING, cancelled, &mut |_, _| {})
}

fn read_through(server: &Server, clouds: &Clouds, closest: f64, cancelled: &dyn Fn() -> bool, each: &mut dyn FnMut(&Sheet, &Sample)) -> Result<Sampled, Fault> {
    if clouds.fetched_whole() > FETCHED_UNASKED {
        return Err(format!("check.sample · {}: {}", megabytes(clouds.fetched_whole()), tr("kies een gebied dat minder bestanden raakt", "choose an area that touches fewer files")).into());
    }
    let spacing = closest_within(clouds, closest, POINT_LIMIT);
    let mut seen = Sampled { files: clouds.sheets.len(), systems: clouds.sheets.iter().map(|sheet| sheet.crs.clone()).collect(), ..Sampled::default() };
    for sheet in &clouds.sheets {
        let went_on = sheet.read(server, spacing, &|_| {}, &mut |sample| {
            seen.note(sample);
            each(sheet, sample);
            !cancelled()
        })?;
        if !went_on {
            return Err(Fault::Cancelled);
        }
    }
    Ok(seen)
}

fn looked_at(form: &Form, area: &Area, apart: bool, cancelled: &dyn Fn() -> bool, verdict: &mut Verdict) -> Result<(), String> {
    let server = server(form, cancelled, &|_| {})?;
    let clouds = Clouds::open(&server, area)?;
    nothing_here(&clouds).map_or(Ok(()), Err)?;
    let sorting = Sorting::of(form);
    let expected: Vec<(&Expected, Option<[f64; 2]>)> = form.check.iter().flat_map(|check| &check.expect.values).map(|e| (e, point_of(&e.id))).collect();
    let mut around: Vec<Seen> = expected.iter().map(|_| Seen { heights: Vec::new(), ground: Vec::new() }).collect();
    let reach = AROUND / crs::metres_per_unit(&area.crs).unwrap_or(1.0);
    let to_area: BTreeMap<String, Transformer> = clouds.sheets.iter().map(|sheet| Ok((sheet.crs.clone(), Transformer::new(&sheet.crs, &area.crs)?))).collect::<Result<_, String>>()?;
    let sampled = read_through(&server, &clouds, CLOSEST_SPACING, cancelled, &mut |sheet, sample| {
        let [x, y, z] = sample.xyz;
        if expected.is_empty() || sample.withheld {
            return;
        }
        let Ok([x, y]) = to_area[&sheet.crs].apply([x, y]) else { return };
        for (_, seen) in expected.iter().zip(&mut around).filter(|((_, at), _)| at.is_some_and(|at| (at[0] - x).hypot(at[1] - y) <= reach)) {
            seen.heights.push(z);
            if sorting.as_ref().is_some_and(|sorting| sorting.class(sample).term == "ground") {
                seen.ground.push(z);
            }
        }
    })?;
    verdict.count = sampled.points as usize;
    verdict.known = BTreeMap::from([("height".to_owned(), verdict.count)]);
    verdict.lines.push((TextStyle::Success, format!("✓ {}", sampled.read())));
    if clouds.sheets.iter().any(|sheet| !sheet.names_its_unit) {
        verdict.lines.push((TextStyle::Warning, format!("properties.height.unit · {}", tr("de bestanden noemen de eenheid van hun hoogtes niet; ze worden gelezen in de eenheid van het formulier", "the files do not name the unit of their heights; they are read in the unit of the form"))));
    }
    verdict.lines.extend(sampled.heights().map(|says| (TextStyle::Muted, says)));
    let named = form.layers.iter().filter_map(|layer| form.meaning(&layer.name)?.properties.get("class")).map(|class| &class.map).next();
    if let Some(named) = named {
        let is_named = |number: &u8| named.contains_key(&number.to_string());
        verdict.lines.push((TextStyle::Muted, format!("{} {}", tr("Klassen in dit gebied:", "Classes in this area:"), sampled.listed(is_named))));
        let unnamed = sampled.listed(|number| !is_named(number));
        if !unnamed.is_empty() {
            verdict.lines.push((TextStyle::Warning, format!("properties.class.map · {} {unnamed}", tr("niet benoemd; zoek bij de leverancier wat het is:", "not named; look up at the supplier what it is:"))));
        }
    } else if sampled.classes.keys().any(|number| ![0, 1].contains(number)) {
        verdict.lines.push((TextStyle::Warning, format!("properties.class · {} {}", tr("de leverancier deelt zijn punten in, en het formulier zegt het niet:", "the supplier sorts its points, and the form does not say so:"), sampled.listed(|_| true))));
    }
    for ((expected, at), mut seen) in expected.into_iter().zip(around) {
        if at.is_none() {
            verdict.lines.push((TextStyle::Danger, format!("check.expect · id «{}» · {}", expected.id, tr("geef de plek als \"x y\" in het stelsel van check.sample", "give the place as \"x y\" in the CRS of check.sample"))));
            continue;
        }
        let points = seen.heights.len();
        let found = median(if seen.ground.is_empty() { &mut seen.heights } else { &mut seen.ground });
        if apart {
            let sides = [seen.heights.iter().copied().reduce(f64::min), seen.heights.iter().copied().reduce(f64::max)];
            verdict.seen.push(apart::line(expected.layer.as_deref().unwrap_or_default(), expected, json!(found), json!(sides)));
        }
        let wanted = match &expected.equals {
            None => continue,
            Some(Expectation::Number(wanted)) => Some(*wanted),
            Some(_) => None,
        };
        let holds = match (found, wanted) {
            (Some(found), Some(wanted)) => (found - wanted).abs() <= expected.tolerance,
            (None, None) => true,
            _ => false,
        };
        verdict.things.push(json!({"at": at, "expected": wanted, "found": found, "points": points, "tolerance": expected.tolerance, "ok": holds}));
        if !holds {
            verdict.lines.push((TextStyle::Danger, format!("{} {} · {} {} ({points} {}), {} {} ± {}", tr("hoogte bij", "height at"), expected.id, tr("gelezen", "read"), heights::said(found), tr("punten", "points"), tr("verwacht", "expected"), heights::said(wanted), expected.tolerance)));
        }
    }
    Ok(())
}
