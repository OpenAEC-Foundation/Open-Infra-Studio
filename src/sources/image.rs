use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::gis::crs::{Placement, Transformer};
use crate::gis::globe;
use crate::gis::http::Caller;
use crate::gis::raster::{self, Laid, PlacedImage};
use crate::gis::site::{envelope, Site};
use crate::gis::tilegrid::{self, TileGrid};
use crate::lang::{tr, tr_format};
use crate::sources::detail::{finest_named, strips, Detail, Placed, Unit, Why};
use crate::sources::fetch::{Area, Fault, Server, Together};
use crate::sources::form::{Delivery, Form, Subject};
use crate::sources::techniques;

pub struct Asked<'a> {
    pub placement: &'a Placement,
    pub site: &'a Site,
    pub resolution: f64,
    pub out_dir: &'a Path,
    pub progress: &'a dyn Fn(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "note", rename_all = "kebab-case")]
pub enum Note {
    Gaps { share: f64 },
    TilesMissing,
    Partial,
    PartMissing { why: String },
    Blank,
}

impl Note {
    pub fn says(&self) -> String {
        match self {
            Note::Gaps { share } => format!("{} {}", crate::sources::heights::percent(*share), tr("van het gebied zonder beeld: de dienst dekt het niet, of er ontbreken tegels.", "of the area without an image: the service does not cover it, or tiles are missing.")),
            Note::TilesMissing => tr("Hier grover dan het had gekund: op het fijnere niveau ontbreken tegels.", "Coarser here than it could be: the finer level lacks tiles.").into(),
            Note::PartMissing { why } => format!("{} {why}", tr("Een deel van het beeld kwam niet:", "A part of the image did not arrive:")),
            Note::Partial => tr("De dienst zegt dat hij maar een deel van dit gebied dekt.", "The service says it covers only part of this area.").into(),
            Note::Blank => raster::blank_says().into(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Pictured {
    pub images: Vec<PlacedImage>,
    pub legends: Vec<String>,
    pub notes: Vec<Note>,
}

impl Pictured {
    fn part_missing(&self) -> Option<&Note> {
        self.notes.iter().find(|note| matches!(note, Note::PartMissing { .. }))
    }

    fn shortfall(&self) -> Option<&Note> {
        self.part_missing().or_else(|| self.notes.iter().find(|note| **note == Note::Blank))
    }

    pub fn add(&mut self, laid: Laid) {
        self.images.extend(laid.images);
        let gaps = (laid.covered < 1.0).then(|| Note::Gaps { share: 1.0 - laid.covered });
        let broke = laid.broke.map(|why| Note::PartMissing { why });
        for note in gaps.into_iter().chain(laid.lacking.then_some(Note::TilesMissing)).chain(broke) {
            if !self.notes.contains(&note) {
                self.notes.push(note);
            }
        }
    }
}

impl From<Laid> for Pictured {
    fn from(laid: Laid) -> Pictured {
        let mut pictured = Pictured::default();
        pictured.add(laid);
        pictured
    }
}

pub fn beyond(extent: [f64; 4], crs: &str, site: &Site) -> bool {
    let area = crate::gis::crs::ensure(crs).and_then(|_| Transformer::new(&site.crs, crs)).and_then(|t| envelope(site.bbox(), &t));
    area.is_ok_and(|a| a[0] < extent[0] || a[1] < extent[1] || a[2] > extent[2] || a[3] > extent[3])
}

pub trait Pictures: Sync {
    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault>;
    fn grids(&self, _server: &Server, _site: &Site) -> Result<Vec<TileGrid>, Fault> {
        Ok(Vec::new())
    }
    fn request_side(&self, _server: &Server) -> Result<u32, Fault> {
        Ok(raster::MAX_TILE_PX)
    }
    fn requests(&self, server: &Server, parts: &[Site], resolution: f64) -> Result<Vec<[u32; 2]>, Fault> {
        let side = self.request_side(server)?;
        Ok(parts.iter().flat_map(|part| raster::requests_within(raster::raster_size([part.width, part.height], resolution), [side; 2])).collect())
    }
    fn suited(&self, _server: &Server, site: &Site) -> Result<f64, Fault> {
        Ok(raster::map_resolution(site.size_in_metres(), DRAWN_MAP_METRES_PER_PIXEL))
    }
}

pub fn delivers(name: &str) -> bool {
    named(name).is_ok_and(|f| f.is_some())
}

pub fn named(name: &str) -> Result<Option<Form>, String> {
    let file = Path::new(name);
    if file.is_file() {
        let form = crate::sources::store::from_file(file)?;
        return Ok((form.delivery == Delivery::Image).then_some(form));
    }
    Ok(forms().into_iter().find(|f| f.id == name))
}

pub fn forms() -> Vec<Form> {
    crate::sources::store::delivering(Delivery::Image)
}

pub fn server<'a>(form: &'a Form, key: Option<&'a str>, cancelled: &'a dyn Fn() -> bool) -> Result<Server<'a>, String> {
    let layer = form.layers.first().ok_or_else(|| tr("Kies een laag.", "Choose a layer.").to_string())?;
    Ok(Server::new(form, layer, key, cancelled))
}

pub fn nothing_says() -> &'static str {
    tr("De leverancier gaf geen beeld voor dit gebied.", "The supplier gave no image for this area.")
}

pub fn fetch(server: &Server, asked: &Asked) -> Result<Pictured, String> {
    let mut pictured = server.pictures(asked)?;
    if pictured.images.is_empty() {
        return Err(nothing_says().into());
    }
    if raster::all_blank(&pictured.images) {
        pictured.notes.push(Note::Blank);
    }
    Ok(pictured)
}

pub fn resolution(a: &crate::civiel::api::Args) -> Result<Option<f64>, String> {
    let Some(text) = ["RESOLUTION", "RESOLUTIE", "SPACING", "AFSTAND"].into_iter().find_map(|name| a.str(name)) else { return Ok(None) };
    let metres = text.replace(',', ".").parse::<f64>().ok().filter(|r| r.is_finite() && *r > 0.0);
    metres.map(Some).ok_or_else(|| format!("RESOLUTION={text}: {}", tr("meter per pixel of hoogtepunt, boven 0", "metres per pixel or height point, above 0")))
}

pub fn large(a: &crate::civiel::api::Args) -> bool {
    crate::things::yes(a, "LARGE") || crate::things::yes(a, "GROOT")
}

const DRAWN_MAP_METRES_PER_PIXEL: f64 = 0.25;
pub const MOST_PIXELS: f64 = 640e6;
const MOST_MEGABYTES_KEPT: f64 = 320.0;
const IMAGE_SIDE_PX: f64 = 8000.0;
const MOST_REQUESTS: u32 = 3000;
const COUNTED_ONE_BY_ONE: f64 = 100.0;
const BYTES_PER_PIXEL: f64 = 0.25;
const BYTES_PER_PIXEL_KEPT: f64 = 2.0;

pub fn detail(form: &Form, site: &Site, area: &Area, asked: Option<f64>) -> Result<Detail, String> {
    planned(&server(form, None, &|| false)?, &site.cut_to(area.within(&site.crs)?)?, asked)
}

pub(super) fn planned(server: &Server, site: &Site, asked: Option<f64>) -> Result<Detail, String> {
    let pictures = techniques::find(&server.form.technique)?.pictures().ok_or_else(|| tr("geen beeldbron", "no image source").to_string())?;
    let unit = site.crs_unit_in_metres();
    let span = site.size_in_metres();
    let grids = pictures.grids(server, site).map_err(Fault::message)?;
    let finest_here = |grid: &TileGrid| -> Result<(f64, bool), String> {
        let here = tilegrid::finest_here(server.caller(), grid, site)?;
        Ok((raster::drawing_pitch(site, &grid.crs, here)? * unit, here > grid.finest() * 1.001))
    };
    let here = grids.iter().map(finest_here).collect::<Result<Vec<_>, _>>()?.into_iter().min_by(|a, b| a.0.total_cmp(&b.0));
    let finest = match (server.form.finest, here) {
        (Some(stated), Some((here, true))) => Some(stated.max(here)),
        (stated, _) => stated,
    };
    let delivered = here.map(|(pitch, _)| pitch);
    let named = if finest.is_none() { finest_named(server.form) } else { None };
    let reachable = finest.or_else(|| delivered.into_iter().chain(named).max_by(f64::total_cmp));
    let side = f64::from(if grids.is_empty() { pictures.request_side(server).map_err(Fault::message)? } else { raster::MAX_TILE_PX });
    let packed = grids.is_empty() && server.form.tiles.as_ref().and_then(|t| t.format.as_deref()) == Some("image/jpeg");
    let kept = if packed { BYTES_PER_PIXEL } else { BYTES_PER_PIXEL_KEPT };
    let most_drawn = if grids.is_empty() { side * side * f64::from(MOST_REQUESTS) } else { f64::INFINITY };
    let most = MOST_PIXELS.min(MOST_MEGABYTES_KEPT * 1e6 / kept).min(most_drawn);
    let mut suited = None;
    let wished = match (asked, reachable) {
        (Some(asked), reachable) => asked.max(reachable.unwrap_or(0.0)),
        (None, Some(reachable)) => raster::finest_within(most, span, reachable),
        (None, None) => {
            let size = *suited.insert(pictures.suited(server, site).map_err(Fault::message)?);
            if grids.is_empty() { raster::finest_within(raster::MAX_TOTAL_PX, span, size) } else { size }
        }
    };
    let mut used = wished;
    if asked.is_none() {
        for grid in &grids {
            let plan = grid.plan(site, wished / unit, MOST_REQUESTS)?;
            if plan.limited {
                used = used.max(raster::round_step(plan.pitch * unit));
            }
        }
    }
    let sides = span.map(|side| side / used);
    let pixels = sides[0] * sides[1];
    let pieces = |most: f64| sides.iter().map(|side| (side / most - 1e-6).ceil().max(1.0) as u64).product::<u64>();
    let tiled = grids.iter().map(|grid| grid.plan(site, used / unit, u32::MAX)).collect::<Result<Vec<_>, _>>()?;
    let (requests, fetched) = match tiled.as_slice() {
        [] => {
            let resolution = used / unit;
            let images = pieces(IMAGE_SIDE_PX) as f64;
            let counted = if images <= COUNTED_ONE_BY_ONE { parts(site, resolution)? } else { vec![middle(site, IMAGE_SIDE_PX * resolution)?] };
            let each = images / counted.len() as f64;
            let requests = pictures.requests(server, &counted, resolution).map_err(Fault::message)?;
            ((requests.len() as f64 * each).round() as u64, requests.iter().map(|[w, h]| f64::from(*w) * f64::from(*h)).sum::<f64>() * each)
        }
        plans => (plans.iter().map(|p| p.tiles).sum(), plans.iter().map(|p| p.pixels).sum::<u64>() as f64),
    };
    let why = match asked {
        Some(asked) if used > asked * 1.001 && named == Some(used) => Why::AsNamed,
        Some(asked) if used > asked * 1.001 => Why::SourceHasNoFiner,
        Some(_) => Why::Asked,
        None if suited.is_some_and(|suited| used <= suited * 1.001) => Why::OurChoice,
        None if reachable.is_none_or(|finest| used > finest * 1.001) => Why::LargeArea,
        None if finest.is_some() => Why::FinestOfSource,
        None if named == Some(used) => Why::AsNamed,
        None => Why::AsDelivered,
    };
    let canvas_tiles = tiled.iter().map(|plan| plan.canvas_tiles).sum::<u64>();
    let lighter = match asked {
        Some(_) if pixels > most * 1.001 || canvas_tiles.max(requests) > u64::from(MOST_REQUESTS) => Some(planned(server, site, None)?.used).filter(|lighter| *lighter > used * 1.001),
        _ => None,
    };
    let finest_up_to = match finest.filter(|finest| asked.is_none() && used > finest * 1.001) {
        Some(finest) => {
            let area = span[0] * span[1];
            let tiles = grids.iter().map(|grid| grid.plan(site, finest / unit, u32::MAX).map(|plan| plan.canvas_tiles)).collect::<Result<Vec<_>, _>>()?;
            let within_requests = tiles.into_iter().map(|tiles| area * f64::from(MOST_REQUESTS) / tiles as f64);
            Some(within_requests.fold(most * finest * finest, f64::min).sqrt())
        }
        None => None,
    };
    Ok(Detail { finest, asked, used, why, finest_up_to, unit: Unit::Pixels, count: pixels as u64, parts: pieces(IMAGE_SIDE_PX), requests, megabytes: fetched * BYTES_PER_PIXEL / 1e6, megabytes_kept: pixels * kept / 1e6, lighter, fetches_much: false, most_here: None, lacks_colours: false, square_metres: None })
}

fn middle(site: &Site, side: f64) -> Result<Site, String> {
    let [west, south, east, north] = site.bbox();
    let [x, y] = [(west + east) / 2.0, (south + north) / 2.0];
    site.cut_to([x - side / 2.0, y - side / 2.0, x + side / 2.0, y + side / 2.0])
}

fn parts(site: &Site, resolution: f64) -> Result<Vec<Site>, String> {
    let [west, south, east, north] = site.bbox();
    let before = |edge: f64| (edge / resolution + 1e-6).floor() * resolution;
    let after = |edge: f64| (edge / resolution - 1e-6).ceil() * resolution;
    let [w, s, e, n] = [before(west), before(south), after(east), after(north)];
    let most = IMAGE_SIDE_PX * resolution;
    let pixels = |[from, to]: &[f64; 2]| ((to - from) / resolution).round() * resolution;
    let columns = strips(0.0, e - w, most);
    let rows = strips(0.0, n - s, most);
    rows.iter().flat_map(|row| columns.iter().map(move |column| (row, column))).map(|(row, column)| {
        let mut part = site.cut_to([w + column[0], n - row[1], w + column[1], n - row[0]])?;
        (part.width, part.height) = (pixels(column), pixels(row));
        Ok(part)
    }).collect()
}

pub(crate) fn place(target: crate::bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args, added: Option<super::window::Added>) {
    let Some(site) = site else {
        return crate::bridge::with_command_context(target, None, reply, || {
            crate::bridge::error(tr("Stel eerst de projectlocatie in (GIS_SITE): het beeld wordt in het stelsel van de tekening gelegd.", "Set the project location first (GIS_SITE): the image is laid in the drawing's CRS."))
        });
    };
    let Some(placing) = crate::things::placing() else {
        return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it.")));
    };
    let asked = (|| -> Result<_, String> {
        let form = named(a.str("FORM").unwrap_or_default())?.ok_or_else(|| tr("geen beeldbron", "no image source").to_string())?;
        let fade = match a.str("FADE").or(a.str("VERVAGING")) {
            Some(f) => f.parse::<u8>().ok().filter(|f| *f <= 90).ok_or_else(|| format!("FADE={f}: {}", tr("0 tot 90 procent", "0 to 90 percent")))?,
            None => 0,
        };
        let legend = (crate::things::yes(a, "LEGEND") || crate::things::yes(a, "LEGENDA")) && form.subject != Some(Subject::Aerial);
        let alternative = a.str("ALTERNATIVE").or(a.str("VARIANT")).map(str::to_owned);
        Ok(Wish { form, alternative, area: crate::things::area(a, &site)?, resolution: resolution(a)?, fade, legend, large: large(a), whole: false })
    })();
    let wish = match asked {
        Ok(asked) => asked,
        Err(e) => {
            drop(placing);
            return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(&e));
        }
    };
    let estimate = crate::things::estimate(a);
    std::thread::spawn(move || {
        crate::bridge::with_command_context(target, Some(site.clone()), reply, || {
            if added.is_some() { crate::bridge::require_current_project(); }
            let outcome = if estimate { seen(&wish, &site) } else { lay(&site, wish, &|m| crate::bridge::post_info(&m)) };
            drop(placing);
            match outcome {
                Ok(_) if added.is_some() => crate::bridge::info(&added.unwrap().drawn(None, &[])),
                Err(_) if added.is_some() => crate::bridge::error(&super::window::failed_drawing(None)),
                Ok(says) => crate::bridge::info(&says),
                Err(e) => crate::bridge::error(&e),
            }
        });
    });
}

