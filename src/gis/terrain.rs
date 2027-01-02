use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use super::crs::{self, Transformer, XY};
use super::globe;
use super::ground_claim::GroundClaim;
use super::site::{envelope, Site};
use crate::lang::{tr, tr_format};
pub use crate::sources::form::Model;
use crate::sources::detail::Detail;
use crate::sources::heights::{self, Ground, Note, Reading};

const NAP: u32 = 5709;
const FAITHFUL_SCALE: f64 = 0.005;
const PROBE_CELLS: f64 = 32.0;

#[derive(Clone)]
pub struct Source {
    ground: Arc<Mutex<Ground>>,
    pub crs: String,
    pub model: Model,
    pub native: f64,
    pub datum: Option<u32>,
    pub proven_model: Option<Model>,
    short: String,
    label: String,
    attribution: String,
}

pub(super) fn scale_at(code: &str, lon: f64, lat: f64) -> Option<f64> {
    let utm = crs::utm_code_for(lon, lat);
    let centre = crs::transform("EPSG:4326", &utm, [lon, lat]).ok()?;
    let to = Transformer::new(&utm, code).ok()?;
    let a = to.apply(centre).ok()?;
    let b = to.apply([centre[0] + 100.0, centre[1]]).ok()?;
    let c = to.apply([centre[0], centre[1] + 100.0]).ok()?;
    Some(((b[0] - a[0]).hypot(b[1] - a[1]) + (c[0] - a[0]).hypot(c[1] - a[1])) / 200.0)
}

fn faithful(code: &str, site: &Site) -> bool {
    crs::in_metres(code).unwrap_or(false) && scale_at(code, site.lon, site.lat).is_some_and(|k| (k - 1.0).abs() < FAITHFUL_SCALE)
}

fn grid_crs(native: &str, site: &Site) -> String {
    if faithful(native, site) {
        native.to_owned()
    } else if crs::in_metres(&site.crs).unwrap_or(true) {
        site.crs.clone()
    } else {
        crs::utm_code_for(site.lon, site.lat)
    }
}

fn cell_in_metres(ground: &Ground, site: &Site) -> f64 {
    let cell = ground.cell_in_crs();
    let unit = crs::metres_per_unit(&ground.crs).unwrap_or(1.0);
    if crs::is_geographic(&ground.crs) {
        return cell * unit * site.lat.to_radians().cos().abs().max(0.01);
    }
    match scale_at(&ground.crs, site.lon, site.lat) {
        Some(k) if (k * unit - 1.0).abs() >= FAITHFUL_SCALE => cell / k,
        _ => cell * unit,
    }
}

fn probed() -> &'static Mutex<HashMap<(String, [i64; 4]), bool>> {
    static PROBED: OnceLock<Mutex<HashMap<(String, [i64; 4]), bool>>> = OnceLock::new();
    PROBED.get_or_init(Default::default)
}

static OPENED: LazyLock<Mutex<HashMap<String, Arc<Mutex<Ground>>>>> = LazyLock::new(Default::default);

fn opened_as(form: &crate::sources::form::Form, layer: &str) -> String {
    format!("{}@{}#{layer}", form.id, form.revision)
}

pub fn forget_heights(form: &crate::sources::form::Form) {
    let of_form = opened_as(form, "");
    OPENED.lock().unwrap().retain(|key, _| !key.starts_with(&of_form));
}

fn opened(form: &crate::sources::form::Form, layer: &str) -> Result<Arc<Mutex<Ground>>, String> {
    let key = opened_as(form, layer);
    if let Some(ground) = OPENED.lock().unwrap().get(&key) {
        return Ok(ground.clone());
    }
    let ground = Arc::new(Mutex::new(Ground::open(form, Some(layer), None)?));
    OPENED.lock().unwrap().insert(key, ground.clone());
    Ok(ground)
}

#[derive(Clone, Debug)]
pub enum NoSource {
    NotHere(String),
    NotRead(String),
}

impl From<NoSource> for String {
    fn from(e: NoSource) -> String {
        match e {
            NoSource::NotHere(why) | NoSource::NotRead(why) => why,
        }
    }
}

fn is_ahn(form: &crate::sources::form::Form) -> bool {
    form.id.starts_with("ahn")
}

pub struct Candidate {
    form: crate::sources::form::Form,
    layer: String,
}

impl Candidate {
    pub fn id(&self) -> &str {
        &self.form.id
    }

    pub fn is_ahn(&self) -> bool {
        is_ahn(&self.form)
    }

    pub fn open(&self, site: &Site, model: Model) -> Result<Source, NoSource> {
        Source::open(&self.form, &self.layer, site, model).map_err(|e| NoSource::NotRead(Source::silent(&heights::form_name(&self.form), &e)))
    }
}

fn credited(form: &crate::sources::form::Form) -> Option<String> {
    form.credit_of_any_year().split(" (").next().filter(|short| !short.is_empty()).map(str::to_owned)
}

