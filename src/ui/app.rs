use std::sync::Arc;

#[path = "services.rs"]
mod services;
#[path = "localisation.rs"]
mod localisation;

use eframe::egui::{self, Color32, RichText, TextureHandle, Vec2};

use super::jobs::{poll, Job};
use super::map::{LonLat, MapEvent, MapView, Overlay};
use super::{Product, Tab, UiMsg};
use crate::bridge::{self, ImportError};
use crate::lang::{tr, tr_format};
use crate::gis::caps::{self, WfsCaps, WfsType, WmsCaps, WmsLayer};
use crate::gis::crs::{self, CrsInfo, Transformer};
use crate::gis::geocode::{self, Hit};
use crate::gis::osm::THEMES;
use crate::gis::raster::{self, Preview, MAX_TOTAL_PX};
use crate::gis::servers::{self, MapServer, ServerKind};
use crate::gis::site::{Place, Site};
use crate::gis::vector::{self, Feature};
use crate::gis::wfs::WfsResult;
use crate::basisdata::{self, Cadastre, KlicOptions, NlcsOptions};
use crate::gis::{bgt, klic};
use crate::import::{self, VectorStyle, PDOK};
use crate::nlcs::{self, Element, Status};
use crate::tekenblad::{self, SheetInfo};
use crate::gis::terrain::{self, Model};
use crate::gis::pointcloud::{self, AskedEdition, Colouring};
use crate::hoogte;
use crate::hoeveelheden::{self, Quantities};
use crate::things::views::{fixed, quantity::Rule as Counted};
use crate::nlcs_check::{self, Report, Rule, Severity};
use crate::read_back;
use crate::civiel::{self, landmeten::Format, CivielOptions};

const ACI_CHOICES: &[(i16, &str, &str)] = &[
    (1, "rood", "red"),
    (2, "geel", "yellow"),
    (3, "groen", "green"),
    (4, "cyaan", "cyan"),
    (5, "blauw", "blue"),
    (6, "magenta", "magenta"),
    (7, "wit/zwart", "white/black"),
    (8, "grijs", "grey"),
    (30, "oranje", "orange"),
];
pub(super) const ACCENT: Color32 = Color32::from_rgb(33, 150, 220);
pub(super) const OK_GREEN: Color32 = Color32::from_rgb(152, 195, 121);
pub(super) const ERR_RED: Color32 = Color32::from_rgb(224, 108, 117);
pub(super) const WARN: Color32 = Color32::from_rgb(229, 192, 123);
const MAP_H: f32 = 360.0;
const MOST_OF_THE_WINDOW_FOR_AN_ANSWER: f32 = 0.35;

fn plot_scales() -> &'static [f64] {
    const SCALES: &[f64] = &[100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 25_000.0, 50_000.0, 100_000.0];
    if crate::settings::things() { SCALES } else { &SCALES[..6] }
}

fn fonts_with_arrows() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let knows_arrows = fonts.families[&egui::FontFamily::Monospace][0].clone();
    fonts.families.entry(egui::FontFamily::Proportional).or_default().push(knows_arrows);
    fonts
}

fn aci_color(aci: i16) -> Color32 {
    match aci {
        1 => Color32::from_rgb(230, 60, 60),
        2 => Color32::from_rgb(235, 200, 40),
        3 => Color32::from_rgb(40, 180, 70),
        4 => Color32::from_rgb(40, 190, 210),
        5 => Color32::from_rgb(60, 100, 230),
        6 => Color32::from_rgb(210, 70, 200),
        8 => Color32::from_gray(110),
        30 => Color32::from_rgb(240, 140, 40),
        _ => Color32::from_gray(60),
    }
}

fn icon(name: &str) -> egui::Image<'static> {
    let svg: &str = match name {
        "location" => include_str!("../../assets/location.svg"),
        "map" => include_str!("../../assets/map.svg"),
        "vector" => include_str!("../../assets/vector.svg"),
        "globe" => include_str!("../../assets/globe.svg"),
        "pdok" => include_str!("../../assets/pdok.svg"),
        "point" => include_str!("../../assets/point.svg"),
        "server" => include_str!("../../assets/server.svg"),
        "area" => include_str!("../../assets/area.svg"),
        "nlcs" => include_str!("../../assets/bgt.svg"),
        "ahn" => include_str!("../../assets/ahn.svg"),
        "vehicle" => include_str!("../../assets/vehicle.svg"),
        "file" => include_str!("../../assets/file.svg"),
        "check" => include_str!("../../assets/nlcs-controle.svg"),
        "quantities" => include_str!("../../assets/hoeveelheden.svg"),
        "axis" => include_str!("../../assets/as.svg"),
        "services" => include_str!("../../assets/services.svg"),
        "compare" => include_str!("../../assets/vergelijken.svg"),
        "property" => include_str!("../../assets/eigenschap.svg"),
        _ => include_str!("../../assets/list.svg"),
    };
    let bytes = svg.replace("currentColor", "#dfe5ea").into_bytes();
    egui::Image::from_bytes(format!("bytes://open-infra/{name}.svg"), bytes).fit_to_exact_size(Vec2::splat(18.0))
}

fn site_ring(site: &Site) -> Option<Vec<LonLat>> {
    let t = Transformer::new(&site.crs, "EPSG:4326").ok()?;
    let b = site.bbox();
    let mut ring = Vec::with_capacity(33);
    const N: usize = 8;
    let edges = [([b[0], b[3]], [b[2], b[3]]), ([b[2], b[3]], [b[2], b[1]]), ([b[2], b[1]], [b[0], b[1]]), ([b[0], b[1]], [b[0], b[3]])];
    for (a, c) in edges {
        for i in 0..N {
            let f = i as f64 / N as f64;
            ring.push(t.apply([a[0] + (c[0] - a[0]) * f, a[1] + (c[1] - a[1]) * f]).ok()?);
        }
    }
    Some(ring)
}

#[derive(Default)]
struct LocationPage {
    query: String,
    hits: Vec<Hit>,
    hits_for: String,
    search_crs: String,
    hits_full: bool,
    search: Option<Job<Vec<Hit>>>,
    suggest: Option<Job<(String, Vec<Hit>)>>,
    typed_at: Option<std::time::Instant>,
    popup: bool,
    highlight: Option<usize>,
    custom_epsg: String,
    crs_job: Option<Job<CrsInfo>>,
    geo_origin: bool,
    aerial: bool,
    apply: Option<Job<String>>,
}

#[derive(Clone)]
struct WmsMenu {
    caps: WmsCaps,
    preset: Result<WmsLayer, String>,
    combination_name: Option<String>,
}

impl WmsMenu {
    fn fetch(url: &str, preset: &str) -> Result<Self, String> {
        let caps = caps::fetch_wms(url)?;
        let preset = caps.resolve_layer(None, preset);
        let combination_name = preset.as_ref().ok().filter(|l| l.name.contains(',')).and_then(|l| import::wms_combination_preview(url, l));
        Ok(Self { caps, preset, combination_name })
    }

    fn layers(&self) -> impl Iterator<Item = &WmsLayer> {
        self.preset.iter().filter(|l| l.name.contains(',')).chain(&self.caps.layers)
    }

    fn selected(&self, choice: Option<&str>) -> Result<WmsLayer, String> {
        match choice {
            Some(name) => self.caps.resolve_layer(Some(name), ""),
            None => self.preset.clone(),
        }
    }
}

fn wms_label(title: &str, name: &str) -> String {
    if name.contains(',') {
        format!("{} · {title}   ({name})", tr("Combinatie", "Combination"))
    } else if title != name {
        format!("{title}   ({name})")
    } else {
        name.to_owned()
    }
}

struct RasterPage {
    server: Option<MapServer>,
    menu: Option<WmsMenu>,
    caps_job: Option<Job<WmsMenu>>,
    layer: Option<WmsLayer>,
    filter: String,
    format: String,
    resolution: f64,
    fade: u8,
    preview: Option<Preview>,
    preview_texture: Option<(TextureHandle, [LonLat; 4])>,
    preview_job: Option<Job<Preview>>,
    run: Option<Job<RasterRun>>,
    question: Option<(RasterImport, RasterLimit)>,
}

impl RasterPage {
    fn clear_preview(&mut self) {
        self.preview = None;
        self.preview_texture = None;
        self.preview_job = None;
    }
}

#[derive(Clone, Debug, PartialEq)]
struct RasterRequest {
    site: Site,
    resolution: f64,
    format: String,
    server: Option<MapServer>,
    layer: Option<WmsLayer>,
}

fn raster_request(page: &RasterPage, site: &Site) -> RasterRequest {
    RasterRequest {
        site: site.clone(),
        resolution: site.metres_to_crs(page.resolution),
        format: page.format.clone(),
        server: page.server.clone(),
        layer: page.layer.clone(),
    }
}

fn keep_confirmed<T: PartialEq>(confirmed: Option<T>, now: Option<&T>) -> Option<T> {
    confirmed.filter(|ok| Some(ok) == now)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RasterLimit {
    size: raster::WmsSize,
    fit: f64,
    fit_size: raster::WmsSize,
}

fn raster_limit(r: &RasterRequest) -> Option<RasterLimit> {
    if !r.server.as_ref().is_some_and(|s| s.kind != ServerKind::Xyz) {
        return None;
    }
    let layer = r.layer.as_ref()?;
    let size = raster::wms_size(&r.site, layer, r.resolution).ok()?;
    if size.within_limit() {
        return None;
    }
    let fit = raster::wms_fit(&r.site, layer, r.resolution).ok()?;
    let fit_size = raster::wms_size(&r.site, layer, fit).ok()?;
    Some(RasterLimit { size, fit, fit_size })
}

#[derive(Clone, Debug)]
struct RasterImport {
    request: RasterRequest,
    caps: Option<WmsCaps>,
    fade: u8,
}

impl RasterImport {
    fn import(&self, resolution: f64, confirmed_large: bool, p: &dyn Fn(String)) -> Result<String, String> {
        let r = &self.request;
        let server = r.server.as_ref().ok_or(tr("geen server", "no server"))?;
        let opt = raster::Options { resolution, format: r.format.clone(), confirmed_large };
        let placed = match server.kind {
            ServerKind::Xyz => import::xyz(&r.site, server, &opt, self.fade, p),
            _ => import::wms(&r.site, server, self.caps.as_ref().ok_or(tr("geen capabilities", "no capabilities"))?, r.layer.as_ref().ok_or(tr("geen laag", "no layer"))?, &opt, self.fade, p),
        };
        placed.and_then(|message| read_back::said(&message))
    }
}

#[derive(Debug)]
enum RasterRun {
    Done(String),
    Ask(RasterImport, RasterLimit),
}

fn run_raster(job: RasterImport, import: impl FnOnce(&RasterImport) -> Result<String, String>) -> Result<RasterRun, String> {
    match raster_limit(&job.request) {
        Some(limit) => Ok(RasterRun::Ask(job, limit)),
        None => import(&job).map(RasterRun::Done),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LimitAnswer {
    Coarser,
    All,
    Cancel,
}

struct LimitPopup {
    title: &'static str,
    text: String,
    coarser: String,
    all_label: &'static str,
    all: String,
}

fn limit_popup(ctx: &egui::Context, id: &str, p: &LimitPopup) -> Option<LimitAnswer> {
    let id = egui::Id::new(("open-infra-limit", id));
    let (shown_at, pass) = (id.with("shown"), ctx.cumulative_pass_nr());
    let armed = ctx.data(|d| d.get_temp::<u64>(shown_at)).is_some_and(|last| last + 1 == pass);
    ctx.data_mut(|d| d.insert_temp(shown_at, pass));
    let shown = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_max_width(460.0);
        ui.label(RichText::new(p.title).size(16.0).strong());
        ui.add_space(4.0);
        ui.label(&p.text);
        ui.add_space(10.0);
        let mut answer = None;
        let wide = Vec2::new(ui.available_width(), 28.0);
        if ui.add(primary_button(tr("Grover importeren (aanbevolen)", "Import coarser (recommended)")).min_size(wide)).clicked() {
            answer = Some(LimitAnswer::Coarser);
        }
        ui.label(RichText::new(&p.coarser).small().weak());
        ui.add_space(6.0);
        if ui.add(egui::Button::new(p.all_label).min_size(wide)).clicked() {
            answer = Some(LimitAnswer::All);
        }
        ui.label(RichText::new(&p.all).small().color(WARN));
        ui.add_space(10.0);
        ui.separator();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tr("Annuleren", "Cancel")).clicked() {
                answer = Some(LimitAnswer::Cancel);
            }
        });
        if answer.is_none() && armed && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            answer = Some(LimitAnswer::Coarser);
        }
        answer
    });
    shown.inner.or(shown.should_close().then_some(LimitAnswer::Cancel))
}

fn raster_pitch_in_metres(site: &Site, pitch: f64) -> f64 {
    (pitch * site.crs_unit_in_metres() * 1e6).round() / 1e6
}

fn raster_popup(r: &RasterRequest, l: &RasterLimit) -> LimitPopup {
    let [width, height] = r.site.size_in_metres();
    let resolution = hoogte::decimal(raster_pitch_in_metres(&r.site, r.resolution));
    let fit = hoogte::decimal(raster_pitch_in_metres(&r.site, l.fit));
    let [w, h] = l.size.image;
    let [fw, fh] = l.fit_size.image;
    let millions = hoogte::millions(l.size.pixels());
    let limit = MAX_TOTAL_PX / 1e6;
    let [sw, sh] = l.size.source;
    let source = if l.size.source == l.size.image {
        String::new()
    } else {
        tr_format!(", herprojecteerd uit een bronbeeld van {sw} × {sh} px", ", reprojected from a source image of {sw} × {sh} px")
    };
    LimitPopup {
        title: tr("Zeer grote afbeelding", "Very large image"),
        text: tr_format!(
            "Het importgebied van {:.0} × {:.0} m wordt bij {} m/px een afbeelding van {w} × {h} px{source}: {millions} miljoen pixels. Dat is meer dan de grens van {limit:.0} miljoen.",
            "The import area of {:.0} × {:.0} m makes an image of {w} × {h} px at {} m/px{source}: {millions} million pixels. That is above the limit of {limit:.0} million.",
            width,
            height,
            resolution,
        ),
        coarser: tr_format!("Het hele gebied met {} m/px: {fw} × {fh} px, binnen de grens.", "The whole area at {} m/px: {fw} × {fh} px, within the limit.", fit),
        all_label: tr("Alle pixels importeren", "Import all pixels"),
        all: tr_format!("{} m/px, {millions} miljoen pixels. Dit kan veel werkgeheugen kosten.", "{} m/px, {millions} million pixels. This can use a lot of memory.", resolution),
    }
}

fn raster_page_px(site: &Site, resolution: f64, server: Option<&MapServer>) -> [f64; 2] {
    let resolution = site.metres_to_crs(resolution);
    match server.filter(|s| s.kind == ServerKind::Xyz) {
        Some(s) if !crate::gis::arcgis::is_tile_cache(&s.url) => {
            raster::xyz_plan(site, s, resolution).map(|plan| plan.size).unwrap_or_else(|_| raster::xyz_size(site, resolution)).map(f64::from)
        }
        Some(_) => raster::xyz_size(site, resolution).map(f64::from),
        None => raster::raster_size([site.width, site.height], resolution).map(f64::from),
    }
}

struct WfsPage {
    server: Option<MapServer>,
    caps: Option<WfsCaps>,
    caps_job: Option<Job<WfsCaps>>,
    ft: Option<WfsType>,
    filter: String,
    limit: usize,
    fetch: Option<Job<(WfsResult, Vec<Vec<LonLat>>)>>,
    result: Option<WfsResult>,
    preview: Vec<(Vec<LonLat>, Color32)>,
    label: String,
    text_m: f64,
    aci: i16,
    clip: bool,
    place: Option<Job<String>>,
}

impl WfsPage {
    fn clear_features(&mut self) {
        self.fetch = None;
        self.result = None;
        self.preview.clear();
        self.label.clear();
    }
}

type OsmKey = (Vec<&'static str>, Site, bool);

type OsmFetched = (OsmKey, crate::gis::osm::Fetched, Vec<(Vec<LonLat>, Color32)>);

struct OsmPage {
    on: Vec<bool>,
    labels: bool,
    text_m: f64,
    clip: bool,
    fetch: Option<Job<OsmFetched>>,
    fetched: Option<OsmFetched>,
    run: Option<Job<String>>,
}

impl OsmPage {
    fn themes(&self) -> Vec<&'static str> {
        THEMES.iter().zip(&self.on).filter(|(_, on)| **on).map(|(t, _)| t.id).collect()
    }

    fn key(&self, site: &Site) -> OsmKey {
        (self.themes(), site.clone(), self.clip)
    }
}

struct PdokPage {
    on: Vec<bool>,
    run: Option<Job<String>>,
}

type Preview2 = Vec<(Vec<LonLat>, Color32)>;
type NlcsFetched = (Vec<&'static str>, bool, Arc<Vec<(String, Vec<Feature>)>>, Option<Arc<Cadastre>>, Preview2);

type AhnPreview = (Preview2, (f64, f64), f64);

struct AhnPage {
    spots: bool,
    contours: bool,
    cloud: bool,
    preview: Option<AhnPreview>,
    test: Option<Job<AhnPreview>>,
    run: Option<Job<AhnOutcome>>,
    index: Option<(CloudArea, Job<pointcloud::AhnIndex>)>,
    counted: Option<CloudCount>,
    question: Option<CloudQuestion>,
}

impl Default for AhnPage {
    fn default() -> Self {
        Self { spots: false, contours: true, cloud: false, preview: None, test: None, run: None, index: None, counted: None, question: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AhnPart {
    Contours,
    Spots,
    Cloud,
}

impl AhnPart {
    fn label(self) -> &'static str {
        match self {
            AhnPart::Contours => tr("Hoogtelijnen", "Contours"),
            AhnPart::Spots => tr("Hoogtepunten", "Spot heights"),
            AhnPart::Cloud => tr("Puntenwolk", "Point cloud"),
        }
    }

    fn object(self) -> &'static str {
        match self {
            AhnPart::Contours => tr("de hoogtelijnen", "the contours"),
            AhnPart::Spots => tr("de hoogtepunten", "the spot heights"),
            AhnPart::Cloud => tr("de puntenwolk", "the point cloud"),
        }
    }
}

type AhnOutcome = Vec<(AhnPart, Result<String, ImportError>)>;

fn ahn_parts(page: &AhnPage) -> Vec<AhnPart> {
    [(page.contours, AhnPart::Contours), (page.spots, AhnPart::Spots), (page.cloud, AhnPart::Cloud)].into_iter().filter(|(on, _)| *on).map(|(_, p)| p).collect()
}

fn run_ahn_parts(parts: &[AhnPart], run: &mut dyn FnMut(AhnPart) -> Result<String, ImportError>) -> AhnOutcome {
    parts.iter().map(|&p| (p, run(p))).collect()
}

fn settle_ahn(page: &mut AhnPage, outcome: &AhnOutcome) -> (bool, String) {
    if outcome.iter().all(|o| o.1.is_ok()) {
        return (true, outcome.iter().filter_map(|o| o.1.as_ref().ok().cloned()).collect::<Vec<_>>().join(" "));
    }
    let mut lines = Vec::new();
    let mut again = Vec::new();
    let mut in_drawing = false;
    for (part, result) in outcome {
        let left = match result {
            Ok(m) => {
                lines.push(tr_format!("{} geplaatst: {}", "{} placed: {}", part.label(), m));
                true
            }
            Err(e) if e.left_output => {
                lines.push(tr_format!(
                    "{} mislukt: {}. Er staat al een deel van in de tekening: ruim dat eerst op, en vink {} daarna opnieuw aan om het nog eens te importeren.",
                    "{} failed: {}. Part of it is already in the drawing: clean that up first, then tick {} again to import it again.",
                    part.label(),
                    e.message,
                    part.object(),
                ));
                true
            }
            Err(e) => {
                lines.push(tr_format!("{} mislukt: {}", "{} failed: {}", part.label(), e.message));
                again.push(*part);
                false
            }
        };
        if left {
            in_drawing = true;
            match part {
                AhnPart::Contours => page.contours = false,
                AhnPart::Spots => page.spots = false,
                AhnPart::Cloud => page.cloud = false,
            }
        }
    }
    if in_drawing && !again.is_empty() {
        let what = again.iter().map(|p| p.object()).collect::<Vec<_>>().join(tr(" en ", " and "));
        lines.push(tr_format!("Klik opnieuw op OK en importeren om alleen {} te importeren.", "Click OK and import again to import only {}.", what));
    }
    (false, lines.join(" "))
}

#[derive(Clone, Debug, PartialEq)]
struct CloudRequest {
    site: Site,
    cloud: pointcloud::Options,
}

fn cloud_request(site: &Site, opt: &pointcloud::Options) -> CloudRequest {
    CloudRequest { site: site.clone(), cloud: pointcloud::Options { all_points: false, ..opt.clone() } }
}

#[derive(Clone, Debug, PartialEq)]
enum CloudFrom {
    Page(Vec<AhnPart>),
    Ribbon(pointcloud::Options),
}

#[derive(Clone, Debug, PartialEq)]
struct CloudQuestion {
    request: CloudRequest,
    plan: pointcloud::Plan,
    from: CloudFrom,
}

fn keep_question(question: Option<CloudQuestion>, now: Option<&CloudRequest>) -> Option<CloudQuestion> {
    question.filter(|q| Some(&q.request) == now)
}

fn page_cloud_question(parts: &[AhnPart], count: Option<&Result<pointcloud::AhnIndex, String>>, spacing: f64) -> Option<pointcloud::Plan> {
    match count {
        Some(Ok(index)) if parts.contains(&AhnPart::Cloud) => pointcloud::ask_first(true, spacing, || Ok(index.clone())),
        _ => None,
    }
}

fn answer_all_points(answer: LimitAnswer) -> Option<bool> {
    match answer {
        LimitAnswer::Coarser => Some(false),
        LimitAnswer::All => Some(true),
        LimitAnswer::Cancel => None,
    }
}

fn cloud_popup(q: &CloudQuestion) -> LimitPopup {
    let (site, p) = (&q.request.site, &q.plan);
    let [width, height] = site.size_in_metres();
    let limit = pointcloud::POINT_LIMIT / 1_000_000;
    let coarsest = if p.points > pointcloud::POINT_LIMIT { tr(" Grover heeft AHN niet.", " AHN has nothing coarser.") } else { "" };
    LimitPopup {
        title: tr("Zeer groot aantal punten", "Very large number of points"),
        text: tr_format!(
            "Bij {} m puntafstand heeft het importgebied van {:.0} × {:.0} m ten hoogste {} miljoen punten (AHN-index, alle klassen). Dat is meer dan de grens van {limit} miljoen.",
            "At {} m point spacing the import area of {:.0} × {:.0} m has at most {} million points (AHN index, all classes). That is above the limit of {limit} million.",
            hoogte::decimal(p.requested_spacing),
            width,
            height,
            hoogte::millions(p.requested_points),
        ),
        coarser: tr_format!(
            "Het hele gebied met {} m puntafstand: ten hoogste {} miljoen punten.{coarsest}",
            "The whole area at {} m point spacing: at most {} million points.{coarsest}",
            hoogte::decimal(p.spacing),
            hoogte::millions(p.points),
        ),
        all_label: tr("Alle punten importeren", "Import all points"),
        all: tr_format!(
            "{} m puntafstand, ten hoogste {} miljoen punten. Dit kan veel werkgeheugen kosten.",
            "{} m point spacing, at most {} million points. This can use a lot of memory.",
            hoogte::decimal(p.requested_spacing),
            hoogte::millions(p.requested_points),
        ),
    }
}

type CloudArea = (Site, AskedEdition);
type CloudCount = (CloudArea, Result<pointcloud::AhnIndex, String>);

fn cloud_area(r: &CloudRequest) -> CloudArea {
    (r.site.clone(), r.cloud.edition)
}

fn cloud_count<'a>(counted: Option<&'a CloudCount>, now: &CloudArea) -> Option<&'a Result<pointcloud::AhnIndex, String>> {
    counted.filter(|c| &c.0 == now).map(|c| &c.1)
}

fn ahn_import_wait(parts: &[AhnPart], count: Option<&Result<pointcloud::AhnIndex, String>>) -> Option<&'static str> {
    if !parts.contains(&AhnPart::Cloud) {
        return None;
    }
    match count {
        None => Some(tr("Wacht tot de AHN-index gelezen is.", "Wait until the AHN index is read.")),
        Some(Err(_)) if parts.len() == 1 => Some(tr("De AHN-index kon niet worden gelezen; probeer het opnieuw.", "The AHN index could not be read. Try again.")),
        Some(_) => None,
    }
}

fn cloud_part(count: Option<&Result<pointcloud::AhnIndex, String>>, run: impl FnOnce() -> Result<String, ImportError>) -> Result<String, ImportError> {
    match count {
        Some(Err(e)) => Err(tr_format!("de AHN-index kon niet worden gelezen: {}", "the AHN index could not be read: {}", e).into()),
        _ => run(),
    }
}

#[cfg(test)]
mod ahn_parts_tests {
    use super::*;

    #[test]
    fn a_retry_after_a_partial_import_repeats_only_the_failed_part() {
        let mut page = AhnPage { contours: true, spots: false, cloud: true, ..AhnPage::default() };
        let mut runs: Vec<AhnPart> = Vec::new();
        let mut run = |part: AhnPart| -> Result<String, ImportError> {
            runs.push(part);
            match part {
                AhnPart::Cloud => Err(ImportError::from("pad geblokkeerd".to_string())),
                _ => Ok(format!("{part:?} klaar")),
            }
        };
        let first = run_ahn_parts(&ahn_parts(&page), &mut run);
        let (ok, msg) = settle_ahn(&mut page, &first);
        assert!(!ok);
        assert!(msg.contains("Contours klaar") && msg.contains("pad geblokkeerd"), "{msg}");
        assert!(!page.contours && page.cloud);
        let second = run_ahn_parts(&ahn_parts(&page), &mut |part| {
            runs.push(part);
            Ok(format!("{part:?} klaar"))
        });
        assert_eq!(runs, [AhnPart::Contours, AhnPart::Cloud, AhnPart::Cloud]);
        let (ok, _) = settle_ahn(&mut page, &second);
        assert!(ok);
    }

    #[test]
    fn every_part_runs_on_its_own_and_a_full_success_keeps_the_ticks() {
        let mut page = AhnPage { contours: true, spots: true, cloud: true, ..AhnPage::default() };
        let out = run_ahn_parts(&ahn_parts(&page), &mut |part| if part == AhnPart::Contours { Err(ImportError::from("geen hoogtes".to_string())) } else { Ok("klaar".into()) });
        assert_eq!(out.iter().map(|o| o.0).collect::<Vec<_>>(), [AhnPart::Contours, AhnPart::Spots, AhnPart::Cloud]);
        let (ok, _) = settle_ahn(&mut page, &out);
        assert!(!ok);
        assert!(page.contours && !page.spots && !page.cloud);
        let mut page = AhnPage { contours: true, spots: true, cloud: false, ..AhnPage::default() };
        let out = run_ahn_parts(&ahn_parts(&page), &mut |_| Ok("klaar".into()));
        assert!(settle_ahn(&mut page, &out).0);
        assert!(page.contours && page.spots);
        let mut page = AhnPage { contours: true, spots: false, cloud: true, ..AhnPage::default() };
        let out = run_ahn_parts(&ahn_parts(&page), &mut |_| Err(ImportError::from("netwerk".to_string())));
        assert!(!settle_ahn(&mut page, &out).0);
        assert!(page.contours && page.cloud);
    }

    #[test]
    fn a_failed_part_that_left_output_is_not_offered_for_a_retry() {
        let mut page = AhnPage { contours: true, spots: false, cloud: true, ..AhnPage::default() };
        let out = vec![
            (AhnPart::Contours, Ok("45 hoogtelijnen".to_string())),
            (AhnPart::Cloud, Err(ImportError { message: "vergrendeld".into(), left_output: true })),
        ];
        let (ok, msg) = settle_ahn(&mut page, &out);
        assert!(!ok);
        assert!(!page.contours && !page.cloud, "nothing is left to retry by clicking again");
        assert!(msg.contains("vergrendeld"), "{msg}");
        assert!(!msg.contains(&tr_format!("Klik opnieuw op OK en importeren om alleen {} te importeren.", "Click OK and import again to import only {}.", AhnPart::Cloud.object())), "{msg}");
        assert!(msg.contains(tr("ruim dat eerst op", "clean that up first")), "{msg}");
        let mut page = AhnPage { contours: true, spots: true, cloud: true, ..AhnPage::default() };
        let out = vec![
            (AhnPart::Contours, Ok("45 hoogtelijnen".to_string())),
            (AhnPart::Spots, Err(ImportError::from("geen hoogtes".to_string()))),
            (AhnPart::Cloud, Err(ImportError { message: "vergrendeld".into(), left_output: true })),
        ];
        let (_, msg) = settle_ahn(&mut page, &out);
        assert!(!page.contours && page.spots && !page.cloud);
        assert!(msg.contains(&tr_format!("Klik opnieuw op OK en importeren om alleen {} te importeren.", "Click OK and import again to import only {}.", AhnPart::Spots.object())), "{msg}");
    }