pub struct Wish {
    pub form: Form,
    pub alternative: Option<String>,
    pub area: Area,
    pub resolution: Option<f64>,
    pub fade: u8,
    pub legend: bool,
    pub large: bool,
    pub whole: bool,
}

impl Wish {
    fn chosen(&self) -> Result<Form, String> {
        self.alternative.as_ref().map_or_else(|| Ok(self.form.clone()), |name| self.form.alternative(name))
    }

    pub fn detail(&self, site: &Site) -> Result<Detail, String> {
        detail(&self.chosen()?, site, &self.area, self.resolution)
    }
}

fn seen(wish: &Wish, site: &Site) -> Result<String, String> {
    let detail = wish.detail(site)?;
    crate::civiel::api::note("detail", serde_json::json!(detail));
    Ok(detail.says())
}

pub fn lay(site: &Site, wish: Wish, progress: &dyn Fn(String)) -> Result<String, String> {
    lay_and_note(site, wish, progress).map(|laid| laid.says)
}

pub struct Noted {
    pub says: String,
    pub notes: Vec<Note>,
    pub detail: Detail,
}

pub fn lay_and_note(site: &Site, wish: Wish, progress: &dyn Fn(String)) -> Result<Noted, String> {
    let form = wish.chosen()?;
    let placement = form.images_placed(&Placement::start(), &site.crs)?;
    let out_dir = crate::bridge::image_dir();
    let bbox = wish.area.within(&site.crs)?;
    let within = site.cut_to(bbox)?;
    let together = Together::asking_once(form.layers.iter().map(|layer| &layer.name));
    let server = server(&form, None, &crate::things::stopping)?.remembering(&together);
    let mut detail = planned(&server, &within, wish.resolution)?.confirmed(wish.large, false)?;
    progress(format!("{}: {}", form.called("en"), detail.says()));
    crate::civiel::api::note("detail", serde_json::json!(detail));
    let fetch = |server: &Server, used: f64| {
        let resolution = site.metres_to_crs(used);
        fetch_parts(server, &placement, &parts(&within, resolution)?, resolution, &out_dir, progress)
    };
    let mut pictured = fetch(&server, detail.used)?;
    let caller = server.caller().clone();
    if pictured.notes.contains(&Note::Blank) && !crate::things::stopping() {
        let retry = server.one_request();
        let [width, height] = within.size_in_metres();
        let coarser = (detail.used * 4.0).max(width.max(height) / 1024.0);
        if let Some(mut next) = planned(&retry, &within, Some(coarser)).ok().filter(|next| next.requests == 1) {
            next.asked = detail.asked;
            next.requests += detail.requests;
            next.megabytes += detail.megabytes;
            next.why = Why::FinerWasBlank;
            progress(next.reason());
            pictured = fetch(&retry, next.used).map_err(|why| format!("{} {why}", next.reason()))?;
            detail = next;
            crate::civiel::api::note("detail", serde_json::json!(detail));
        }
    }
    let area = Area { crs: site.crs.clone(), bbox };
    if let Some(missing) = pictured.shortfall().filter(|_| wish.whole || crate::sources::detail::image_stands(&form, wish.alternative.as_deref(), &area)) {
        return Err(tr_format!("{}: {} {} Het beeld in de tekening blijft zoals het is.", "{}: {} {} The image in the drawing stays as it is.", form.called(crate::sources::draft::language()), detail.reason(), missing.says()));
    }
    let coarsest = pictured.images.iter().map(|i| (i.bbox[2] - i.bbox[0]) / f64::from(i.px[0])).fold(0.0, f64::max) * site.crs_unit_in_metres();
    if pictured.notes.contains(&Note::TilesMissing) && coarsest > detail.used * 1.01 {
        (detail.used, detail.why) = (coarsest, Why::FinerIsMissing);
        crate::civiel::api::note("detail", serde_json::json!(detail));
    }
    let legends = if wish.legend { legends(&caller, &pictured.legends, &out_dir) } else { Vec::new() };
    let placed = Placed {
        form: format!("{}@{}", form.id, form.revision),
        layer: None,
        alternative: wish.alternative,
        area,
        resolution: wish.resolution,
        used: detail.used,
        fade: wish.fade,
        legend: wish.legend,
        points: None,
    };
    let says = crate::import::form_map(site, &form, &pictured.images, &legends, pictured.part_missing().is_none(), &placed, &placement)?;
    crate::civiel::api::note("notes", serde_json::json!(pictured.notes));
    let doubt = form.layers.iter().find_map(|l| form.position_doubt(&l.name)).map(|d| format!("{d}."));
    let says = std::iter::once(says).chain(doubt).chain([detail.says()]).chain(form.reading_note().map(str::to_owned)).chain(pictured.notes.iter().map(Note::says)).collect::<Vec<_>>().join(" ");
    Ok(Noted { says, notes: pictured.notes, detail })
}