#[derive(Default)]
pub struct Surface {
    pub source: Option<Source>,
    no_answer: Vec<(String, String)>,
}

impl Surface {
    pub fn said(&self, without: &str) -> Option<String> {
        let silent = self.no_answer.iter().map(|(source, why)| format!("{source} ({})", why.split(['·', '—']).next().unwrap_or(why).trim().trim_end_matches('.'))).collect::<Vec<_>>().join(", ");
        (!silent.is_empty()).then(|| match &self.source {
            Some(source) => {
                let used = source.label();
                tr_format!("{silent} gaf geen antwoord; de oppervlakhoogten komen uit {used}.", "{silent} gave no answer; the surface heights are from {used}.")
            }
            None => tr_format!("{silent} gaf geen antwoord; {without}", "{silent} gave no answer; {without}"),
        })
    }
}

impl Source {
    fn open(form: &crate::sources::form::Form, layer: &str, site: &Site, model: Model) -> Result<Source, String> {
        let shared = opened(form, layer)?;
        let ground = shared.lock().unwrap();
        let crs = grid_crs(&ground.crs, site);
        let native = if crs::normalize(&crs) == crs::normalize(&ground.crs) {
            ground.native
        } else {
            let in_crs = ground.declared_cell().filter(|_| crs::is_geographic(&ground.crs));
            match in_crs {
                Some(degrees) => degrees * 111_320.0 * site.lat.to_radians().cos().abs().max(0.01),
                None => ground.native * scale_at(&ground.crs, site.lon, site.lat).map_or(1.0, |k| 1.0 / k),
            }
        };
        let short = credited(form).unwrap_or_else(|| ground.name());
        let label = if form.layers.len() > 1 { format!("{short} {layer}") } else { short.clone() };
        let (short, label) = match (heights::any_form(), form.id.as_str()) {
            (false, "ahn4") => ("AHN".to_owned(), label),
            (false, "terrain-tiles") => (short, "Terrain Tiles (SRTM/NASA, USGS 3DEP)".to_owned()),
            _ => (short, label),
        };
        let native = if !heights::any_form() && form.id == "terrain-tiles" { 5.0 } else { native };
        let attribution = Some(ground.attribution()).filter(|credit| !credit.is_empty()).unwrap_or_else(|| ground.name());
        let (datum, proven_model) = (ground.datum, ground.model);
        drop(ground);
        Ok(Source { datum, proven_model, ground: shared, crs, model, native, short, label, attribution })
    }

    pub fn not_answering(&self, why: &str) -> String {
        Self::silent(&self.label, why)
    }

    pub fn holds_data(&self, site: &Site) -> Result<bool, String> {
        let b = self.bbox(site)?;
        let key = (format!("{}#{}", self.reference(), self.crs), b.map(|v| v.round() as i64));
        if let Some(known) = probed().lock().unwrap().get(&key) {
            return Ok(*known);
        }
        let cell = ((b[2] - b[0]).max(b[3] - b[1]) / PROBE_CELLS).max(self.native);
        let found = self.fetch(b, cell, &|_| {})?.z.iter().any(|z| z.is_finite());
        probed().lock().unwrap().insert(key, found);
        Ok(found)
    }

    fn candidates(site: &Site, model: Model) -> Result<Vec<(crate::sources::form::Form, String)>, String> {
        let lonlat = site.bbox_lonlat()?;
        Ok(heights::chosen(lonlat, model))
    }

    fn own_choice(site: &Site, model: Model) -> Result<Vec<(crate::sources::form::Form, String)>, String> {
        let mut candidates = Self::candidates(site, model)?;
        if !crs::in_netherlands(site.lon, site.lat) {
            candidates.retain(|(form, _)| !is_ahn(form));
        }
        Ok(candidates)
    }

    pub fn for_existing(site: &Site, model: Model) -> Result<Vec<Candidate>, String> {
        let own = Self::own_choice(site, model)?;
        let others: Vec<_> = Self::candidates(site, model)?.into_iter().filter(|(form, layer)| !own.iter().any(|(f, l)| f.id == form.id && l == layer)).collect();
        Ok(own.into_iter().chain(others).map(|(form, layer)| Candidate { form, layer }).collect())
    }

    fn find_ahn(site: &Site, model: Model) -> Result<Source, (String, &'static str)> {
        let Some((form, layer)) = Self::candidates(site, model).map_err(|e| (e, ""))?.into_iter().find(|(form, _)| is_ahn(form)) else {
            return Err((
                tr("AHN dekt deze plek niet, alleen Nederland.", "AHN does not cover this place, only the Netherlands.").into(),
                tr(" Laat AHN weg, dan kiest het programma een hoogtebron en zegt het welke.", " Leave AHN out and the program chooses a height source and says which one."),
            ));
        };
        let silent = |e: String| (Self::silent("AHN", &e), "");
        let src = Source::open(&form, &layer, site, model).map_err(silent)?;
        match src.holds_data(site).map_err(silent)? {
            true => Ok(src),
            false => Err((format!("{}: {}", src.label, tr("geen hoogtes in het projectgebied", "no heights in the project area")), "")),
        }
    }