    #[test]
    fn a_failed_cloud_count_does_not_block_the_elevation_parts() {
        let failed: Result<pointcloud::AhnIndex, String> = Err("het gebied raakt 25 AHN-tegels".into());
        assert_eq!(ahn_import_wait(&[AhnPart::Contours, AhnPart::Cloud], Some(&failed)), None);
        assert!(ahn_import_wait(&[AhnPart::Cloud], Some(&failed)).is_some());
        assert!(ahn_import_wait(&[AhnPart::Contours, AhnPart::Cloud], None).is_some());
        assert_eq!(ahn_import_wait(&[AhnPart::Contours], None), None);
        let mut started = false;
        let r = cloud_part(Some(&failed), || {
            started = true;
            Ok(String::new())
        });
        assert!(!started);
        let e = r.unwrap_err();
        assert!(e.message.contains("25 AHN-tegels") && !e.left_output, "{}", e.message);
        let read = Ok(pointcloud::AhnIndex { tiles: Vec::new(), answers: Default::default() });
        assert_eq!(cloud_part(Some(&read), || Ok("geplaatst".into())).unwrap(), "geplaatst");
    }
}

#[cfg(test)]
mod cloud_choice_tests {
    use super::*;

    fn site() -> Site {
        Site { crs: "EPSG:28992".into(), origin_e: 104_000.0, origin_n: 425_000.0, width: 637.0, height: 677.0, ..Site::default() }
    }

    fn request(site: &Site, f: impl FnOnce(&mut pointcloud::Options)) -> CloudRequest {
        let mut opt = pointcloud::Options::default();
        f(&mut opt);
        cloud_request(site, &opt)
    }

    fn index(tiles: usize) -> pointcloud::AhnIndex {
        let tile = pointcloud::TileLevels { copc_spacing: 8.0, per_level: vec![1_000, 4_000, 16_000, 64_000, 256_000, 1_024_000] };
        pointcloud::AhnIndex { tiles: vec![tile; tiles], answers: Default::default() }
    }

    fn question(key: &CloudRequest) -> CloudQuestion {
        let plan = pointcloud::ask_first(true, 0.25, || Ok(index(6))).unwrap();
        CloudQuestion { request: key.clone(), plan, from: CloudFrom::Page(vec![AhnPart::Cloud]) }
    }

    #[test]
    fn the_page_asks_only_for_a_counted_cloud_over_the_limit() {
        let cloud = [AhnPart::Contours, AhnPart::Cloud];
        let over = Ok(index(6));
        assert_eq!(page_cloud_question(&cloud, Some(&Ok(index(5))), 0.25), None);
        let p = page_cloud_question(&cloud, Some(&over), 0.25).unwrap();
        assert_eq!((p.requested_points, p.spacing), (6 * 1_365_000, 0.5));
        assert!(p.points <= pointcloud::POINT_LIMIT);
        assert_eq!(page_cloud_question(&cloud, Some(&over), 0.5), None);
        assert_eq!(page_cloud_question(&[AhnPart::Contours], Some(&over), 0.25), None);
        assert_eq!(page_cloud_question(&cloud, Some(&Err("netwerk".into())), 0.25), None);
        assert_eq!(page_cloud_question(&cloud, None, 0.25), None);
    }

    #[test]
    fn an_answer_sets_all_points_for_this_import_or_stops_it() {
        assert_eq!(answer_all_points(LimitAnswer::Coarser), Some(false));
        assert_eq!(answer_all_points(LimitAnswer::All), Some(true));
        assert_eq!(answer_all_points(LimitAnswer::Cancel), None);
    }

    #[test]
    fn the_cloud_popup_names_the_area_the_count_and_both_ways() {
        let q = question(&request(&site(), |_| {}));
        let p = cloud_popup(&q);
        for part in ["637", "677", &hoogte::decimal(0.25), &hoogte::millions(6 * 1_365_000)] {
            assert!(p.text.contains(part), "{part}: {}", p.text);
        }
        for part in [hoogte::decimal(0.5), hoogte::millions(6 * 341_000)] {
            assert!(p.coarser.contains(&part), "{part}: {}", p.coarser);
        }
        assert!(p.all.contains(&hoogte::millions(6 * 1_365_000)), "{}", p.all);
        assert!(p.all.contains(tr("werkgeheugen", "memory")), "{}", p.all);
    }

    #[test]
    fn a_cloud_question_lapses_and_does_not_come_back() {
        let s = site();
        let key = request(&s, |_| {});
        assert_eq!(request(&s, |o| o.all_points = true), key);
        let ribbon = CloudQuestion { from: CloudFrom::Ribbon(key.cloud.clone()), ..question(&key) };
        let others = [
            request(&s, |o| o.spacing = 0.5),
            request(&s, |o| o.edition = AskedEdition::Only(pointcloud::Edition::Ahn4)),
            request(&s, |o| o.classes = Some(vec![2])),
            request(&s, |o| o.include_noise = true),
            request(&Site { width: 640.0, ..s.clone() }, |_| {}),
            request(&Site { origin_e: s.origin_e + 700.0, ..s.clone() }, |_| {}),
            request(&Site { crs: "EPSG:25831".into(), ..s.clone() }, |_| {}),
        ];
        for other in others {
            assert_ne!(other, key);
            for asked in [question(&key), ribbon.clone()] {
                let mut q = keep_question(Some(asked.clone()), Some(&key));
                assert_eq!(q.as_ref(), Some(&asked));
                q = keep_question(q, Some(&other));
                assert_eq!(q, None, "{other:?}");
                assert_eq!(keep_question(q, Some(&key)), None, "{other:?}");
            }
        }
        assert_eq!(keep_question(Some(question(&key)), None), None);
    }

    #[test]
    fn point_cloud_import_waits_for_the_count_of_this_selection() {
        let s = site();
        let area = cloud_area(&request(&s, |_| {}));
        assert_eq!(cloud_area(&request(&s, |o| o.spacing = 0.5)), area);
        assert_ne!(cloud_area(&request(&s, |o| o.edition = AskedEdition::Only(pointcloud::Edition::Ahn4))), area);
        let tiles = pointcloud::AhnIndex { tiles: vec![pointcloud::TileLevels { copc_spacing: 8.0, per_level: vec![10] }], answers: Default::default() };
        let cloud = [AhnPart::Cloud];
        assert!(ahn_import_wait(&cloud, cloud_count(None, &area)).is_some());
        let elsewhere = (cloud_area(&request(&Site { width: 640.0, ..s.clone() }, |_| {})), Ok(tiles.clone()));
        assert!(ahn_import_wait(&cloud, cloud_count(Some(&elsewhere), &area)).is_some());
        let failed = (area.clone(), Err("netwerk".to_string()));
        assert!(ahn_import_wait(&cloud, cloud_count(Some(&failed), &area)).is_some());
        let read = (area.clone(), Ok(tiles));
        assert_eq!(ahn_import_wait(&cloud, cloud_count(Some(&read), &area)), None);
    }
}

fn height_colour(t: f64) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let (r, g, b) = if t < 0.5 { (40.0 + 60.0 * t * 2.0, 120.0 + 100.0 * t * 2.0, 220.0 - 140.0 * t * 2.0) } else { (100.0 + 130.0 * (t - 0.5) * 2.0, 220.0 - 160.0 * (t - 0.5) * 2.0, 80.0 - 40.0 * (t - 0.5) * 2.0) };
    Color32::from_rgb(r as u8, g as u8, b as u8)
}

struct ControlePage {
    scale: Option<f64>,
    text_heights: bool,
    empty_layers: bool,
    job: Option<Job<Report>>,
    report: Option<Report>,
    open: Option<Rule>,
    repair: Option<Job<String>>,
    bronhouder: String,
    as_built: bool,
    mutation: Option<Job<String>>,
}

impl Default for ControlePage {
    fn default() -> Self {
        Self { scale: None, text_heights: true, empty_layers: true, job: None, report: None, open: None, repair: None, bronhouder: String::new(), as_built: false, mutation: None }
    }
}

fn offsets_text(v: &[f64]) -> String {
    v.iter().map(|d| format!("{d}").replace('.', ",")).collect::<Vec<_>>().join("; ")
}

fn parse_offsets(s: &str) -> Vec<f64> {
    s.split([';', ' ']).filter_map(|t| t.trim().replace(',', ".").parse::<f64>().ok()).filter(|d| d.abs() > 1e-9).collect()
}

#[derive(Default)]
struct HoeveelhedenPage {
    selection: bool,
    annotation: bool,
    per_object: bool,
    filter: String,
    job: Option<Job<Quantities>>,
    result: Option<Quantities>,
}

fn elevation_model(model: Model) -> &'static str {
    match model {
        Model::Ground => tr("DTM — maaiveld", "DTM — ground surface"),
        Model::Surface => tr("DSM — oppervlak (gebouwen, bomen)", "DSM — surface (buildings, trees)"),
    }
}

fn severity_colour(s: Severity) -> Color32 {
    match s {
        Severity::Fout => ERR_RED,
        Severity::Waarschuwing => WARN,
        Severity::Info => Color32::from_gray(140),
    }
}

pub(super) fn badge(ui: &mut egui::Ui, text: &str, colour: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), egui::FontId::proportional(10.5), Color32::BLACK);
    let (rect, _) = ui.allocate_exact_size(Vec2::new((galley.size().x + 12.0).max(84.0), 18.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 9.0, colour);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, Color32::BLACK);
}

#[derive(Clone, Copy, PartialEq)]
enum KlicPart {
    Heading,
    PlaceButton,
}

struct NlcsPage {
    status: Status,
    discipline: Option<String>,
    scale: f64,
    object_data: bool,
    labels: bool,
    clip: bool,
    bgt_on: Vec<bool>,
    brk: bool,
    klic_path: String,
    show_klic: Option<KlicPart>,
    klic_browse: super::browse::Browse,
    klic: Option<Arc<klic::Levering>>,
    klic_preview: Preview2,
    klic_job: Option<Job<(klic::Levering, Preview2)>>,
    klic_on: Vec<(String, usize, bool)>,
    klic_discipline: String,
    imkl_colors: bool,
    sheet: bool,
    info: SheetInfo,
    fetch: Option<Job<NlcsFetched>>,
    fetched: Option<NlcsFetched>,
    run: Option<Job<String>>,
}

impl Default for NlcsPage {
    fn default() -> Self {
        let o = NlcsOptions::for_map();
        Self {
            status: o.status,
            discipline: None,
            scale: o.scale,
            object_data: o.object_data,
            labels: o.labels,
            clip: o.clip,
            bgt_on: bgt::GROUPS.iter().map(|g| g.default_on).collect(),
            brk: true,
            klic_path: String::new(),
            show_klic: None,
            klic_browse: Default::default(),
            klic: None,
            klic_preview: Vec::new(),
            klic_job: None,
            klic_on: Vec::new(),
            klic_discipline: "OI".into(),
            imkl_colors: false,
            sheet: true,
            info: SheetInfo::default(),
            fetch: None,
            fetched: None,
            run: None,
        }
    }
}

impl NlcsPage {
    fn options(&self) -> NlcsOptions {
        let discipline = self.discipline.clone().unwrap_or_else(|| NlcsOptions::default().discipline);
        NlcsOptions { status: self.status, discipline, scale: self.scale, object_data: self.object_data, labels: self.labels, clip: self.clip }
    }
    fn klic_options(&self) -> KlicOptions {
        let mut nlcs = self.options();
        nlcs.discipline = self.klic_discipline.clone();
        nlcs.clip = false;
        KlicOptions { nlcs, imkl_colors: self.imkl_colors, themes: self.klic_on.iter().filter(|t| t.2).map(|t| t.0.clone()).collect() }
    }
    fn collections(&self) -> Vec<&'static str> {
        bgt::GROUPS.iter().zip(&self.bgt_on).filter(|(_, on)| **on).flat_map(|(g, _)| g.collections.iter().copied()).collect()
    }
}

fn preview_color(rgb: (u8, u8, u8)) -> Color32 {
    if rgb == (255, 255, 255) { Color32::from_gray(40) } else { Color32::from_rgb(rgb.0, rgb.1, rgb.2) }
}

fn rd_lines(to: &dyn Fn([f64; 2]) -> Option<[f64; 2]>, f: &Feature, color: Color32, out: &mut Preview2) {
    for (line, closed) in &f.lines {
        let mut pts: Vec<LonLat> = line.iter().filter_map(|p| to(*p)).collect();
        if *closed {
            if let Some(first) = pts.first().copied() {
                pts.push(first);
            }
        }
        if pts.len() > 1 {
            out.push((pts, color));
        }
    }
}

fn bgt_preview(site: &Site, data: &[(String, Vec<Feature>)], cad: Option<&Cadastre>) -> Result<Preview2, String> {
    let to = vector::data_to(site, "EPSG:28992", "EPSG:4326", &[])?;
    let mut out = Vec::new();
    for (c, feats) in data {
        if bgt::is_label(c) {
            continue;
        }
        for f in feats {
            let rgb = nlcs::bgt_lookup(c, &f.props).map(|x| x.0).or_else(|| nlcs::bgt_default(c)).and_then(nlcs::object).map(|o| nlcs::layer(o, Status::B, "XX", Element::G).rgb).unwrap_or((128, 128, 128));
            rd_lines(&*to, f, preview_color(rgb), &mut out);
        }
    }
    if let Some(cad) = cad {
        let rgb = nlcs::object_by_name("KG", "GRENS_PERCEEL").map(|o| nlcs::layer(o, Status::B, "XX", Element::G).rgb).unwrap_or((255, 0, 0));
        for f in &cad.boundaries {
            rd_lines(&*to, f, preview_color(rgb), &mut out);
        }
    }
    Ok(out)
}

fn klic_preview(site: &Site, lev: &klic::Levering) -> Result<Preview2, String> {
    let to = vector::data_to(site, "EPSG:28992", "EPSG:4326", &[])?;
    let mut out = Vec::new();
    for f in &lev.features {
        rd_lines(&*to, f, preview_color(nlcs::imkl_rgb(klic::thema(f))), &mut out);
    }
    Ok(out)
}

fn klic_extent(lev: &klic::Levering) -> Option<[f64; 4]> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for f in &lev.features {
        for p in f.lines.iter().flat_map(|(l, _)| l.iter()).chain(f.points.iter()) {
            b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
        }
    }
    (b[0] < b[2]).then_some(b)
}

#[derive(Default)]
struct ServersPage {
    kind: Option<ServerKind>,
    url: String,
    name: String,
    region: String,
    test: Option<Job<String>>,
    qgis_path: String,
    qgis_browse: super::browse::Browse,
    qgis: Vec<(crate::gis::qgis::Connection, bool)>,
}

struct CoordsPage {
    crs: String,
    xy: [f64; 2],
    picked: Option<LonLat>,
    job: Option<Job<CrsInfo>>,
}

pub struct App {
    pub(super) widget_scope: u64,
    tab: Tab,
    draft: Site,
    placed: bool,
    saved_draft_base: Option<Site>,
    has_site: bool,
    storing_site: Option<Job<String>>,
    message: Option<(bool, String)>,
    map: MapView,
    fit_pending: bool,
    loc: LocationPage,
    raster: RasterPage,
    wfs: WfsPage,
    osm: OsmPage,
    pdok: PdokPage,
    nlcs: NlcsPage,
    ahn: AhnPage,
    controle: ControlePage,
    hoev: HoeveelhedenPage,
    civiel_run: Option<Job<String>>,
    srv: ServersPage,
    coords: CoordsPage,
    servers: Vec<MapServer>,
    lib: super::library::LibraryPage,
    files: super::files::FilesPage,
    svc: services::ServicesPage,
    planning: super::planning::PlanningPage,
    compare: super::compare::ComparePage,
    property: super::property::PropertyPage,
}

#[cfg(test)]
mod close_reopen_tests {
    use super::*;

    struct NoRequests;

    impl ocs_plugin_api::host::PluginRequestSender for NoRequests {
        fn request(
            &self,
            _: ocs_plugin_api::ipc::protocol::PluginRequest,
        ) -> Result<ocs_plugin_api::ipc::protocol::PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            panic!("the workbench test must not contact CAD");
        }
    }

    #[test]
    fn reopen_keeps_per_drawing_drafts_and_reports_until_cad_closes_the_drawing() {
        let target = |tab_id| Some(bridge::Target {
            sender: std::sync::Arc::new(NoRequests),
            tab_id,
            unit_factor: 1.0,
            doc_path: None,
            writes: Default::default(),
        });
        let mut workbench = super::super::Workbench::default();
        let saved = Site::default();
        workbench.with_document(target(10), Some(saved.clone()), |app, _| {
            app.draft.label = "Draft area".into();
            app.map.zoom = 12.0;
            app.controle.report = Some(Report::default());
            app.reset_window();
        });

        workbench.with_document(target(11), Some(saved.clone()), |app, _| {
            assert_eq!(app.draft, saved);
            assert!(app.controle.report.is_none());
        });

        workbench.with_document(target(10), Some(saved.clone()), |app, _| {
            assert_eq!(app.draft.label, "Draft area");
            assert_eq!(app.map.zoom, 12.0);
            assert!(app.controle.report.is_some());
        });

        workbench.handle_message(super::super::Message::capture(UiMsg::DrawingClosed(10)));
        workbench.with_document(target(10), None, |app, _| {
            assert!(!app.has_site);
            assert_ne!(app.draft.label, "Draft area");
            assert!(app.controle.report.is_none());
        });
    }


    #[test]
    fn queued_point_keeps_its_drawing_and_source_crs() {
        use super::super::{Message, Workbench};
        let _lock = bridge::COMMAND_TEST_LOCK.lock().unwrap();
        const FIRST_TAB: u64 = 139001;
        const SECOND_TAB: u64 = 139002;
        let a = bridge::workbench_test_target(FIRST_TAB, Box::new(NoRequests));
        let b = bridge::workbench_test_target(SECOND_TAB, Box::new(NoRequests));
        let mut site = Site::default();
        site.crs = "EPSG:3857".into();
        let queued = bridge::with_command_context(a.clone(), Some(site.clone()), None, || {
            Message::capture(UiMsg::Picked {
                point: [104885.0, 425320.0],
                source_crs: "EPSG:28992".into(),
            })
        });

        let mut workbench = Workbench::default();
        bridge::with_command_context(b.clone(), Some(site.clone()), None, || {
            assert!(!workbench.handle_message(queued));
        });
        workbench.with_document(Some(b), Some(site.clone()), |app, _| {
            assert!(app.coords.picked.is_none());
        });
        workbench.with_document(Some(a.clone()), Some(site.clone()), |app, _| {
            let [lon, lat] = app.coords.picked.expect("the point stays on its drawing");
            assert!((lon - 4.6606).abs() < 0.001);
            assert!((lat - 51.8142).abs() < 0.001);
        });

        let queued = bridge::with_command_context(a, None, None, || {
            Message::capture(UiMsg::Show(Tab::Coords))
        });
        bridge::drawing_closed(FIRST_TAB);
        workbench.handle_message(Message::capture(UiMsg::DrawingClosed(FIRST_TAB)));
        let replacement = bridge::workbench_test_target(FIRST_TAB, Box::new(NoRequests));
        bridge::with_command_context(replacement.clone(), None, None, || {
            assert!(!workbench.handle_message(queued));
        });
        workbench.with_document(Some(replacement), None, |app, _| {
            assert_eq!(app.tab, Tab::Location);
        });
        bridge::drawing_closed(FIRST_TAB);
        bridge::drawing_closed(SECOND_TAB);
    }

    #[test]
    fn civiel_page_reads_shared_settings_when_switching_drawings() {
        let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct Restore(CivielOptions);
        impl Drop for Restore {
            fn drop(&mut self) {
                civiel::set_settings(self.0.clone());
            }
        }
        let _restore = Restore(civiel::settings());
        let ctx = egui::Context::default();
        let mut a = App::new();
        let mut b = App::new();
        let mut offsets_text = None;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            a.civiel_page(ui, &mut offsets_text);
        }).drop_without_applying_deltas();

        let mut settings = civiel::settings();
        settings.interval = 2.0;
        civiel::set_settings(settings);

        let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            b.civiel_page(ui, &mut offsets_text);
        });
        assert!(format!("{:?}", frame.shapes).contains("2 m"));
        assert_eq!(civiel::settings().interval, 2.0);
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn scale_and_status_stay_with_their_drawing_and_looking_at_the_settings_writes_nothing() {
        use ocs_plugin_api::host::{codec::CadDocument, XRecordValue};
        let _one = bridge::COMMAND_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        const TAB: u64 = 240040;
        let drawing = std::sync::Arc::new(bridge::replacement_test_host::Drawing::new(CadDocument::new(), false));
        let at = |tab_id| bridge::Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let chosen = |tab| bridge::with_command_context(at(tab), None, None, || (civiel::settings().nlcs.scale, civiel::settings().nlcs.status));
        let written = || {
            let record = drawing.records.lock().unwrap().get(civiel::STYLE_RECORD).cloned()?;
            record.into_iter().find_map(|e| match e.value { XRecordValue::String(text) => Some(text), _ => None })
        };
        let by_default = (500.0, nlcs::Status::B);

        bridge::with_command_context(at(TAB), None, None, || {
            egui::Context::default().run_ui(egui::RawInput::default(), |ui| App::new().civiel_page(ui, &mut None)).drop_without_applying_deltas();
        });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(written(), None);
        assert_eq!(chosen(TAB), by_default);

        bridge::with_command_context(at(TAB), None, None, || {
            let mut settings = civiel::settings();
            (settings.nlcs.scale, settings.nlcs.status) = (250.0, nlcs::Status::N);
            civiel::set_settings(settings);
        });
        let asked = std::time::Instant::now();
        while written().is_none() && asked.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(chosen(TAB), (250.0, nlcs::Status::N));
        assert_eq!(chosen(TAB + 1), by_default);

        civiel::style_was_read(TAB + 2, written());
        assert_eq!(chosen(TAB + 2), (250.0, nlcs::Status::N));
        for tab in TAB..TAB + 3 {
            civiel::style_forgotten(tab);
        }
        assert_eq!(chosen(TAB), by_default);
    }

}

#[cfg(test)]
mod raster_size_tests {
    use super::*;

    fn wms_page(resolution: f64) -> RasterPage {
        let mut page = App::new().raster;
        page.server = crate::gis::servers::find("pdok-luchtfoto");
        assert!(page.server.is_some());
        page.layer = Some(WmsLayer { name: "Actueel_orthoHR".into(), title: "Luchtfoto".into(), crs: vec!["EPSG:28992".into()], bbox: None });
        page.resolution = resolution;
        page
    }

    fn wms_request(site: &Site, resolution: f64) -> RasterRequest {
        raster_request(&wms_page(resolution), site)
    }

    fn layer_in(request: &mut RasterRequest, crs: &str) {
        request.layer.as_mut().unwrap().crs = vec![crs.into()];
    }

    #[test]
    fn the_popup_asks_and_recommends_as_the_import_checks() {
        let site = Site { crs: "EPSG:3857".into(), origin_e: 500_000.0, origin_n: 6_800_000.0, width: 800.0, height: 800.0, ..Site::default() };
        let mut at_10 = wms_request(&site, 0.10);
        layer_in(&mut at_10, "EPSG:4326");
        let limit = raster_limit(&at_10).expect("over the limit at 0.10 m/px: ask");
        assert_eq!(limit.size.image, [8000, 8000]);
        assert_eq!(limit.fit, 0.11);
        let mut at_8 = wms_request(&site, 0.08);
        layer_in(&mut at_8, "EPSG:4326");
        let limit = raster_limit(&at_8).unwrap();
        assert_eq!(limit.fit, 0.11, "not 0.10: its source does not fit");
        assert!(limit.fit_size.within_limit());
        let wide = Site { width: 2000.1, height: 2000.0, ..Site::default() };
        assert_eq!(raster_limit(&wms_request(&wide, 0.24)).map(|l| l.fit), Some(0.25));
        assert_eq!(raster_limit(&wms_request(&wide, 0.25)), None);
        let mut xyz = wms_request(&wide, 0.01);
        xyz.server.as_mut().unwrap().kind = ServerKind::Xyz;
        assert_eq!(raster_limit(&xyz), None);
    }

    #[test]
    fn the_import_worker_goes_on_into_the_import_unless_it_must_ask() {
        let job = |request| RasterImport { request, caps: None, fade: 0 };
        let imported = std::cell::Cell::new(0);
        let import = |_: &RasterImport| {
            imported.set(imported.get() + 1);
            Ok("geïmporteerd".to_string())
        };
        let wide = Site { width: 2000.1, height: 2000.0, ..Site::default() };
        let done = run_raster(job(wms_request(&wide, 0.25)), import);
        assert!(matches!(done, Ok(RasterRun::Done(_))), "{done:?}");
        assert_eq!(imported.get(), 1);
        let asked = run_raster(job(wms_request(&wide, 0.24)), import);
        match asked {
            Ok(RasterRun::Ask(job, limit)) => assert_eq!((job.request, limit.fit), (wms_request(&wide, 0.24), 0.25)),
            other => panic!("{other:?}"),
        }
        assert_eq!(imported.get(), 1);
        let mut xyz = wms_request(&wide, 0.01);
        xyz.server.as_mut().unwrap().kind = ServerKind::Xyz;
        let done = run_raster(job(xyz), import);
        assert!(matches!(done, Ok(RasterRun::Done(_))), "{done:?}");
        assert_eq!(imported.get(), 2);
    }

    struct NoRequests;