fn fetch_parts(server: &Server, placement: &Placement, parts: &[Site], resolution: f64, out_dir: &Path, progress: &dyn Fn(String)) -> Result<Pictured, String> {
    let mut whole = Pictured::default();
    let surface = |part: &Site| part.width * part.height;
    let (mut empty, mut refused) = (0.0, None);
    for (i, part) in parts.iter().enumerate() {
        let told = |said: String| progress(if parts.len() > 1 { format!("{} {}/{}: {said}", tr("Beeld", "Image"), i + 1, parts.len()) } else { said });
        let asked = Asked { placement, site: part, resolution, out_dir, progress: &told };
        match server.pictures(&asked).map_err(String::from) {
            Ok(pictured) if pictured.images.is_empty() => empty += surface(part),
            Ok(pictured) => {
                whole.images.extend(pictured.images);
                if whole.legends.is_empty() {
                    whole.legends = pictured.legends;
                }
                for note in pictured.notes {
                    match note {
                        Note::Gaps { share } => empty += share * surface(part),
                        note if !whole.notes.contains(&note) => whole.notes.push(note),
                        _ => {}
                    }
                }
            }
            Err(why) if crate::things::stopping() => return Err(why),
            Err(why) => {
                empty += surface(part);
                refused.get_or_insert(why);
            }
        }
    }
    match refused {
        why if whole.images.is_empty() => return Err(why.unwrap_or_else(|| nothing_says().into())),
        Some(why) => whole.notes.push(Note::PartMissing { why }),
        None if raster::all_blank(&whole.images) => whole.notes.push(Note::Blank),
        None => {}
    }
    if empty > 0.0 {
        whole.notes.push(Note::Gaps { share: empty / parts.iter().map(surface).sum::<f64>() });
    }
    Ok(whole)
}