    pub fn ahn(site: &Site, model: Model) -> Result<Source, String> {
        Self::find_ahn(site, model).map_err(|(why, advice)| why + advice)
    }

    pub fn ahn_recorded(site: &Site, model: Model) -> Result<Source, String> {
        Self::find_ahn(site, model).map_err(|(why, _)| why)
    }

    pub fn for_site(site: &Site, model: Model) -> Result<Source, String> {
        Self::find(site, model).map_err(String::from)
    }

    pub fn find(site: &Site, model: Model) -> Result<Source, NoSource> {
        let candidates = Self::own_choice(site, model).map_err(NoSource::NotHere)?;
        let last = candidates.len().saturating_sub(1);
        for (i, (form, layer)) in candidates.iter().enumerate() {
            let silent = |e: String| NoSource::NotRead(Self::silent(&heights::form_name(form), &e));
            let src = Source::open(form, layer, site, model).map_err(silent)?;
            if i == last || src.holds_data(site).map_err(silent)? {
                return Ok(src);
            }
        }
        Err(NoSource::NotHere(Self::none_here(site, model)))
    }

    fn silent(source: &str, why: &str) -> String {
        format!("{} '{source}' {} ({why}). {}", tr("hoogtebron", "height source"), tr("geeft nu geen hoogtes", "gives no heights now"),
            tr("Er is geen andere hoogtebron voor in de plaats genomen.", "No other height source was used in its place."))
    }

    fn none_here(site: &Site, model: Model) -> String {
        let fill_in = tr(
            "Vul er een in (GIS_FORM_DRAFT), laat het controleren (GIS_FORM_CHECK) en bewaar het (GIS_FORM_SAVE).",
            "Fill one in (GIS_FORM_DRAFT), have it checked (GIS_FORM_CHECK) and save it (GIS_FORM_SAVE).",
        );
        let surface = (model == Model::Ground).then(|| Self::candidates(site, Model::Surface).ok()?.into_iter().next()).flatten();
        match surface {
            Some((form, _)) => format!(
                "{} {} {} CIV_TIN BRON={}. {fill_in}",
                tr("geen hoogtebron voor deze plek: geen gecontroleerd hoogteformulier geeft hier het maaiveld.", "no height source for this place: no checked heights form gives the ground here."),
                heights::form_name(&form),
                tr("geeft wel de bovenkant van daken en bomen:", "does give the top of roofs and trees:"),
                form.id,
            ),
            None => format!("{} {fill_in}", tr("geen hoogtebron voor deze plek: geen gecontroleerd hoogteformulier dekt haar.", "no height source for this place: no checked heights form covers it.")),
        }
    }

    pub fn of_form(form: &crate::sources::form::Form, layer: Option<&str>, site: &Site) -> Result<Source, String> {
        let layer = match layer {
            Some(name) => name.to_owned(),
            None => form.layers.first().map(|l| l.name.clone()).ok_or_else(|| tr("het formulier heeft geen laag", "the form has no layer").to_string())?,
        };
        if let (Some(coverage), Ok(here)) = (&form.coverage, site.bbox_lonlat()) {
            let [w, s, e, n] = coverage.bbox;
            if !globe::meet(coverage.bbox, here) {
                let name = heights::form_name(form);
                return Err(format!("{name} {} [{w}, {s}, {e}, {n}]; {}", tr("dekt deze plek niet, alleen", "does not cover this place, only"), tr("GIS_SOURCE COVERING noemt de formulieren die hier hoogtes geven", "GIS_SOURCE COVERING names the forms that give heights here")));
            }
        }
        let model = form.meaning(&layer).and_then(|m| m.model).unwrap_or(Model::Ground);
        Source::open(form, &layer, site, model)
    }

    pub fn unit_in_metres(&self) -> f64 {
        crs::metres_per_unit(&self.crs).filter(|m| *m > 0.0 && !crs::is_geographic(&self.crs)).unwrap_or(1.0)
    }

    pub fn reading(&self, site: &Site, area: [f64; 4], asked: Option<f64>) -> Result<(Reading, Detail), String> {
        let ground = self.ground.lock().unwrap();
        let bbox = if crs::normalize(&site.crs) == crs::normalize(&ground.crs) { area } else { envelope(area, &Transformer::new(&site.crs, &ground.crs)?)? };
        Ok(ground.reading(bbox, cell_in_metres(&ground, site), asked))
    }

    pub fn ground_crs(&self) -> String {
        self.ground.lock().unwrap().crs.clone()
    }