    impl ocs_plugin_api::host::PluginRequestSender for NoRequests {
        fn request(
            &self,
            _: ocs_plugin_api::ipc::protocol::PluginRequest,
        ) -> Result<ocs_plugin_api::ipc::protocol::PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            panic!("the raster test must not contact CAD");
        }
    }

    fn finished<T: Send + 'static>(job: &Job<T>) -> Result<T, String> {
        let start = std::time::Instant::now();
        loop {
            if let Some(out) = job.take() {
                return out;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "the worker did not finish");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn an_import_within_the_limit_does_not_wait_for_the_workbench() {
        let a = bridge::Target { sender: Arc::new(NoRequests), tab_id: 193_001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let site = Site { width: 2000.1, height: 2000.0, ..Site::default() };
        let spawn = |resolution| {
            let job = RasterImport { request: wms_request(&site, resolution), caps: None, fade: 0 };
            bridge::with_workbench_document(Some(a.clone()), Some(site.clone()), || {
                Job::spawn("test", move |_| {
                    run_raster(job, |_| Ok(format!("{:?}", bridge::workbench_document().0.map(|t| t.tab_id))))
                })
            })
        };
        let done = finished(&spawn(0.25));
        assert!(matches!(&done, Ok(RasterRun::Done(into)) if into == "Some(193001)"), "{done:?}");
        let mut app = App::new();
        app.raster.run = Some(spawn(0.24));
        let now = wms_request(&site, 0.24);
        while app.raster.run.is_some() {
            app.raster_polled(Some(&now));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (job, limit) = app.raster.question.take().expect("the popup asks in A");
        assert_eq!((job.request, limit.fit), (now, 0.25));
    }

    #[test]
    fn the_raster_popup_names_the_size_and_both_ways() {
        let site = Site { width: 637.0, height: 677.0, ..Site::default() };
        let r = wms_request(&site, 0.08);
        let limit = raster_limit(&r).unwrap();
        let p = raster_popup(&r, &limit);
        assert!(p.text.contains("7962 × 8462 px") && p.text.contains("637"), "{}", p.text);
        assert!(!p.text.contains(tr("bronbeeld", "source image")), "{}", p.text);
        assert!(p.coarser.contains(&hoogte::decimal(0.09)), "{}", p.coarser);
        assert!(p.all.contains(&hoogte::decimal(0.08)) && p.all.contains(tr("werkgeheugen", "memory")), "{}", p.all);
        let mercator = Site { crs: "EPSG:3857".into(), origin_e: 500_000.0, origin_n: 6_800_000.0, width: 800.0, height: 800.0, ..Site::default() };
        let mut r = wms_request(&mercator, 0.10);
        layer_in(&mut r, "EPSG:4326");
        let p = raster_popup(&r, &raster_limit(&r).unwrap());
        assert!(p.text.contains(tr("bronbeeld", "source image")), "{}", p.text);
        assert!(p.coarser.contains(&hoogte::decimal(0.11)), "{}", p.coarser);
    }

    #[test]
    fn large_raster_question_lapses_and_does_not_come_back() {
        let site = Site { crs: "EPSG:25831".into(), origin_e: 650_000.0, origin_n: 5_750_000.0, width: 637.0, height: 677.0, ..Site::default() };
        let key = wms_request(&site, 0.08);
        let wider = Site { width: 640.0, ..site.clone() };
        let moved = Site { origin_e: site.origin_e + 700.0, ..site.clone() };
        let other_zone = Site { crs: "EPSG:25832".into(), ..site.clone() };
        let mut page = wms_page(0.08);
        page.layer.as_mut().unwrap().name = "Actueel_ortho25".into();
        let other_layer = raster_request(&page, &site);
        let mut page = wms_page(0.08);
        page.server = crate::gis::servers::find("pdok-top10nl-wms");
        assert!(page.server.is_some());
        let other_server = raster_request(&page, &site);
        let others = [
            wms_request(&site, 0.25), wms_request(&wider, 0.08), wms_request(&moved, 0.08),
            wms_request(&other_zone, 0.08), other_layer, other_server,
        ];
        for other in others {
            assert_ne!(other, key);
            let mut ok = keep_confirmed(Some(key.clone()), Some(&key));
            assert_eq!(ok.as_ref(), Some(&key));
            ok = keep_confirmed(ok, Some(&other));
            assert_eq!(ok, None, "{other:?}");
            assert_eq!(keep_confirmed(ok, Some(&key)), None, "{other:?}");
        }
        assert_eq!(keep_confirmed(Some(key), None), None);
    }

    #[test]
    fn tile_server_page_shows_the_size_the_import_makes() {
        let site = Site { width: 637.0, height: 677.0, ..Site::default() };
        let osm = crate::gis::servers::find("osm-tiles").unwrap();
        let [w, h] = raster_page_px(&site, 0.08, Some(&osm));
        assert_eq!([w, h], raster::xyz_plan(&site, &osm, 0.08).unwrap().size.map(f64::from));
        assert!(w <= 637.0 / 0.18 && h <= 677.0 / 0.18, "{w} × {h}");
        let topo = crate::gis::servers::tijdreis(1900);
        assert_eq!(raster_page_px(&site, 0.08, Some(&topo)), [3854.0, 4096.0]);
        let [w, h] = raster_page_px(&site, 0.08, None);
        assert!(w * h > MAX_TOTAL_PX);
    }
}

#[cfg(test)]
mod osm_preview_tests {
    use super::*;

    struct NoRequests;

    impl ocs_plugin_api::host::PluginRequestSender for NoRequests {
        fn request(
            &self,
            _: ocs_plugin_api::ipc::protocol::PluginRequest,
        ) -> Result<ocs_plugin_api::ipc::protocol::PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            panic!("the OSM page must not contact CAD");
        }
    }

    const PREVIEW: Color32 = Color32::from_rgb(0x12, 0x34, 0x56);

    fn preview_lines_drawn(workbench: &mut super::super::Workbench, target: &bridge::Target, site: &Site) -> usize {
        fn count(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().map(count).sum(),
                egui::Shape::Path(p) => usize::from(matches!(p.stroke.color, egui::epaint::ColorMode::Solid(c) if c == PREVIEW)),
                _ => 0,
            }
        }
        let mut n = 0;
        workbench.with_document(Some(target.clone()), Some(site.clone()), |app, _| {
            let context = egui::Context::default();
            let output = context.run_ui(egui::RawInput::default(), |ui| app.osm(ui));
            n = output.shapes.iter().map(|c| count(&c.shape)).sum();
            output.drop_without_applying_deltas();
        });
        n
    }

    #[test]
    fn the_map_shows_an_osm_test_only_for_the_site_and_themes_it_fetched() {
        let target = bridge::workbench_test_target(204_001, Box::new(NoRequests));
        let mut workbench = super::super::Workbench::default();
        let a = Site::default();
        let b = Site { lon: a.lon + 0.01, label: "Next door".into(), ..a.clone() };
        workbench.with_document(Some(target.clone()), Some(a.clone()), |app, _| {
            let ids = app.osm.themes();
            let ring = vec![[a.lon - 0.001, a.lat], [a.lon + 0.001, a.lat]];
            let fetched = crate::gis::osm::Fetched { per_theme: vec![Vec::new(); ids.len()], from_tiles: true, from_overpass: None };
            app.osm.fetched = Some(((ids, a.clone(), app.osm.clip), fetched, vec![(ring, PREVIEW)]));
        });
        assert_eq!(preview_lines_drawn(&mut workbench, &target, &a), 1);
        assert_eq!(preview_lines_drawn(&mut workbench, &target, &b), 0);
        workbench.with_document(Some(target.clone()), Some(a.clone()), |app, _| app.osm.on[0] = !app.osm.on[0]);
        assert_eq!(preview_lines_drawn(&mut workbench, &target, &a), 0);
        bridge::drawing_closed(204_001);
    }
}

#[cfg(test)]
mod qgis_preview_tests {
    use super::*;

    fn render(connections: Vec<crate::gis::qgis::Connection>) -> String {
        let context = egui::Context::default();
        let mut app = App::new();
        App::configure_window(&context);
        app.srv.qgis = connections.into_iter().map(|c| (c, true)).collect();
        let output = context.run_ui(egui::RawInput::default(), |ui| app.qgis_import(ui));
        let rendered = format!("{:?}", output.shapes);
        output.drop_without_applying_deltas();
        rendered
    }

    #[test]
    fn qgis_preview_does_not_render_url_credentials() {
        let connections = crate::gis::qgis::parse(r#"<qgsWMSConnections>
            <wms name="Besloten" url="https://example.invalid/wms?password=SYNTHETIC_VALUE"/>
            <wms name="Openbaar" url="https://public.invalid/wms"/>
        </qgsWMSConnections>"#).unwrap();
        let rendered = render(connections);
        assert!(rendered.contains("public.invalid"), "de echte voorvertoning moet gevuld zijn");
        assert!(!rendered.contains("SYNTHETIC_VALUE"));
    }

    #[test]
    fn azure_maps_subscription_keys_do_not_render() {
        let connections = crate::gis::qgis::parse(include_str!("../../tests/fixtures/qgis/azure-maps.xml")).unwrap();
        assert_eq!(connections.len(), 3);
        let public = crate::gis::qgis::parse(r#"<qgsXYZTilesConnections><xyztiles name="Openbaar" url="https://public.invalid/{z}/{x}/{y}.png"/></qgsXYZTilesConnections>"#).unwrap().remove(0);
        let mut failures = Vec::new();
        for c in connections {
            let name = c.server.name.clone();
            let rendered = render(vec![c, public.clone()]);
            assert!(rendered.contains("public.invalid"), "de echte voorvertoning moet gevuld zijn");
            let leaked = rendered.contains("SYNTHETIC_VALUE");
            println!("{name}: gevoelige waarde in voorvertoning={leaked}");
            if leaked {
                failures.push(name);
            }
        }
        assert!(failures.is_empty(), "Zichtbaar in de voorvertoning: {}", failures.join(", "));
    }

    fn check_auth_cases(cases: Vec<crate::gis::qgis::auth_test_support::Case>) {
        let public = crate::gis::qgis::parse(r#"<qgsWMSConnections><wms name="Openbaar" url="https://public.invalid/wms"/></qgsWMSConnections>"#).unwrap().remove(0);
        let mut failures = Vec::new();
        for case in cases {
            let name = case.connection.server.name.clone();
            let url = case.connection.server.url.clone();
            let rendered = render(vec![case.connection, public.clone()]);
            assert!(rendered.contains("public.invalid"), "de echte voorvertoning moet gevuld zijn");
            let leaked = crate::gis::qgis::auth_test_support::contains_test_secret(&rendered);
            let public_visible = !url.is_empty() && rendered.contains(&url);
            println!("{name}: verwacht blokkade={}, gevoelige waarde zichtbaar={leaked}, publieke URL zichtbaar={public_visible}", case.blocked);
            if leaked || (!case.blocked && !public_visible) { failures.push(name); }
        }
        assert!(failures.is_empty(), "Onjuiste voorvertoning: {}", failures.join(", "));
    }

    #[test]
    fn ordnance_survey_keys_do_not_render() {
        check_auth_cases(crate::gis::qgis::auth_test_support::os_cases());
    }

    #[test]
    fn geoserver_and_here_credentials_do_not_render() {
        check_auth_cases(crate::gis::qgis::auth_test_support::review_cases());
    }

    #[test]
    fn audited_credentials_do_not_render_and_public_urls_stay_visible() {
        check_auth_cases(crate::gis::qgis::auth_test_support::audited_cases());
    }
}

impl App {
    pub(super) fn reset_window(&mut self) {
        self.map.reset_window();
        self.raster.preview_texture = None;
    }

    pub(super) fn configure_window(ctx: &egui::Context) {
        egui_extras::install_image_loaders(ctx);
        ctx.set_fonts(fonts_with_arrows());
        let mut visuals = egui::Visuals::dark();
        visuals.selection.bg_fill = ACCENT;
        visuals.hyperlink_color = ACCENT;
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_visuals_of(egui::Theme::Dark, visuals);
        ctx.all_styles_mut(|s| {
            s.spacing.scroll = egui::style::ScrollStyle::solid();
            s.spacing.item_spacing = Vec2::new(8.0, 6.0);
            s.spacing.button_padding = Vec2::new(10.0, 4.0);
        });
    }

    pub(super) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT_WIDGET_SCOPE: AtomicU64 = AtomicU64::new(0);
        let site = bridge::site();
        let draft = site.clone().unwrap_or_else(||Site::for_region(crate::localisation::current()));
        Self {
            widget_scope: NEXT_WIDGET_SCOPE.fetch_add(1, Ordering::Relaxed),
            tab: if super::product() == Product::Civiel { Tab::Civiel } else { Tab::Location },
            has_site: site.is_some(),
            map: MapView::new([draft.lon, draft.lat], 15.0),
            draft,
            placed: false,
            saved_draft_base: site,
            fit_pending: true,
            storing_site: None,
            message: None,
            loc: LocationPage::default(),
            raster: RasterPage { server: None, menu: None, caps_job: None, layer: None, filter: String::new(), format: "image/png".into(), resolution: 0.25, fade: 0, preview: None, preview_texture: None, preview_job: None, run: None, question: None },
            wfs: WfsPage { server: None, caps: None, caps_job: None, ft: None, filter: String::new(), limit: 5000, fetch: None, result: None, preview: Vec::new(), label: String::new(), text_m: 1.0, aci: 2, clip: true, place: None },
            osm: OsmPage { on: THEMES.iter().map(|t| t.default_on).collect(), labels: true, text_m: 2.0, clip: true, fetch: None, fetched: None, run: None },
            pdok: PdokPage { on: PDOK.iter().map(|d| d.default_on).collect(), run: None },
            nlcs: NlcsPage::default(),
            ahn: AhnPage::default(),
            controle: ControlePage::default(),
            hoev: HoeveelhedenPage::default(),
            civiel_run: None,
            srv: ServersPage::default(),
            coords: CoordsPage { crs: "EPSG:4326".into(), xy: [4.660_612, 51.814_158], picked: None, job: None },
            servers: servers::all(),
            lib: Default::default(),
            files: Default::default(),
            svc: Default::default(),
            planning: Default::default(),
            compare: Default::default(),
            property: Default::default(),
        }
    }

    fn ok(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        bridge::info(&m);
        self.message = Some((true, m));
    }

    fn err(&mut self, msg: impl Into<String>) {
        self.message = Some((false, msg.into()));
    }

    fn reload_site(&mut self) {
        self.set_draft_base(bridge::site());
    }

    fn set_draft_base(&mut self, site: Option<Site>) {
        if self.saved_draft_base != site {
            self.raster.clear_preview();
            self.wfs.clear_features();
        }
        self.saved_draft_base = site;
        self.has_site = self.saved_draft_base.is_some();
        self.draft = self.saved_draft_base.clone()
            .unwrap_or_else(|| Site::for_region(crate::localisation::current()));
        self.placed = false;
        self.fit_pending = true;
    }

    fn place_draft(&mut self, place: impl FnOnce(&mut Site) -> Result<(), String>) {
        match place(&mut self.draft) {
            Ok(()) => self.placed = true,
            Err(e) => self.err(e),
        }
    }

    fn store_site(&mut self, site: Site, stored: &'static str) {
        self.hold_until_stored(move || bridge::save_site(&site).map(|_| stored.into()));
    }

    pub(super) fn hold_until_stored(&mut self, stored: impl FnOnce() -> Result<String, String> + Send + 'static) {
        self.storing_site = Some(Job::spawn(tr("Projectlocatie opslaan…", "Storing the project location…"), move |_| stored()));
    }

    pub(super) fn sync_site(&mut self, site: Option<Site>) {
        if self.saved_draft_base != site {
            self.set_draft_base(site);
        }
    }

    pub(super) fn handle_message(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::RegionalServices(region) => {
                self.svc.regional(region);
                self.tab = Tab::Services;
            }
            UiMsg::InfraLibrary => {
                self.tab = Tab::Library;
                self.lib.show_infra = true;
            }
            UiMsg::Show(tab) => {
                self.tab = tab;
                self.servers = servers::all();
                self.svc.refresh();
            }
            UiMsg::Picked { point, source_crs } => {
                self.tab = Tab::Coords;
                if let Ok(ll) = crs::transform(&source_crs, "EPSG:4326", point) {
                    self.coords.picked = Some(ll);
                    self.map.center = ll;
                }
                if let Ok(q) = crs::transform(&source_crs, &self.coords.crs, point) {
                    self.coords.xy = q;
                }
            }
            UiMsg::DrawingClosed(_) => unreachable!("handled by the workbench"),
            UiMsg::File(path, chosen) => {
                self.tab = Tab::Files;
                self.files.open(path, chosen);
            }
            UiMsg::Run(tab) => {
                self.tab = tab;
                match tab {
                    Tab::Controle => self.start_check(),
                    Tab::Hoeveelheden => self.start_quantities(),
                    _ => {}
                }
            }
            UiMsg::Property { property, group, only_selected } => {
                self.tab = Tab::Property;
                self.property.open(property.map(|property| (property, group)), only_selected);
            }
            UiMsg::Compare { path, draw } => {
                self.tab = Tab::Compare;
                self.compare.start_with(path, draw);
            }
            UiMsg::AskPointCloud { site, initial, cloud, plan } => {
                self.tab = Tab::Ahn;
                self.ahn.question = Some(CloudQuestion { request: cloud_request(&site, &initial), plan, from: CloudFrom::Ribbon(cloud) });
            }
            UiMsg::Klic(path) => {
                self.tab = Tab::Nlcs;
                self.nlcs.show_klic = Some(KlicPart::Heading);
                if let Some(path) = path {
                    self.nlcs.klic_path = path.to_string_lossy().into_owned();
                    self.load_klic();
                }
            }
        }
    }

    fn saved_site(&mut self, ui: &mut egui::Ui) -> Option<Site> {
        let s = bridge::site();
        if s.is_none() {
            group(ui, tr("Projectlocatie ontbreekt", "Project location missing"), |ui| {
                ui.colored_label(WARN, tr("Deze tekening heeft nog geen projectlocatie. Stel die eerst in.", "Set a project location for this drawing first."));
                if ui.button(tr("Geografische locatie instellen…", "Set geographic location…")).clicked() {
                    self.tab = Tab::Location;
                }
            });
        }
        s
    }

    fn map_section(&mut self, ui: &mut egui::Ui, site: Option<&Site>, marker: Option<LonLat>, image: Option<&(TextureHandle, [LonLat; 4])>, lines: &[(Vec<LonLat>, Color32)]) -> Option<MapEvent> {
        let ring = site.and_then(site_ring);
        let height = ui.ctx().content_rect().height();
        let map_h = if self.tab == Tab::Location { (height * 0.62).min(height - 340.0).max(180.0) } else { MAP_H };
        if self.fit_pending {
            if let Some(r) = &ring {
                self.map.fit(r, Vec2::new(ui.available_width(), map_h));
                self.fit_pending = false;
            }
        }
        let mut event = None;
        let draws_area = self.tab == Tab::Location;
        group(ui, tr("Kaart", "Map"), |ui| {
            ui.horizontal(|ui| {
                if draws_area {
                    ui.add(egui::Button::image_and_text(icon("area"), tr("Gebied tekenen", "Draw area")).selected(self.map.area_mode))
                        .on_hover_text(tr("Sleep op de kaart een rechthoek als importgebied (of houd Shift ingedrukt)", "Drag a rectangle on the map to set the import area (or hold Shift)"))
                        .clicked()
                        .then(|| self.map.area_mode = !self.map.area_mode);
                }
                if ui.add_enabled(ring.is_some(), egui::Button::new(tr("Zoom naar gebied", "Zoom to area"))).clicked() {
                    if let Some(r) = &ring {
                        self.map.fit(r, Vec2::new(ui.available_width(), map_h));
                    }
                }
                if let Some(h) = self.map.hover() {
                    let mut txt = format!("{:.6}° N  {:.6}° O", h[1], h[0]);
                    if let Some(s) = site {
                        if let Ok(p) = crs::transform("EPSG:4326", &s.crs, h) {
                            txt.push_str(&format!("   |   {}  X {:.1}  Y {:.1}", s.crs, p[0], p[1]));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(txt).monospace().small().weak());
                    });
                }
            });
            event = self.map.show(ui, map_h, Overlay { marker, bbox: ring.clone(), image: image.map(|(t, c)| (t, *c)), lines }, draws_area);
        });
        event
    }

    fn location(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.loc.search_crs != self.draft.crs {
            self.loc.search_crs.clone_from(&self.draft.crs);
            self.loc.search = None;
            self.loc.suggest = None;
            self.loc.hits.clear();
            self.loc.hits_for.clear();
            self.loc.typed_at = self.loc.popup.then(std::time::Instant::now);
        }
        if let Some(r) = poll(&mut self.loc.search) {
            match r {
                Ok(h) => {
                    self.loc.hits = h;
                    self.loc.hits_for = self.loc.query.trim().to_string();
                    self.loc.hits_full = true;
                    self.loc.highlight = None;
                    self.loc.popup = true;
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.loc.suggest) {
            if let Ok((q, h)) = r {
                if q == self.loc.query.trim() && !(self.loc.hits_full && self.loc.hits_for == q) {
                    self.loc.hits = h;
                    self.loc.hits_for = q;
                    self.loc.hits_full = false;
                    self.loc.highlight = None;
                }
            }
        }
        let q = self.loc.query.trim().to_string();
        if let Some(t) = self.loc.typed_at {
            let wait = std::time::Duration::from_millis(300);
            if t.elapsed() < wait {
                ctx.request_repaint_after(wait - t.elapsed());
            } else if self.loc.suggest.is_none() {
                self.loc.typed_at = None;
                if q.chars().count() >= 3 && q != self.loc.hits_for {
                    let (q2, system) = (q.clone(), self.draft.crs.clone());
                    self.loc.suggest = Some(Job::spawn(tr("Suggesties…", "Suggestions…"), move |_| geocode::suggest(&q2, &system).map(|h| (q2, h))));
                }
            }
        }
        if let Some(r) = poll(&mut self.loc.crs_job) {
            match r {
                Ok(info) if info.proj4.contains("+proj=longlat") => self.err(tr("Kies een geprojecteerd stelsel (in meters) als projectstelsel.", "Choose a projected coordinate system (in metres) for the project.")),
                Ok(info) => self.place_draft(|site| site.choose_crs(&info.code)),
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.loc.apply) {
            match r {
                Ok(m) => {
                    self.reload_site();
                    self.ok(m);
                }
                Err(e) => self.err(e),
            }
        }
        if self.loc.apply.is_some() {
            ui.disable();
        }

        page_header(ui, "location", tr("Geografische locatie instellen", "Set geographic location"), tr("Kies de projectlocatie op de kaart of zoek een adres; teken of typ de begrenzing van het importgebied.", "Pick the project location on the map or search for an address. Draw or enter the import area bounds."));
        let draft = self.draft.clone();
        match self.map_section(ui, Some(&draft), Some([draft.lon, draft.lat]), None, &[]) {
            Some(MapEvent::Clicked(ll)) => self.place_draft(|site| {
                bridge::place(site, Place::Degrees { lon: ll[0], lat: ll[1], country: "" })?;
                site.label = crate::lang::tr_format!("Kaartpunt {:.5}, {:.5}", "Map point {:.5}, {:.5}", ll[1], ll[0]);
                Ok(())
            }),
            Some(MapEvent::RectDrawn(a, b)) => {
                let mut next = self.draft.clone();
                let middle = Place::Degrees { lon: (a[0] + b[0]) / 2.0, lat: (a[1] + b[1]) / 2.0, country: "" };
                let drawn = bridge::place(&mut next, middle).and_then(|()| {
                    let [pa, pb] = [crs::transform("EPSG:4326", &next.crs, a)?, crs::transform("EPSG:4326", &next.crs, b)?];
                    next.set_origin(((pa[0] + pb[0]) / 2.0).round(), ((pa[1] + pb[1]) / 2.0).round())?;
                    let unit = next.crs_unit_in_metres();
                    let width = ((pa[0] - pb[0]).abs() * unit).round().max(10.0);
                    let height = ((pa[1] - pb[1]).abs() * unit).round().max(10.0);
                    next.set_size_in_metres(width, height);
                    next.label = crate::lang::tr_format!("Getekend gebied {} × {} m", "Drawn area {} × {} m", width, height);
                    Ok(())
                });
                match drawn {
                    Ok(()) => {
                        self.draft = next;
                        self.placed = true;
                        self.map.area_mode = false;
                    }
                    Err(e) => self.err(e),
                }
            }
            None => {}
        }

        let mut field: Option<egui::Rect> = None;
        let mut pick: Option<usize> = None;
        let mut search_all = false;
        group(ui, tr("Locatie", "Location"), |ui| {
            egui::Grid::new("loc").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                ui.label(tr("Zoek plaats / adres", "Find a place or address"));
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.loc.query)
                            .hint_text(tr("adres, plaats, perceel, straat — of 51.814, 4.660 / RD 104885 425320", "address, place, parcel, street or 51.814, 4.660 / RD 104885 425320"))
                            .desired_width(ui.available_width() - 90.0),
                    );
                    field = Some(edit.rect);
                    if edit.changed() {
                        self.loc.search = None;
                        self.loc.typed_at = Some(std::time::Instant::now());
                        self.loc.popup = !self.loc.query.trim().is_empty();
                        self.loc.highlight = None;
                        if self.loc.query.trim().is_empty() {
                            self.loc.hits.clear();
                            self.loc.hits_for.clear();
                        }
                    }
                    if edit.gained_focus() && !self.loc.hits.is_empty() {
                        self.loc.popup = true;
                    }
                    if edit.has_focus() || edit.lost_focus() {
                        let (down, up, esc, enter) = ui.input(|i| (i.key_pressed(egui::Key::ArrowDown), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::Enter)));
                        let n = if self.loc.hits_for == self.loc.query.trim() { self.loc.hits.len() } else { 0 };
                        if down && n > 0 {
                            self.loc.popup = true;
                            self.loc.highlight = Some(self.loc.highlight.map_or(0, |h| (h + 1).min(n - 1)));
                        }
                        if up {
                            self.loc.highlight = self.loc.highlight.and_then(|h| h.checked_sub(1));
                        }
                        if esc {
                            self.loc.popup = false;
                        }
                        if enter && edit.lost_focus() {
                            match self.loc.highlight.filter(|h| self.loc.popup && *h < n) {
                                Some(h) => pick = Some(h),
                                None => search_all = true,
                            }
                        }
                    }
                    let typed = !self.loc.query.trim().is_empty();
                    if ui.add_enabled(self.loc.search.is_none() && typed, egui::Button::new(tr("Zoeken", "Search"))).on_hover_text(tr("In Nederland (PDOK) en wereldwijd (OpenStreetMap)", "In the Netherlands (PDOK) and worldwide (OpenStreetMap)")).on_disabled_hover_text(tr("Typ eerst een adres, plaats of coördinaten", "Enter an address, place or coordinates first")).clicked() {
                        search_all = true;
                    }
                });
                ui.end_row();

                ui.label(tr("Coördinatenstelsel (CRS)", "Coordinate reference system (CRS)"));
                ui.horizontal(|ui| {
                    let suggested = crs::suggest(self.draft.lon, self.draft.lat);
                    let mut list = crs::builtin_list();
                    for c in [&suggested, &self.draft.crs] {
                        if !list.iter().any(|i| &i.code == c) {
                            if let Some(i) = crs::known(c) {
                                list.push(i);
                            }
                        }
                    }
                    let current = crs::known(&self.draft.crs).map(|i| format!("{} — {}", i.code, i.name)).unwrap_or(self.draft.crs.clone());
                    let mut chosen = None;
                    egui::ComboBox::from_id_salt("crs").width(340.0).height(420.0).selected_text(current).show_ui(ui, |ui| {
                        for i in list.iter().filter(|i| !i.proj4.contains("+proj=longlat")) {
                            let star = if i.code == suggested { tr("  ★ aanbevolen", "  ★ recommended") } else { "" };
                            if ui.selectable_label(i.code == self.draft.crs, format!("{} — {} ({}){star}", i.code, i.name, i.region)).clicked() {
                                chosen = Some(i.code.clone());
                            }
                        }
                    });
                    if let Some(c) = chosen {
                        self.place_draft(|site| site.choose_crs(&c));
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.loc.custom_epsg).hint_text(tr("EPSG-code", "EPSG code")).desired_width(80.0));
                    if ui.add_enabled(self.loc.crs_job.is_none() && !self.loc.custom_epsg.trim().is_empty(), egui::Button::new(tr("Laden", "Load"))).on_hover_text(tr("Zoek de code op in de ingebouwde EPSG- en ESRI-tabel", "Look the code up in the built-in EPSG and ESRI table")).clicked() {
                        let code = self.loc.custom_epsg.clone();
                        self.loc.crs_job = Some(Job::spawn(tr("Stelsel laden…", "Loading CRS…"), move |_| crs::ensure(&code)));
                    }
                });
                ui.end_row();

                if let Some(caution) = self.draft.position_caution(&crs::Placement::default()) {
                    ui.label("");
                    ui.colored_label(WARN, caution);
                    ui.end_row();
                }

                ui.label(tr("Breedtegraad / lengtegraad", "Latitude / longitude"));
                ui.horizontal(|ui| {
                    let (mut lat, mut lon) = (self.draft.lat, self.draft.lon);
                    let a = ui.add(egui::DragValue::new(&mut lat).speed(0.0001).fixed_decimals(7).prefix("lat "));
                    let b = ui.add(egui::DragValue::new(&mut lon).speed(0.0001).fixed_decimals(7).prefix("lon "));
                    if a.changed() || b.changed() {
                        self.place_draft(|site| bridge::place(site, Place::Degrees { lon, lat, country: "" }));
                    }
                });
                ui.end_row();