fn legends(caller: &Caller, urls: &[String], out_dir: &Path) -> Vec<(std::path::PathBuf, [u32; 2])> {
    urls.iter()
        .filter_map(|url| {
            let bytes = caller.get_image(url).ok()?;
            let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let path = crate::gis::raster::save_unless_there(&img, out_dir, "legend", false).ok()?;
            Some((path, [img.width(), img.height()]))
        })
        .collect()
}

#[derive(Debug, serde::Serialize)]
pub struct Offer {
    pub form: String,
    pub name: String,
    pub subject: Option<String>,
    pub covers: bool,
    pub attribution: String,
}

pub fn covering(lonlat: [f64; 4]) -> Vec<Offer> {
    let mut found: Vec<Offer> = forms()
        .into_iter()
        .filter(|f| f.coverage.as_ref().is_none_or(|c| globe::meet(c.bbox, lonlat)))
        .map(|f| Offer {
            covers: f.coverage.as_ref().is_some_and(|c| globe::holds(c.bbox, lonlat)),
            name: f.called("en").to_owned(),
            subject: f.subject.map(|s| serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()),
            attribution: f.credit(),
            form: f.id,
        })
        .collect();
    found.sort_by_key(|o| !o.covers);
    found
}

pub(crate) fn list_covering(target: crate::bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>) {
    crate::bridge::with_command_context(target, site.clone(), reply, || {
        let Some(site) = site.as_ref() else {
            return crate::bridge::error(tr("Stel eerst de projectlocatie in (GIS_SITE).", "Set the project location first (GIS_SITE)."));
        };
        let lonlat = match site.bbox_lonlat() {
            Ok(b) => b,
            Err(e) => return crate::bridge::error(&e),
        };
        let heights: Vec<crate::sources::heights::Offer> = crate::sources::heights::covering(lonlat, None).into_iter().map(|(_, o)| o).collect();
        let images = covering(lonlat);
        crate::civiel::api::note("covering", serde_json::json!({"heights": heights, "images": images}));
        let first = |offers: Vec<(bool, &str)>| {
            let named = |covers: bool| offers.iter().filter(|(c, _)| *c == covers).take(3).map(|(_, form)| *form).collect::<Vec<_>>().join(", ");
            match (named(true), named(false)) {
                (sure, _) if !sure.is_empty() => sure,
                (_, perhaps) if !perhaps.is_empty() => format!("{} {perhaps}", tr("misschien", "perhaps")),
                _ => tr("geen", "none").to_owned(),
            }
        };
        crate::bridge::info(&format!(
            "{}: {}. {}: {}.",
            tr("Hoogtes", "Heights"), first(heights.iter().map(|o| (o.covers, o.form.as_str())).collect()),
            tr("Beelden", "Images"), first(images.iter().map(|o| (o.covers, o.form.as_str())).collect()),
        ));
    });
}