    pub fn own_cells(&self, site: &Site, area: [f64; 4], reading: Reading, counted_from: Option<XY>, progress: &dyn Fn(String)) -> Result<crate::sources::heights::OwnCells, String> {
        let mut ground = self.ground.lock().unwrap();
        let b = if crs::normalize(&site.crs) == crs::normalize(&ground.crs) { area } else { envelope(area, &Transformer::new(&site.crs, &ground.crs)?)? };
        let beyond = ground.cell_in_crs() * f64::from(reading.read * reading.every);
        ground.own_cells([b[0] - beyond, b[1] - beyond, b[2] + beyond, b[3] + beyond], reading, counted_from, &crate::things::stopping, progress)
    }

    pub fn surface_for(site: &Site, ground: &Source) -> Surface {
        let mut surface = Surface::default();
        if ground.datum.is_none() {
            return surface;
        }
        for (form, layer) in Self::candidates(site, Model::Surface).unwrap_or_default() {
            let fits = |s: &Source| s.proven_model == Some(Model::Surface) && s.datum == ground.datum;
            let read = Source::open(&form, &layer, site, Model::Surface).and_then(|s| Ok((fits(&s) && s.holds_data(site)?).then_some(s)));
            match read {
                Ok(None) => {}
                Ok(source) => {
                    surface.source = source;
                    break;
                }
                Err(why) => surface.no_answer.push((credited(&form).unwrap_or_else(|| heights::form_name(&form)), why)),
            }
        }
        surface
    }

    pub fn bbox(&self, site: &Site) -> Result<[f64; 4], String> {
        if site.crs == self.crs {
            Ok(site.bbox())
        } else {
            crs::ensure(&self.crs)?;
            envelope(site.bbox(), &Transformer::new(&site.crs, &self.crs)?)
        }
    }

    pub fn form_and_layer(&self) -> (crate::sources::form::Form, String) {
        let ground = self.ground.lock().unwrap();
        (ground.form().clone(), ground.layer().to_owned())
    }

    pub fn reference(&self) -> String {
        self.ground.lock().unwrap().reference()
    }

    pub fn position(&self, site: &Site) -> crs::Position {
        let delivered_in = self.ground.lock().unwrap().crs.clone();
        let [from, through, to] = [&delivered_in, &self.crs, &site.crs].map(|code| crs::normalize(code));
        if from == through || through == to {
            return crs::position(&from, &to);
        }
        let mut position = crs::position(&from, &through);
        position.include(crs::position(&through, &to));
        position
    }

    pub fn id(&self) -> String {
        self.ground.lock().unwrap().form().id.clone()
    }

    pub fn is_ahn(&self) -> bool {
        is_ahn(self.ground.lock().unwrap().form())
    }

    pub fn label(&self) -> String {
        self.label.clone()
    }

    pub fn short(&self) -> &str {
        &self.short
    }

    pub fn model_label(&self) -> String {
        match self.proven_model {
            Some(Model::Ground) => format!("{} {}", self.short, tr("maaiveld (DTM)", "ground (DTM)")),
            Some(Model::Surface) => format!("{} {}", self.short, tr("oppervlak (DSM)", "surface (DSM)")),
            None => self.label.clone(),
        }
    }

    pub fn claim(&self) -> GroundClaim {
        GroundClaim::of_model(self.proven_model)
    }

    pub fn model_said(&self) -> String {
        let model = match self.proven_model {
            Some(Model::Ground) => tr("maaiveld (DTM)", "ground (DTM)"),
            Some(Model::Surface) => tr("oppervlak (DSM)", "surface (DSM)"),
            None => return self.claim().caveat().unwrap_or_default().to_owned(),
        };
        self.claim().after(model.to_owned())
    }

    pub fn attribution(&self) -> &str {
        &self.attribution
    }

    pub fn in_nap(&self) -> bool {
        self.datum == Some(NAP)
    }

    pub fn on_rd(&self) -> bool {
        self.in_nap() && crs::normalize(&self.crs) == "EPSG:28992"
    }

    pub fn fine(&self) -> bool {
        self.native <= 1.0
    }

    pub fn datum(&self) -> String {
        match self.datum {
            Some(code) => heights::datum_name(code).unwrap_or_else(|| format!("EPSG:{code}")),
            None if !heights::any_form() && self.reference().starts_with("terrain-tiles@") => tr("zeeniveau", "MSL").into(),
            None => tr("peil onbekend", "datum unknown").into(),
        }
    }

    pub fn native_cell(&self) -> f64 {
        self.native
    }

    pub fn claims_said(&self) -> Vec<Note> {
        self.ground.lock().unwrap().claims_said()
    }

    pub fn gaps_said(&self, grid: &Grid) -> String {
        self.ground.lock().unwrap().gaps(grid).iter().map(|n| format!(" {}", n.says())).collect()
    }