                ui.label(tr("Omschrijving", "Description"));
                ui.add(egui::TextEdit::singleline(&mut self.draft.label).desired_width(f32::INFINITY));
                ui.end_row();
            });
        });

        if let Some(rect) = field {
            if let Some(i) = self.search_popup(ui, rect) {
                pick = Some(i);
            }
        }
        if search_all && !self.loc.query.trim().is_empty() && self.loc.search.is_none() {
            let q = self.loc.query.trim().to_string();
            self.loc.popup = true;
            self.loc.typed_at = None;
            let system = self.draft.crs.clone();
            self.loc.search = Some(Job::spawn(tr("Zoeken…", "Searching…"), move |_| geocode::search(&q, &system)));
        }
        if let Some(i) = pick {
            self.pick_hit(i);
        }

        group(ui, tr("Begrenzing en plaatsing", "Bounds and placement"), |ui| {
            egui::Grid::new("bbox").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                if self.draft.crs_unit_in_metres() == 1.0 && !crs::is_geographic(&self.draft.crs) {
                    ui.label(tr("Basispunt X / Y (m)", "Origin X / Y (m)"));
                } else {
                    ui.label(format!("{} X / Y ({})", tr("Basispunt", "Origin"), self.draft.crs));
                }
                ui.horizontal(|ui| {
                    let (mut e, mut n) = (self.draft.origin_e, self.draft.origin_n);
                    let a = ui.add(egui::DragValue::new(&mut e).speed(1.0).fixed_decimals(3).prefix("X "));
                    let b = ui.add(egui::DragValue::new(&mut n).speed(1.0).fixed_decimals(3).prefix("Y "));
                    if a.changed() || b.changed() {
                        self.place_draft(|site| bridge::place(site, Place::Coordinates([e, n])));
                    }
                });
                ui.end_row();
                ui.label(tr("Begrenzing breedte × hoogte (m)", "Area width × height (m)"));
                ui.horizontal(|ui| {
                    let [mut width, mut height] = self.draft.size_in_metres();
                    let width_edit = ui.add(egui::DragValue::new(&mut width).speed(10.0).range(10.0..=20_000.0).clamp_existing_to_range(false));
                    ui.label("×");
                    let height_edit = ui.add(egui::DragValue::new(&mut height).speed(10.0).range(10.0..=20_000.0).clamp_existing_to_range(false));
                    if width_edit.changed() || height_edit.changed() {
                        self.draft.set_size_in_metres(width, height);
                    }
                    for s in [250.0, 500.0, 1000.0, 2000.0] {
                        if ui.small_button(format!("{s:.0}")).clicked() {
                            self.draft.set_size_in_metres(s, s);
                        }
                    }
                });
                ui.end_row();
                ui.label(tr("Coördinaten in de tekening", "Coordinates in the drawing"));
                ui.vertical(|ui| {
                    ui.radio_value(&mut self.draft.absolute, true, tr("Absoluut — CRS-coördinaten (bijv. RD) direct in de tekening", "Absolute — use CRS coordinates (e.g. RD) directly in the drawing"));
                    ui.radio_value(&mut self.draft.absolute, false, tr("Relatief — basispunt = 0,0", "Relative — origin = 0,0"));
                });
                ui.end_row();
                ui.label(tr("Na opslaan", "After saving"));
                ui.vertical(|ui| {
                    ui.checkbox(&mut self.loc.geo_origin, tr("Basispunt-markering in de tekening plaatsen (GeoOrigin)", "Place an origin marker in the drawing (GeoOrigin)"));
                    ui.checkbox(&mut self.loc.aerial, tr("Luchtfoto importeren (PDOK in NL, Sentinel-2 elders)", "Import aerial imagery (PDOK in the Netherlands, Sentinel-2 elsewhere)"));
                });
                ui.end_row();
            });
            let units = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
            ui.label(RichText::new(tr_format!(
                "Tekeneenheid: {} (INSUNITS){}", "Drawing unit: {} (INSUNITS){}",
                if (units - 1.0).abs() < 1e-9 { tr("meter", "metre").to_string() } else if (units - 1000.0).abs() < 1e-9 { tr("millimeter", "millimetre").into() } else { tr_format!("{units} per meter", "{units} per metre") },
                if self.has_site { "" } else { tr(" · deze tekening heeft nog geen projectlocatie", " · this drawing has no project location yet") }
            )).small().weak());
        });

    }

    fn search_popup(&mut self, ui: &mut egui::Ui, field: egui::Rect) -> Option<usize> {
        let busy = self.loc.search.is_some() || self.loc.suggest.is_some();
        let q = self.loc.query.trim().to_string();
        let current = !self.loc.hits.is_empty() && self.loc.hits_for == q;
        let nothing = self.loc.hits_full && self.loc.hits_for == q && self.loc.hits.is_empty();
        if !self.loc.popup || q.is_empty() || !(current || busy || nothing || q.chars().count() >= 3) {
            return None;
        }
        let mut picked = None;
        let width = field.width() + 90.0;
        let rows = if current { self.loc.hits.len() } else { 1 };
        let needed = rows as f32 * 40.0 + 70.0;
        let screen = ui.ctx().content_rect();
        let below = screen.bottom() - field.bottom() - 10.0;
        let above = field.top() - screen.top() - 10.0;
        let (pos, pivot, room) = if needed <= below || below >= above {
            (field.left_bottom() + Vec2::new(0.0, 4.0), egui::Align2::LEFT_TOP, below)
        } else {
            (field.left_top() - Vec2::new(0.0, 4.0), egui::Align2::LEFT_BOTTOM, above)
        };
        let area = egui::Area::new(ui.make_persistent_id("open-infra-geo-suggest"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(pos)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    ui.set_width(width);
                    egui::ScrollArea::vertical().max_height((room - 60.0).max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
                    if current {
                        let first = self.loc.hits[0].source;
                        let mut order: Vec<usize> = (0..self.loc.hits.len()).filter(|i| self.loc.hits[*i].source == first).collect();
                        order.extend((0..self.loc.hits.len()).filter(|i| self.loc.hits[*i].source != first));
                        let groups = order.iter().map(|i| self.loc.hits[*i].source).collect::<std::collections::BTreeSet<_>>().len();
                        let mut last_source = "";
                        for i in order {
                            let h = &self.loc.hits[i];
                            if groups > 1 && h.source != last_source {
                                let title = match h.source {
                                    "PDOK" => tr("NEDERLAND · PDOK", "NETHERLANDS · PDOK"),
                                    "OSM" => tr("WERELDWIJD · OPENSTREETMAP", "WORLDWIDE · OPENSTREETMAP"),
                                    _ => tr("INVOER", "INPUT"),
                                };
                                ui.add_space(if last_source.is_empty() { 0.0 } else { 4.0 });
                                ui.label(RichText::new(title).small().strong().color(ACCENT));
                                last_source = h.source;
                            }
                            if hit_row(ui, h, self.loc.highlight == Some(i)).clicked() {
                                picked = Some(i);
                            }
                        }
                    } else if nothing {
                        ui.label(RichText::new(tr_format!("Niets gevonden voor \"{q}\".", "No results for \"{q}\".")).weak());
                    }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if busy {
                            ui.spinner();
                            ui.label(RichText::new(if self.loc.search.is_some() { tr("Zoeken in Nederland en wereldwijd…", "Searching in the Netherlands and worldwide…") } else { tr("Suggesties…", "Suggestions…") }).small().weak());
                        } else if self.loc.hits_full {
                            ui.label(RichText::new(tr("Pijltjes en Enter om te kiezen · Esc sluit", "Arrow keys and Enter to select · Esc to close")).small().weak());
                        } else {
                            ui.label(RichText::new(tr("Enter of Zoeken: ook wereldwijd zoeken (OpenStreetMap) · pijltjes om te kiezen · Esc sluit", "Enter or Search to include worldwide results (OpenStreetMap) · arrow keys to select · Esc to close")).small().weak());
                        }
                    });
                });
            });
        let clicked_outside = ui.ctx().input(|i| i.pointer.any_click() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p) && !field.expand2(Vec2::new(90.0, 0.0)).contains(p)));
        if clicked_outside {
            self.loc.popup = false;
        }
        picked
    }

    fn pick_hit(&mut self, i: usize) {
        let Some(h) = self.loc.hits.get(i).cloned() else { return };
        let at = match &h.projected {
            Some((code, xy)) if *code == self.draft.crs => Place::Coordinates(*xy),
            _ => Place::Degrees { lon: h.lon, lat: h.lat, country: &h.country },
        };
        if let Err(e) = bridge::place(&mut self.draft, at) {
            self.err(e);
            return;
        }
        self.draft.label = h.label.clone();
        self.placed = true;
        self.map.center = [h.lon, h.lat];
        self.fit_pending = true;
        self.loc.query = h.label.clone();
        self.loc.hits_for = h.label.clone();
        self.loc.popup = false;
        self.loc.highlight = None;
        self.loc.typed_at = None;
        let code = &self.draft.crs;
        self.message = Some((true, tr_format!("Locatie: {} — stelsel {code}. Klik op OK om op te slaan.", "Location: {} · CRS {code}. Click OK to save.", h.label)));
    }

    fn select_raster_service(&mut self, server: MapServer, menu: Option<WmsMenu>, choice: Option<&str>) {
        self.raster.clear_preview();
        self.raster.filter.clear();
        self.raster.menu = None;
        self.raster.layer = None;
        self.raster.caps_job = None;
        self.raster.resolution = if server.kind == ServerKind::Xyz { 0.5 } else { 0.25 };
        if let Some(menu) = menu {
            self.set_wms_menu(menu, choice);
        } else if server.kind == ServerKind::Wms {
            let (url, preset) = (server.url.clone(), server.default_layer.clone());
            self.raster.caps_job = Some(Job::spawn(tr("Capabilities ophalen…", "Fetching capabilities…"), move |_| WmsMenu::fetch(&url, &preset)));
        }
        self.raster.server = Some(server);
    }

    fn set_wms_menu(&mut self, menu: WmsMenu, choice: Option<&str>) {
        match menu.selected(choice) {
            Ok(layer) => {
                self.raster.format = raster::default_format(&menu.caps, &layer.name);
                self.raster.layer = Some(layer);
                self.message = Some((true, tr_format!("{} lagen (WMS {}).", "{} layers (WMS {}).", menu.caps.layers.len(), menu.caps.version)));
            }
            Err(e) => self.err(e),
        }
        self.raster.menu = Some(menu);
    }

    fn raster(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if let Some(r) = poll(&mut self.raster.caps_job) {
            match r {
                Ok(menu) => self.set_wms_menu(menu, None),
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.raster.preview_job) {
            match r {
                Ok(p) => {
                    self.raster.preview = Some(p);
                    self.raster.preview_texture = None;
                    self.message = Some((true, tr("Voorbeeld getoond op de kaart.", "Preview shown on the map.").into()));
                }
                Err(e) => self.err(tr_format!("Test mislukt: {e}", "Test failed: {e}")),
            }
        }
        page_header(ui, "map", tr("Rasterdata laden met WMS / TMS", "Load raster data with WMS / TMS"), tr("Luchtfoto's, kaarten en hoogtebeelden als onderlegger in de tekening.", "Aerial imagery, maps and elevation imagery as drawing underlays."));
        let Some(site) = self.saved_site(ui) else { return };
        let preview = self.raster.preview.as_ref().map(|p| {
            self.raster.preview_texture.get_or_insert_with(|| {
                let image = egui::ColorImage::from_rgba_unmultiplied(p.size, &p.rgba);
                (ctx.load_texture("wms-preview", image, egui::TextureOptions::LINEAR), p.corners)
            }).clone()
        });
        self.map_section(ui, Some(&site), None, preview.as_ref(), &[]);

        group(ui, tr("Webserver / verzoek", "Web server / request"), |ui| {
            egui::Grid::new("wms").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                ui.label(tr("Voorgedefinieerde server", "Predefined server"));
                if let Some(s) = server_combo(ui, "wms_srv", &self.servers, &[ServerKind::Wms, ServerKind::Xyz], self.raster.server.as_ref()) {
                    self.select_raster_service(s, None, None);
                }
                ui.end_row();
                if let Some(s) = &self.raster.server {
                    ui.label(tr("Bron", "Source"));
                    ui.label(RichText::new(format!("{}  ·  {}", s.attribution, s.url)).small().weak());
                    ui.end_row();
                }
                if let Some(j) = &self.raster.caps_job {
                    ui.label("");
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(j.status());
                    });
                    ui.end_row();
                }
                if let Some(menu) = &self.raster.menu {
                    ui.label(tr("Laag", "Layer"));
                    ui.label(RichText::new(self.raster.layer.as_ref().map(|l| wms_label(&l.title, &l.name)).unwrap_or_else(|| tr("— kies hieronder —", "— choose below —").into())).strong());
                    ui.end_row();
                    ui.label(tr("Formaat", "Format"));
                    egui::ComboBox::from_id_salt("fmt").selected_text(self.raster.format.clone()).show_ui(ui, |ui| {
                        for f in menu.caps.formats.iter().filter(|f| f.starts_with("image/png") || f.starts_with("image/jpeg")) {
                            ui.selectable_value(&mut self.raster.format, f.clone(), f);
                        }
                    });
                    ui.end_row();
                }
            });
            if let Some(menu) = &self.raster.menu {
                ui.add_space(4.0);
                ui.add(egui::TextEdit::singleline(&mut self.raster.filter).hint_text(tr_format!("Filter {} lagen…", "Filter {} layers…", menu.caps.layers.len())).desired_width(f32::INFINITY));
                let mut chosen = None;
                list_frame(ui, 170.0, "wms_layers", |ui| {
                    let f = self.raster.filter.to_lowercase();
                    for l in menu.layers().filter(|l| f.is_empty() || l.name.to_lowercase().contains(&f) || l.title.to_lowercase().contains(&f)) {
                        let sel = self.raster.layer.as_ref().is_some_and(|x| x.name == l.name);
                        let reproj = !l.crs.is_empty() && !l.crs.iter().any(|c| c == &site.crs || raster::wms_transform(c) == site.crs);
                        let txt = format!("{}{}", wms_label(&l.title, &l.name), if reproj { tr("   · herprojectie", "   · reprojection") } else { "" });
                        if ui.selectable_label(sel, txt).clicked() {
                            chosen = Some(l.clone());
                        }
                    }
                });
                if let Some(l) = chosen {
                    if self.raster.layer.is_none() {
                        self.message = None;
                    }
                    self.raster.format = raster::default_format(&menu.caps, &l.name);
                    self.raster.layer = Some(l);
                    self.raster.clear_preview();
                }
            }
        });

        if self.raster.server.is_some() {
            group(ui, tr("Import-instellingen", "Import settings"), |ui| {
                egui::Grid::new("wms_imp").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                    ui.label(tr("Resolutie", "Resolution"));
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut self.raster.resolution).speed(0.01).range(0.02..=100.0).suffix(" m/px"));
                        for r in [0.08, 0.25, 0.5, 1.0] {
                            if ui.small_button(format!("{r}")).clicked() {
                                self.raster.resolution = r;
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Pixels");
                    let [w, h] = raster_page_px(&site, self.raster.resolution, self.raster.server.as_ref());
                    let at_most = self.raster.server.as_ref().is_some_and(|s| s.kind == ServerKind::Xyz && crate::gis::arcgis::is_tile_cache(&s.url));
                    let bound = if at_most { tr("ten hoogste ", "at most ") } else { "" };
                    let [width, height] = site.rounded_size_in_metres();
                    ui.label(RichText::new(tr_format!("{bound}{w:.0} × {h:.0} px voor {} × {} m", "{bound}{w:.0} × {h:.0} px for {} × {} m", width, height)).weak());
                    ui.end_row();
                    if let Some(limit) = raster_limit(&raster_request(&self.raster, &site)) {
                        ui.label("");
                        ui.vertical(|ui| {
                            let millions = hoogte::millions(limit.size.pixels());
                            ui.colored_label(WARN, tr_format!(
                                "Zeer groot aantal pixels ({millions} miljoen). Dit kan veel werkgeheugen kosten.",
                                "Very large number of pixels ({millions} million). This can use a lot of memory.",
                            ));
                            let fit = hoogte::decimal(raster_pitch_in_metres(&site, limit.fit));
                            ui.label(RichText::new(tr_format!(
                                "Bij OK en importeren kiest u: grover ({fit} m/px) of toch alle pixels.",
                                "When you click OK and import, you choose: coarser ({fit} m/px) or all pixels anyway.",
                            )).small().weak());
                        });
                        ui.end_row();
                    }
                    ui.label(tr("Vervagen", "Fade"));
                    ui.add(egui::Slider::new(&mut self.raster.fade, 0..=80).suffix(" %"));
                    ui.end_row();
                    ui.label(tr("Laag in tekening", "Layer in drawing"));
                    let name = match (&self.raster.server, &self.raster.layer) {
                        (Some(s), _) if s.kind == ServerKind::Xyz => crate::emit::layer_name("GIS", &s.name),
                        (Some(_), Some(l)) if l.name.contains(',') => self.raster.menu.as_ref().and_then(|m| m.combination_name.clone()).unwrap_or_default(),
                        (Some(_), Some(l)) => crate::emit::layer_name("GIS-WMS", &l.title),
                        _ => "—".into(),
                    };
                    ui.label(RichText::new(name).monospace());
                    ui.end_row();
                });
            });
        }

    }

    fn select_wfs_service(&mut self, server: MapServer, caps: Option<WfsCaps>, choice: Option<&str>) {
        self.wfs.clear_features();
        self.wfs.filter.clear();
        self.wfs.caps = None;
        self.wfs.ft = None;
        self.wfs.caps_job = None;
        let url = server.url.clone();
        self.wfs.server = Some(server);
        if let Some(c) = caps {
            self.set_wfs_types(c, choice);
        } else {
            self.wfs.caps_job = Some(Job::spawn(tr("Capabilities ophalen…", "Fetching capabilities…"), move |_| caps::fetch_wfs(&url)));
        }
    }

    fn set_wfs_types(&mut self, c: WfsCaps, choice: Option<&str>) {
        let Some(server) = self.wfs.server.as_ref() else { return };
        match c.menu_type(choice, server) {
            Ok(t) => {
                self.wfs.ft = Some(t.clone());
                self.message = Some((true, tr_format!("{} objecttypen (WFS {}).", "{} feature types (WFS {}).", c.types.len(), c.version)));
            }
            Err(e) => self.err(e),
        }
        self.wfs.caps = Some(c);
    }

    fn wfs(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.wfs.caps_job) {
            match r {
                Ok(c) => self.set_wfs_types(c, None),
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.wfs.fetch) {
            match r {
                Ok((res, lines)) => {
                    let names = vector::property_names(&res.features);
                    const HINTS: &[&str] = &["perceelnummer", "huisnummer", "hectomtrng", "kmGeocodeT", "stt_naam", "naam", "name"];
                    self.wfs.label = HINTS.iter().find(|h| names.iter().any(|n| n == *h)).map(|h| h.to_string()).unwrap_or_default();
                    let color = aci_color(self.wfs.aci);
                    self.wfs.preview = lines.into_iter().map(|l| (l, color)).collect();
                    self.message = Some((true, res.with_gaps(tr_format!("{} objecten opgehaald{} — zie de kaart.", "{} features fetched{} — see the map.", res.features.len(), if res.truncated { tr(" (limiet bereikt)", " (limit reached)") } else { "" }))));
                    self.wfs.result = Some(res);
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.wfs.place) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }

        page_header(ui, "vector", tr("2D-vectordata laden met WFS", "Load 2D vector data with WFS"), tr("Percelen, panden, wegvakken, spoor en andere objecten als lijnen met labels.", "Parcels, buildings, road sections, railways and other features as lines with labels."));
        let Some(site) = self.saved_site(ui) else { return };
        let preview = std::mem::take(&mut self.wfs.preview);
        self.map_section(ui, Some(&site), None, None, &preview);
        self.wfs.preview = preview;

        group(ui, tr("Webserver / verzoek", "Web server / request"), |ui| {
            egui::Grid::new("wfs").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                ui.label(tr("Voorgedefinieerde server", "Predefined server"));
                if let Some(s) = server_combo(ui, "wfs_srv", &self.servers, &[ServerKind::Wfs], self.wfs.server.as_ref()) {
                    self.select_wfs_service(s, None, None);
                }
                ui.end_row();
                if let Some(j) = &self.wfs.caps_job {
                    ui.label("");
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(j.status());
                    });
                    ui.end_row();
                }
                if let Some(_c) = &self.wfs.caps {
                    ui.label(tr("Objecttype", "Feature type"));
                    ui.label(RichText::new(self.wfs.ft.as_ref().map(|t| format!("{}  ({})", t.title, t.name)).unwrap_or_else(|| tr("— kies hieronder —", "— choose below —").into())).strong());
                    ui.end_row();
                    ui.label(tr("Max. aantal objecten", "Maximum number of features"));
                    if ui.add(egui::DragValue::new(&mut self.wfs.limit).speed(100).range(1..=200_000)).changed() {
                        self.wfs.clear_features();
                    }
                    ui.end_row();
                }
            });
            if let Some(c) = &self.wfs.caps {
                ui.add_space(4.0);
                ui.add(egui::TextEdit::singleline(&mut self.wfs.filter).hint_text(tr_format!("Filter {} objecttypen…", "Filter {} feature types…", c.types.len())).desired_width(f32::INFINITY));
                let mut chosen = None;
                list_frame(ui, 150.0, "wfs_types", |ui| {
                    let f = self.wfs.filter.to_lowercase();
                    for t in c.types.iter().filter(|t| f.is_empty() || t.name.to_lowercase().contains(&f) || t.title.to_lowercase().contains(&f)) {
                        let sel = self.wfs.ft.as_ref().is_some_and(|x| x.name == t.name);
                        if ui.selectable_label(sel, format!("{}   ({})", t.title, t.name)).clicked() {
                            chosen = Some(t.clone());
                        }
                    }
                });
                if let Some(t) = chosen {
                    if self.wfs.ft.is_none() {
                        self.message = None;
                    }
                    self.wfs.clear_features();
                    self.wfs.ft = Some(t);
                }
            }
        });

        group(ui, tr("Import-instellingen", "Import settings"), |ui| {
            egui::Grid::new("wfs_imp").num_columns(2).spacing([14.0, 7.0]).min_col_width(170.0).show(ui, |ui| {
                ui.label(tr("Label (attribuut)", "Label (attribute)"));
                let names = self.wfs.result.as_ref().map(|r| vector::property_names(&r.features)).unwrap_or_default();
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("wfs_label").selected_text(if self.wfs.label.is_empty() { tr("— geen —", "— none —").to_string() } else { self.wfs.label.clone() }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.wfs.label, String::new(), tr("— geen —", "— none —"));
                        for n in &names {
                            ui.selectable_value(&mut self.wfs.label, n.clone(), n);
                        }
                    });
                    if names.is_empty() {
                        ui.label(RichText::new(tr("eerst Test om attributen te zien", "Use Test to see attributes first")).small().weak());
                    }
                });
                ui.end_row();
                ui.label(tr("Teksthoogte", "Text height"));
                ui.add(egui::DragValue::new(&mut self.wfs.text_m).speed(0.1).range(0.05..=100.0).suffix(" m"));
                ui.end_row();
                ui.label(tr("Lijnkleur (laag)", "Line colour (layer)"));
                if aci_combo(ui, "wfs_aci", &mut self.wfs.aci) {
                    let c = aci_color(self.wfs.aci);
                    self.wfs.preview.iter_mut().for_each(|(_, col)| *col = c);
                }
                ui.end_row();
                ui.label(tr("Begrenzing", "Bounds"));
                if ui.checkbox(&mut self.wfs.clip, tr("Bijsnijden op het importgebied", "Clip to the import area")).changed() {
                    if let Some(result) = &self.wfs.result {
                        let color = aci_color(self.wfs.aci);
                        match vector::preview_lines(&site, &result.data_crs, &result.features, self.wfs.clip) {
                            Ok(lines) => self.wfs.preview = lines.into_iter().map(|l| (l, color)).collect(),
                            Err(e) => self.message = Some((false, e)),
                        }
                    }
                }
                ui.end_row();
            });
        });

    }

    fn osm(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.osm.fetch) {
            match r {
                Ok(f) => {
                    let n: usize = f.1.per_theme.iter().map(Vec::len).sum();
                    self.message = Some((true, tr_format!("{n} OpenStreetMap-objecten opgehaald — zie de kaart.", "{n} OpenStreetMap features fetched — see the map.")));
                    self.osm.fetched = Some(f);
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.osm.run) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }

        page_header(ui, "globe", tr("OpenStreetMap importeren", "Import OpenStreetMap"), tr("Wereldwijd: gebouwen, wegen, spoor, water, kunstwerken, leidingen en meer — elk thema op een eigen laag.", "Worldwide buildings, roads, railways, water, structures, utilities and more, with each theme on its own layer."));
        let Some(site) = self.saved_site(ui) else { return };
        let key = self.osm.key(&site);
        let fetched = self.osm.fetched.take();
        self.map_section(ui, Some(&site), None, None, fetched.as_ref().filter(|f| f.0 == key).map(|f| f.2.as_slice()).unwrap_or(&[]));
        self.osm.fetched = fetched;

        group(ui, tr("Thema's", "Themes"), |ui| {
            egui::Grid::new("osm").num_columns(3).spacing([14.0, 5.0]).show(ui, |ui| {
                for (i, t) in THEMES.iter().enumerate() {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 2.0, aci_color(t.aci));
                    ui.checkbox(&mut self.osm.on[i], tr(t.label, t.label_en));
                    ui.label(RichText::new(t.layer).monospace().small().weak());
                    ui.end_row();
                }
            });
        });
        group(ui, tr("Import-instellingen", "Import settings"), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.osm.labels, tr("Namen en huisnummers als tekst", "Names and house numbers as text"));
                ui.add(egui::DragValue::new(&mut self.osm.text_m).speed(0.1).range(0.1..=50.0).prefix(tr("hoogte ", "height ")).suffix(" m"));
            });
            ui.checkbox(&mut self.osm.clip, tr("Bijsnijden op het importgebied", "Clip to the import area"));
            ui.label(RichText::new(tr("Data © OpenStreetMap-bijdragers (ODbL). Gebouwen, wegen, spoor, water, kunstwerken en huisnummers via OpenFreeMap (OpenFreeMap © OpenMapTiles Data from OpenStreetMap, hooguit ongeveer een week oud, op enkele decimeters nauwkeurig); landgebruik, kabels, leidingen en terreingrenzen via de Overpass API, waarvan de publieke servers soms druk zijn.", "Data © OpenStreetMap contributors (ODbL). Buildings, roads, rail, water, structures and house numbers via OpenFreeMap (OpenFreeMap © OpenMapTiles Data from OpenStreetMap, up to about a week old, accurate to a few decimetres); land use, cables, pipelines and boundaries via the Overpass API, whose public servers can be busy.")).small().weak());
        });

    }

    fn pdok(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.pdok.run) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }
        page_header(ui, "pdok", tr("Nederlandse basisregistraties importeren (PDOK)", "Import Dutch reference datasets (PDOK)"), tr("Luchtfoto, kadaster, BAG, NWB en ProRail in één keer — kies wat u nodig hebt.", "Choose the aerial imagery, cadastre, BAG, NWB and ProRail data to import together."));
        let Some(site) = self.saved_site(ui) else { return };
        self.map_section(ui, Some(&site), None, None, &[]);
        if !(site.lon > 3.2 && site.lon < 7.3 && site.lat > 50.7 && site.lat < 53.7) {
            ui.colored_label(WARN, tr("Let op: de projectlocatie ligt buiten Nederland; PDOK levert hier geen data.", "The project location is outside the Netherlands, where PDOK does not provide data."));
        }
        let mut groups: Vec<&str> = Vec::new();
        for d in PDOK {
            let group = tr(d.group, d.group_en);
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        ui.columns(groups.len().max(1), |cols| {
            for (col, g) in cols.iter_mut().zip(&groups) {
                group(col, g, |ui| {
                    for (i, d) in PDOK.iter().enumerate().filter(|(_, d)| tr(d.group, d.group_en) == *g) {
                        ui.checkbox(&mut self.pdok.on[i], tr(d.label, d.label_en));
                    }
                });
            }
        });
    }

    fn coords(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.coords.job) {
            match r {
                Ok(info) if crs::is_geographic(&self.coords.crs) && self.coords.xy.iter().all(|v| v.is_finite()) && !crs::within_degrees(&self.coords.crs, self.coords.xy) => {
                    self.ok(tr_format!("De getallen zijn geen lengte- en breedtegraad in {}. Ze blijven staan en gelden nu in {}.", "The numbers are not a longitude and latitude in {}. They stay as typed and now count in {}.", self.coords.crs, info.code));
                    self.coords.crs = info.code;
                }
                Ok(info) => match crs::transform(&self.coords.crs, &info.code, self.coords.xy) {
                    Ok(q) => {
                        self.coords.xy = q;
                        self.coords.crs = info.code;
                    }
                    Err(e) => self.err(e),
                },
                Err(e) => self.err(e),
            }
        }
        page_header(ui, "point", tr("Coördinaten omrekenen", "Convert coordinates"), tr("Klik op de kaart, typ een coördinaat of gebruik \"Punt info\" in het lint om een punt in de tekening aan te wijzen.", "Click the map, enter coordinates or use Point info on the ribbon to pick a point in the drawing."));
        let site = bridge::site();
        let marker = self.coords.picked.or_else(|| crs::transform(&self.coords.crs, "EPSG:4326", self.coords.xy).ok());
        if let Some(MapEvent::Clicked(ll)) = self.map_section(ui, site.as_ref(), marker, None, &[]) {
            self.coords.picked = Some(ll);
            if let Ok(q) = crs::transform("EPSG:4326", &self.coords.crs, ll) {
                self.coords.xy = q;
            }
        }
        group(ui, tr("Invoer", "Input"), |ui| {
            let mut codes: Vec<String> = crs::builtin_list().into_iter().map(|i| i.code).collect();
            if let Some(s) = &site {
                if !codes.contains(&s.crs) {
                    codes.push(s.crs.clone());
                }
            }
            let geo = crs::is_geographic(&self.coords.crs);
            ui.horizontal(|ui| {
                ui.label(tr("Stelsel", "CRS"));
                let mut chosen = None;
                egui::ComboBox::from_id_salt("coord_crs").width(320.0).selected_text(crs::known(&self.coords.crs).map(|i| format!("{} — {}", i.code, i.name)).unwrap_or(self.coords.crs.clone())).show_ui(ui, |ui| {
                    for c in &codes {
                        if let Some(i) = crs::known(c) {
                            if ui.selectable_label(*c == self.coords.crs, format!("{} — {}", i.code, i.name)).clicked() {
                                chosen = Some(c.clone());
                            }
                        }
                    }
                });
                if let Some(c) = chosen {
                    self.coords.job = Some(Job::spawn("…", move |_| crs::ensure(&c)));
                }
                let a = ui.add(egui::DragValue::new(&mut self.coords.xy[0]).speed(if geo { 0.0001 } else { 1.0 }).fixed_decimals(if geo { 8 } else { 3 }).prefix(if geo { "lon " } else { "X " }));
                let b = ui.add(egui::DragValue::new(&mut self.coords.xy[1]).speed(if geo { 0.0001 } else { 1.0 }).fixed_decimals(if geo { 8 } else { 3 }).prefix(if geo { "lat " } else { "Y " }));
                if a.changed() || b.changed() {
                    self.coords.picked = None;
                }
            });
        });
        group(ui, tr("Resultaat", "Result"), |ui| {
            let mut targets: Vec<String> = vec!["EPSG:4326".into(), "EPSG:28992".into(), "EPSG:3857".into()];
            if let Some(s) = &site {
                targets.insert(1, s.crs.clone());
            }
            if let Ok(ll) = crs::transform(&self.coords.crs, "EPSG:4326", self.coords.xy) {
                targets.push(crs::utm_code_for(ll[0], ll[1]));
            }
            targets.dedup();
            egui::Grid::new("coord_out").num_columns(3).striped(true).spacing([18.0, 4.0]).show(ui, |ui| {
                for t in targets {
                    let Some(info) = crs::known(&t) else { continue };
                    ui.label(format!("{} — {}", info.code, info.name));
                    match crs::transform(&self.coords.crs, &t, self.coords.xy) {
                        Ok(p) if crs::is_geographic(&t) => {
                            ui.monospace(format!("lon {:.8}", p[0]));
                            ui.monospace(format!("lat {:.8}", p[1]));
                        }
                        Ok(p) => {
                            ui.monospace(format!("X {:.3}", p[0]));
                            ui.monospace(format!("Y {:.3}", p[1]));
                        }
                        Err(_) => {
                            ui.label("—");
                            ui.label("—");
                        }
                    }
                    ui.end_row();
                }
            });
        });
    }

    fn apply_location(&mut self) {
        let (draft, placed) = (self.draft.clone(), self.placed);
        let (origin_scale, aerial) = (self.loc.geo_origin.then_some(self.nlcs.scale), self.loc.aerial);
        let (tell, told) = std::sync::mpsc::channel();
        self.hold_until_stored(move || told.recv().map_err(|_| tr("Opslaan mislukt.", "Save failed.").to_string())?);
        self.loc.apply = Some(Job::spawn(tr("Bezig…", "Working…"), move |p| {
            let stored = store_draft(draft, placed);
            let _ = tell.send(stored.as_ref().map(|(_, says)| says.clone()).map_err(String::clone));
            let (site, says) = stored?;
            if origin_scale.is_none() && !aerial {
                return Ok(says);
            }
            let photos = if aerial { vec![import::prepare_aerial(&site, p)?] } else { Vec::new() };
            let placed = import::place_datasets(&site, tr("Locatiegegevens importeren", "Import location data"), origin_scale, photos)?;
            Ok(std::iter::once(says).chain(placed).collect::<Vec<_>>().join(" "))
        }));
    }

    fn location_actions(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let busy = self.loc.apply.is_some() || self.loc.crs_job.is_some() || self.loc.search.is_some();
        button_bar(ui, |ui| {
            let ok = ui.add_enabled(!busy, primary_button("OK")).on_hover_text(tr("Projectlocatie opslaan in de tekening", "Save the project location in the drawing"));
            let enter = ok.enabled() && !self.loc.popup && !ctx.any_popup_open() && ctx.memory(|m| m.focused().is_none())
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if ok.clicked() || enter {
                self.apply_location();
            }
            if ui.add_enabled(self.loc.apply.is_none(), egui::Button::new(tr("Annuleren", "Cancel"))).on_hover_text(tr("Wijzigingen terugdraaien en het venster sluiten", "Discard changes and close the window")).clicked() {
                self.reload_site();
                self.loc.query.clear();
                self.loc.hits.clear();
                self.loc.popup = false;
                self.loc.highlight = None;
                self.message = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            job_status(ui, &self.loc.apply);
            job_status(ui, &self.loc.search);
        });
    }

    fn raster_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        let is_xyz = self.raster.server.as_ref().is_some_and(|s| s.kind == ServerKind::Xyz);
        let ready = self.raster.server.is_some() && (is_xyz || self.raster.layer.is_some());
        button_bar(ui, |ui| {
            if ui.add_enabled(ready && self.raster.run.is_none(), primary_button(tr("OK en importeren", "OK and import"))).clicked() {
                let job = RasterImport { request: raster_request(&self.raster, &site), caps: self.raster.menu.as_ref().map(|m| m.caps.clone()), fade: self.raster.fade };
                self.raster.run = Some(Job::spawn(tr("Importeren…", "Importing…"), move |p| {
                    run_raster(job, |job| job.import(job.request.resolution, false, p))
                }));
            }
            if ui.add_enabled(ready && self.raster.preview_job.is_none(), egui::Button::new(tr("Test — voorbeeld op kaart", "Test — preview on map"))).clicked() {
                let (server, caps, layer, fmt, s) = (self.raster.server.clone().unwrap(), self.raster.menu.as_ref().map(|m| m.caps.clone()), self.raster.layer.clone(), self.raster.format.clone(), site.clone());
                self.raster.preview_job = Some(Job::spawn(tr("Voorbeeld ophalen…", "Fetching preview…"), move |_| match server.kind {
                    ServerKind::Xyz => raster::preview_xyz(&s, &server),
                    _ => raster::preview_wms(&s, caps.as_ref().ok_or(tr("geen capabilities", "no capabilities"))?, layer.as_ref().ok_or(tr("geen laag", "no layer"))?, &fmt, 900),
                }));
            }
            if self.raster.preview.is_some() && ui.button(tr("Voorbeeld wissen", "Clear preview")).clicked() {
                self.raster.preview = None;
                self.raster.preview_texture = None;
            }
            job_status(ui, &self.raster.run);
            job_status(ui, &self.raster.preview_job);
        });
    }

    fn raster_polled(&mut self, now: Option<&RasterRequest>) {
        let Some(r) = poll(&mut self.raster.run) else { return };
        match r {
            Ok(RasterRun::Done(m)) => self.ok(m),
            Ok(RasterRun::Ask(job, _)) if now != Some(&job.request) => self.err(tr("De import is niet gestart: de projectlocatie of de instellingen zijn gewijzigd. Start de import opnieuw.", "The import did not start: the project location or the settings changed. Start the import again.")),
            Ok(RasterRun::Ask(job, limit)) => self.raster.question = Some((job, limit)),
            Err(e) => self.err(e),
        }
    }

    fn answer_raster(&mut self, job: RasterImport, limit: &RasterLimit, answer: LimitAnswer) {
        let (resolution, confirmed_large) = match answer {
            LimitAnswer::Coarser => {
                self.raster.resolution = raster_pitch_in_metres(&job.request.site, limit.fit);
                (limit.fit, false)
            }
            LimitAnswer::All => (job.request.resolution, true),
            LimitAnswer::Cancel => return,
        };
        self.raster.run = Some(Job::spawn(tr("Importeren…", "Importing…"), move |p| job.import(resolution, confirmed_large, p).map(RasterRun::Done)));
    }

    fn wfs_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        button_bar(ui, |ui| {
            let can = self.wfs.ft.is_some() && self.wfs.place.is_none() && self.wfs.fetch.is_none();
            if ui.add_enabled(can, primary_button(tr("OK en importeren", "OK and import"))).clicked() {
                let style = VectorStyle { aci: self.wfs.aci, label_field: (!self.wfs.label.is_empty()).then(|| self.wfs.label.clone()), text_m: self.wfs.text_m, clip: self.wfs.clip };
                let (s, ft, caps, limit, cached) = (site.clone(), self.wfs.ft.clone().unwrap(), self.wfs.caps.clone(), self.wfs.limit, self.wfs.result.take());
                self.wfs.preview.clear();
                self.wfs.place = Some(Job::drawing(tr("Importeren…", "Importing…"), move |p| {
                    let res = match cached {
                        Some(r) => r,
                        None => import::wfs_fetch(&s, caps.as_ref().ok_or(tr("geen capabilities", "no capabilities"))?, &ft, limit, p)?,
                    };
                    import::wfs_place(&s, &ft, &res, &style)
                }));
            }
            if ui.add_enabled(can, egui::Button::new(tr("Test — ophalen en tonen", "Test — fetch and display"))).clicked() {
                let (s, c, t, n, clip) = (site.clone(), self.wfs.caps.clone().unwrap(), self.wfs.ft.clone().unwrap(), self.wfs.limit, self.wfs.clip);
                self.wfs.fetch = Some(Job::spawn(tr("Objecten ophalen…", "Fetching features…"), move |p| {
                    let res = import::wfs_fetch(&s, &c, &t, n, p)?;
                    let lines = vector::preview_lines(&s, &res.data_crs, &res.features, clip)?;
                    Ok((res, lines))
                }));
            }
            job_status(ui, &self.wfs.place);
            job_status(ui, &self.wfs.fetch);
        });
    }

    fn osm_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        let key = self.osm.key(&site);
        let busy = self.osm.fetch.is_some() || self.osm.run.is_some();
        button_bar(ui, |ui| {
            if ui.add_enabled(!key.0.is_empty() && !busy, primary_button(tr("OK en importeren", "OK and import"))).clicked() {
                let cached = self.osm.fetched.take().filter(|f| f.0 == key).map(|f| f.1);
                let ((ids, s, clip), labels, h) = (key.clone(), self.osm.labels, self.osm.text_m);
                self.osm.run = Some(Job::drawing("OpenStreetMap…", move |p| {
                    let fetched = match cached {
                        Some(c) => c,
                        None => import::osm_fetch(&s, &ids, clip, p)?,
                    };
                    import::osm_place(&s, &ids, &fetched, labels, h, clip)
                }));
            }
            if ui.add_enabled(!key.0.is_empty() && !busy, egui::Button::new(tr("Test — ophalen en tonen", "Test — fetch and display"))).clicked() {
                let key = key.clone();
                self.osm.fetch = Some(Job::spawn(tr("OpenStreetMap ophalen…", "Fetching OpenStreetMap data…"), move |p| {
                    let (ids, s, clip) = &key;
                    let fetched = import::osm_fetch(s, ids, *clip, p)?;
                    let mut lines = Vec::new();
                    for (id, feats) in ids.iter().zip(&fetched.per_theme) {
                        let color = THEMES.iter().find(|t| t.id == *id).map(|t| aci_color(t.aci)).unwrap_or(Color32::GRAY);
                        lines.extend(vector::preview_lines(s, "EPSG:4326", feats, *clip)?.into_iter().map(|l| (l, color)));
                    }
                    Ok((key, fetched, lines))
                }));
            }
            job_status(ui, &self.osm.run);
            job_status(ui, &self.osm.fetch);
        });
    }

    fn pdok_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        button_bar(ui, |ui| {
            let chosen: Vec<usize> = (0..PDOK.len()).filter(|i| self.pdok.on[*i]).collect();
            if ui.add_enabled(!chosen.is_empty() && self.pdok.run.is_none(), primary_button(tr("OK en importeren", "OK and import"))).clicked() {
                let s = site.clone();
                self.pdok.run = Some(Job::drawing("PDOK…", move |p| {
                    let mut done = Vec::new();
                    let mut datasets = Vec::new();
                    for (k, i) in chosen.iter().enumerate() {
                        let d = &PDOK[*i];
                        let label = tr(d.label, d.label_en);
                        p(format!("{}/{}: {}…", k + 1, chosen.len(), label));
                        match import::prepare_dataset(&s, &d.data, &|m: String| p(format!("{}/{}: {} — {m}", k + 1, chosen.len(), label))) {
                            Ok(dataset) => {
                                done.push(match &dataset {
                                    import::PreparedDataset::Map { summary, .. } => summary.trim_end_matches('.').to_string(),
                                    import::PreparedDataset::Vector { .. } => label.to_string(),
                                });
                                datasets.push(dataset);
                            }
                            Err(e) => done.push(tr_format!("{} (mislukt: {e})", "{} (failed: {e})", label)),
                        }
                    }
                    import::place_datasets(&s, tr("PDOK-gegevens importeren", "Import PDOK data"), None, datasets)?;
                    Ok(tr_format!("PDOK geïmporteerd: {}.", "PDOK data imported: {}.", done.join("; ")))
                }));
            }
            if let Some(j) = &self.pdok.run {
                ui.spinner();
                ui.label(j.status());
            }
        });
    }

    fn load_klic(&mut self) {
        let path = std::path::PathBuf::from(self.nlcs.klic_path.trim().trim_matches('"'));
        let Some(site) = bridge::site().or_else(|| Some(self.draft.clone())) else { return };
        self.nlcs.klic = None;
        self.nlcs.klic_preview.clear();
        self.nlcs.klic_job = Some(Job::spawn(tr("KLIC-levering lezen…", "Reading KLIC delivery…"), move |_| {
            let lev = klic::read(&path)?;
            let preview = klic_preview(&site, &lev)?;
            Ok((lev, preview))
        }));
    }

    fn nlcs_page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.nlcs.klic_job) {
            match r {
                Ok((lev, preview)) => {
                    self.message = Some((true, tr_format!("KLIC {}: {} objecten van {} netbeheerders.", "KLIC {}: {} features from {} network operators.", lev.meldnummer, lev.with_a_place(), lev.operators.len())));
                    self.nlcs.klic_on = lev.themes.iter().map(|(t, n)| (t.clone(), *n, true)).collect();
                    self.nlcs.klic = Some(Arc::new(lev));
                    self.nlcs.klic_preview = preview;
                    self.nlcs.show_klic = Some(KlicPart::PlaceButton);
                }
                Err(e) => self.err(format!("KLIC: {e}")),
            }
        }
        if let Some(r) = poll(&mut self.nlcs.fetch) {
            match r {
                Ok(f) => {
                    let n: usize = f.2.iter().map(|(_, v)| v.len()).sum();
                    self.message = Some((true, tr_format!("{n} BGT-objecten opgehaald — zie de kaart.", "{n} BGT features fetched — see the map.")));
                    self.nlcs.fetched = Some(f);
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.nlcs.run) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }
        let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if let Some(p) = dropped.into_iter().next() {
            self.nlcs.klic_path = p.to_string_lossy().into_owned();
            self.load_klic();
        }

        page_header(ui, "nlcs", tr("BGT, kadaster en KLIC conform NLCS", "BGT, cadastre and KLIC in NLCS format"), tr("Basisdata voor een infra-ontwerp: elk object op zijn NLCS-laag, met kleur, lijndikte, lijntype en objectgegevens.", "Reference data for infrastructure design. Each feature is placed on its NLCS layer with colour, lineweight, linetype and attributes."));
        let Some(site) = self.saved_site(ui) else { return };
        let mut lines: Preview2 = self.nlcs.fetched.as_ref().map(|f| f.4.clone()).unwrap_or_default();
        lines.extend(self.nlcs.klic_preview.iter().cloned());
        self.map_section(ui, Some(&site), None, None, &lines);
        if !(site.lon > 3.2 && site.lon < 7.3 && site.lat > 50.7 && site.lat < 53.7) {
            ui.colored_label(WARN, tr("Let op: BGT, BRK en KLIC bestaan alleen voor Nederland.", "BGT, BRK and KLIC cover the Netherlands only."));
        }

        group(ui, tr("Tekenstandaard NLCS 5.02", "Drawing standard NLCS 5.02"), |ui| {
            egui::Grid::new("nlcs_std").num_columns(4).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(tr("Tekenstatus", "Drawing status"));
                egui::ComboBox::from_id_salt("nlcs_status").selected_text(self.nlcs.status.label()).show_ui(ui, |ui| {
                    for st in Status::ALL {
                        ui.selectable_value(&mut self.nlcs.status, st, st.label());
                    }
                });
                ui.label(tr("Schaal", "Scale"));
                egui::ComboBox::from_id_salt("nlcs_scale").selected_text(format!("1:{}", self.nlcs.scale)).show_ui(ui, |ui| {
                    for sc in basisdata::MAP_SCALES {
                        if ui.selectable_value(&mut self.nlcs.scale, sc, format!("1:{sc}")).changed() {
                            self.controle.scale = None;
                            if let Err(e) = crate::settings::save_map_scale(sc) {
                                self.err(e);
                            }
                        }
                    }
                });
                ui.end_row();
                let disciplines = nlcs::disciplines();
                let of_code = |code: &str| disciplines.iter().find(|d| d.0 == code).map(|d| format!("{} — {}", d.0, d.1)).unwrap_or(code.to_owned());
                ui.label(tr("Discipline BGT/BRK", "BGT/BRK discipline"));
                let as_drawn = tr("Zoals in de tekening, anders WE", "As in the drawing, otherwise WE");
                let shown = self.nlcs.discipline.as_ref().map_or_else(|| as_drawn.to_owned(), |chosen| of_code(chosen));
                egui::ComboBox::from_id_salt("nlcs_disc").width(260.0).selected_text(shown).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.nlcs.discipline, None, as_drawn);
                    for (c, d) in disciplines {
                        ui.selectable_value(&mut self.nlcs.discipline, Some(c.to_string()), format!("{c} — {d}"));
                    }
                });
                ui.label(tr("Discipline KLIC", "KLIC discipline"));
                egui::ComboBox::from_id_salt("nlcs_disc_klic").width(260.0).selected_text(of_code(&self.nlcs.klic_discipline)).show_ui(ui, |ui| {
                    for (c, d) in disciplines {
                        ui.selectable_value(&mut self.nlcs.klic_discipline, c.to_string(), format!("{c} — {d}"));
                    }
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.nlcs.object_data, tr("Objectgegevens (XDATA)", "Feature attributes (XDATA)"));
                ui.checkbox(&mut self.nlcs.labels, tr("Teksten: straatnamen, huisnummers, perceelnummers, leidinglabels", "Labels: street names, house numbers, parcel numbers, utility lines"));
                ui.checkbox(&mut self.nlcs.clip, tr("Bijsnijden op het importgebied", "Clip to the import area"));
            });
            ui.label(RichText::new(tr("Laagnaam: STATUS-DISCIPLINE-HOOFDGROEP-OBJECT-ELEMENT, bijv. B-WE-VH-GESLOTENVERHARDING_ASFALT-G. Lijntypen in papier-mm met de lijntypeschaal van de tekenschaal; teksten krijgen de stijl van hun objectlaag, de teksten van het tekenblad volgen de NLCS-tekstklassen.", "Layer name: STATUS-DISCIPLINE-MAIN GROUP-OBJECT-ELEMENT, e.g. B-WE-VH-GESLOTENVERHARDING_ASFALT-G. Linetypes use paper millimetres and scale with the drawing. Labels use their object layer's text style. Sheet text follows NLCS text classes.")).small().weak());
        });

        ui.columns(2, |cols| {
            group(&mut cols[0], tr("BGT (PDOK, actueel)", "BGT (PDOK, current)"), |ui| {
                for (i, g) in bgt::GROUPS.iter().enumerate() {
                    ui.checkbox(&mut self.nlcs.bgt_on[i], tr(g.label, g.label_en));
                }
            });
            group(&mut cols[1], tr("Kadastrale kaart (BRK)", "Cadastral map (BRK)"), |ui| {
                ui.checkbox(&mut self.nlcs.brk, tr("Perceelgrenzen en -nummers (KG-GRENS_PERCEEL)", "Parcel boundaries and numbers (KG-GRENS_PERCEEL)"));
            });
            group(&mut cols[1], tr("Tekenblad", "Drawing sheet"), |ui| {
                ui.checkbox(&mut self.nlcs.sheet, tr("Kader, titelblok, legenda, noordpijl, schaalbalk en RD-kruisen", "Border, title block, legend, north arrow, scale bar and RD grid crosses"));
                let paper = tekenblad::Page::at_scale(&site, self.nlcs.scale).named();
                ui.label(RichText::new(tr_format!("Formaat bij 1:{}: {paper}", "Paper at 1:{}: {paper}", self.nlcs.scale)).small().weak());
                egui::Grid::new("sheet").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                    ui.label("Project");
                    ui.add(egui::TextEdit::singleline(&mut self.nlcs.info.project).hint_text(site.label.as_str()).desired_width(240.0));
                    ui.end_row();
                    ui.label(tr("Onderwerp", "Subject"));
                    ui.add(egui::TextEdit::singleline(&mut self.nlcs.info.subject).hint_text(SheetInfo::usual_subject()).desired_width(240.0));
                    ui.end_row();
                    ui.label(tr("Tekeningnummer", "Drawing number"));
                    ui.add(egui::TextEdit::singleline(&mut self.nlcs.info.number).desired_width(240.0));
                    ui.end_row();
                    ui.label(tr("Getekend", "Drawn by"));
                    ui.add(egui::TextEdit::singleline(&mut self.nlcs.info.drawn_by).desired_width(240.0));
                    ui.end_row();
                });
            });
        });

        let top_of_klic = ui.next_widget_position();
        group(ui, tr("KLIC-levering (WIBON, IMKL 2.0)", "KLIC delivery (WIBON, IMKL 2.0)"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Bestand", "File"));
                ui.add(egui::TextEdit::singleline(&mut self.nlcs.klic_path).hint_text(tr("Levering_….zip of GI_gebiedsinformatielevering_….xml — of sleep het bestand op dit venster", "Levering_….zip or GI_gebiedsinformatielevering_….xml — or drop the file on this window")).desired_width(ui.available_width() - 180.0));
                let picked = ui.add_enabled_ui(self.nlcs.klic_job.is_none(), |ui| self.nlcs.klic_browse.button(ui, &mut self.nlcs.klic_path, tr("KLIC-levering openen", "Open a KLIC delivery"), "KLIC (IMKL 2.0)", &["zip", "xml"])).inner.is_some();
                if picked || ui.add_enabled(!self.nlcs.klic_path.trim().is_empty() && self.nlcs.klic_job.is_none(), egui::Button::new(tr("Lezen", "Read"))).clicked() {
                    self.load_klic();
                }
            });
            job_status(ui, &self.nlcs.klic_job);
            if let Some(lev) = self.nlcs.klic.clone() {
                ui.label(RichText::new(tr_format!("Melding {} · {} objecten · {}", "Request {} · {} features · {}", lev.meldnummer, lev.with_a_place(), lev.operators.join(", "))).small());
                egui::Grid::new("klic_themes").num_columns(3).spacing([14.0, 4.0]).show(ui, |ui| {
                    for (i, (t, n, on)) in self.nlcs.klic_on.iter_mut().enumerate() {
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, preview_color(nlcs::imkl_rgb(t)));
                        ui.checkbox(on, format!("{} ({n})", klic::theme_label(t)));
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.nlcs.imkl_colors, tr("IMKL-themakleuren in plaats van NLCS-kleuren", "Use IMKL theme colours instead of NLCS colours"));
                    if ui.button(tr("Importgebied op deze levering zetten", "Set import area to this delivery")).clicked() {
                        if let Some(b) = klic_extent(&lev) {
                            let mut s = site.clone();
                            let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
                            let placed = crs::transform("EPSG:28992", "EPSG:4326", c).and_then(|[lon, lat]| bridge::place(&mut s, Place::Degrees { lon, lat, country: "nl" }));
                            if let Err(e) = placed {
                                self.err(e);
                            } else {
                                s.set_size_in_metres(((b[2] - b[0]) + 40.0).ceil(), ((b[3] - b[1]) + 40.0).ceil());
                                s.label = format!("KLIC {}", lev.meldnummer);
                                self.nlcs.fetched = None;
                                self.store_site(s, tr("Importgebied aangepast aan de KLIC-levering.", "Import area updated to match the KLIC delivery."));
                            }
                        }
                    }
                });
                if !lev.contents.supplier_gave_everything() {
                    ui.label(RichText::new(tr("Deze levering is niet compleet. Waar niets getekend is, kan toch iets liggen.", "This delivery is not complete. Where nothing is drawn, something may still lie.")).strong());
                    if !lev.contents.silent_operators.is_empty() {
                        ui.label(RichText::new(tr_format!("Geen gegevens gekregen van: {}", "No data received from: {}", lev.contents.silent_operators.join(", "))).strong());
                    }
                }
                if !lev.contents.left_out.is_empty() {
                    egui::CollapsingHeader::new(tr_format!("Niet getekend ({})", "Not drawn ({})", lev.contents.left_out.len())).id_salt("klic_niet_getekend").show(ui, |ui| {
                        let row = ui.text_style_height(&egui::TextStyle::Body);
                        let in_view = (row + ui.spacing().item_spacing.y) * lev.contents.left_out.len().min(12) as f32;
                        egui::ScrollArea::vertical().max_height(in_view).min_scrolled_height(in_view).auto_shrink([false, true]).show_rows(ui, row, lev.contents.left_out.len(), |ui, rows| {
                            for left in &lev.contents.left_out[rows] {
                                ui.add(egui::Label::new(format!("{} · {} · {}", left.label(), left.reason(), left.id)).truncate());
                            }
                        });
                    });
                }
                if !lev.extras.attachments.is_empty() {
                    egui::CollapsingHeader::new(tr_format!("Bijlagen ({})", "Attachments ({})", lev.extras.attachments.len())).id_salt("klic_bijlagen").show(ui, |ui| {
                        egui::Grid::new("klic_attachments").num_columns(3).striped(true).spacing([12.0, 3.0]).show(ui, |ui| {
                            for a in &lev.extras.attachments {
                                ui.label(RichText::new(a.whose_and_what()).small().weak()).on_hover_text(&a.explained);
                                ui.label(RichText::new(a.file_name()).small()).on_hover_text(&a.path);
                                if ui.small_button(tr("Openen", "Open")).clicked() {
                                    let (src, rel) = (lev.source.clone(), a.path.clone());
                                    let dir = crate::gis::servers::config_dir().join("klic-bijlagen").join(&lev.meldnummer);
                                    std::thread::spawn(move || {
                                        let r = crate::gis::klic_extra::attachment_file(&src, &rel, &dir).and_then(|p| crate::gis::klic_extra::open_file(&p));
                                        if let Err(e) = r {
                                            crate::bridge::error(&e);
                                        }
                                    });
                                }
                                ui.end_row();
                            }
                        });
                    });
                }
                let ready = self.nlcs.klic_on.iter().any(|theme| theme.2) && self.nlcs.run.is_none() && self.nlcs.fetch.is_none();
                let place = ui.add_enabled(ready, primary_button(tr("Levering in de tekening zetten", "Place delivery in the drawing")));
                if self.nlcs.show_klic.take_if(|part| *part == KlicPart::PlaceButton).is_some() {
                    ui.scroll_to_rect_animation(place.rect, None, egui::style::ScrollAnimation::none());
                }
                if place.clicked() {
                    let (site, options) = (site.clone(), self.nlcs.klic_options());
                    self.nlcs.run = Some(Job::drawing(tr("KLIC tekenen…", "Drawing KLIC features…"), move |_| {
                        let done = basisdata::klic_place(&site, &lev, &options)?;
                        bridge::zoom_extents();
                        Ok(done)
                    }));
                }
            }
        });
        if self.nlcs.show_klic.take().is_some() {
            let klic = egui::Rect::from_min_max(top_of_klic, ui.min_rect().max);
            ui.scroll_to_rect_animation(klic, Some(egui::Align::TOP), egui::style::ScrollAnimation::none());
        }
    }

    fn nlcs_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        let collections = self.nlcs.collections();
        let brk = self.nlcs.brk;
        let busy = self.nlcs.fetch.is_some() || self.nlcs.run.is_some();
        let anything = !collections.is_empty() || brk;
        button_bar(ui, |ui| {
            if ui.add_enabled(anything && !busy, primary_button(tr("BGT en kadaster importeren", "Import BGT and cadastre"))).clicked() {
                let cached = self.nlcs.fetched.take().filter(|f| f.0 == collections && f.1 == brk);
                let (opt, chosen, sheet, info) = (self.nlcs.options(), self.nlcs.discipline.is_some(), self.nlcs.sheet, self.nlcs.info.clone());
                let (s, cols) = (site.clone(), collections.clone());
                self.nlcs.run = Some(Job::drawing(tr("Basisdata…", "Reference data…"), move |p| {
                    let (bgt_data, cad) = match cached {
                        Some(c) => (c.2, c.3),
                        None => {
                            let b = if cols.is_empty() { Arc::new(Vec::new()) } else { Arc::new(bgt::fetch(&s, &cols, p)?) };
                            let c = if brk { Some(Arc::new(basisdata::cadastre_fetch(&s, opt.labels, p)?)) } else { None };
                            (b, c)
                        }
                    };
                    let source = if sheet { tekenblad::source_of_a_small_drawing() } else { None };
                    let in_drawing = if chosen { None } else { Some(crate::discipline::Disciplines::in_the_drawing()?) };
                    let of = |source: &str| in_drawing.as_ref().map_or_else(|| opt.clone(), |disciplines| opt.clone().as_in(disciplines, source));
                    let (opt, cadastre) = (of(basisdata::BGT_GROUP), of("BRK"));
                    let done = bridge::with_import_undo(tr("Basisdata importeren", "Import reference data"), || {
                        let mut done = Vec::new();
                        if !bgt_data.is_empty() {
                            p(tr("BGT tekenen…", "Drawing BGT features…").into());
                            done.push(basisdata::bgt_from_window(&s, &bgt_data, &opt)?);
                        }
                        if let Some(c) = cad {
                            p(tr("Kadaster tekenen…", "Drawing cadastral features…").into());
                            done.push(basisdata::cadastre_place(&s, &c, &cadastre)?);
                        }
                        if sheet {
                            p(tr("Tekenblad…", "Drawing sheet…").into());
                            done.push(tekenblad::draw(&s, &opt, info, source.as_ref(), Some(opt.scale))?);
                        }
                        Ok(done)
                    })?;
                    bridge::show_project_area();
                    Ok(done.join(" "))
                }));
            }
            if ui.add_enabled((!collections.is_empty() || brk) && !busy, egui::Button::new(tr("Test — ophalen en tonen", "Test — fetch and display"))).clicked() {
                let (s, cols, labels) = (site.clone(), collections.clone(), self.nlcs.labels);
                self.nlcs.fetch = Some(Job::spawn(tr("BGT ophalen…", "Fetching BGT data…"), move |p| {
                    let data = if cols.is_empty() { Vec::new() } else { bgt::fetch(&s, &cols, p)? };
                    let cad = if brk { Some(basisdata::cadastre_fetch(&s, labels, p)?) } else { None };
                    let preview = bgt_preview(&s, &data, cad.as_ref())?;
                    Ok((cols, brk, Arc::new(data), cad.map(Arc::new), preview))
                }));
            }
            job_status(ui, &self.nlcs.run);
            job_status(ui, &self.nlcs.fetch);
        });
    }

    fn ahn_page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.ahn.test) {
            match r {
                Ok(p) => {
                    self.message = Some((true, tr_format!("AHN: {} – {} m NAP, {} hoogtelijnen — zie de kaart.", "AHN: {} – {} m NAP, {} contours — see the map.", hoogte::nap(p.1 .0, 2), hoogte::nap(p.1 .1, 2), p.0.len())));
                    self.ahn.preview = Some(p);
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.ahn.run) {
            self.ahn.counted = None;
            match r {
                Ok(outcome) => match settle_ahn(&mut self.ahn, &outcome) {
                    (true, m) => self.ok(m),
                    (false, m) => self.err(m),
                },
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = self.ahn.index.as_ref().and_then(|(_, job)| job.take()) {
            let (area, _) = self.ahn.index.take().unwrap();
            self.ahn.counted = Some((area, r));
        }
        page_header(ui, "ahn", tr("AHN-hoogtes, profielen en puntenwolk", "AHN elevations, profiles and point cloud"), tr("Actueel Hoogtebestand Nederland: hoogtepunten, hoogtelijnen en lengteprofielen uit AHN4, de puntenwolk uit AHN5 of AHN4.", "Dutch elevation data: spot heights, contours and longitudinal profiles from AHN4, and point clouds from AHN5 or AHN4."));
        let Some(site) = self.saved_site(ui) else { return };
        let lines = self.ahn.preview.as_ref().map(|p| p.0.clone()).unwrap_or_default();
        self.map_section(ui, Some(&site), None, None, &lines);
        if !(site.lon > 3.2 && site.lon < 7.3 && site.lat > 50.7 && site.lat < 53.7) {
            ui.colored_label(WARN, tr("Let op: AHN bestaat alleen voor Nederland.", "AHN covers the Netherlands only."));
        }
        let mut o = hoogte::settings();
        let mut class_on: Vec<bool> = pointcloud::CLASSES.iter()
            .map(|c| o.cloud.keeps_class(c.0))
            .collect();
        group(ui, tr("Tekenen", "Drawing"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Schaal", "Scale"));
                egui::ComboBox::from_id_salt("ahn_scale").selected_text(format!("1:{}", o.nlcs.scale)).show_ui(ui, |ui| {
                    for sc in basisdata::MAP_SCALES {
                        ui.selectable_value(&mut o.nlcs.scale, sc, format!("1:{sc}"));
                    }
                });
                ui.label(tr("Tekenstatus", "Drawing status"));
                egui::ComboBox::from_id_salt("ahn_status").selected_text(o.nlcs.status.label()).show_ui(ui, |ui| {
                    for st in nlcs::Status::ALL {
                        ui.selectable_value(&mut o.nlcs.status, st, st.label());
                    }
                });
                ui.checkbox(&mut o.nlcs.labels, tr("Hoogtes als tekst", "Elevation labels"));
                ui.checkbox(&mut o.nlcs.clip, tr("Bijsnijden op het importgebied", "Clip to the import area"));
            });
            ui.label(RichText::new(tr("Hoogtes in m NAP; lijnen en punten liggen op hun hoogte (Z). Lagen: OG-HOOGTEPUNT, OG-HOOGTELIJN_MINOR/MAJOR, GW-MAAIVELD, AL-PROFIELBALK.", "Elevations in metres NAP. Lines and points use their true elevation (Z). Layers: OG-HOOGTEPUNT, OG-HOOGTELIJN_MINOR/MAJOR, GW-MAAIVELD, AL-PROFIELBALK.")).small().weak());
        });
        ui.columns(2, |cols| {
            group(&mut cols[0], tr("Hoogtepunten", "Spot heights"), |ui| {
                ui.checkbox(&mut self.ahn.spots, tr("Hoogtepunten in een raster", "Spot heights on a grid"));
                ui.horizontal(|ui| {
                    ui.label(tr("Raster", "Grid"));
                    egui::ComboBox::from_id_salt("ahn_spacing").selected_text(format!("{} m", o.spot_spacing)).show_ui(ui, |ui| {
                        for v in [2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0] {
                            ui.selectable_value(&mut o.spot_spacing, v, format!("{v} m"));
                        }
                    });
                    ui.label("Model");
                    egui::ComboBox::from_id_salt("ahn_model").selected_text(elevation_model(o.model)).show_ui(ui, |ui| {
                        for m in [Model::Ground, Model::Surface] {
                            ui.selectable_value(&mut o.model, m, elevation_model(m));
                        }
                    });
                });
            });
            group(&mut cols[0], tr("Hoogtelijnen (maaiveld)", "Contours (ground surface)"), |ui| {
                ui.checkbox(&mut self.ahn.contours, tr("Hoogtelijnen", "Contours"));
                ui.horizontal(|ui| {
                    ui.label("Interval");
                    egui::ComboBox::from_id_salt("ahn_interval").selected_text(format!("{} m", o.interval)).show_ui(ui, |ui| {
                        for v in [0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 5.0] {
                            ui.selectable_value(&mut o.interval, v, format!("{v} m"));
                        }
                    });
                    ui.label(tr("hoofdlijn elke", "major contour every"));
                    ui.add(egui::DragValue::new(&mut o.major_every).range(1..=20));
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Rastercel", "Grid cell"));
                    egui::ComboBox::from_id_salt("ahn_cell").selected_text(format!("{} m", o.contour_cell)).show_ui(ui, |ui| {
                        for v in [0.5, 1.0, 2.0, 5.0] {
                            ui.selectable_value(&mut o.contour_cell, v, format!("{v} m"));
                        }
                    });
                    ui.checkbox(&mut o.smooth, tr("Gladstrijken", "Smooth"));
                });
            });
            group(&mut cols[1], tr("Lengteprofiel", "Longitudinal profile"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Stations om de", "Stations every"));
                    ui.add(egui::DragValue::new(&mut o.step).range(0.25..=50.0).speed(0.25).suffix(" m"));
                    ui.label(tr("overhoging", "vertical exaggeration"));
                    let mut fits = o.exaggeration.is_none();
                    if ui.checkbox(&mut fits, tr("vanzelf", "automatic")).changed() {
                        o.exaggeration = (!fits).then_some(10.0);
                    }
                    if let Some(times) = &mut o.exaggeration {
                        ui.add(egui::DragValue::new(times).range(1.0..=50.0).speed(0.5).suffix("×"));
                    }
                });
                ui.checkbox(&mut o.surface, tr("Ook het oppervlak (DSM: gebouwen, bomen)", "Also include the surface (DSM: buildings, trees)"));
                ui.label(RichText::new(tr("Kies in Open CAD Studio Profiel in het lint (of GIS_PROFILE): selecteer eerst een polyline of wijs de punten aan, Enter, en wijs dan de linkeronderhoek van het profiel aan.", "Choose Profile on the Open CAD Studio ribbon or run GIS_PROFILE. Select a polyline or pick points, press Enter, then pick the lower-left corner of the profile.")).small().weak());
            });
            group(&mut cols[1], tr("Puntenwolk (COPC)", "Point cloud (COPC)"), |ui| {
                ui.checkbox(&mut self.ahn.cloud, tr("AHN-puntenwolk koppelen (.rcs naast de tekening)", "Attach AHN point cloud (.rcs beside the drawing)"));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("ahn_ed").selected_text(o.cloud.edition.label()).show_ui(ui, |ui| {
                        for e in AskedEdition::ALL {
                            ui.selectable_value(&mut o.cloud.edition, e, e.label());
                        }
                    });
                    ui.label(tr("puntafstand", "point spacing"));
                    egui::ComboBox::from_id_salt("ahn_spacing_pc").selected_text(format!("{} m", o.cloud.spacing)).show_ui(ui, |ui| {
                        for v in [0.1, 0.25, 0.5, 1.0, 2.0] {
                            ui.selectable_value(&mut o.cloud.spacing, v, format!("{v} m"));
                        }
                    });
                    ui.label(tr("kleur", "colour"));
                    egui::ComboBox::from_id_salt("ahn_col").selected_text(o.cloud.colouring.label()).show_ui(ui, |ui| {
                        for c in Colouring::ALL {
                            ui.selectable_value(&mut o.cloud.colouring, c, c.label());
                        }
                    });
                });
                egui::Grid::new("ahn_classes").num_columns(3).spacing([10.0, 3.0]).show(ui, |ui| {
                    for (i, (class, label, rgb)) in pointcloud::CLASSES.iter().enumerate() {
                        let label = match class {
                            2 => tr(label, "Ground"),
                            6 => tr(label, "Buildings"),
                            9 => tr(label, "Water"),
                            26 => tr(label, "Structures"),
                            1 => tr(label, "Other (including vegetation)"),
                            14 => tr(label, "Power lines"),
                            _ => label,
                        };
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                        ui.checkbox(&mut class_on[i], label);
                        if i % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });
                ui.checkbox(&mut o.cloud.include_noise, tr("Ook punten die AHN als ruis markeert (7 en 18)", "Include points marked as noise by AHN (7 and 18)"));
                self.cloud_estimate(ui, &site, &o.cloud);
            });
        });
        o.cloud.classes = (!class_on.iter().all(|selected| *selected)).then(|| {
            pointcloud::CLASSES.iter().zip(class_on).filter(|(_, on)| *on).map(|(c, _)| c.0).collect()
        });
        hoogte::set_settings(o);
    }

    fn cloud_estimate(&mut self, ui: &mut egui::Ui, site: &Site, opt: &pointcloud::Options) {
        let [width, height] = site.size_in_metres();
        let request = cloud_request(site, opt);
        let area = cloud_area(&request);
        if self.ahn.cloud && self.ahn.index.is_none() && cloud_count(self.ahn.counted.as_ref(), &area).is_none() {
            let (s, edition) = area.clone();
            self.ahn.index = Some((area.clone(), Job::spawn(tr("AHN-index lezen…", "Reading the AHN index…"), move |p| pointcloud::tile_levels(basisdata::rd_bbox(&s)?, edition, p))));
        }
        let tiles = match cloud_count(self.ahn.counted.as_ref(), &area) {
            Some(Ok(t)) => t,
            Some(Err(e)) => {
                ui.colored_label(ERR_RED, tr_format!("AHN-index niet gelezen: {}", "AHN index not read: {}", e));
                if ui.button(tr("Opnieuw lezen", "Read again")).clicked() {
                    self.ahn.counted = None;
                }
                return;
            }
            None => {
                let reading = if self.ahn.cloud { tr(" AHN-index lezen…", " Reading the AHN index…") } else { "" };
                let estimate = width * height * (1.0 / (opt.spacing * opt.spacing)).min(20.0);
                ui.label(RichText::new(tr_format!("Ongeveer {:.1} miljoen punten voor {:.0} × {:.0} m; alleen de nodige delen van de 1 km-tegels worden gedownload.{}", "About {:.1} million points for {:.0} × {:.0} m. Only the relevant parts of the 1 km tiles are downloaded.{}", estimate / 1e6, width, height, reading)).small().weak());
                return;
            }
        };
        for said in tiles.older_edition().into_iter().chain(tiles.answers.left_empty()) {
            ui.label(RichText::new(said).small().color(WARN));
        }
        let plan = pointcloud::plan(&tiles.tiles, opt.spacing, pointcloud::POINT_LIMIT, false);
        if plan.requested_points <= pointcloud::POINT_LIMIT {
            ui.label(RichText::new(tr_format!("Ten hoogste {} miljoen punten (AHN-index, alle klassen) voor {:.0} × {:.0} m; alleen de nodige delen van de 1 km-tegels worden gedownload.", "At most {} million points (AHN index, all classes) for {:.0} × {:.0} m. Only the relevant parts of the 1 km tiles are downloaded.", hoogte::millions(plan.requested_points), width, height)).small().weak());
            return;
        }
        ui.colored_label(WARN, tr_format!("Zeer groot aantal punten ({} miljoen). Dit kan veel werkgeheugen kosten.", "Very large number of points ({} million). This can use a lot of memory.", hoogte::millions(plan.requested_points)));
        ui.label(RichText::new(tr_format!(
            "Bij OK en importeren kiest u: het hele gebied grover ({} m puntafstand, ten hoogste {} miljoen punten) of toch alle punten.",
            "When you click OK and import, you choose: the whole area coarser ({} m point spacing, at most {} million points) or all points anyway.",
            hoogte::decimal(plan.spacing),
            hoogte::millions(plan.points),
        )).small().weak());
    }

    fn ahn_actions(&mut self, ui: &mut egui::Ui) {
        let Some(site) = bridge::site() else { return };
        let busy = self.ahn.test.is_some() || self.ahn.run.is_some();
        let any = self.ahn.spots || self.ahn.contours || self.ahn.cloud;
        let settings = hoogte::settings();
        let missing_classes = self.ahn.cloud && !settings.cloud.has_selected_classes();
        let request = cloud_request(&site, &settings.cloud);
        let count = cloud_count(self.ahn.counted.as_ref(), &cloud_area(&request));
        let wait = ahn_import_wait(&ahn_parts(&self.ahn), count);
        let count = count.cloned();
        button_bar(ui, |ui| {
            let import = ui.add_enabled(any && !busy && !missing_classes && wait.is_none(), primary_button(tr("OK en importeren", "OK and import")));
            if missing_classes {
                import.clone().on_disabled_hover_text(tr("Kies ten minste één puntenwolkklasse.", "Select at least one point cloud class."));
            } else if let Some(why) = wait {
                import.clone().on_disabled_hover_text(why);
            }
            if import.clicked() {
                let parts = ahn_parts(&self.ahn);
                match page_cloud_question(&parts, count.as_ref(), settings.cloud.spacing) {
                    Some(plan) => self.ahn.question = Some(CloudQuestion { request: request.clone(), plan, from: CloudFrom::Page(parts) }),
                    None => self.start_ahn(site.clone(), settings.clone(), parts, false),
                }
            }
            if ui.add_enabled(!busy, egui::Button::new(tr("Test — hoogtelijnen op de kaart", "Test — contours on map"))).clicked() {
                let (s, opt) = (site.clone(), settings);
                self.ahn.test = Some(Job::spawn(tr("AHN ophalen…", "Fetching AHN data…"), move |p| {
                    let src = terrain::Source::for_site(&s, Model::Ground)?;
                    let b = src.bbox(&s)?;
                    let mut grid = src.fetch(b, opt.contour_cell, p)?;
                    if opt.smooth {
                        grid = grid.smoothed();
                    }
                    let range = grid.range().ok_or_else(|| format!("{} {}", src.label(), tr("heeft hier geen hoogtes", "has no elevations here")))?;
                    let lines = terrain::contours(&grid, &terrain::levels(range, opt.interval)?, (8.0 * opt.contour_cell).max(10.0));
                    let to = vector::data_to(&s, &src.crs, "EPSG:4326", &[])?;
                    let mut out = Vec::new();
                    for (level, polys) in &lines {
                        let c = height_colour((level - range.0) / (range.1 - range.0).max(0.01));
                        for (pts, closed) in polys {
                            let mut ll: Vec<LonLat> = pts.iter().filter_map(|p| to(*p)).collect();
                            if *closed {
                                if let Some(f) = ll.first().copied() {
                                    ll.push(f);
                                }
                            }
                            out.push((ll, c));
                        }
                    }
                    Ok((out, range, grid.coverage()))
                }));
            }
            job_status(ui, &self.ahn.run);
            job_status(ui, &self.ahn.test);
        });
    }

    fn start_ahn(&mut self, s: Site, mut opt: hoogte::AhnOptions, parts: Vec<AhnPart>, all_points: bool) {
        let count = cloud_count(self.ahn.counted.as_ref(), &cloud_area(&cloud_request(&s, &opt.cloud))).cloned();
        opt.cloud.all_points = all_points;
        self.ahn.run = Some(Job::spawn("AHN…", move |p| {
            Ok(run_ahn_parts(&parts, &mut |part| {
                let placed = match part {
                    AhnPart::Contours => hoogte::contour_lines(&s, &opt, p),
                    AhnPart::Spots => hoogte::spot_heights(&s, &opt, p),
                    AhnPart::Cloud => cloud_part(count.as_ref(), || hoogte::point_cloud(&s, &opt, p)),
                };
                Ok(read_back::said(&placed?)?)
            }))
        }));
    }

    fn answer_cloud(&mut self, q: CloudQuestion, answer: LimitAnswer) {
        let Some(all_points) = answer_all_points(answer) else {
            if matches!(q.from, CloudFrom::Ribbon(_)) {
                bridge::push_info(tr("GIS_POINT_CLOUD geannuleerd.", "GIS_POINT_CLOUD cancelled."));
            }
            return;
        };
        let mut opt = hoogte::settings();
        match q.from {
            CloudFrom::Page(parts) => {
                opt.cloud = q.request.cloud;
                self.start_ahn(q.request.site, opt, parts, all_points);
            }
            CloudFrom::Ribbon(cloud) => {
                opt.cloud = cloud;
                opt.cloud.all_points = all_points;
                let s = q.request.site;
                bridge::spawn_command(move || crate::report_ahn("GIS_POINT_CLOUD", hoogte::point_cloud(&s, &opt, &|_| {})));
                self.message = Some((true, tr("De puntenwolk wordt geïmporteerd; de uitkomst verschijnt op de opdrachtregel.", "Importing the point cloud. The result appears on the command line.").into()));
            }
        }
    }

    fn limit_questions(&mut self, ctx: &egui::Context) {
        if let Some(q) = &self.ahn.question {
            if let Some(answer) = limit_popup(ctx, "ahn-cloud", &cloud_popup(q)) {
                let q = self.ahn.question.take().unwrap();
                self.answer_cloud(q, answer);
            }
        } else if let Some((job, limit)) = &self.raster.question {
            if let Some(answer) = limit_popup(ctx, "wms-image", &raster_popup(&job.request, limit)) {
                let (job, limit) = self.raster.question.take().unwrap();
                self.answer_raster(job, &limit, answer);
            }
        }
    }

    fn start_check(&mut self) {
        if self.controle.job.is_some() {
            return;
        }
        let unit_factor = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
        let (scale, text_heights, empty_layers) = (self.controle.scale, self.controle.text_heights, self.controle.empty_layers);
        self.controle.job = Some(Job::spawn(tr("Tekening controleren…", "Checking drawing…"), move |_| {
            let doc = bridge::snapshot()?;
            let scale = scale.unwrap_or_else(|| nlcs_check::drawing_scale(&doc, unit_factor));
            Ok(nlcs_check::check(&doc, &nlcs_check::Options { scale, unit_factor, text_heights, empty_layers }))
        }));
    }

    fn controle_page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.controle.job) {
            match r {
                Ok(rep) => {
                    self.message = Some((true, if !nlcs_check::applies() { format!("{}.", nlcs_check::elsewhere()) } else { tr_format!("NLCS-controle: {} — {}, {}.", "NLCS check: {} — {}, {}.", rep.outcome(), nlcs_check::counted(rep.count(Severity::Fout), tr("fout", "error"), tr("fouten", "errors")), nlcs_check::counted(rep.count(Severity::Waarschuwing), tr("waarschuwing", "warning"), tr("waarschuwingen", "warnings"))) }));
                    self.controle.report = Some(rep);
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.controle.repair) {
            match r {
                Ok(m) => {
                    self.ok(m);
                    self.start_check();
                }
                Err(e) => self.err(e),
            }
        }
        if let Some(r) = poll(&mut self.controle.mutation) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }
        page_header(ui, "check", tr("NLCS-controle", "NLCS check"), tr("Toetst de tekening aan NLCS 5.02: laagnamen, laagkleur, -lijndikte en -lijntype per tekenstatus, elementen op DuLaag, teksthoogtes.", "Checks the drawing against NLCS 5.02: layer names, colour, lineweight and linetype by status, ByLayer properties and text heights."));
        group(ui, tr("Instellingen", "Settings"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Tekenschaal (voor teksthoogtes)", "Drawing scale (for text heights)"));
                let automatic = tr("Automatisch", "Automatic");
                let selected = self.controle.scale.map_or_else(|| automatic.to_string(), |sc| format!("1:{sc}"));
                egui::ComboBox::from_id_salt("chk_scale").selected_text(selected).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.controle.scale, None, automatic);
                    for &sc in plot_scales() {
                        ui.selectable_value(&mut self.controle.scale, Some(sc), format!("1:{sc}"));
                    }
                });
                ui.checkbox(&mut self.controle.text_heights, tr("Teksthoogtes", "Text heights"));
                ui.checkbox(&mut self.controle.empty_layers, tr("Lege lagen melden", "Report empty layers"));
            });
        });
        group(ui, tr("BGT-mutatie", "BGT change"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Bronhouder", "Data authority"));
                ui.add(egui::TextEdit::singleline(&mut self.controle.bronhouder).desired_width(70.0).hint_text("G0505"))
                    .on_hover_text(tr("Code van de gemeente (G + CBS-code). Leeg: die van de BGT-objecten in de tekening.", "Municipality code (G + CBS code). Leave empty to use the authority from the BGT features in the drawing."));
                ui.checkbox(&mut self.controle.as_built, tr("Gerealiseerd: lagen N als revisie (geen plantopografie)", "As built: treat N layers as revisions (no planned topography)"));
            });
            ui.label(RichText::new(tr("Nieuw (N) wordt plantopografie, revisie (R) gerealiseerd, V beëindigt het BGT-object. Type en functie komen uit de BGT-gegevens, het BGT-object eronder of de NLCS-laag; wat niet eenduidig is, staat in het rapport.", "New (N) is planned topography, revision (R) is as built, and V retires the BGT feature. Type and function come from BGT attributes, the underlying BGT feature or the NLCS layer. See the report for ambiguous cases.")).small().weak());
        });
        let Some(rep) = self.controle.report.clone() else {
            group(ui, tr("Resultaat", "Result"), |ui| {
                job_status(ui, &self.controle.job);
                if self.controle.job.is_none() {
                    ui.label(RichText::new(tr("Klik op Controleren.", "Click Check.")).weak());
                }
            });
            return;
        };
        group(ui, tr("Resultaat", "Result"), |ui| {
            if !nlcs_check::applies() {
                ui.label(RichText::new(nlcs_check::elsewhere()).strong());
                return;
            }
            ui.horizontal(|ui| {
                let score = rep.score();
                let colour = if rep.nothing_to_check() { WARN } else if score >= 95.0 { OK_GREEN } else if score >= 70.0 { WARN } else { ERR_RED };
                ui.label(RichText::new(rep.score_label()).size(30.0).strong().color(colour));
                ui.vertical(|ui| {
                    ui.label(RichText::new(tr("conform NLCS", "NLCS compliant")).strong());
                    ui.label(RichText::new(tr_format!("{} van {} elementen · {} lagen, waarvan {} NLCS", "{} of {} entities · {} layers, {} of them NLCS", rep.conform_entities, rep.entities, rep.layers, rep.nlcs_layers)).small().weak());
                });
                ui.add_space(24.0);
                for s in [Severity::Fout, Severity::Waarschuwing, Severity::Info] {
                    badge(ui, &format!("{} {}", rep.count(s), s.label()), severity_colour(s));
                }
            });
            ui.label(tr_format!("Gecontroleerd op schaal 1:{}", "Checked at 1:{}", rep.scale));
            let bar = egui::ProgressBar::new((rep.score() / 100.0) as f32).desired_height(6.0);
            ui.add(bar);
            if let Some(coverage) = rep.coverage() {
                ui.label(RichText::new(coverage).small());
            }
        });
        if nlcs_check::applies() && !rep.reference.is_empty() {
            group(ui, nlcs_check::reference_title(), |ui| {
                list_frame(ui, 160.0, "reference", |ui| {
                    egui::Grid::new("reference_rows").num_columns(4).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                        for (layer, count, to, handles) in rep.reference_rows() {
                            ui.label(RichText::new(layer).monospace().small());
                            ui.label(RichText::new(count.to_string()).small());
                            ui.label(RichText::new(to.map(|to| format!("→ {to}")).unwrap_or_default()).monospace().small());
                            if ui.small_button(tr("Selecteer", "Select")).clicked() {
                                let _ = bridge::select(&handles);
                            }
                            ui.end_row();
                        }
                    });
                });
            });
        }
        group(ui, tr("Bevindingen", "Findings"), |ui| {
            if rep.findings.is_empty() && rep.nothing_to_check() {
                ui.label(rep.outcome());
                return;
            }
            if rep.findings.is_empty() {
                ui.label(RichText::new(tr("Geen bevindingen: de tekening volgt NLCS.", "No findings: the drawing follows NLCS.")).color(OK_GREEN));
                return;
            }
            for (rule, list) in rep.by_rule() {
                let open = self.controle.open == Some(rule);
                ui.horizontal(|ui| {
                    badge(ui, rule.severity().label(), severity_colour(rule.severity()));
                    let title = format!("{}  {}  ({}×)", rule.code(), rule.title(), list.len());
                    if ui.selectable_label(open, RichText::new(title).strong()).clicked() {
                        self.controle.open = if open { None } else { Some(rule) };
                    }
                    let handles: Vec<_> = list.iter().flat_map(|f| f.handles.iter().copied()).collect();
                    if !handles.is_empty() && ui.small_button(tr_format!("Selecteer {}", "Select {}", handles.len())).on_hover_text(tr("Selecteer deze elementen in de tekening", "Select these entities in the drawing")).clicked() {
                        match bridge::select(&handles) {
                            Ok(()) => self.message = Some((true, tr_format!("{} element(en) geselecteerd in de tekening.", "Selected {} entities in the drawing.", handles.len()))),
                            Err(e) => self.message = Some((false, e)),
                        }
                    }
                });
                if open {
                    list_frame(ui, 220.0, &format!("rule{}", rule.code()), |ui| {
                        egui::Grid::new(format!("findings{}", rule.code())).num_columns(3).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                            for f in &list {
                                ui.label(RichText::new(&f.layer).monospace().small());
                                ui.label(RichText::new(&f.message).small());
                                if !f.handles.is_empty() && ui.small_button(tr("Selecteer", "Select")).clicked() {
                                    let _ = bridge::select(&f.handles);
                                }
                                ui.end_row();
                            }
                        });
                    });
                }
            }
        });
    }

    fn controle_actions(&mut self, ui: &mut egui::Ui) {
        let busy = self.controle.job.is_some() || self.controle.repair.is_some();
        let repairs = self.controle.report.as_ref().map(|r| r.repairs().len()).unwrap_or(0);
        button_bar(ui, |ui| {
            if ui.add_enabled(!busy, primary_button(tr("Controleren", "Check"))).clicked() {
                self.start_check();
            }
            let label = if repairs > 0 { tr_format!("Herstellen ({repairs})", "Repair ({repairs})") } else { tr("Herstellen", "Repair").into() };
            if ui.add_enabled(!busy && repairs > 0, egui::Button::new(label)).on_hover_text(tr("Laagkleur, -lijndikte en -lijntype volgens NLCS; elementen op DuLaag. Laagnamen en teksthoogtes blijven zoals ze zijn.", "Set layer colour, lineweight and linetype according to NLCS and entity properties to ByLayer. Keep layer names and text heights.")).clicked() {
                if let Some(rep) = self.controle.report.clone() {
                    self.controle.repair = Some(Job::spawn(tr("Herstellen…", "Repairing…"), move |_| {
                        let doc = bridge::snapshot()?;
                        nlcs_check::repair(&doc, &rep.repairs())
                    }));
                }
            }
            if ui.add_enabled(self.controle.report.is_some(), egui::Button::new(tr("Rapport opslaan", "Save report"))).clicked() {
                if let Some(rep) = &self.controle.report {
                    let opt = nlcs_check::Options { scale: rep.scale, ..Default::default() };
                    let path = bridge::beside_drawing(tr("nlcs-controle.md", "nlcs-check.md"));
                    match std::fs::write(&path, nlcs_check::markdown(rep, &bridge::drawing_name(), &opt)) {
                        Ok(()) => self.ok(tr_format!("Rapport opgeslagen: {}", "Report saved: {}", path.display())),
                        Err(e) => self.err(format!("{}: {e}", path.display())),
                    }
                }
            }
            let (bronhouder, as_built) = (self.controle.bronhouder.clone(), self.controle.as_built);
            if ui
                .add_enabled(!busy && self.controle.mutation.is_none(), egui::Button::new(tr("BGT-mutatie", "BGT change")))
                .on_hover_text(tr("Het ontwerp op NLCS-lagen als BGT-mutatie (IMGeo-GML 2.1.1) met een rapport, naast de tekening. N = plantopografie, R = gerealiseerd, V = beëindigen.", "Export the design on NLCS layers as a BGT change (IMGeo-GML 2.1.1) with a report beside the drawing. N = planned, R = as built, V = retired."))
                .clicked()
            {
                self.controle.mutation = Some(Job::spawn(tr("BGT-mutatie maken…", "Creating BGT change…"), move |_| crate::bgt_mutatie::export(&bronhouder, as_built, None)));
            }
            job_status(ui, &self.controle.job);
            job_status(ui, &self.controle.repair);
            job_status(ui, &self.controle.mutation);
        });
    }

    fn start_quantities(&mut self) {
        if self.hoev.job.is_some() {
            return;
        }
        let only_selection = self.hoev.selection;
        let unit = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
        self.hoev.job = Some(Job::spawn(tr("Hoeveelheden berekenen…", "Calculating quantities…"), move |_| {
            let doc = bridge::snapshot()?;
            let sel: std::collections::HashSet<_> = if only_selection { bridge::selection()?.into_iter().collect() } else { Default::default() };
            if only_selection && sel.is_empty() {
                return Err(tr("niets geselecteerd in de tekening", "nothing selected in the drawing").into());
            }
            Ok(hoeveelheden::compute(&doc, unit, if only_selection { Some(&sel) } else { None }))
        }));
    }

    fn hoeveelheden_page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.hoev.job) {
            match r {
                Ok(q) => {
                    self.ok(tr("Hoeveelheden berekend.", "Quantities calculated."));
                    self.hoev.result = Some(q);
                }
                Err(e) => self.err(e),
            }
        }
        page_header(ui, "quantities", tr("Hoeveelheden", "Quantities"), tr("Aantal, lengte en oppervlakte per laag of per soort object, uit de tekening.", "Count, length and area by layer or kind of object, taken from the drawing."));
        group(ui, tr("Instellingen", "Settings"), |ui| {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.hoev.selection, tr("Alleen de selectie in de tekening", "Selected entities only"));
                ui.checkbox(&mut self.hoev.per_object, tr("Per object (G, S en A samen; zonder teksten)", "By object (combine G, S and A, exclude text)"));
                ui.add_enabled(!self.hoev.per_object, egui::Checkbox::new(&mut self.hoev.annotation, tr("Ook tekenblad en annotatie (AL, ZZ)", "Include drawing sheet and annotations (AL, ZZ)")));
                ui.add(egui::TextEdit::singleline(&mut self.hoev.filter).hint_text(tr("filter, bijv. VH of asfalt", "filter, e.g. VH or building")).desired_width(200.0));
            });
        });
        let Some(q) = self.hoev.result.clone() else {
            group(ui, tr("Resultaat", "Result"), |ui| {
                job_status(ui, &self.hoev.job);
                if self.hoev.job.is_none() {
                    ui.label(RichText::new(tr("Klik op Berekenen.", "Click Calculate.")).weak());
                }
            });
            return;
        };
        let q = if self.hoev.annotation && !self.hoev.per_object { q } else { q.without_annotation() };
        let looks = q.looks();
        let words = &self.hoev.filter;
        let rows = if self.hoev.per_object { hoeveelheden::per_object_found_by(&q, words) } else { q.rows.iter().filter(|r| r.is_found_by(words)).cloned().collect() };
        group(ui, &tr_format!("Resultaat — {} elementen in {} regels{}", "Result — {} entities in {} rows{}", rows.iter().map(|r| r.count).sum::<usize>(), rows.len(), if q.from_selection { tr(" (selectie)", " (selection)") } else { "" }), |ui| {
            list_frame(ui, 520.0, "quantities", |ui| {
                egui::Grid::new("q").num_columns(8).striped(true).spacing([14.0, 5.0]).show(ui, |ui| {
                    let (length, perimeter, area) = (format!("{} ({})", tr("Lengte", "Length"), Counted::Length.unit(&looks)), format!("{} ({})", tr("Omtrek", "Perimeter"), Counted::Length.unit(&looks)), format!("{} ({})", tr("Opp.", "Area"), Counted::Area.unit(&looks)));
                    for h in ["Object", "Status", tr("Laag", "Layer"), tr("Aantal", "Count"), &length, &perimeter, &area, tr("Hoofdmaat", "Main dimension")] {
                        ui.label(RichText::new(h).small().strong().color(ACCENT));
                    }
                    ui.end_row();
                    let shown = |rule: Counted, metres: f64| fixed(rule.converted(&looks, metres), 2, looks.language);
                    for r in &rows {
                        ui.label(r.object_label());
                        ui.label(RichText::new(hoeveelheden::status_label(&r.status)).small());
                        ui.label(RichText::new(&r.layer).monospace().small().weak());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(r.count.to_string()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(if r.length > 0.0 { shown(Counted::Length, r.length) } else { "–".into() }));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(if r.perimeter > 0.0 { shown(Counted::Length, r.perimeter) } else { "–".into() }));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(if r.area > 0.0 { shown(Counted::Area, r.area) } else { "–".into() }));
                        ui.label(RichText::new(r.told(&looks)).strong());
                        ui.end_row();
                    }
                    ui.label(RichText::new(tr("Totaal", "Total")).strong());
                    ui.label("");
                    ui.label("");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(rows.iter().map(|r| r.count).sum::<usize>().to_string()).strong()));
                    let one_kind = hoeveelheden::measured_together(&rows);
                    for (rule, total) in [(Counted::Length, rows.iter().map(|r| r.length).sum::<f64>()), (Counted::Length, rows.iter().map(|r| r.perimeter).sum()), (Counted::Area, rows.iter().map(|r| r.area).sum())] {
                        let cell = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(if one_kind { shown(rule, total) } else { "–".into() }).strong())).inner;
                        if !one_kind {
                            cell.on_hover_text(tr("Verschillende soorten kunnen op elkaar liggen. Filter op één soort, bijvoorbeeld op de laagnaam, voor het totaal daarvan.", "Different kinds can lie on top of each other. Filter on one kind, for example by its layer name, to see its total."));
                        }
                    }
                    ui.end_row();
                });
            });
            if let Some(left_out) = hoeveelheden::left_out_per_object(&q).filter(|_| self.hoev.per_object) {
                ui.label(RichText::new(format!("{left_out}.")).small());
            }
            if let Some(note) = q.notes() {
                ui.horizontal(|ui| {
                    ui.colored_label(WARN, format!("⚠ {note}."));
                    if !q.duplicates.is_empty() && ui.small_button(tr("Kopieën selecteren", "Select duplicates")).on_hover_text(tr("Selecteer de dubbel getekende kopieën in de tekening, om ze te controleren of te verwijderen", "Select duplicate entities in the drawing to review or delete them")).clicked() {
                        let copies: Vec<_> = q.duplicates.iter().map(|d| d.2).collect();
                        bridge::spawn_command(move || {
                            if let Err(e) = crate::bridge::select(&copies) {
                                crate::bridge::error(&e);
                            }
                        });
                    }
                });
            }
            ui.label(RichText::new(tr("Objecten uit een bron tellen zoals hun soort dat zegt: bomen en kolken per stuk, leidingen per lengte, gebouwen per stuk en in oppervlakte zonder binnenplaatsen. Oppervlakte van ander tekenwerk: gesloten polylijnen (met bogen), cirkels, ellipsen, arceringen (met eilanden) en de bovenkant van de verharding van corridors, kruispunten en rotondes; een arcering binnen een omtrek op dezelfde laag telt één keer. Lengte: lijnen, bogen, polylijnen, splines; wat rond een vlak ligt, staat onder Omtrek. Een element dat op dezelfde laag dubbel getekend is (zelfde vorm op de millimeter, ook omgekeerd), telt één keer. Een hoeveelhedenstaat in de tekening: lintknop Hoeveelhedenstaat of GIS_QUANTITIES_TABLE.", "Objects from a source count as their kind says: trees and gullies by number, pipes by length, buildings by number and by area without courtyards. Area of other linework covers closed polylines (including arcs), circles, ellipses, hatches (including islands) and the top of the pavement of corridors, junctions and roundabouts; a hatch inside an outline on the same layer counts once. Length covers lines, arcs, polylines and splines; what goes around an area is under Perimeter. Duplicate geometry on the same layer counts once if shapes match to the millimetre, including in reverse. Use Quantities table on the ribbon or GIS_QUANTITIES_TABLE to add a table to the drawing.")).small().weak());
        });
    }

    fn hoeveelheden_actions(&mut self, ui: &mut egui::Ui) {
        button_bar(ui, |ui| {
            if ui.add_enabled(self.hoev.job.is_none(), primary_button(tr("Berekenen", "Calculate"))).clicked() {
                self.start_quantities();
            }
            if ui.add_enabled(self.hoev.result.is_some(), egui::Button::new(tr("CSV opslaan", "Save CSV"))).on_hover_text(tr("Puntkomma's en decimale komma's, voor Excel en LibreOffice", "Commas between columns and decimal points, for Excel and LibreOffice")).clicked() {
                if let Some(q) = &self.hoev.result {
                    let path = bridge::beside_drawing(tr("hoeveelheden.csv", "quantities.csv"));
                    match std::fs::write(&path, hoeveelheden::csv(q)) {
                        Ok(()) => self.ok(tr_format!("Hoeveelheden opgeslagen: {}", "Quantities saved: {}", path.display())),
                        Err(e) => self.err(format!("{}: {e}", path.display())),
                    }
                }
            }
            job_status(ui, &self.hoev.job);
        });
    }

    fn civiel_page(&mut self, ui: &mut egui::Ui, offsets: &mut Option<String>) {
        if let Some(r) = poll(&mut self.civiel_run) {
            match r {
                Ok(m) => self.ok(m),
                Err(e) => self.err(e),
            }
        }
        page_header(ui, "axis", tr("Civiel — instellingen", "Civil design — settings"), tr("Civiele ontwerptools op het tabblad Civiel: meetpunten, terrein (TIN), assen, profielen en grondverzet. De instellingen gelden ook voor de knoppen in het lint.", "Civil design tools on the Civil design tab: survey points, terrain (TIN), alignments, profiles and earthworks. These settings also apply to the ribbon tools."));
        let before = civiel::as_chosen();
        let mut o = before.clone();
        let offsets = offsets.get_or_insert_with(|| offsets_text(&o.offsets));
        let num = |ui: &mut egui::Ui, v: &mut f64, lo: f64, hi: f64, speed: f64, suffix: &str| {
            ui.add(egui::DragValue::new(v).range(lo..=hi).speed(speed).suffix(suffix));
        };
        let open = bridge::target().is_some();
        group(ui, tr("Tekenen", "Drawing"), |ui| {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(open, |ui| {
                    ui.label(tr("Schaal", "Scale"));
                    egui::ComboBox::from_id_salt("civ_scale").selected_text(format!("1:{}", o.nlcs.scale)).show_ui(ui, |ui| {
                        for &sc in plot_scales() {
                            ui.selectable_value(&mut o.nlcs.scale, sc, format!("1:{sc}"));
                        }
                    });
                    ui.label(tr("Tekenstatus", "Drawing status"));
                    egui::ComboBox::from_id_salt("civ_status").selected_text(o.nlcs.status.label()).show_ui(ui, |ui| {
                        for st in nlcs::Status::ALL {
                            ui.selectable_value(&mut o.nlcs.status, st, st.label());
                        }
                    });
                });
                ui.checkbox(&mut o.nlcs.labels, tr("Teksten", "Labels"));
            });
            if !open {
                ui.label(tr("De schaal en de tekenstatus horen bij een tekening. Open eerst een tekening om ze te kiezen.", "The scale and the drawing status belong to a drawing. Open a drawing first to choose them."));
            }
            ui.label(RichText::new(tr("Alles op NLCS-lagen: OG-HOOGTEPUNT, OG-TRIANGULATIE, OG-HOOGTELIJN, AM-AS, AM-KILOMETRERING, AM-TANGENTPUNT, AL-PROFIELBALK, GW-MAAIVELD.", "All features use NLCS layers: OG-HOOGTEPUNT, OG-TRIANGULATIE, OG-HOOGTELIJN, AM-AS, AM-KILOMETRERING, AM-TANGENTPUNT, AL-PROFIELBALK, GW-MAAIVELD.")).small().weak());
        });
        ui.columns(2, |cols| {
            group(&mut cols[0], tr("Punten", "Points"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Bestandsformaat", "File format"));
                    egui::ComboBox::from_id_salt("civ_format").selected_text(o.format.label()).show_ui(ui, |ui| {
                        for f in Format::ALL {
                            ui.selectable_value(&mut o.format, f, f.label());
                        }
                    });
                });
                ui.checkbox(&mut o.point_labels, tr("Puntnummer, hoogte en code bij elk punt", "Point number, elevation and code at each point"));
                ui.label(RichText::new(tr("Scheidingsteken (; , tab spatie) en decimale komma worden herkend. Automatisch: noord/oost uit de getallen.", "Recognises semicolons, commas, tabs and spaces as separators, and decimal commas. Auto detects northing and easting from the numbers.")).small().weak());
            });
            group(&mut cols[0], tr("Oppervlak", "Surface"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Langste driehoekszijde", "Longest triangle edge"));
                    num(ui, &mut o.max_edge, 1.0, 10_000.0, 1.0, " m");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("TIN uit AHN: puntafstand", "TIN from AHN: point spacing"));
                    num(ui, &mut o.ahn_spacing, 0.5, 100.0, 0.5, " m");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Hoogtelijnen om de", "Contours every"));
                    egui::ComboBox::from_id_salt("civ_interval").selected_text(format!("{} m", o.interval)).show_ui(ui, |ui| {
                        for v in [0.1, 0.2, 0.25, 0.5, 1.0, 2.0, 5.0] {
                            ui.selectable_value(&mut o.interval, v, format!("{v} m"));
                        }
                    });
                    ui.label(tr("hoofdlijn elke", "major contour every"));
                    ui.add(egui::DragValue::new(&mut o.major_every).range(1..=20));
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Hoogteanalyse", "Elevation analysis"));
                    ui.add(egui::DragValue::new(&mut o.bands).range(2..=9).suffix(tr(" banden", " bands")));
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Grondverzet: raster", "Earthworks: grid"));
                    num(ui, &mut o.volume_cell, 0.1, 50.0, 0.1, " m");
                    ui.label(tr("peil", "reference level"));
                    num(ui, &mut o.level, -100.0, 1000.0, 0.05, " m");
                });
                ui.label(RichText::new(tr("TIN: selecteer punten, 3D-lijnen of hoogtelijnen; zonder selectie uit AHN in het importgebied. Grondverzet: selecteer de 3D-vlakken van het ontwerp; zonder selectie t.o.v. het peil.", "For a TIN, select points, 3D lines or contours. With no selection, use AHN in the import area. For earthworks, select the design 3D faces. With no selection, compare to the reference level.")).small().weak());
            });
            group(&mut cols[1], tr("As", "Alignment"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Streepjes om de", "Ticks every"));
                    num(ui, &mut o.tick, 1.0, 1000.0, 1.0, " m");
                    ui.label(tr("stationering om de", "station labels every"));
                    num(ui, &mut o.label_every, 1.0, 5000.0, 10.0, " m");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Verschuivingen (m, links < 0)", "Offsets (m, left < 0)"));
                    if ui.add(egui::TextEdit::singleline(offsets).desired_width(140.0)).changed() {
                        o.offsets = parse_offsets(offsets);
                    }
                });
            });
            group(&mut cols[1], tr("Profielen", "Profiles"), |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Lengteprofiel: stap", "Long section: step"));
                    num(ui, &mut o.step, 0.1, 50.0, 0.1, " m");
                    ui.label(tr("overhoging", "vertical exaggeration"));
                    num(ui, &mut o.exaggeration, 1.0, 50.0, 0.5, "×");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Ontwerpprofiel: boog", "Design profile: curve"));
                    num(ui, &mut o.vertical_curve, 0.0, 2000.0, 5.0, " m");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Dwarsprofielen om de", "Cross sections every"));
                    num(ui, &mut o.section_every, 1.0, 1000.0, 1.0, " m");
                    ui.label(tr("links", "left"));
                    num(ui, &mut o.left, 1.0, 500.0, 1.0, " m");
                    ui.label(tr("rechts", "right"));
                    num(ui, &mut o.right, 1.0, 500.0, 1.0, " m");
                });
                ui.horizontal(|ui| {
                    ui.label(tr("overhoging", "vertical exaggeration"));
                    num(ui, &mut o.section_exaggeration, 1.0, 20.0, 0.5, "×");
                    ui.label(tr("per rij", "per row"));
                    ui.add(egui::DragValue::new(&mut o.per_row).range(1..=20));
                });
                ui.label(RichText::new(tr("Selecteer de as in de tekening en kies Lengteprofiel of Dwarsprofielen in het lint; klik dan waar ze komen. Ontwerpprofiel: teken een polylijn in het lengteprofiel en selecteer die.", "Select the alignment in the drawing and choose Long section or Cross sections on the ribbon. Click to place the result. For a design profile, draw a polyline in the long section and select it.")).small().weak());
            });
        });
        civiel::change_settings(&before, o);
    }

    fn civiel_actions(&mut self, ui: &mut egui::Ui) {
        let ready = self.civiel_run.is_none() && bridge::target().is_some();
        let mut start: Option<(&'static str, fn(&CivielOptions, &dyn Fn(String)) -> Result<String, String>)> = None;
        button_bar(ui, |ui| {
            use civiel::{as_profiel, landmeten, terrein};
            for (label, f) in [
                (tr("TIN maken", "Create TIN"), (|opt, p| terrein::create(opt, terrein::TinSource::Auto, false, &crate::civiel::levering::Choice::Default, p)) as fn(&CivielOptions, &dyn Fn(String)) -> Result<String, String>),
                (tr("Hoogtelijnen", "Contours"), |opt, p| terrein::contours(opt, terrein::Surface::Auto, p)),
                (tr("Hoogteanalyse", "Elevation analysis"), |opt, _| crate::civiel::hoogteanalyse::analysis(opt, terrein::Surface::Auto)),
                (tr("Grondverzet", "Earthworks"), |opt, p| terrein::volume(opt, terrein::Design::Auto, None, p)),
                (tr("As maken", "Create alignment"), |opt, _| as_profiel::create(opt, as_profiel::AxisInput::default(), None, None, None)),
                (tr("As verschuiven", "Offset alignment"), |opt, _| as_profiel::offsets(opt, None)),
                (tr("Ontwerpprofiel", "Design profile"), |opt, _| as_profiel::design_profile(opt, None, None, None)),
                (tr("Punten exporteren", "Export points"), |opt, _| landmeten::export(opt, None)),
            ] {
                if ui.add_enabled(ready, egui::Button::new(label)).clicked() {
                    start = Some((label, f));
                }
            }
            job_status(ui, &self.civiel_run);
        });
        if let Some((label, f)) = start {
            let settings = civiel::settings();
            self.civiel_run = Some(Job::drawing(&format!("{label}…"), move |p| civiel::api::run(label, || f(&settings, p)).0));
        }
    }

    fn servers_page(&mut self, ui: &mut egui::Ui) {
        if let Some(r) = poll(&mut self.srv.test) {
            match r {
                Ok(title) => {
                    let kind = self.srv.kind.unwrap_or(ServerKind::Wms);
                    let name = if self.srv.name.trim().is_empty() { title } else { self.srv.name.trim().to_string() };
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let server = MapServer {
                        id: format!("user-{stamp}"),
                        kind,
                        name: name.clone(),
                        region: if self.srv.region.trim().is_empty() { "Eigen servers".into() } else { self.srv.region.trim().into() },
                        url: if kind == ServerKind::Xyz { self.srv.url.trim().to_string() } else { crate::gis::http::clean_service_url(&self.srv.url) },
                        attribution: String::new(),
                        default_layer: String::new(),
                        exact_layer: false,
                        max_zoom: (kind == ServerKind::Xyz).then_some(19),
                        min_zoom: None,
                        builtin: false,
                    };
                    match servers::update_user(|user| user.push(server)) {
                        Ok(()) => {
                            self.servers = servers::all();
                            self.svc.refresh();
                            self.srv.url.clear();
                            self.srv.name.clear();
                            self.ok(tr_format!("Server \"{name}\" toegevoegd.", "Server \"{name}\" added."));
                        }
                        Err(e) => self.err(e),
                    }
                }
                Err(e) => self.err(tr_format!("Server niet toegevoegd: {e}", "Server not added: {e}")),
            }
        }
        page_header(ui, "server", tr("Serverbeheer", "Manage servers"), tr("Voorgedefinieerde servers (Nederland, Vlaanderen, wereld) en uw eigen WMS-, WFS- en tegelservers.", "Predefined servers for the Netherlands, Flanders and worldwide, plus your own WMS, WFS and tile servers."));
        group(ui, tr("Server toevoegen", "Add server"), |ui| {
            ui.horizontal(|ui| {
                let kind = self.srv.kind.get_or_insert(ServerKind::Wms);
                for k in [ServerKind::Wms, ServerKind::Wfs, ServerKind::Xyz] {
                    ui.radio_value(kind, k, k.label());
                }
            });
            let xyz = self.srv.kind == Some(ServerKind::Xyz);
            ui.add(egui::TextEdit::singleline(&mut self.srv.url).hint_text(if xyz { "https://…/{z}/{x}/{y}.png" } else { tr("https://…/wms of …/wfs (GetCapabilities wordt getest)", "https://…/wms or …/wfs (tests GetCapabilities)") }).desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.srv.name).hint_text(tr("naam (leeg = titel van de server)", "name (leave empty to use the server title)")));
                ui.add(egui::TextEdit::singleline(&mut self.srv.region).hint_text(tr("groep (leeg = eigen servers)", "group (leave empty for custom servers)")));
                if ui.add_enabled(self.srv.test.is_none() && !self.srv.url.trim().is_empty(), primary_button(tr("Testen en toevoegen", "Test and add"))).clicked() {
                    let (kind, url) = (self.srv.kind.unwrap_or(ServerKind::Wms), self.srv.url.trim().to_string());
                    self.srv.test = Some(Job::spawn(tr("Server testen…", "Testing server…"), move |_| match kind {
                        ServerKind::Wms => caps::fetch_wms(&crate::gis::http::clean_service_url(&url)).map(|c| c.title),
                        ServerKind::Wfs => caps::fetch_wfs(&crate::gis::http::clean_service_url(&url)).map(|c| c.title),
                        ServerKind::Xyz => {
                            if !(url.contains("{z}") && url.contains("{x}") && url.contains("{y}")) {
                                return Err(tr("tegel-URL moet {z}, {x} en {y} bevatten", "tile URL must contain {z}, {x} and {y}").into());
                            }
                            crate::gis::http::Caller::ANONYMOUS.get_image(&url.replace("{z}", "0").replace("{x}", "0").replace("{y}", "0")).map(|_| tr("Tegelserver", "Tile server").to_string()).map_err(String::from)
                        }
                    }));
                }
                if let Some(j) = &self.srv.test {
                    ui.spinner();
                    ui.label(j.status());
                }
            });
        });
        self.qgis_import(ui);
        let mut remove = None;
        group(ui, tr("Servers", "Servers"), |ui| {
            let mut regions: Vec<String> = Vec::new();
            for s in &self.servers {
                if !regions.contains(&s.region) {
                    regions.push(s.region.clone());
                }
            }
            egui::Grid::new("srv_list").num_columns(4).striped(true).spacing([12.0, 4.0]).show(ui, |ui| {
                for r in regions {
                    ui.label(RichText::new(server_region_label(&r).to_uppercase()).small().strong().color(ACCENT));
                    ui.end_row();
                    for s in self.servers.iter().filter(|s| s.region == r) {
                        ui.label(RichText::new(s.kind.label()).monospace().small());
                        ui.label(server_label(s));
                        ui.label(RichText::new(&s.url).small().weak());
                        if s.builtin {
                            ui.label(RichText::new(tr("standaard", "predefined")).small().weak());
                        } else if ui.small_button(tr("Verwijderen", "Remove")).clicked() {
                            remove = Some(s.id.clone());
                        }
                        ui.end_row();
                    }
                }
            });
        });
        if let Some(id) = remove {
            match servers::update_user(|user| user.retain(|s| s.id != id)) {
                Ok(()) => {
                    self.servers = servers::all();
                    self.svc.refresh();
                }
                Err(e) => self.err(e),
            }
        }
    }
}