const SHIFTS: i32 = 6;
const HELD: i32 = 1;
const DISTINCT: f64 = 1.5;
const COVERED: f64 = 0.5;
const CLOSE: f64 = 32.0;

struct Compared {
    shift: [i32; 2],
    difference: f64,
    away: f64,
    close: f64,
    covered: f64,
}

fn box_of(id: &str) -> Option<[f64; 4]> {
    let n: Vec<f64> = id.split_whitespace().map(|p| p.parse::<f64>()).collect::<Result<_, _>>().ok()?;
    match n.as_slice() {
        [w, s, e, nn] if e > w && nn > s => Some([*w, *s, *e, *nn]),
        _ => None,
    }
}

pub(super) fn ours_on(images: &[PlacedImage], area: [f64; 4], w: u32, h: u32) -> Result<image::RgbaImage, String> {
    let loaded: Vec<(&PlacedImage, image::RgbaImage)> = images.iter().map(|p| image::open(&p.path).map(|i| (p, i.to_rgba8())).map_err(|e| format!("{}: {e}", p.path.display()))).collect::<Result<_, _>>()?;
    let mut out = image::RgbaImage::new(w, h);
    let pitch = [(area[2] - area[0]) / f64::from(w), (area[3] - area[1]) / f64::from(h)];
    for (px, py, pixel) in out.enumerate_pixels_mut() {
        let x = area[0] + (f64::from(px) + 0.5) * pitch[0];
        let y = area[3] - (f64::from(py) + 0.5) * pitch[1];
        let Some((placed, img)) = loaded.iter().find(|(p, _)| p.bbox[0] <= x && x < p.bbox[2] && p.bbox[1] <= y && y < p.bbox[3]) else { continue };
        let u = ((x - placed.bbox[0]) / (placed.bbox[2] - placed.bbox[0]) * f64::from(img.width())).floor() as u32;
        let v = ((placed.bbox[3] - y) / (placed.bbox[3] - placed.bbox[1]) * f64::from(img.height())).floor() as u32;
        *pixel = *img.get_pixel(u.min(img.width() - 1), v.min(img.height() - 1));
    }
    Ok(out)
}