    pub fn fetch(&self, bbox: [f64; 4], cell: f64, progress: &dyn Fn(String)) -> Result<Grid, String> {
        self.fetch_in(&self.crs.clone(), bbox, cell, progress)
    }

    pub fn fetch_in(&self, target: &str, bbox: [f64; 4], cell: f64, progress: &dyn Fn(String)) -> Result<Grid, String> {
        let cell = if crs::normalize(target) == crs::normalize(&self.crs) { cell.max(self.native) } else { cell };
        self.ground.lock().unwrap().grid_in(target, bbox, cell, &crate::things::stopping, progress)
    }

    pub fn sampler(&self, cell: f64) -> Result<Sampler, String> {
        self.sampler_in(&self.crs, cell)
    }

    pub fn sampler_in(&self, crs: &str, cell: f64) -> Result<Sampler, String> {
        heights::Sampler::new(self.ground.clone(), crs, cell.max(self.native))
    }

    pub fn profile(&self, route: &[XY], step: f64, surface: Option<&Source>, progress: &dyn Fn(String)) -> Result<Vec<Station>, String> {
        let positions = stations(route, step.max(0.1));
        if positions.is_empty() {
            return Err(tr("een profiel heeft twee verschillende punten nodig", "a profile needs two distinct points").into());
        }
        let mut ground = self.sampler(self.native)?;
        let mut top = surface.map(|s| s.sampler_in(&self.crs, s.native)).transpose()?;
        let n = positions.len();
        ground.load(positions.iter().map(|(_, at)| *at));
        if let Some(top) = &mut top {
            top.load(positions.iter().map(|(_, at)| *at));
        }
        let mut out = Vec::with_capacity(n);
        for (k, (chainage, at)) in positions.into_iter().enumerate() {
            if k % 200 == 0 {
                progress(format!("{} {k}/{n}…", tr("Hoogtes langs het profiel:", "Heights along the profile:")));
            }
            let surface = top.as_mut().and_then(|s| s.height(at[0], at[1]));
            out.push(Station { chainage, at, ground: ground.height(at[0], at[1]), surface });
        }
        if out.iter().all(|s| s.ground.is_none() && s.surface.is_none()) {
            return Err(ground.error.take().or_else(|| top.and_then(|mut s| s.error.take())).unwrap_or_else(|| {
                format!("{} {}", self.label, tr(
                    "gaf geen hoogtes op de meetpunten van deze lijn. Waarschijnlijk liggen ze op water, of buiten de dekking; een maaiveldmodel (DTM) heeft ook geen hoogtes onder gebouwen",
                    "returned no heights at the sample points of this line. They probably lie on water or outside the coverage; a ground model (DTM) also has no heights under buildings",
                ))
            }));
        }
        Ok(out)
    }
}

pub type Sampler = heights::Sampler;

pub struct SpotHeight {
    pub source: String,
    pub datum: String,
    pub nap: bool,
    pub height: Option<f64>,
}

pub struct Spot {
    pub ground: Option<SpotHeight>,
    pub surface: Option<SpotHeight>,
    pub no_answer: Option<String>,
}

pub fn heights_at(lon: f64, lat: f64) -> Spot {
    let covering = |model: Model| heights::covering([lon, lat, lon, lat], Some(model)).into_iter().filter(|(f, o)| o.covers && o.model == Some(model) && (heights::any_form() || f.id == "ahn4")).collect::<Vec<_>>();
    let mut no_answer = Vec::new();
    let mut read = |form: &crate::sources::form::Form, layer: &str, what: &str| -> Option<(Source, Option<f64>)> {
        let site = Site { lon, lat, crs: "EPSG:4326".into(), ..Site::default() };
        let height = || -> Result<(Source, Option<f64>), String> {
            let src = Source::open(form, layer, &site, Model::Ground)?;
            let p = crs::transform("EPSG:4326", &src.crs, [lon, lat])?;
            let mut sampler = src.sampler(src.native)?;
            let height = sampler.height(p[0], p[1]);
            if height.is_none() && sampler.could_not_read(p[0], p[1]) {
                return Err(sampler.error().unwrap_or_default());
            }
            Ok((src, height))
        };
        height().map_err(|_| {
            let source = credited(form).unwrap_or_else(|| heights::form_name(form));
            no_answer.push(tr_format!("{source} gaf geen antwoord voor {what}", "{source} gave no answer for {what}"));
        }).ok()
    };
    let ground = covering(Model::Ground).iter().find_map(|(f, o)| read(f, &o.layer, tr("de maaiveldhoogte", "the ground height")));
    let surface = covering(Model::Surface).iter().find_map(|(f, o)| read(f, &o.layer, tr("de oppervlakhoogte", "the surface height")).filter(|(s, _)| ground.as_ref().is_none_or(|(g, _)| s.datum == g.datum)));
    let of = |(source, height): (Source, Option<f64>)| SpotHeight { datum: source.datum(), nap: source.in_nap(), source: source.short, height };
    Spot { ground: ground.map(of), surface: surface.map(of), no_answer: Some(no_answer.join("; ")).filter(|said| !said.is_empty()) }
}