impl App {
    fn qgis_import(&mut self, ui: &mut egui::Ui) {
        use crate::gis::qgis;
        let mut read = ui.ctx().input(|i| {
            i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml")))
        });
        let mut add = false;
        group(ui, tr("QGIS-verbindingen importeren", "Import QGIS connections"), |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.srv.qgis_path)
                        .hint_text(tr("XML uit QGIS (Verbindingen opslaan) — of sleep het bestand op dit venster", "XML from QGIS (Save connections) — or drop the file on this window"))
                        .desired_width(ui.available_width() - 180.0),
                );
                if let Some(p) = self.srv.qgis_browse.button(ui, &mut self.srv.qgis_path, tr("QGIS-verbindingen openen", "Open QGIS connections"), "QGIS XML", &["xml"]) {
                    read = Some(p);
                }
                if ui.add_enabled(!self.srv.qgis_path.trim().is_empty(), egui::Button::new(tr("Lezen", "Read"))).clicked() {
                    read = Some(std::path::PathBuf::from(self.srv.qgis_path.trim().trim_matches('"')));
                }
            });
            if self.srv.qgis.is_empty() {
                ui.label(RichText::new(tr("WMS-, WFS- en XYZ-verbindingen. Verbindingen met een wachtwoord, eigen headers of een afwijkende asvolgorde worden getoond maar niet toegevoegd.", "WMS, WFS and XYZ connections. Connections with a password, own headers or a different axis order are shown but not added.")).small().weak());
                return;
            }
            egui::Grid::new("qgis_import").num_columns(4).striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
                for (c, on) in self.srv.qgis.iter_mut() {
                    ui.add_enabled(c.importable(), egui::Checkbox::without_text(on));
                    ui.label(RichText::new(c.server.kind.label()).monospace().small());
                    let name = ui.label(&c.server.name);
                    if c.blocking.is_empty() {
                        name.on_hover_text(&c.server.url);
                    }
                    if c.duplicate {
                        ui.label(RichText::new(tr("staat er al", "already there")).small().weak());
                    } else if c.blocking.is_empty() {
                        ui.label(RichText::new(c.server.url.as_str()).small().weak());
                    } else {
                        ui.colored_label(WARN, RichText::new(c.blocking.join(" · ")).small());
                    }
                    ui.end_row();
                }
            });
            let n = self.srv.qgis.iter().filter(|(c, on)| *on && c.importable()).count();
            ui.horizontal(|ui| {
                if ui.add_enabled(n > 0, primary_button(&format!("{} ({n})", tr("Toevoegen", "Add")))).clicked() {
                    add = true;
                }
                if ui.small_button(tr("Sluiten", "Close")).clicked() {
                    self.srv.qgis.clear();
                }
            });
        });
        if let Some(path) = read {
            self.srv.qgis_path = path.to_string_lossy().into_owned();
            match qgis::read(&path) {
                Ok(mut conns) => {
                    qgis::mark_duplicates(&mut conns, &servers::all());
                    self.srv.qgis = conns.into_iter().map(|c| { let on = c.importable(); (c, on) }).collect();
                }
                Err(e) => {
                    self.srv.qgis.clear();
                    self.err(e);
                }
            }
        }
        if add {
            let chosen: Vec<&qgis::Connection> = self.srv.qgis.iter().filter(|(c, on)| *on && c.importable()).map(|(c, _)| c).collect();
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let saved = servers::update_user(|user| {
                let (list, added) = qgis::merge(user, &chosen, stamp);
                *user = list;
                added
            });
            match saved {
                Ok(added) => {
                    self.servers = servers::all();
                    self.svc.refresh();
                    self.srv.qgis.clear();
                    self.ok(format!("{added} {}", tr("QGIS-verbindingen toegevoegd. Kies ze in Services wereldwijd om ze te testen.", "QGIS connections added. Choose them in Services worldwide to test them.")));
                }
                Err(e) => self.err(format!("{}: {e}", tr("Niets toegevoegd", "Nothing added"))),
            }
        }
    }
}