fn compare(ours: &image::RgbaImage, theirs: &image::RgbaImage) -> Compared {
    let (w, h) = (theirs.width() as i32, theirs.height() as i32);
    let at = |dx: i32, dy: i32| {
        let (mut sum, mut n, mut close, mut shown, mut drawn) = (0.0, 0usize, 0usize, 0usize, 0usize);
        for y in SHIFTS..h - SHIFTS {
            for x in SHIFTS..w - SHIFTS {
                let a = ours.get_pixel((x + dx) as u32, (y + dy) as u32);
                let b = theirs.get_pixel(x as u32, y as u32);
                shown += usize::from(b[3] >= 128);
                drawn += usize::from(a[3] >= 128);
                if a[3] < 128 || b[3] < 128 {
                    continue;
                }
                let d = (0..3).map(|c| (f64::from(a[c]) - f64::from(b[c])).abs()).sum::<f64>() / 3.0;
                sum += d;
                n += 1;
                close += usize::from(d <= CLOSE);
            }
        }
        (if n == 0 { f64::INFINITY } else { sum / n as f64 }, n as f64 / shown.max(drawn).max(1) as f64, if n == 0 { 0.0 } else { close as f64 / n as f64 })
    };
    let mut best = ([0, 0], f64::INFINITY);
    for dy in -SHIFTS..=SHIFTS {
        for dx in -SHIFTS..=SHIFTS {
            let (d, _, _) = at(dx, dy);
            if d < best.1 {
                best = ([dx, dy], d);
            }
        }
    }
    let (_, covered, close) = at(best.0[0], best.0[1]);
    let away = [[SHIFTS, 0], [-SHIFTS, 0], [0, SHIFTS], [0, -SHIFTS]].iter().map(|[dx, dy]| at((best.0[0] + dx).clamp(-SHIFTS, SHIFTS), (best.0[1] + dy).clamp(-SHIFTS, SHIFTS)).0).fold(f64::INFINITY, f64::min);
    Compared { shift: best.0, difference: best.1, away, close, covered }
}