pub(crate) fn likely_empty(z: &[f32]) -> Vec<(f32, usize)> {
    let mut markers = Vec::<(f32, usize)>::new();
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut zeros, mut measured) = (0usize, 0usize);
    for &value in z {
        if !value.is_finite() {
            continue;
        }
        if value.abs() >= 1e30 || value == -999.0 || matches!(value.abs(), 9999.0 | 32767.0 | 32768.0 | 65535.0 | 99999.0 | 999999.0) {
            if let Some((_, count)) = markers.iter_mut().find(|(marker, _)| *marker == value) {
                *count += 1;
            } else {
                markers.push((value, 1));
            }
        } else {
            low = low.min(value);
            high = high.max(value);
            zeros += usize::from(value == 0.0);
            measured += 1;
        }
    }
    if measured == 0 {
        return markers;
    }
    let gap = (high - low).max(500.0);
    markers.retain(|&(value, _)| low - value > gap || value - high > gap);
    if zeros > 0 && zeros < measured {
        let frequent = zeros >= 3 && zeros >= measured.div_ceil(100);
        let isolated = || {
            let (lo, hi) = z.iter().copied().filter(|v| v.is_finite() && *v != 0. && !markers.iter().any(|(m, _)| m == v))
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
            lo.is_finite() && lo.signum() == hi.signum() && lo.abs().min(hi.abs()) > 5. * (hi - lo).max(1.)
        };
        if frequent || isolated() { markers.push((0.0, zeros)); }
    }
    markers
}

#[derive(Clone, Debug)]
pub struct Grid {
    pub x0: f64,
    pub y1: f64,
    pub cell: f64,
    pub w: usize,
    pub h: usize,
    pub z: Vec<f32>,
    pub beside: Option<f64>,
}

impl Grid {
    pub fn blank(x0: f64, y1: f64, cell: f64, w: usize, h: usize) -> Self {
        Self { x0, y1, cell, w, h, z: vec![f32::NAN; w * h], beside: None }
    }

    pub fn bbox(&self) -> [f64; 4] {
        [self.x0, self.y1 - self.h as f64 * self.cell, self.x0 + self.w as f64 * self.cell, self.y1]
    }

    pub fn beside_said(&self) -> String {
        self.beside.map(|metres| format!(" {}", Note::Beside { metres }.says())).unwrap_or_default()
    }

    pub fn at(&self, col: usize, row: usize) -> Option<f64> {
        if col >= self.w || row >= self.h {
            return None;
        }
        let v = self.z[row * self.w + col];
        v.is_finite().then_some(v as f64)
    }

    pub fn centre(&self, col: usize, row: usize) -> XY {
        [self.x0 + (col as f64 + 0.5) * self.cell, self.y1 - (row as f64 + 0.5) * self.cell]
    }

    pub fn sample(&self, x: f64, y: f64) -> Option<f64> {
        let fx = (x - self.x0) / self.cell - 0.5;
        let fy = (self.y1 - y) / self.cell - 0.5;
        if fx < -0.5 || fy < -0.5 || fx > self.w as f64 - 0.5 || fy > self.h as f64 - 0.5 {
            return None;
        }
        let (c0, r0) = (fx.floor().max(0.0) as usize, fy.floor().max(0.0) as usize);
        let (c1, r1) = ((c0 + 1).min(self.w - 1), (r0 + 1).min(self.h - 1));
        let (tx, ty) = ((fx - c0 as f64).clamp(0.0, 1.0), (fy - r0 as f64).clamp(0.0, 1.0));
        match (self.at(c0, r0), self.at(c1, r0), self.at(c0, r1), self.at(c1, r1)) {
            (Some(a), Some(b), Some(c), Some(d)) => {
                let top = a + (b - a) * tx;
                let bottom = c + (d - c) * tx;
                Some(top + (bottom - top) * ty)
            }
            _ => {
                let col = (fx.round().max(0.0) as usize).min(self.w - 1);
                let row = (fy.round().max(0.0) as usize).min(self.h - 1);
                self.at(col, row)
            }
        }
    }

    pub fn range(&self) -> Option<(f64, f64)> {
        let mut r: Option<(f64, f64)> = None;
        for v in self.z.iter().filter(|v| v.is_finite()) {
            let v = *v as f64;
            r = Some(r.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))));
        }
        r
    }

    pub fn coverage(&self) -> f64 {
        if self.z.is_empty() {
            return 0.0;
        }
        self.z.iter().filter(|v| v.is_finite()).count() as f64 / self.z.len() as f64
    }
}

#[derive(Clone, Debug)]
pub struct Station {
    pub chainage: f64,
    pub at: XY,
    pub ground: Option<f64>,
    pub surface: Option<f64>,
}