fn kind_colour(kind: &str) -> Color32 {
    match kind {
        "adres" => Color32::from_rgb(38, 150, 140),
        "straat" => Color32::from_rgb(60, 120, 215),
        "postcode" => Color32::from_rgb(110, 130, 145),
        "plaats" | "gemeente" | "provincie" | "land" | "waterschap" => Color32::from_rgb(70, 160, 75),
        "perceel" | "appartement" => Color32::from_rgb(220, 110, 30),
        "coördinaat" => Color32::from_rgb(140, 105, 200),
        "hectometer" => Color32::from_rgb(120, 120, 120),
        _ => Color32::from_rgb(185, 140, 20),
    }
}

fn hit_kind_label(kind: &str) -> &str {
    match kind {
        "adres" => tr("adres", "address"),
        "straat" => tr("straat", "street"),
        "postcode" => tr("postcode", "postcode"),
        "plaats" => tr("plaats", "place"),
        "gemeente" => tr("gemeente", "municipality"),
        "provincie" => tr("provincie", "province"),
        "land" => tr("land", "country"),
        "waterschap" => tr("waterschap", "water authority"),
        "perceel" => tr("perceel", "parcel"),
        "appartement" => tr("appartement", "apartment"),
        "coördinaat" => tr("coördinaat", "coordinate"),
        "hectometer" => tr("hectometer", "hectometre"),
        "kerk" => tr("kerk", "church"),
        "station" => tr("station", "station"),
        "brug" => tr("brug", "bridge"),
        "plein" => tr("plein", "square"),
        "park" => tr("park", "park"),
        "bezienswaardigheid" => tr("bezienswaardigheid", "sight"),
        "water" => tr("water", "water"),
        "plek" => tr("plek", "place"),
        _ => kind,
    }
}