fn compared_at(form: &Form, key: Option<&str>, e: &crate::sources::form::Expected, area_crs: &str, out_dir: &Path, cancelled: &dyn Fn() -> bool, things: &mut Vec<serde_json::Value>) -> Result<String, String> {
    let within = box_of(&e.id).ok_or_else(|| tr("geef het vak als \"west zuid oost noord\" in het stelsel van check.sample", "give the box as \"west south east north\" in the CRS of check.sample").to_owned())?;
    let Some(crate::sources::form::Expectation::Text(url)) = &e.equals else {
        return Err(tr("equals is het adres waarop de leverancier zelf dit vak als beeld geeft", "equals is the address at which the supplier itself gives this box as an image").into());
    };
    let server = server(form, key, cancelled)?;
    let theirs = server.caller().get_image(url)
        .map_err(String::from)
        .and_then(|b| image::load_from_memory(&b).map_err(|e| e.to_string()))
        .map_err(|why| format!("{}: {why}", tr("het antwoord van de leverancier", "the supplier's answer")))?
        .to_rgba8();
    let mut site = Site { crs: area_crs.to_owned(), absolute: true, width: within[2] - within[0], height: within[3] - within[1], ..Site::default() };
    site.reproject_origin()?;
    site.set_origin((within[0] + within[2]) / 2.0, (within[1] + within[3]) / 2.0)?;
    let placement = form.images_placed(&Placement::start(), &site.crs)?;
    let asked = Asked { placement: &placement, site: &site, resolution: site.width / f64::from(theirs.width()), out_dir, progress: &|_| {} };
    let ours = fetch(&server, &asked).and_then(|p| ours_on(&p.images, within, theirs.width(), theirs.height()))?;
    let c = compare(&ours, &theirs);
    let held = c.shift.iter().all(|s| s.abs() <= HELD);
    let distinct = c.away > 0.0 && c.away >= c.difference * DISTINCT;
    let alike = c.difference <= e.tolerance;
    let covered = c.covered >= COVERED;
    things.push(serde_json::json!({"box": within, "crs": area_crs, "shift_px": c.shift, "difference": c.difference, "away": c.away, "close": c.close, "covered": c.covered, "tolerance": e.tolerance, "ok": held && distinct && alike && covered}));
    let said = format!(
        "{} {}×{} px; {} {:?} px, {} {:.1}, {} {:.1}, {:.0}% {}",
        tr("vergeleken op", "compared on"), theirs.width(), theirs.height(),
        tr("verschuiving", "shift"), c.shift,
        tr("verschil", "difference"), c.difference,
        tr("verschoven", "shifted"), c.away,
        c.close * 100.0, tr("van de pixels gelijk", "of the pixels alike"),
    );
    match (covered, held, distinct, alike) {
        (false, ..) => Err(format!("{} {:.0}% {}", tr("ons beeld en dat van de leverancier vallen maar voor", "our image and the supplier's overlap on only"), c.covered * 100.0, tr("samen van wat een van beide in het vak toont", "of what either shows in the box"))),
        (_, false, ..) => Err(format!("{} {said}", tr("ligt verschoven:", "lies shifted:"))),
        (_, _, false, _) => Err(format!("{} {said}", tr("het vak is te egaal om een verschuiving te zien; kies een vak met herkenbare lijnen:", "the box is too even to see a shift; choose a box with recognisable lines:"))),
        (_, _, _, false) => Err(format!("{} {} · {said}", tr("verschilt meer dan", "differs more than"), e.tolerance)),
        _ => Ok(said),
    }
}