pub fn stations(route: &[XY], step: f64) -> Vec<(f64, XY)> {
    let step = step.max(0.1);
    let mut positions: Vec<(f64, XY)> = Vec::new();
    let mut run = 0.0;
    for w in route.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = (b[0] - a[0]).hypot(b[1] - a[1]);
        if len <= 0.0 {
            continue;
        }
        if positions.is_empty() {
            positions.push((0.0, a));
        }
        let mut s = ((run / step).floor() + 1.0) * step - run;
        while s < len - 1e-9 {
            let t = s / len;
            positions.push((run + s, [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]));
            s += step;
        }
        run += len;
        positions.push((run, b));
    }
    positions.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-6);
    positions
}

pub fn levels(range: (f64, f64), interval: f64) -> Result<Vec<f64>, String> {
    const MOST: usize = 2000;
    let interval = interval.max(0.01);
    let mut l = (range.0 / interval).ceil() * interval;
    let count = ((range.1 - l) / interval).floor() + 1.0;
    let mut out = Vec::new();
    while l <= range.1 {
        if out.len() == MOST {
            return Err(tr_format!("hoogtelijnen op {count:.0} hoogtes is te veel (ten hoogste {MOST}): kies een groter interval", "contours at {count:.0} levels is too many (at most {MOST}): choose a larger interval"));
        }
        out.push((l * 1000.0).round() / 1000.0);
        l += interval;
    }
    Ok(out)
}

pub fn contours(grid: &Grid, levels: &[f64], min_length: f64) -> Vec<(f64, Vec<(Vec<XY>, bool)>)> {
    levels
        .iter()
        .map(|l| {
            let lines: Vec<(Vec<XY>, bool)> = contour_level(grid, *l).into_iter().filter(|(pts, closed)| length(pts, *closed) >= min_length).collect();
            (*l, lines)
        })
        .filter(|(_, v)| !v.is_empty())
        .collect()
}

fn length(pts: &[XY], closed: bool) -> f64 {
    let open: f64 = pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
    match (closed, pts.first(), pts.last()) {
        (true, Some(a), Some(b)) => open + (a[0] - b[0]).hypot(a[1] - b[1]),
        _ => open,
    }
}

impl Grid {
    pub fn smoothed(&self) -> Grid {
        let mut out = self.clone();
        for r in 0..self.h {
            for c in 0..self.w {
                if self.at(c, r).is_none() {
                    continue;
                }
                let (mut sum, mut n) = (0.0, 0.0);
                for dr in -1i64..=1 {
                    for dc in -1i64..=1 {
                        let (cc, rr) = (c as i64 + dc, r as i64 + dr);
                        if cc >= 0 && rr >= 0 {
                            if let Some(v) = self.at(cc as usize, rr as usize) {
                                sum += v;
                                n += 1.0;
                            }
                        }
                    }
                }
                out.z[r * self.w + c] = (sum / n) as f32;
            }
        }
        out
    }
}

type Edge = (usize, usize, u8);

fn contour_level(g: &Grid, level: f64) -> Vec<(Vec<XY>, bool)> {
    if g.w < 2 || g.h < 2 {
        return Vec::new();
    }
    let above = |v: f64| v >= level;
    let cross = |e: Edge| -> XY {
        let (c, r, d) = e;
        let (c2, r2) = if d == 0 { (c + 1, r) } else { (c, r + 1) };
        let (a, b) = (g.at(c, r).unwrap_or(level), g.at(c2, r2).unwrap_or(level));
        let t = if (b - a).abs() < 1e-12 { 0.5 } else { ((level - a) / (b - a)).clamp(0.0, 1.0) };
        let (p, q) = (g.centre(c, r), g.centre(c2, r2));
        [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
    };
    let mut segments: Vec<(Edge, Edge)> = Vec::new();
    for r in 0..g.h - 1 {
        for c in 0..g.w - 1 {
            let (Some(tl), Some(tr), Some(bl), Some(br)) = (g.at(c, r), g.at(c + 1, r), g.at(c, r + 1), g.at(c + 1, r + 1)) else { continue };
            let idx = (above(tl) as u8) << 3 | (above(tr) as u8) << 2 | (above(br) as u8) << 1 | above(bl) as u8;
            let top: Edge = (c, r, 0);
            let bottom: Edge = (c, r + 1, 0);
            let left: Edge = (c, r, 1);
            let right: Edge = (c + 1, r, 1);
            let centre_above = above((tl + tr + bl + br) / 4.0);
            match idx {
                0 | 15 => {}
                1 | 14 => segments.push((left, bottom)),
                2 | 13 => segments.push((bottom, right)),
                3 | 12 => segments.push((left, right)),
                4 | 11 => segments.push((top, right)),
                6 | 9 => segments.push((top, bottom)),
                7 | 8 => segments.push((left, top)),
                5 => {
                    if centre_above {
                        segments.push((left, top));
                        segments.push((bottom, right));
                    } else {
                        segments.push((left, bottom));
                        segments.push((top, right));
                    }
                }
                10 => {
                    if centre_above {
                        segments.push((left, bottom));
                        segments.push((top, right));
                    } else {
                        segments.push((left, top));
                        segments.push((bottom, right));
                    }
                }
                _ => {}
            }
        }
    }
    let mut at_edge: HashMap<Edge, Vec<usize>> = HashMap::new();
    for (i, (a, b)) in segments.iter().enumerate() {
        at_edge.entry(*a).or_default().push(i);
        at_edge.entry(*b).or_default().push(i);
    }
    let mut used = vec![false; segments.len()];
    let mut lines = Vec::new();
    for start in 0..segments.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut chain: std::collections::VecDeque<Edge> = [segments[start].0, segments[start].1].into_iter().collect();
        for forward in [true, false] {
            loop {
                let end = if forward { *chain.back().unwrap() } else { *chain.front().unwrap() };
                let next = at_edge.get(&end).and_then(|v| v.iter().copied().find(|i| !used[*i]));
                let Some(i) = next else { break };
                used[i] = true;
                let (a, b) = segments[i];
                let other = if a == end { b } else { a };
                if forward {
                    chain.push_back(other);
                } else {
                    chain.push_front(other);
                }
            }
        }
        let closed = chain.len() > 3 && chain.front() == chain.back();
        let mut pts: Vec<XY> = chain.iter().map(|e| cross(*e)).collect();
        if closed {
            pts.pop();
        }
        let pts = simplify(&pts, g.cell * 0.25, closed);
        if pts.len() >= 2 {
            lines.push((pts, closed));
        }
    }
    lines
}