fn hit_row(ui: &mut egui::Ui, h: &Hit, highlighted: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{} — {} ({})", h.name, h.place, hit_kind_label(&h.kind))));
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    if highlighted || resp.hovered() {
        painter.rect_filled(rect, 4.0, if highlighted { ACCENT.gamma_multiply(0.35) } else { visuals.widgets.hovered.weak_bg_fill });
    }
    let badge_font = egui::FontId::proportional(10.5);
    let badge = painter.layout_no_wrap(hit_kind_label(&h.kind).to_owned(), badge_font, Color32::WHITE);
    let badge_rect = egui::Rect::from_min_size(egui::pos2(rect.left() + 8.0, rect.center().y - 9.0), Vec2::new((badge.size().x + 12.0).max(58.0), 18.0));
    painter.rect_filled(badge_rect, 9.0, kind_colour(&h.kind));
    painter.galley(badge_rect.center() - badge.size() / 2.0, badge, Color32::WHITE);
    let text_x = rect.left() + 82.0;
    let source = painter.layout_no_wrap(h.source.to_string(), egui::FontId::proportional(10.0), visuals.weak_text_color());
    let room = (rect.right() - 12.0 - source.size().x - 10.0 - text_x).max(40.0);
    let line = |text: &str, size: f32, colour: Color32| {
        let mut job = egui::text::LayoutJob::single_section(text.to_string(), egui::TextFormat::simple(egui::FontId::proportional(size), colour));
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let name = line(&h.name, 14.0, visuals.strong_text_color());
    let place = line(&h.place, 11.5, visuals.weak_text_color());
    painter.galley(egui::pos2(text_x, rect.top() + 4.0), name, Color32::WHITE);
    painter.galley(egui::pos2(text_x, rect.top() + 22.0), place, Color32::WHITE);
    painter.galley(egui::pos2(rect.right() - 10.0 - source.size().x, rect.center().y - source.size().y / 2.0), source, Color32::WHITE);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn page_header(ui: &mut egui::Ui, icon_name: &str, title: &str, subtitle: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add(icon(icon_name).fit_to_exact_size(Vec2::splat(26.0)));
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(18.0).strong());
            ui.label(RichText::new(subtitle).weak());
        });
    });
    ui.add_space(6.0);
}

