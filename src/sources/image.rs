use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::gis::crs::{Placement, Transformer};
use crate::gis::http::Caller;
use crate::gis::raster::{self, Laid, PlacedImage};
use crate::gis::site::{envelope, Site};
use crate::lang::tr;
use crate::sources::fetch::{Area, Fault, Server};
use crate::sources::form::{Delivery, Form, Subject};
use crate::sources::techniques;

pub struct Asked<'a> {
    pub placement: &'a Placement,
    pub site: &'a Site,
    pub resolution: Option<f64>,
    pub out_dir: &'a Path,
    pub progress: &'a dyn Fn(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detail {
    pub finest: f64,
    pub used: f64,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(tag = "note", rename_all = "kebab-case")]
pub enum Note {
    Gaps { share: f64 },
    TileLimit,
    TilesMissing,
    Partial,
    Blank,
}

impl Note {
    pub fn says(&self) -> String {
        match self {
            Note::Gaps { share } => format!("{} {}", crate::sources::heights::percent(*share), tr("van het gebied zonder beeld: de dienst dekt het niet, of er ontbreken tegels.", "of the area without an image: the service does not cover it, or tiles are missing.")),
            Note::TileLimit => format!("{} {} {}", tr("Grover getekend dan gevraagd: zo fijn heeft dit gebied meer dan", "Drawn coarser than asked: this fine the area takes more than"), raster::MAX_TILES, tr("tegels. Kies een kleiner gebied voor meer detail.", "tiles. Choose a smaller area for more detail.")),
            Note::TilesMissing => tr("Grover getekend dan gevraagd: op het fijnere niveau ontbreken hier tegels.", "Drawn coarser than asked: the finer level lacks tiles here.").into(),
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
    pub fn add(&mut self, laid: Laid) {
        self.images.extend(laid.images);
        let gaps = (laid.covered < 1.0).then(|| Note::Gaps { share: 1.0 - laid.covered });
        for note in gaps.into_iter().chain(laid.limited.then_some(Note::TileLimit)).chain(laid.lacking.then_some(Note::TilesMissing)) {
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
    fn finest(&self, _server: &Server, _site: &Site) -> Result<Option<f64>, Fault> {
        Ok(None)
    }
}

pub fn delivers(name: &str) -> bool {
    named(name).is_ok_and(|f| f.is_some())
}

pub fn named(name: &str) -> Result<Option<Form>, String> {
    let file = Path::new(name);
    if file.is_file() {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{name}: {e}"))?;
        let form = Form::parse(&text, crate::sources::forms::kinds())?;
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

pub fn fetch(server: &Server, asked: &Asked) -> Result<Pictured, String> {
    let mut pictured = server.pictures(asked)?;
    if pictured.images.is_empty() {
        return Err(tr("De leverancier gaf geen beeld voor dit gebied.", "The supplier gave no image for this area.").into());
    }
    if raster::all_blank(&pictured.images) {
        pictured.notes.push(Note::Blank);
    }
    Ok(pictured)
}

pub(crate) fn resolution(a: &crate::civiel::api::Args) -> Result<Option<f64>, String> {
    let Some(text) = ["RESOLUTION", "RESOLUTIE", "SPACING", "AFSTAND"].into_iter().find_map(|name| a.str(name)) else { return Ok(None) };
    let metres = text.replace(',', ".").parse::<f64>().ok().filter(|r| r.is_finite() && *r > 0.0);
    metres.map(Some).ok_or_else(|| format!("RESOLUTION={text}: {}", tr("meter per pixel of hoogtepunt, boven 0", "metres per pixel or height point, above 0")))
}

pub fn detail(form: &Form, site: &Site, area: &Area, asked: Option<f64>) -> Result<Option<Detail>, String> {
    let within = site.cut_to(area.within(&site.crs)?)?;
    let Some(finest) = finest(form, None, &within)? else { return Ok(None) };
    Ok(Some(Detail { finest, used: asked.unwrap_or_else(|| crate::gis::raster::map_resolution(within.size_in_metres(), finest)) }))
}

pub fn finest(form: &Form, alternative: Option<&str>, site: &Site) -> Result<Option<f64>, String> {
    let chosen = alternative.map(|name| form.alternative(name)).transpose()?;
    let form = chosen.as_ref().unwrap_or(form);
    if form.finest.is_some() {
        return Ok(form.finest);
    }
    let Some(pictures) = techniques::find(&form.technique)?.pictures() else { return Ok(None) };
    let Some(layer) = form.layers.first() else { return Ok(None) };
    let server = Server::new(form, layer, None, &|| false);
    let pitch = pictures.finest(&server, site).map_err(Fault::message)?;
    Ok(pitch.map(|p| p * site.crs_unit_in_metres()))
}

pub(crate) fn place(target: crate::bridge::Target, site: Option<Site>, reply: Option<crate::civiel::api::Reply>, a: &crate::civiel::api::Args) {
    let Some(site) = site else {
        return crate::bridge::with_command_context(target, None, reply, || {
            crate::bridge::error(tr("Stel eerst de projectlocatie in (GIS_SITE): het beeld wordt in het stelsel van de tekening gelegd.", "Set the project location first (GIS_SITE): the image is laid in the drawing's CRS."))
        });
    };
    let Some(placing) = crate::things::placing() else {
        return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(tr("Er wordt al een bron geplaatst; GIS_SOURCE STOP breekt die af.", "A source is already being placed; GIS_SOURCE STOP cancels it.")));
    };
    let asked = (|| -> Result<_, String> {
        let form = named(a.str("FORM").unwrap_or_default())?.ok_or_else(|| tr("geen beeldformulier", "no image form").to_string())?;
        let form = match a.str("ALTERNATIVE").or(a.str("VARIANT")) {
            Some(name) => form.alternative(name)?,
            None => form,
        };
        let resolution = resolution(a)?;
        let fade = match a.str("FADE").or(a.str("VERVAGING")) {
            Some(f) => f.parse::<u8>().ok().filter(|f| *f <= 90).ok_or_else(|| format!("FADE={f}: {}", tr("0 tot 90 procent", "0 to 90 percent")))?,
            None => 0,
        };
        let legend = crate::things::yes(a, "LEGEND") && form.subject != Some(Subject::Aerial);
        let within = site.cut_to(crate::things::area(a, &site)?.within(&site.crs)?)?;
        Ok((form, within, resolution, fade, legend, a.str("KEY").map(str::to_owned)))
    })();
    let (form, within, resolution, fade, legend, key) = match asked {
        Ok(asked) => asked,
        Err(e) => {
            drop(placing);
            return crate::bridge::with_command_context(target, Some(site), reply, || crate::bridge::error(&e));
        }
    };
    std::thread::spawn(move || {
        crate::bridge::with_command_context(target, Some(site.clone()), reply, || {
            let placement = match form.images_placed(&Placement::start(), &site.crs) {
                Ok(placement) => placement,
                Err(e) => return crate::bridge::error(&e),
            };
            let progress = |m: String| crate::bridge::post_info(&m);
            let out_dir = crate::bridge::image_dir();
            let chosen = resolution.is_some();
            let resolution = resolution.or_else(|| form.finest.map(|finest| crate::gis::raster::map_resolution(within.size_in_metres(), finest))).map(|metres| site.metres_to_crs(metres));
            let asked = Asked { placement: &placement, site: &within, resolution, out_dir: &out_dir, progress: &progress };
            let outcome = server(&form, key.as_deref(), &crate::things::stopping).and_then(|server| {
                let mut pictured = fetch(&server, &asked)?;
                if !chosen {
                    pictured.notes.retain(|note| *note != Note::TileLimit);
                }
                let legends = if legend { legends(server.caller(), &pictured.legends, &out_dir) } else { Vec::new() };
                let says = crate::import::form_map(&site, &form, &pictured.images, &legends, fade, &placement)?;
                crate::civiel::api::note("notes", serde_json::json!(pictured.notes));
                let doubt = form.layers.iter().find_map(|l| form.position_doubt(&l.name)).map(|d| format!("{d}."));
                Ok(std::iter::once(says).chain(doubt).chain(form.reading_note().map(str::to_owned)).chain(pictured.notes.iter().map(Note::says)).collect::<Vec<_>>().join(" "))
            });
            drop(placing);
            match outcome {
                Ok(says) => crate::bridge::info(&says),
                Err(e) => crate::bridge::error(&e),
            }
        });
    });
}

fn legends(caller: &Caller, urls: &[String], out_dir: &Path) -> Vec<(std::path::PathBuf, [u32; 2])> {
    urls.iter()
        .enumerate()
        .filter_map(|(at, url)| {
            let bytes = caller.get_image(url).ok()?;
            let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
            let path = crate::gis::raster::save(&img, &out_dir.join(format!("legend_{stamp:x}_{at}.png")), false).ok()?;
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
        .filter(|f| f.coverage.as_ref().is_none_or(|c| c.bbox[0] <= lonlat[2] && c.bbox[2] >= lonlat[0] && c.bbox[1] <= lonlat[3] && c.bbox[3] >= lonlat[1]))
        .map(|f| Offer {
            covers: f.coverage.as_ref().is_some_and(|c| c.bbox[0] <= lonlat[0] && c.bbox[1] <= lonlat[1] && c.bbox[2] >= lonlat[2] && c.bbox[3] >= lonlat[3]),
            name: f.called("en").to_owned(),
            subject: f.subject.map(|s| serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()),
            attribution: f.attribution.clone(),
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

fn ours_on(images: &[PlacedImage], area: [f64; 4], w: u32, h: u32) -> Result<image::RgbaImage, String> {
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
    let crate::sources::form::Expectation::Text(url) = &e.equals else {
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
    let asked = Asked { placement: &placement, site: &site, resolution: Some(site.width / f64::from(theirs.width())), out_dir, progress: &|_| {} };
    let ours = fetch(&server, &asked).and_then(|p| ours_on(&p.images, within, theirs.width(), theirs.height()))?;
    let c = compare(&ours, &theirs);
    let held = c.shift.iter().all(|s| s.abs() <= HELD);
    let distinct = c.away >= c.difference * DISTINCT;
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
    crate::sources::forms::Verdict { green, count: things.len(), things, lines, known: std::collections::BTreeMap::new() }
}