pub fn simplify(pts: &[XY], tol: f64, closed: bool) -> Vec<XY> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    fn dp(pts: &[XY], tol: f64, keep: &mut [bool], a: usize, b: usize) {
        if b <= a + 1 {
            return;
        }
        let (p, q) = (pts[a], pts[b]);
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let len = dx.hypot(dy);
        let (mut best, mut at) = (0.0, a);
        for (i, r) in pts.iter().enumerate().take(b).skip(a + 1) {
            let d = if len < 1e-12 { (r[0] - p[0]).hypot(r[1] - p[1]) } else { ((r[0] - p[0]) * dy - (r[1] - p[1]) * dx).abs() / len };
            if d > best {
                best = d;
                at = i;
            }
        }
        if best > tol {
            keep[at] = true;
            dp(pts, tol, keep, a, at);
            dp(pts, tol, keep, at, b);
        }
    }
    let n = pts.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    if closed {
        let far = (1..n).max_by(|i, j| {
            let d = |k: usize| (pts[k][0] - pts[0][0]).hypot(pts[k][1] - pts[0][1]);
            d(*i).total_cmp(&d(*j))
        });
        if let Some(f) = far {
            keep[f] = true;
            dp(pts, tol, &mut keep, 0, f);
            dp(pts, tol, &mut keep, f, n - 1);
        }
    } else {
        dp(pts, tol, &mut keep, 0, n - 1);
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cone() -> Grid {
        let (w, h) = (21, 21);
        let mut g = Grid::blank(0.0, 21.0, 1.0, w, h);
        for r in 0..h {
            for c in 0..w {
                let [x, y] = g.centre(c, r);
                g.z[r * w + c] = (10.0 - (x - 10.5).hypot(y - 10.5)).max(0.0) as f32;
            }
        }
        g
    }

    #[test]
    fn samples_and_contours() {
        let g = cone();
        assert!((g.sample(10.5, 10.5).unwrap() - 10.0).abs() < 1e-6);
        let ls = levels(g.range().unwrap(), 2.5).unwrap();
        assert_eq!(ls, vec![0.0, 2.5, 5.0, 7.5, 10.0]);
        let c = contours(&g, &[5.0], 0.0);
        assert_eq!(c.len(), 1);
        let (_, lines) = &c[0];
        assert_eq!(lines.len(), 1);
        assert!(lines[0].1);
        for p in &lines[0].0 {
            let r = (p[0] - 10.5).hypot(p[1] - 10.5);
            assert!((r - 5.0).abs() < 0.3, "radius {r}");
        }
    }

    #[test]
    fn profile_stations_follow_the_route() {
        let route = [[0.0, 0.0], [10.0, 0.0], [10.0, 5.0]];
        let st = stations(&route, 4.0);
        let ch: Vec<f64> = st.iter().map(|s| s.0).collect();
        assert_eq!(ch, vec![0.0, 4.0, 8.0, 10.0, 12.0, 15.0]);
        assert_eq!(st[4].1, [10.0, 2.0]);
        assert_eq!(levels((0.2, 1.1), 0.5), Ok(vec![0.5, 1.0]));
    }
}