pub(super) fn group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(10)).corner_radius(4.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title.to_uppercase()).small().strong().color(ACCENT));
        ui.add_space(2.0);
        add(ui);
    });
    ui.add_space(6.0);
}

pub(super) fn list_frame(ui: &mut egui::Ui, height: f32, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(ui.visuals().extreme_bg_color).inner_margin(egui::Margin::same(4)).corner_radius(3.0).show(ui, |ui| {
        egui::ScrollArea::vertical().id_salt(id).max_height(height).auto_shrink([false, true]).show(ui, add);
    });
}

pub(super) fn button_bar(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(add);
}

pub(super) fn job_status<T: Send + 'static>(ui: &mut egui::Ui, job: &Option<Job<T>>) {
    if let Some(j) = job {
        ui.spinner();
        ui.label(j.status());
    }
}

pub(super) fn primary_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).strong().color(Color32::WHITE)).fill(ACCENT).min_size(Vec2::new(130.0, 28.0))
}

fn server_region_label(region: &str) -> &str {
    match region {
        "Eigen servers" => tr("Eigen servers", "Custom servers"),
        _ => region,
    }
}

fn server_label(s: &MapServer) -> String {
    if !s.builtin && !s.default_layer.is_empty() {
        format!("{} · {}", s.name, s.default_layer)
    } else {
        s.name.clone()
    }
}

fn server_combo(ui: &mut egui::Ui, id: &str, all: &[MapServer], kinds: &[ServerKind], current: Option<&MapServer>) -> Option<MapServer> {
    let mut picked = None;
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width().min(520.0))
        .height(480.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .selected_text(current.map(server_label).unwrap_or_else(|| crate::lang::tr("— kies een server —", "— choose a server —").into()))
        .show_ui(ui, |ui| {
            let fid = ui.make_persistent_id((id, "filter"));
            let mut filter: String = ui.data_mut(|d| d.get_temp(fid).unwrap_or_default());
            ui.horizontal(|ui| {
                ui.label(crate::lang::tr("Filter", "Filter"));
                ui.add(egui::TextEdit::singleline(&mut filter).hint_text(crate::lang::tr("land, regio of naam", "country, region or name")).desired_width(260.0));
            });
            ui.data_mut(|d| d.insert_temp(fid, filter.clone()));
            let words: Vec<String> = filter.to_lowercase().split_whitespace().map(str::to_string).collect();
            let hit = |s: &MapServer| {
                let hay = format!("{} {} {} {} {} {}", s.name, s.region, server_region_label(&s.region), s.url, s.id, s.default_layer).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            };
            let mut region = "";
            for s in all.iter().filter(|s| kinds.contains(&s.kind) && hit(s)) {
                if s.region != region {
                    region = &s.region;
                    ui.label(RichText::new(server_region_label(region).to_uppercase()).small().color(ACCENT));
                }
                let label = if s.kind == ServerKind::Xyz { format!("{}   [{}]", s.name, crate::lang::tr("tegels", "tiles")) } else { server_label(s) };
                if ui.selectable_label(current.is_some_and(|c| c.id == s.id), label).clicked() {
                    picked = Some(s.clone());
                    ui.close();
                }
            }
        });
    picked
}

fn store_draft(mut site: Site, placed: bool) -> Result<(Site, String), String> {
    if placed {
        site.use_crs(&site.crs.clone())?;
    }
    let site = bridge::save_site(&site).map_err(|e| tr_format!("Opslaan mislukt: {e}", "Save failed: {e}"))?;
    let [width, height] = site.rounded_size_in_metres();
    let mut out = vec![tr_format!("Projectlocatie opgeslagen: {} — {} X {:.2} Y {:.2}, {}×{} m.", "Project location saved: {} — {} X {:.2} Y {:.2}, {}×{} m.", site.label, site.crs, site.origin_e, site.origin_n, width, height)];
    out.extend(site.outside_caution());
    out.extend(site.position_caution(&crs::Placement::current()));
    Ok((site, out.join(" ")))
}

fn aci_combo(ui: &mut egui::Ui, id: &str, aci: &mut i16) -> bool {
    let before = *aci;
    let name = ACI_CHOICES.iter().find(|(a, _, _)| a == aci).map(|(_, nl, en)| tr(nl, en)).unwrap_or("?");
    egui::ComboBox::from_id_salt(id).selected_text(RichText::new(name).color(aci_color(*aci))).show_ui(ui, |ui| {
        for (a, nl, en) in ACI_CHOICES {
            ui.selectable_value(aci, *a, RichText::new(tr(nl, en)).color(aci_color(*a)));
        }
    });
    before != *aci
}

impl App {
    pub(super) fn is_small(&self) -> bool {
        self.tab == Tab::Property
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, civiel_offsets: &mut Option<String>) {
        match poll(&mut self.storing_site) {
            Some(Ok(stored)) => {
                self.reload_site();
                self.ok(stored);
                if self.is_small() {
                    self.property.read();
                }
            }
            Some(Err(e)) => {
                if self.is_small() {
                    bridge::push_error(&e);
                }
                self.err(e);
            }
            None => {}
        }
        if self.is_small() {
            if self.storing_site.is_some() {
                egui::Panel::bottom("storing").show(ui, |ui| ui.horizontal(|ui| job_status(ui, &self.storing_site)));
                ui.disable();
            }
            return self.property.ui(ui);
        }
        let asked = (self.raster.question.is_some(), self.ahn.question.is_some());
        let now = bridge::site().map(|site| raster_request(&self.raster, &site));
        self.raster_polled(now.as_ref());
        let question = self.raster.question.take();
        self.raster.question = question.filter(|(job, _)| keep_confirmed(Some(job.request.clone()), now.as_ref()).is_some());
        let cloud_now = bridge::site().map(|site| cloud_request(&site, &hoogte::settings().cloud));
        let question = self.ahn.question.take();
        self.ahn.question = keep_question(question, cloud_now.as_ref());
        if (asked.0 && self.raster.question.is_none()) || (asked.1 && self.ahn.question.is_none()) {
            self.err(tr("De vraag over de import is vervallen: de projectlocatie of de instellingen zijn gewijzigd. Start de import opnieuw.", "The question about the import has lapsed: the project location or the settings changed. Start the import again."));
        }
        let navigation = |ui: &mut egui::Ui| {
            ui.add_space(8.0);
            let civil = super::product() == Product::Civiel;
            ui.horizontal(|ui| {
                ui.add(icon(if civil { "axis" } else { "location" }).fit_to_exact_size(Vec2::splat(22.0)));
                ui.label(RichText::new(if civil { tr("Open Infra · Civiel", "Open Infra · Civil design") } else { "Open Infra · GIS" }).size(15.0).strong());
            });
            ui.add_space(10.0);
            let mut nav = |ui: &mut egui::Ui, tab: Tab, ic: &str, label: &str| {
                let sel = self.tab == tab;
                let b = egui::Button::image_and_text(icon(ic), RichText::new(label).size(13.5)).selected(sel).frame(sel).min_size(Vec2::new(ui.available_width(), 30.0));
                if ui.add(b).clicked() {
                    self.tab = tab;
                }
            };
            if civil {
                ui.label(RichText::new(tr("CIVIEL", "CIVIL")).small().weak());
                nav(ui, Tab::Civiel, "axis", crate::lang::tr("Instellingen en acties", "Settings and actions"));
                nav(ui, Tab::Compare, "compare", crate::lang::tr("Vergelijken met versie", "Compare with version"));
                ui.add_space(8.0);
                ui.label(RichText::new(crate::lang::tr("ALGEMEEN","GENERAL")).small().weak());
                nav(ui, Tab::Location, "location", crate::lang::tr("Projectlocatie", "Project location"));
                nav(ui, Tab::Coords, "point", crate::lang::tr("Coördinaten", "Coordinates"));
                if bridge::site().map(|s|s.region).unwrap_or(crate::localisation::current())==crate::localisation::Region::Netherlands {
                    ui.add_space(8.0);
                    ui.label(RichText::new(crate::lang::tr("NEDERLAND", "NETHERLANDS")).small().weak());
                    nav(ui, Tab::Controle, "check", crate::lang::tr("NLCS-controle", "NLCS check"));
                    nav(ui, Tab::Hoeveelheden, "quantities", crate::lang::tr("NLCS-hoeveelheden", "NLCS quantities"));
                }
            } else {
            ui.label(RichText::new(crate::lang::tr("WEBSERVICES","WEB SERVICES")).small().weak());
            nav(ui, Tab::Location, "location", crate::lang::tr("Geografische locatie", "Geographic location"));
            nav(ui, Tab::Raster, "map", crate::lang::tr("WMS / TMS (raster)", "WMS / TMS (raster)"));
            nav(ui, Tab::Wfs, "vector", crate::lang::tr("WFS (vector)", "WFS (vector)"));
            nav(ui, Tab::Services, "services", crate::lang::tr("Services wereldwijd", "Services worldwide"));
            nav(ui, Tab::Osm, "globe", "OpenStreetMap");
            if bridge::site().map(|s|s.region).unwrap_or(crate::localisation::current())==crate::localisation::Region::Netherlands {
                ui.add_space(8.0);
                ui.label(RichText::new(crate::lang::tr("NEDERLAND", "NETHERLANDS")).small().weak());
                nav(ui, Tab::Pdok, "pdok", "PDOK · BAG · NWB");
                nav(ui, Tab::Nlcs, "nlcs", crate::lang::tr("BGT · Kadaster · KLIC", "BGT · Cadastre · KLIC"));
                nav(ui, Tab::Ahn, "ahn", crate::lang::tr("AHN-hoogtes", "AHN elevation"));
                nav(ui, Tab::Planning, "vector", crate::lang::tr("Ruimtelijke plannen", "Spatial plans"));
                nav(ui, Tab::Controle, "check", crate::lang::tr("NLCS-controle", "NLCS check"));
                nav(ui, Tab::Hoeveelheden, "quantities", crate::lang::tr("NLCS-hoeveelheden", "NLCS quantities"));
            }
            ui.add_space(8.0);
            ui.label(RichText::new(crate::lang::tr("HULPMIDDELEN","TOOLS")).small().weak());
            nav(ui, Tab::Coords, "point", crate::lang::tr("Coördinaten", "Coordinates"));
            nav(ui, Tab::Servers, "server", crate::lang::tr("Servers", "Servers"));
            ui.add_space(8.0);
            ui.label(RichText::new(crate::lang::tr("BESTANDEN EN BIBLIOTHEEK", "FILES AND LIBRARY")).small().weak());
            nav(ui, Tab::Files, "file", crate::lang::tr("GIS-bestand", "GIS file"));
            nav(ui, Tab::Library, "vehicle", crate::lang::tr("Bibliotheek", "Library"));
            }
            ui.add_space(8.0);
            nav(ui, Tab::Localisation, "globe", crate::lang::tr("Localisatie", "Localisation"));
            if !civil && bridge::site().map(|s|s.region).unwrap_or(crate::localisation::current())==crate::localisation::Region::UnitedStates {
                ui.add_space(8.0);
                ui.label(RichText::new(crate::lang::tr("VERENIGDE STATEN","UNITED STATES")).small().weak());
                if ui.button(crate::lang::tr("USGS · Census · NRCS","USGS · Census · NRCS")).clicked(){self.svc.regional(crate::localisation::Region::UnitedStates);self.tab=Tab::Services;}
            }
            super::library::language_switch(ui);
            ui.add_space(14.0);

            egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(crate::lang::tr("PROJECTLOCATIE","PROJECT LOCATION")).small().strong().color(ACCENT));
                if let Some(s) = bridge::site() {
                    ui.label(RichText::new(&s.label).small());
                    self.project_region(ui, "menu");
                    if let Some(notice) = s.scale_notice() {
                        ui.label(RichText::new(notice).small().color(WARN));
                    }
                    let [width, height] = s.rounded_size_in_metres();
                    ui.label(RichText::new(format!("{}\nX {:.1}\nY {:.1}\n{} × {} m · {}", s.crs, s.origin_e, s.origin_n, width, height, if s.absolute { tr("absoluut", "absolute") } else { tr("relatief", "relative") })).small().monospace().weak());
                } else {
                    ui.label(RichText::new(tr("Nog niet ingesteld", "Not set")).small().color(WARN));
                }
                if let Some(t) = bridge::target() {
                    let doc = t.doc_path.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| tr("(niet opgeslagen tekening)", "(unsaved drawing)").into());
                    ui.add_space(4.0);
                    ui.label(RichText::new(tr_format!("Tekening: {doc}", "Drawing: {doc}")).small().weak());
                }
            });
        };
        egui::Panel::left("nav").exact_size(212.0).resizable(false).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, navigation);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            if self.storing_site.is_some() {
                ui.horizontal(|ui| job_status(ui, &self.storing_site));
                return;
            }
            let said = match &self.message {
                Some((true, m)) => RichText::new(crate::typed::keeping_its_spaces(m)).color(OK_GREEN),
                Some((false, m)) => RichText::new(crate::typed::keeping_its_spaces(m)).color(ERR_RED),
                None => RichText::new(tr("Klaar.", "Ready.")).weak(),
            };
            let highest = ui.ctx().content_rect().height() * MOST_OF_THE_WINDOW_FOR_AN_ANSWER;
            egui::ScrollArea::vertical().id_salt(("said", said.text())).max_height(highest).min_scrolled_height(highest).auto_shrink([false, true]).show(ui, |ui| ui.add(egui::Label::new(said).wrap()));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if self.storing_site.is_some() {
                ui.disable();
            }
            let has_actions = matches!(self.tab, Tab::Location | Tab::Raster | Tab::Wfs | Tab::Osm | Tab::Pdok | Tab::Nlcs | Tab::Ahn | Tab::Controle | Tab::Hoeveelheden | Tab::Civiel | Tab::Services | Tab::Compare);
            if has_actions {
                egui::Panel::bottom("actions").frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(4, 8))).show(ui, |ui| match self.tab {
                    Tab::Location => self.location_actions(ui),
                    Tab::Raster => self.raster_actions(ui),
                    Tab::Wfs => self.wfs_actions(ui),
                    Tab::Osm => self.osm_actions(ui),
                    Tab::Pdok => self.pdok_actions(ui),
                    Tab::Nlcs => self.nlcs_actions(ui),
                    Tab::Ahn => self.ahn_actions(ui),
                    Tab::Controle => self.controle_actions(ui),
                    Tab::Hoeveelheden => self.hoeveelheden_actions(ui),
                    Tab::Civiel => self.civiel_actions(ui),
                    Tab::Services => self.services_actions(ui),
                    Tab::Compare => self.compare.actions(ui),
                    _ => {}
                });
            }
            egui::ScrollArea::vertical().scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL | egui::scroll_area::ScrollSource::SCROLL_BAR).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(ui.available_width() - 6.0);
                let project_region=bridge::site().map(|s|s.region).unwrap_or(crate::localisation::current());
                if project_region!=crate::localisation::Region::Netherlands && matches!(self.tab,Tab::Civiel|Tab::Library|Tab::Controle|Tab::Hoeveelheden) {
                    ui.colored_label(WARN,crate::lang::tr("De civiele ontwerptools en infra-bibliotheek gebruiken momenteel NLCS-lagen. Voor dit project is een afzonderlijke mapping naar de opleverstandaard nodig.","Civil design tools and the infrastructure library currently use NLCS layers. This project needs a separate mapping to its delivery standard."));
                }
                match self.tab {
                    Tab::Location => self.location(ui),
                    Tab::Raster => self.raster(ui),
                    Tab::Wfs => self.wfs(ui),
                    Tab::Osm => self.osm(ui),
                    Tab::Pdok => self.pdok(ui),
                    Tab::Nlcs => self.nlcs_page(ui),
                    Tab::Ahn => self.ahn_page(ui),
                    Tab::Controle => self.controle_page(ui),
                    Tab::Hoeveelheden => self.hoeveelheden_page(ui),
                    Tab::Servers => self.servers_page(ui),
                    Tab::Coords => self.coords(ui),
                    Tab::Library => self.lib.page(ui),
                    Tab::Files => self.files.page(ui),
                    Tab::Civiel => self.civiel_page(ui, civiel_offsets),
                    Tab::Services => self.services_page(ui),
                    Tab::Localisation => self.localisation_page(ui),
                    Tab::Planning => self.planning.page(ui),
                    Tab::Compare => self.compare.page(ui),
                    Tab::Property => {}
                }
            });
        });
        if self.storing_site.is_none() {
            self.limit_questions(ui.ctx());
        }
    }
}

#[cfg(test)]
mod limit_popup_tests {
    use super::*;

    fn popup() -> LimitPopup {
        LimitPopup { title: "Vraag", text: "Te groot.".into(), coarser: "Grover.".into(), all_label: "Alles", all: "Alles.".into() }
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>) -> Option<LimitAnswer> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1024.0, 768.0))),
            events,
            ..Default::default()
        };
        let mut out = None;
        ctx.run_ui(input, |ui| out = limit_popup(ui.ctx(), "test", &popup())).drop_without_applying_deltas();
        out
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    fn buttons(ctx: &egui::Context) -> Vec<egui::Pos2> {
        let layer = egui::Id::new(("open-infra-limit", "test"));
        let mut w: Vec<_> = ctx.viewport(|vp| vp.prev_pass.widgets.layers().filter(|(l, _)| l.id == layer).flat_map(|(_, w)| w.to_vec()).collect());
        w.retain(|w| w.sense.is_focusable());
        w.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
        w.iter().map(|w| w.rect.center()).collect()
    }

    fn click(ctx: &egui::Context, pos: egui::Pos2) -> Option<LimitAnswer> {
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(ctx, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(ctx, vec![button(false)])
    }

    #[test]
    fn the_popup_waits_and_answers_each_way() {
        let ctx = egui::Context::default();
        assert_eq!(frame(&ctx, vec![]), None);
        assert_eq!(frame(&ctx, vec![]), None, "no answer without input");
        let at = buttons(&ctx);
        assert_eq!(at.len(), 3, "coarser, all, cancel");
        assert_eq!(click(&ctx, at[0]), Some(LimitAnswer::Coarser));
        assert_eq!(click(&ctx, at[1]), Some(LimitAnswer::All));
        assert_eq!(click(&ctx, at[2]), Some(LimitAnswer::Cancel));
        for (k, answer) in [(egui::Key::Enter, LimitAnswer::Coarser), (egui::Key::Escape, LimitAnswer::Cancel)] {
            let ctx = egui::Context::default();
            assert_eq!(frame(&ctx, vec![]), None);
            assert_eq!(frame(&ctx, vec![key(k)]), Some(answer), "{k:?}");
        }
        let ctx = egui::Context::default();
        assert_eq!(frame(&ctx, vec![key(egui::Key::Enter)]), None);
        assert_eq!(frame(&ctx, vec![key(egui::Key::Enter)]), Some(LimitAnswer::Coarser));
        ctx.run_ui(egui::RawInput::default(), |_| {}).drop_without_applying_deltas();
        assert_eq!(frame(&ctx, vec![key(egui::Key::Enter)]), None);
    }
}

#[cfg(test)]
mod server_combo_tests {
    use super::*;

    fn server(id: &str, name: &str) -> MapServer {
        MapServer {
            id: id.into(),
            kind: ServerKind::Wms,
            name: name.into(),
            region: "Testland".into(),
            url: format!("https://{id}.invalid/wms"),
            attribution: String::new(),
            default_layer: String::new(),
            max_zoom: None,
            min_zoom: None,
            exact_layer: false,
            builtin: true,
        }
    }

    fn frame(ctx: &egui::Context, servers: &[MapServer], events: Vec<egui::Event>) -> (Option<MapServer>, egui::Id) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1024.0, 768.0))),
            events,
            ..Default::default()
        };
        let mut out = None;
        ctx.run_ui(input, |ui| {
            let button = ui.make_persistent_id(egui::IdSalt::new("wms_srv"));
            out = Some((server_combo(ui, "wms_srv", servers, &[ServerKind::Wms], None), button));
        }).drop_without_applying_deltas();
        out.unwrap()
    }

    fn click(ctx: &egui::Context, servers: &[MapServer], pos: egui::Pos2) -> Option<MapServer> {
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(ctx, servers, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(ctx, servers, vec![button(false)]).0
    }

    fn popup_widgets(ctx: &egui::Context, popup: egui::Id) -> Vec<egui::WidgetRect> {
        let mut w: Vec<_> = ctx.viewport(|vp| {
            vp.prev_pass.widgets.layers().filter(|(l, _)| l.id == popup).flat_map(|(_, w)| w.to_vec()).collect()
        });
        w.retain(|w| w.sense.is_focusable());
        w.sort_by(|a, b| a.rect.top().total_cmp(&b.rect.top()));
        w
    }

    #[test]
    fn filter_field_keeps_the_server_list_open_and_a_pick_closes_it() {
        let ctx = egui::Context::default();
        let servers = vec![server("a", "Alfa"), server("b", "Bravo")];
        let (_, button) = frame(&ctx, &servers, vec![]);
        let popup = button.with("popup");
        let button_rect = ctx.read_response(button).expect("combo button").rect;
        click(&ctx, &servers, button_rect.center());
        frame(&ctx, &servers, vec![]);
        frame(&ctx, &servers, vec![]);
        assert!(egui::Popup::is_id_open(&ctx, popup), "the list opens on a click on the button");

        let filter = popup_widgets(&ctx, popup).into_iter().find(|w| w.sense.senses_drag()).expect("filter field");
        click(&ctx, &servers, filter.rect.center());
        frame(&ctx, &servers, vec![]);
        assert!(egui::Popup::is_id_open(&ctx, popup), "a click in the filter field must not close the list");
        assert_eq!(ctx.memory(|m| m.focused()), Some(filter.id), "the filter field takes keyboard focus");

        frame(&ctx, &servers, vec![egui::Event::Text("brav".into())]);
        frame(&ctx, &servers, vec![]);
        assert!(egui::Popup::is_id_open(&ctx, popup), "typing keeps the list open");
        let rows: Vec<_> = popup_widgets(&ctx, popup).into_iter().filter(|w| !w.sense.senses_drag()).collect();
        assert_eq!(rows.len(), 1, "the filter leaves only Bravo");

        let picked = click(&ctx, &servers, rows[0].rect.center());
        assert_eq!(picked.map(|s| s.id), Some("b".to_string()));
        frame(&ctx, &servers, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, popup), "picking a server closes the list");
    }

    #[test]
    fn escape_and_a_click_outside_still_close_the_server_list() {
        let ctx = egui::Context::default();
        let servers = vec![server("a", "Alfa")];
        let (_, button) = frame(&ctx, &servers, vec![]);
        let popup = button.with("popup");
        let button_rect = ctx.read_response(button).expect("combo button").rect;
        let open = |ctx: &egui::Context| {
            click(ctx, &servers, button_rect.center());
            frame(ctx, &servers, vec![]);
            frame(ctx, &servers, vec![]);
            assert!(egui::Popup::is_id_open(ctx, popup));
        };

        open(&ctx);
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        frame(&ctx, &servers, vec![esc]);
        frame(&ctx, &servers, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, popup), "Escape closes the list");

        open(&ctx);
        click(&ctx, &servers, egui::pos2(1000.0, 740.0));
        frame(&ctx, &servers, vec![]);
        assert!(!egui::Popup::is_id_open(&ctx, popup), "a click outside closes the list");
    }
}