pub fn verdict(form: &Form, area_crs: &str, key: Option<&str>, cancelled: &dyn Fn() -> bool) -> crate::sources::forms::Verdict {
    use ocs_plugin_api::dialog::TextStyle;
    let mut lines: Vec<(TextStyle, String)> = Vec::new();
    let mut things = Vec::new();
    let expected: Vec<&crate::sources::form::Expected> = form.check.iter().flat_map(|c| &c.expect.values).filter(|e| e.property == "image").collect();
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    let out_dir = std::env::temp_dir().join(format!("ois-image-check-{}-{}", std::process::id(), CHECKS.fetch_add(1, Ordering::Relaxed)));
    for e in &expected {
        match compared_at(form, key, e, area_crs, &out_dir, cancelled, &mut things) {
            Ok(said) => lines.push((TextStyle::Success, format!("✓ {} {}: {said}", tr("beeld bij", "image at"), e.id))),
            Err(why) => lines.push((TextStyle::Danger, format!("{} {} · {why}", tr("beeld bij", "image at"), e.id))),
        }
    }
    let _ = std::fs::remove_dir_all(&out_dir);
    if expected.is_empty() {
        lines.push((TextStyle::Danger, tr("check.expect.values noemt geen beeld: geef een vak en het adres waarop de leverancier zelf dat vak geeft", "check.expect.values names no image: give a box and the address at which the supplier itself gives that box").into()));
    }
    let green = !lines.iter().any(|(s, _)| *s == TextStyle::Danger);
    crate::sources::forms::Verdict { green, count: things.len(), things, lines, seen: Vec::new(), known: std::collections::BTreeMap::new() }
}
