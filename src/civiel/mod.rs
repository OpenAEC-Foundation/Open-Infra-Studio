pub mod afgeleid;
pub mod api;
pub mod as_profiel;
pub mod corridor;
pub mod doorsnede;
pub mod graaf;
pub mod grading;
pub mod heights;
pub mod herkomst;
pub mod hoogteanalyse;
pub mod massa;
pub mod landmeten;
pub mod landxml;
pub mod levering;
pub mod model3d;
pub mod ondergrond;
pub mod rerun;
pub mod riool;
pub mod riool_in_profiel;
pub mod compare;
pub mod terrein;
pub mod bladen;
pub mod labels;
pub mod kruispunt;
pub mod profieltype;
pub mod hydrologie;
pub mod kerbs;
pub mod hydx;
pub mod percelen;
pub mod mesh;
pub mod puntenwolk;
pub mod uitwisseling;
pub mod ontwerpcriteria;
pub mod spoor;
pub mod stationing;
pub mod zicht;
pub mod geotechnics;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

use ocs_plugin_api::host::codec::{EntityType, Handle, Vector3};
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::basisdata::NlcsOptions;
use crate::lang::{tr, tr_format, DecimalMark};
use crate::bridge;
use crate::gis::terrain::{Model, NoSource, Source};
use crate::gis::crs::{self, XY};
use crate::gis::site::{Metric, Site};
use crate::nlcs::{self, Element, LayerSpec};
use crate::things::record;

#[derive(Clone, Debug)]
pub struct CivielOptions {
    pub nlcs: NlcsOptions,
    pub format: landmeten::Format,
    pub point_labels: bool,
    pub max_edge: f64,
    pub ahn_spacing: f64,
    pub interval: f64,
    pub major_every: u32,
    pub tick: f64,
    pub label_every: f64,
    pub step: f64,
    pub exaggeration: f64,
    pub section_every: f64,
    pub left: f64,
    pub right: f64,
    pub section_exaggeration: f64,
    pub per_row: usize,
    pub offsets: Vec<f64>,
    pub vertical_curve: f64,
    pub bands: usize,
    pub volume_cell: f64,
    pub level: f64,
    pub assembly: String,
    pub corridor_every: f64,
    pub corridor_views: bool,
    pub puntenwolk: Option<puntenwolk::Grondbron>,
    pub grond: Option<GivenGround>,
    pub source_crs: Option<String>,
    pub typed: Option<String>,
}

impl Default for CivielOptions {
    fn default() -> Self {
        Self {
            nlcs: NlcsOptions::default(),
            format: landmeten::Format::Auto,
            point_labels: true,
            max_edge: 100.0,
            ahn_spacing: 5.0,
            interval: 0.25,
            major_every: 4,
            tick: 10.0,
            label_every: 100.0,
            step: 1.0,
            exaggeration: 10.0,
            section_every: 20.0,
            left: 20.0,
            right: 20.0,
            section_exaggeration: 2.0,
            per_row: 4,
            offsets: vec![-3.0, 3.0],
            vertical_curve: 50.0,
            bands: 8,
            volume_cell: 1.0,
            level: 0.0,
            assembly: "weg".into(),
            corridor_every: 10.0,
            corridor_views: false,
            puntenwolk: None,
            grond: None,
            source_crs: None,
            typed: None,
        }
    }
}

pub fn settings() -> CivielOptions {
    let mut o = as_chosen();
    if let Ok(discipline) = crate::discipline::in_the_drawing(crate::discipline::DESIGN) {
        o.nlcs.discipline = discipline.into();
    }
    o
}

pub(crate) fn as_chosen() -> CivielOptions {
    let mut o = store().lock().unwrap().clone();
    if let Some(style) = bridge::target().and_then(|t| style_of(t.tab_id)) {
        style.put_on(&mut o);
    }
    o
}

pub fn plot_scale() -> f64 {
    as_chosen().nlcs.scale
}

pub fn set_plot_scale(scale: f64) -> Result<Option<String>, String> {
    if !SCALES.contains(&scale) {
        return Err(tr_format!("schaal 1:{scale} kan niet; geef een getal van 1 tot 1000000, zoals 50000 voor 1:50000", "scale 1:{scale} is not possible; give a number from 1 to 1000000, such as 50000 for 1:50000"));
    }
    let tab = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?.tab_id;
    let style = Style { scale, ..Style::of(&as_chosen()) };
    styles().lock().unwrap().insert(tab, DrawingStyle { style: Some(style), in_the_drawing: false });
    write_style(tab)
}

pub fn set_settings(o: CivielOptions) {
    change_settings(&as_chosen(), o);
}

pub fn change_settings(before: &CivielOptions, mut after: CivielOptions) {
    let style = Style::of(&after);
    if let Some(target) = bridge::target().filter(|_| style != Style::of(before)) {
        keep_style(target.tab_id, style);
    }
    let mut shared = store().lock().unwrap();
    Style::of(&shared).put_on(&mut after);
    *shared = after;
}

const SCALES: std::ops::RangeInclusive<f64> = 1.0..=1_000_000.0;

pub(crate) const STYLE_RECORD: &str = "CIVIEL";

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Style {
    scale: f64,
    status: nlcs::Status,
}

impl Style {
    fn of(o: &CivielOptions) -> Style {
        Style { scale: o.nlcs.scale, status: o.nlcs.status }
    }

    fn put_on(self, o: &mut CivielOptions) {
        (o.nlcs.scale, o.nlcs.status) = (self.scale, self.status);
    }

    fn from_record(text: &str) -> Option<Style> {
        serde_json::from_str::<Style>(text).ok().filter(|s| SCALES.contains(&s.scale))
    }
}

struct DrawingStyle {
    style: Option<Style>,
    in_the_drawing: bool,
}

fn styles() -> &'static Mutex<HashMap<u64, DrawingStyle>> {
    static S: OnceLock<Mutex<HashMap<u64, DrawingStyle>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn style_of(tab: u64) -> Option<Style> {
    styles().lock().unwrap().get(&tab).and_then(|kept| kept.style)
}

pub(crate) fn style_was_read(tab: u64, record: Option<String>) {
    let by_default = store().lock().unwrap().nlcs.scale;
    let scale = |style: Option<Style>| style.map_or(by_default, |s| s.scale);
    let style = record.as_deref().and_then(Style::from_record);
    let before = {
        let mut styles = styles().lock().unwrap();
        if styles.get(&tab).is_some_and(|kept| !kept.in_the_drawing) {
            return;
        }
        styles.insert(tab, DrawingStyle { style, in_the_drawing: true })
    };
    if before.is_some_and(|before| scale(before.style) != scale(style)) {
        crate::things::follow::scale_changed(tab);
    }
}

pub(crate) fn style_forgotten(tab: u64) {
    styles().lock().unwrap().remove(&tab);
}

fn keep_style(tab: u64, style: Style) {
    styles().lock().unwrap().insert(tab, DrawingStyle { style: Some(style), in_the_drawing: false });
    bridge::spawn_command(move || {
        let label = tr("Schaal en status", "Scale and status");
        let _following = crate::settings::things().then(crate::things::follow::caught_up);
        if let Err(e) = bridge::as_one_step(label, || write_style(tab)) {
            bridge::error(&format!("{label}: {e}"));
        }
    });
}

fn write_style(tab: u64) -> Result<Option<String>, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let Some(style) = styles().lock().unwrap().get(&tab).filter(|kept| !kept.in_the_drawing).and_then(|kept| kept.style) else { return Ok(None) };
    bridge::json_record_write(STYLE_RECORD, &serde_json::to_string(&style).map_err(|e| e.to_string())?)?;
    if let Some(kept) = styles().lock().unwrap().get_mut(&tab).filter(|kept| kept.style == Some(style)) {
        kept.in_the_drawing = true;
    }
    Ok(crate::settings::things().then(crate::things::follow::draw_all_again).and_then(Result::err))
}

fn store() -> &'static Mutex<CivielOptions> {
    static S: OnceLock<Mutex<CivielOptions>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(CivielOptions::default()))
}

pub struct Ctx {
    pub f: f64,
    pub k: f64,
    pub site: Option<Site>,
    pub opt: CivielOptions,
}

impl Ctx {
    pub fn new(opt: &CivielOptions) -> Result<Ctx, String> {
        let t = bridge::target().ok_or(tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing is active — click a button on the GIS tab in Open CAD Studio"))?;
        Ok(Ctx { f: t.unit_factor, k: opt.nlcs.scale / 1000.0 * t.unit_factor, site: bridge::site(), opt: opt.clone() })
    }

    fn same_status(&self, previous: nlcs::Status) -> bool {
        self.opt.nlcs.status == previous
    }

    pub fn given_system(&self) -> Result<Option<&str>, String> {
        crate::import::given_system(self.opt.source_crs.as_deref(), self.site.as_ref())
    }

    pub(crate) fn position(&self, system: &str) -> crs::Position {
        self.site.as_ref().map_or_else(crs::Position::not_known, |site| crs::position(system, &site.crs))
    }

    pub(crate) fn position_of_unstated_numbers(&self) -> crs::Position {
        self.site.as_ref().map_or_else(crs::Position::not_known, |site| crs::Placement::current().position_of_a_file(false, &site.crs, &site.crs))
    }

    pub fn to_drawing(&self, p: XY) -> XY {
        match &self.site {
            Some(s) => s.to_drawing(p, self.f),
            None => [p[0] * self.f, p[1] * self.f],
        }
    }

    pub fn from_drawing(&self, p: XY) -> XY {
        match &self.site {
            Some(s) => s.from_drawing(p, self.f),
            None => [p[0] / self.f, p[1] / self.f],
        }
    }

    pub fn metric(&self, coordinates: XY) -> Metric {
        self.site.as_ref().map_or(Metric::from_metres(coordinates), |s| s.metric(coordinates))
    }

    pub fn coordinates(&self, place: Metric) -> XY {
        self.site.as_ref().map_or(place.metres(), |s| s.coordinates(place))
    }

    pub fn metric_at(&self, drawn: XY) -> Metric {
        self.metric(self.from_drawing(drawn))
    }

    pub fn drawn_at(&self, place: Metric) -> XY {
        self.to_drawing(self.coordinates(place))
    }

    pub fn layer(&self, group: &str, name: &str, el: Element) -> Result<LayerSpec, String> {
        self.layer_in(self.opt.nlcs.status, group, name, el)
    }

    pub fn layer_in(&self, status: nlcs::Status, group: &str, name: &str, el: Element) -> Result<LayerSpec, String> {
        let obj = nlcs::object_by_name(group, name).ok_or_else(|| crate::lang::tr_format!("NLCS-object {group} {name} ontbreekt", "NLCS object {group} {name} is missing"))?;
        Ok(nlcs::layer(obj, status, &self.opt.nlcs.discipline, el))
    }

    pub fn text(&self, at: XY, value: &str, mm: f64, rotation: f64, spec: &LayerSpec, data: Option<&ExtendedDataRecord>) -> EntityType {
        let mut t = crate::emit::text(at, value, mm * self.k, rotation, &spec.name, data);
        crate::tekenblad::text_pen(&mut t, mm);
        t
    }
}

pub fn document(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    drawing(needs, extra).map(|d| d.doc)
}

pub(crate) fn document_without_selection(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    match bridge::view() {
        Some(doc) => Ok(doc),
        None => read_parts(needs, extra, false),
    }
}

pub(crate) struct Drawing {
    pub doc: ocs_plugin_api::host::codec::CadDocument,
    complete: bool,
}

pub(crate) fn drawing(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle]) -> Result<Drawing, String> {
    match bridge::view() {
        Some(doc) => Ok(Drawing { doc, complete: true }),
        None => read_parts(needs, extra, true).map(|doc| Drawing { doc, complete: false }),
    }
}

impl Drawing {
    pub(crate) fn missing_in(&self, area: [f64; 4]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
        if self.complete { Ok(ocs_plugin_api::host::codec::CadDocument::new()) } else { read_area(&self.doc, area) }
    }
}

fn read_parts(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle], selection: bool) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let mut small: Vec<ocs_plugin_api::host::codec::Handle> = extra.to_vec();
    if selection {
        small.extend(bridge::selection().unwrap_or_default());
    }
    let given = small.clone();
    let mut meshes = Vec::new();
    for (kind, _, hs) in bridge::index_read() {
        if needs.contains(&kind.as_str()) {
            if kind == "tin" { meshes.extend(hs) } else { small.extend(hs) }
        }
    }
    let mut seen = std::collections::HashSet::new();
    small.retain(|h| seen.insert(*h));
    meshes.retain(|h| seen.insert(*h));
    let mut doc = bridge::partial_document(&small, 500)?;
    let behind: Vec<EntityType> = given.iter().filter_map(|h| as_profiel::axis_behind(&doc, doc.get_entity(*h)?)).collect();
    for axis in behind {
        if seen.insert(axis.common().handle) {
            bridge::adopt(&mut doc, axis);
        }
    }
    if needs.contains(&"tin") {
        if let Ok(found) = terrain_objects() {
            for e in found {
                if seen.insert(e.common().handle) {
                    bridge::adopt(&mut doc, e);
                }
            }
        }
    }
    meshes.retain(|h| doc.get_entity(*h).is_none());
    for chunk in meshes.chunks(4) {
        for e in bridge::entities(chunk)?.into_iter().flatten() {
            bridge::adopt(&mut doc, e);
        }
    }
    Ok(doc)
}

fn terrain_objects() -> Result<Vec<EntityType>, String> {
    let mut out = Vec::new();
    for (kind, layer, page) in [("MESH", "*-OG-TRIANGULATIE-*", 4), ("3DFACE", "*-OG-TRIANGULATIE-*", 500), ("POLYLINE3D", "*-OG-GRENS-*", 500)] {
        bridge::visit_query_pages(serde_json::json!({"type": kind, "layer": layer}), page, |e| {
            out.push(e);
            Ok(())
        })?;
    }
    Ok(out)
}

fn read_area(doc: &ocs_plugin_api::host::codec::CadDocument, area: [f64; 4]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let mut out = ocs_plugin_api::host::codec::CadDocument::new();
    for kind in ["LWPOLYLINE", "POLYLINE2D", "POLYLINE3D", "LINE", "POINT"] {
        let query = serde_json::json!({"type": kind, "xdata_app": bridge::XDATA_APP, "bounds": area});
        for e in bridge::query(query)? {
            if doc.get_entity(e.common().handle).is_none() {
                bridge::adopt(&mut out, e);
            }
        }
    }
    if bridge::view().is_none() {
        for kind in ["LWPOLYLINE", "LINE", "POINT", "CIRCLE"] {
            for store in record::STORES {
                for e in bridge::query(serde_json::json!({"type": kind, "xdata_app": store, "bounds": area}))? {
                    if record::carried_by(&e) && [doc, &out].iter().all(|d| d.get_entity(e.common().handle).is_none()) {
                        bridge::adopt(&mut out, e);
                    }
                }
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
pub struct Out {
    layers: Vec<(LayerSpec, Vec<EntityType>)>,
}

enum LayerWrite<'a> {
    Draw,
    Append(Option<&'a str>, &'a [(ocs_plugin_api::host::codec::Handle, String)]),
}

impl Out {
    pub fn put(&mut self, spec: &LayerSpec, e: impl IntoIterator<Item = EntityType>) {
        match self.layers.iter_mut().find(|(s, _)| s.name == spec.name) {
            Some((_, v)) => v.extend(e),
            None => self.layers.push((spec.clone(), e.into_iter().collect())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(|(_, e)| e.is_empty())
    }

    pub(crate) fn draw_instead_on(&mut self, other: &LayerSpec, layer: &str) {
        let (moved, kept) = std::mem::take(&mut self.layers).into_iter().partition(|(spec, _)| spec.name == layer);
        self.layers = kept;
        for (spec, mut entities) in moved {
            for common in entities.iter_mut().map(EntityType::common_mut) {
                common.layer = other.name.clone();
                common.color = bridge::nlcs_color(&spec);
            }
            self.put(other, entities);
        }
    }

    pub(crate) fn entities(&self) -> impl Iterator<Item = &EntityType> {
        self.layers.iter().flat_map(|(_, e)| e)
    }

    pub(crate) fn entities_mut(&mut self) -> impl Iterator<Item = &mut EntityType> {
        self.layers.iter_mut().flat_map(|(_, e)| e.iter_mut())
    }

    pub(crate) fn counts(&self) -> Vec<(String, usize)> {
        self.layers.iter().map(|(spec, e)| (spec.name.clone(), e.len())).collect()
    }

    pub(crate) fn take(&mut self, other: Out) {
        for (spec, e) in other.layers {
            self.put(&spec, e);
        }
    }

    pub fn write(self, label: &str) -> Result<usize, String> {
        self.write_handles(label).map(|h| h.len())
    }

    pub fn write_handles(self, label: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Draw)
    }

    pub(crate) fn refresh_credited(self, label: &str, group: &str, credits: impl IntoIterator<Item = String>, delivery: &bridge::Delivery) -> Result<bridge::Refreshed, String> {
        bridge::credited(label, credits, || self.refresh(label, group, delivery))
    }

    pub(crate) fn refresh(self, label: &str, group: &str, delivery: &bridge::Delivery) -> Result<bridge::Refreshed, String> {
        let refreshed = bridge::with_import_undo(label, || bridge::refresh_import(label, group, self.into_entities(), delivery))?;
        api::note("elementen", refreshed.in_drawing());
        Ok(refreshed)
    }

    pub(crate) fn write_import(self, label: &str, group: &str, position: crs::Position) -> Result<bridge::Refreshed, String> {
        let refreshed = bridge::with_import_undo(label, || bridge::add_imported_entities(label, group, self.into_entities(), position))?;
        api::note("elementen", refreshed.in_drawing());
        Ok(refreshed)
    }

    pub(crate) fn write_from(self, label: &str, group: &str, position: crs::Position) -> Result<bridge::Refreshed, String> {
        Ok(bridge::Refreshed { drawn: self.write_to(label, LayerWrite::Append(Some(group), &[]))?, position, ..bridge::Refreshed::default() })
    }

    fn append(self, label: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Append(None, &[]))
    }

    fn write_to(self, label: &str, mode: LayerWrite<'_>) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        bridge::with_import_undo(label, || {
            let all = self.into_entities();
            let handles = match mode {
                LayerWrite::Draw => bridge::add_entities_handles(label, all)?,
                LayerWrite::Append(group, originals) => bridge::append_entities(label, group, all, originals)?,
            };
            api::note("elementen", handles.len());
            Ok(handles)
        })
    }

    fn into_entities(self) -> Vec<EntityType> {
        self.layers.into_iter().flat_map(|(spec, entities)| {
            if spec.object_id != 0 {
                bridge::ensure_nlcs_layer(&spec);
            } else {
                bridge::ensure_styled_layer(&spec);
            }
            entities
        }).collect()
    }
}

pub(crate) fn exaggeration_said(v: f64) -> String {
    ((v * 100.0).round() / 100.0).to_string()
}

pub fn record(pairs: &[(&str, String)]) -> ExtendedDataRecord {
    bridge::object_data(pairs.iter().map(|(k, v)| (*k, v.clone())))
}

pub fn whole_record(pairs: &[(&str, String)]) -> Result<ExtendedDataRecord, String> {
    bridge::whole_object_data(pairs.iter().map(|(k, v)| (*k, v.clone())))
}

pub fn data_value(e: &EntityType, key: &str) -> Option<String> {
    crate::object_data::value(e, key).map(str::to_owned)
}

pub fn v3(p: XY, z: f64) -> Vector3 {
    Vector3::new(p[0], p[1], z)
}

pub fn station(m: f64) -> String {
    let neg = m < -1e-9;
    let m = m.abs();
    let km = (m / 1000.0).floor();
    let rest = m - km * 1000.0;
    let rest_s = if (rest - rest.round()).abs() < 0.005 { format!("{:03.0}", rest.round()) } else { format!("{:06.2}", rest).with_decimal_mark() };
    let (km, rest_s) = if rest_s.starts_with("1000") { (km + 1.0, "000".to_string()) } else { (km, rest_s) };
    format!("{}{}+{}", if neg { "-" } else { "" }, km, rest_s)
}

fn annotation_extent(e: &EntityType) -> Option<[f64; 4]> {
    match e {
        EntityType::Text(t) => {
            let at = t.alignment_point.unwrap_or(t.insertion_point);
            let w = t.value.chars().count() as f64 * t.height * 0.8;
            Some([at.x, at.y - t.height, at.x + w, at.y + t.height])
        }
        EntityType::Solid(s) => {
            let c = [s.first_corner, s.second_corner, s.third_corner, s.fourth_corner];
            Some(c.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]))
        }
        _ => None,
    }
}

pub(super) fn clear_of(layers: &[&str], own: &[ocs_plugin_api::host::codec::Handle], want: [f64; 4], up: bool, gap: f64) -> XY {
    let own: std::collections::HashSet<_> = own.iter().copied().collect();
    let mut taken: Vec<[f64; 4]> = Vec::new();
    for layer in layers {
        let _ = bridge::visit_query_pages(serde_json::json!({"layer": layer}), 2000, |e| {
            if !own.contains(&e.common().handle) {
                taken.extend(annotation_extent(&e));
            }
            Ok(())
        });
    }
    let (mut dx, mut dy) = (0.0, 0.0);
    for _ in 0..=taken.len() {
        let at = [want[0] + dx, want[1] + dy, want[2] + dx, want[3] + dy];
        let on: Vec<&[f64; 4]> = taken.iter().filter(|b| b[0] < at[2] && at[0] < b[2] && b[1] < at[3] && at[1] < b[3]).collect();
        if on.is_empty() {
            break;
        }
        if up {
            dy += on.iter().map(|b| b[3]).fold(f64::MIN, f64::max) + gap - at[1];
        } else {
            dx += on.iter().map(|b| b[2]).fold(f64::MIN, f64::max) + gap - at[0];
        }
    }
    [dx, dy]
}

pub fn nice_step(v: f64) -> f64 {
    let v = v.max(1e-3);
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|s| *s >= v * 0.999).unwrap_or(10.0 * p)
}

pub(crate) const SMOOTHED_OVER_M: f64 = 1.5;

pub struct Hoogtebron {
    src: Source,
    ground: crate::gis::terrain::Sampler,
    surface: Option<crate::gis::terrain::Sampler>,
    surface_said: Option<String>,
    to_source: Option<crs::Transformer>,
    site: Site,
    f: f64,
}

pub fn hoogtebron(ctx: &Ctx) -> Result<Hoogtebron, String> {
    ground_source(ctx).map_err(String::from)
}

fn ground_source(ctx: &Ctx) -> Result<Hoogtebron, NoSource> {
    let site = height_site(ctx).map_err(NoSource::NotHere)?;
    let src = Source::find(&site, Model::Ground)?;
    hoogtebron_of(ctx, site, src).map_err(NoSource::NotRead)
}

fn height_site(ctx: &Ctx) -> Result<Site, String> {
    ctx.site.clone().ok_or_else(|| crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie): daar hangen de hoogtes aan", "set the project location first (GIS → Location): the heights depend on it").to_string())
}

pub fn hoogtebron_ahn(ctx: &Ctx) -> Result<Hoogtebron, String> {
    hoogtebron_from(ctx, Source::ahn)
}

fn ahn_is_own_choice(ctx: &Ctx) -> bool {
    ctx.site.as_ref().and_then(|site| Source::for_existing(site, Model::Ground).ok()).is_some_and(|c| c.first().is_some_and(|c| c.is_ahn()))
}

fn hoogtebron_ahn_recorded(ctx: &Ctx) -> Result<Hoogtebron, String> {
    hoogtebron_from(ctx, Source::ahn_recorded)
}

const SAME_GROUND_M: f64 = 0.0055;
const TIN: &str = "tin";
pub(crate) const GROUND_RECORD: &str = "maaiveld_bron";
pub(crate) const GROUND_PLACE_RECORD: &str = "maaiveld_plaats";
const LABELS_BEFORE_NAMES: [(&str, &str); 2] = [("AHN4 maaiveld (DTM)", "ahn4"), ("Terrain Tiles (SRTM/NASA, USGS 3DEP)", "terrain-tiles")];

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectArea([f64; 4]);

impl ProjectArea {
    fn of(site: &Site) -> Option<ProjectArea> {
        site.bbox_lonlat().ok().map(ProjectArea)
    }

    fn recorded_on(e: &EntityType) -> Option<ProjectArea> {
        let sides: Vec<f64> = data_value(e, GROUND_PLACE_RECORD)?.split(';').filter_map(|side| side.parse().ok()).collect();
        sides.try_into().ok().map(ProjectArea)
    }

    fn overlaps(&self, other: &ProjectArea) -> bool {
        crate::gis::globe::meet(self.0, other.0)
    }
}

impl std::fmt::Display for ProjectArea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.map(|side| format!("{side:.6}")).join(";"))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaidOn {
    names: BTreeSet<String>,
    areas: Vec<ProjectArea>,
    reference: heights::HeightReference,
    levels: Vec<(XY, f64)>,
    before_names: bool,
}

impl LaidOn {
    fn of<'a>(drawn: impl IntoIterator<Item = &'a EntityType>) -> LaidOn {
        let mut was = LaidOn::default();
        let mut without_name = false;
        for e in drawn {
            let source = data_value(e, "bron");
            let text = match e {
                EntityType::Text(t) => Some(t.value.as_str()),
                _ => source.as_deref(),
            };
            let name = data_value(e, GROUND_RECORD).filter(|name| !name.is_empty()).or_else(|| text.and_then(name_in_label).map(str::to_owned));
            if let Some(name) = name {
                return LaidOn { names: [name].into(), areas: ProjectArea::recorded_on(e).into_iter().collect(), ..LaidOn::default() };
            }
            was.before_names |= source.is_none();
            without_name |= data_value(e, GROUND_RECORD).is_some();
        }
        was.before_names &= !without_name;
        was
    }

    fn drawn(handles: &[Handle]) -> Result<LaidOn, String> {
        let mut was = LaidOn::default();
        for part in handles.chunks(500) {
            let here = Self::of(crate::bridge::entities(part)?.iter().flatten());
            if !here.names.is_empty() {
                return Ok(here);
            }
            was.before_names |= here.before_names;
        }
        Ok(was)
    }

    fn indexed(kind: &str, name: &str) -> Result<LaidOn, String> {
        Self::drawn(&crate::bridge::index_read().into_iter().filter(|(k, n, _)| k == kind && n == name).flat_map(|(_, _, handles)| handles).collect::<Vec<_>>())
    }

    fn or(&self, other: LaidOn) -> LaidOn {
        if self.is_unknown() || !self.names_the_ground_here(bridge::site().as_ref()) { LaidOn { before_names: self.before_names || other.before_names, ..other } } else { self.clone() }
    }

    fn other_ground(&self, ctx: &Ctx, now: &Maaiveld) -> Option<String> {
        let id = now.id()?;
        if self.is_unknown() && !self.before_names {
            return others_lie_elsewhere(ctx, now, &id);
        }
        (!self.names.is_empty() && !self.names.contains(&id)).then(|| {
            let from: Vec<String> = self.names.iter().map(|name| ground_name(name)).collect();
            tr_format!(" Let op: het maaiveld kwam uit {} en komt nu uit {}.", " Note: the ground came from {} and now comes from {}.", from.join(" + "), now.label())
        })
    }

    fn names_the_ground_here(&self, site: Option<&Site>) -> bool {
        let Some(site) = site else { return false };
        match self.areas.is_empty() {
            true => self.names.contains(TIN) || self.names.iter().any(|name| chosen_by_v2026_52(site, name)),
            false => ProjectArea::of(site).is_some_and(|here| self.areas.iter().any(|area| area.overlaps(&here))),
        }
    }

    fn is_unknown(&self) -> bool {
        self.names.is_empty() && !self.proves_a_reference() && self.levels.is_empty()
    }

    fn proves_a_reference(&self) -> bool {
        self.reference.known() && !self.reference.partial
    }

    fn fits(&self, bron: &mut Hoogtebron) -> Result<bool, NoSource> {
        if self.proves_a_reference() {
            return Ok(self.reference.agrees(&bron.reference()) && self.has_heights(bron)?);
        }
        let same = self.levels.iter().filter(|(p, then)| bron.height(*p).is_some_and(|now| (then - now).abs() <= SAME_GROUND_M)).count();
        match bron.error() {
            _ if 2 * same > self.levels.len() => Ok(true),
            Some(why) => Err(NoSource::NotRead(why)),
            None => Ok(false),
        }
    }

    fn has_heights(&self, bron: &mut Hoogtebron) -> Result<bool, NoSource> {
        if self.levels.is_empty() {
            return bron.src.holds_data(&bron.site).map_err(|e| NoSource::NotRead(bron.src.not_answering(&e)));
        }
        let found = self.levels.iter().any(|(p, _)| bron.height(*p).is_some());
        match bron.error() {
            Some(why) if !found => Err(NoSource::NotRead(why)),
            _ => Ok(found),
        }
    }

    fn was_fetched(&self) -> bool {
        self.names.iter().any(|name| name != TIN) || (self.names.is_empty() && self.proves_a_reference() && !self.levels.is_empty())
    }

    fn chosen_before_names(&self, ctx: &Ctx, site: &Site, candidates: &[crate::gis::terrain::Candidate]) -> Result<Option<Hoogtebron>, NoSource> {
        let Some(chosen) = candidates.iter().find(|c| chosen_by_v2026_52(site, c.id())) else { return Ok(None) };
        let mut bron = hoogtebron_of(ctx, site.clone(), chosen.open(site, Model::Ground)?).map_err(NoSource::NotRead)?;
        Ok(self.has_heights(&mut bron)?.then_some(bron))
    }

    fn source(&self, ctx: &Ctx) -> Result<Option<Hoogtebron>, NoSource> {
        if self.is_unknown() && !self.before_names {
            return Ok(None);
        }
        let no_place = |why| if self.was_fetched() { NoSource::NotRead(why) } else { NoSource::NotHere(why) };
        let site = height_site(ctx).map_err(no_place)?;
        let candidates = Source::for_existing(&site, Model::Ground).map_err(no_place)?;
        if self.is_unknown() {
            return self.chosen_before_names(ctx, &site, &candidates);
        }
        let open = |candidate: &crate::gis::terrain::Candidate| {
            let src = candidate.open(&site, Model::Ground)?;
            hoogtebron_of(ctx, site.clone(), src).map_err(NoSource::NotRead)
        };
        if let Some(named) = candidates.iter().find(|c| self.names.contains(c.id())).filter(|_| self.names_the_ground_here(Some(&site))) {
            return open(named).map(Some);
        }
        if self.names.contains(TIN) || (!self.proves_a_reference() && self.levels.is_empty()) {
            return Ok(None);
        }
        let mut silent = None;
        for candidate in &candidates {
            match open(candidate).and_then(|mut bron| Ok(self.fits(&mut bron)?.then_some(bron))) {
                Ok(Some(bron)) => return Ok(Some(bron)),
                Ok(None) => {}
                Err(why) if self.proves_a_reference() => return Err(why),
                Err(why) => silent = silent.or(Some(why)),
            }
        }
        silent.map_or(Ok(None), Err)
    }
}

fn others_lie_elsewhere(ctx: &Ctx, now: &Maaiveld, id: &str) -> Option<String> {
    let index = crate::bridge::index_read().into_iter().filter(|(kind, _, _)| ["grading", "kantlijn", "corridor", "grondprofiel"].contains(&kind.as_str()));
    let drawn = index.filter_map(|(_, _, handles)| LaidOn::drawn(&handles).ok());
    let (named, nameless): (Vec<_>, Vec<_>) = drawn.chain(graaf::all_laid_on()).chain(riool::all_laid_on(ctx)).partition(|was| !was.names.is_empty());
    let mut names: BTreeSet<String> = named.into_iter().filter(|was| !was.names.contains(id) && was.names_the_ground_here(ctx.site.as_ref())).flat_map(|was| was.names).collect();
    if matches!(now, Maaiveld::Bron(_)) {
        let (before_names, by_heights): (Vec<_>, Vec<_>) = nameless.into_iter().partition(|was| was.before_names);
        let sources = before_names.first().into_iter().chain(&by_heights).filter_map(|was| was.source(ctx).ok().flatten());
        names.extend(sources.map(|bron| bron.id()).filter(|other| other != id));
    }
    (!names.is_empty()).then(|| {
        let on: Vec<String> = names.iter().map(|name| ground_name(name)).collect();
        tr_format!(" Let op: andere civiele objecten in deze tekening liggen op {}.", " Note: other civil objects in this drawing lie on {}.", on.join(" + "))
    })
}

fn chosen_by_v2026_52(site: &Site, source: &str) -> bool {
    if crs::in_netherlands_of_v2026_52(site.lon, site.lat) { source.starts_with("ahn") } else { source == "terrain-tiles" }
}

fn name_in_label(text: &str) -> Option<&'static str> {
    LABELS_BEFORE_NAMES.iter().find(|(label, _)| text.starts_with(label)).map(|(_, name)| *name).or_else(|| text.contains(" (TIN, ").then_some(TIN))
}

fn ground_name(id: &str) -> String {
    let label = LABELS_BEFORE_NAMES.iter().find(|(_, name)| *name == id).map(|(label, _)| (*label).to_owned());
    match id {
        TIN => "TIN".into(),
        _ => label.or_else(|| crate::sources::heights::name_of(id)).unwrap_or_else(|| id.to_owned()),
    }
}

fn hoogtebron_from(ctx: &Ctx, pick: fn(&Site, Model) -> Result<Source, String>) -> Result<Hoogtebron, String> {
    let site = height_site(ctx)?;
    let src = pick(&site, Model::Ground)?;
    hoogtebron_of(ctx, site, src)
}

fn hoogtebron_of(ctx: &Ctx, site: Site, src: Source) -> Result<Hoogtebron, String> {
    let ground = src.sampler(1.0)?;
    Ok(Hoogtebron { to_source: conversion(&site, &src)?, src, ground, surface: None, surface_said: None, site, f: ctx.f })
}

fn conversion(site: &Site, src: &Source) -> Result<Option<crs::Transformer>, String> {
    (site.crs != src.crs).then(|| crs::Transformer::new(&site.crs, &src.crs)).transpose()
}

impl Hoogtebron {
    pub fn of_form(ctx: &Ctx, form: &crate::sources::form::Form, layer: Option<&str>) -> Result<Hoogtebron, String> {
        let site = height_site(ctx)?;
        let src = Source::of_form(form, layer, &site)?;
        let ground = src.sampler(1.0)?;
        Ok(Hoogtebron { to_source: conversion(&site, &src)?, src, ground, surface: None, surface_said: None, site, f: ctx.f })
    }

    pub(crate) fn with_surface(self) -> Result<Hoogtebron, String> {
        let found = Source::surface_for(&self.site, &self.src);
        let surface_said = found.said(crate::lang::tr("bruggen liggen op maaiveldhoogte en bouwwerken hebben een aangenomen hoogte (panden 6 m, andere 1 m).", "bridges lie at ground height and structures have an assumed height (buildings 6 m, others 1 m)."));
        let surface = found.source.map(|s| s.sampler_in(&self.src.crs, 1.0)).transpose()?;
        Ok(Hoogtebron { surface, surface_said, ..self })
    }

    pub fn source(&self) -> &Source {
        &self.src
    }

    pub(crate) fn position(&self) -> crs::Position {
        self.src.position(&self.site)
    }

    fn id(&self) -> String {
        self.src.id()
    }

    pub(super) fn reference(&self) -> heights::HeightReference {
        match self.src.datum {
            Some(code) => heights::HeightReference::new(&self.src.datum(), &format!("{} height (EPSG:{code})", self.src.datum())).unwrap_or_default(),
            None => heights::HeightReference::default(),
        }
    }

    fn check_fill(&self, tin: &terrein::Tin) -> Result<(), String> {
        if tin.reference.permits_fill(&self.reference()) {
            Ok(())
        } else {
            Err(format!("{} {}.", self.label(), crate::lang::tr(
                "kan dit terrein niet aanvullen met dezelfde hoogtereferentie",
                "cannot fill gaps in this terrain with the same height reference",
            )))
        }
    }

    fn in_src(&self, p: XY) -> Option<XY> {
        let q = self.site.from_drawing(p, self.f);
        self.to_source.as_ref().map_or(Some(q), |to| to.apply(q).ok())
    }

    pub fn height(&mut self, p: XY) -> Option<f64> {
        let q = self.in_src(p)?;
        self.ground.height(q[0], q[1])
    }

    pub fn surface(&mut self, p: XY) -> Option<f64> {
        let q = self.in_src(p)?;
        match self.surface.as_mut() {
            Some(s) => s.height(q[0], q[1]),
            None => self.ground.height(q[0], q[1]),
        }
    }

    pub(crate) fn could_not_read_ground(&self, p: XY) -> bool {
        self.in_src(p).is_some_and(|q| self.ground.could_not_read(q[0], q[1]))
    }

    pub(crate) fn could_not_read_surface(&self, p: XY) -> bool {
        self.in_src(p).is_some_and(|q| self.surface.as_ref().unwrap_or(&self.ground).could_not_read(q[0], q[1]))
    }

    pub fn load(&mut self, points: impl IntoIterator<Item = XY>) {
        let points: Vec<XY> = points.into_iter().filter_map(|p| self.in_src(p)).collect();
        self.ground.load(points);
    }

    pub(crate) fn load_small_project(&mut self) {
        const SMALLEST_TILE: f64 = 500.0;
        const MOST_TILES: usize = 25;
        let Ok([west, south, east, north]) = self.in_source(self.site.bbox()) else { return };
        let beside = SMOOTHED_OVER_M / crs::plane_unit_in_metres(&self.src.crs);
        let along = |from: f64, to: f64| {
            let (from, to) = (from - beside, to + beside);
            let steps = ((to - from) / SMALLEST_TILE).ceil().max(1.0) as usize;
            (0..=steps).map(move |i| from + (to - from) * i as f64 / steps as f64)
        };
        let spots: Vec<XY> = along(south, north).flat_map(|y| along(west, east).map(move |x| [x, y])).take(MOST_TILES + 1).collect();
        if spots.len() > MOST_TILES {
            return;
        }
        let spots = &spots;
        std::thread::scope(|threads| {
            if let Some(surface) = self.surface.as_mut() {
                threads.spawn(move || surface.load(spots.iter().copied()));
            }
            self.ground.load(spots.iter().copied());
        });
    }

    pub fn grid(&self, bbox_rd: [f64; 4], cell: f64, progress: &dyn Fn(String)) -> Result<crate::gis::terrain::Grid, String> {
        self.src.fetch_in("EPSG:28992", bbox_rd, cell, progress)
    }

    pub fn error(&self) -> Option<String> {
        self.ground.error().or_else(|| self.surface.as_ref()?.error())
    }

    pub fn grid_points(&self, ctx: &Ctx, spacing: f64, progress: &dyn Fn(String)) -> Result<(Vec<terrein::P3>, String), String> {
        self.grid_points_in(ctx, self.site.bbox(), spacing, progress)
    }

    pub fn in_source(&self, area: [f64; 4]) -> Result<[f64; 4], String> {
        if self.site.crs == self.src.crs {
            Ok(area)
        } else {
            crate::gis::site::envelope(area, &crs::Transformer::new(&self.site.crs, &self.src.crs)?)
        }
    }

    pub fn drawing_rect_of(&self, area: [f64; 4]) -> [f64; 4] {
        let (p, q) = (self.site.to_drawing([area[0], area[1]], self.f), self.site.to_drawing([area[2], area[3]], self.f));
        [p[0], p[1], q[0], q[1]]
    }

    pub fn grid_points_in(&self, ctx: &Ctx, area: [f64; 4], spacing: f64, progress: &dyn Fn(String)) -> Result<(Vec<terrein::P3>, String), String> {
        let cell = spacing / self.src.unit_in_metres();
        let b = self.in_source(area)?;
        let cells = ((b[2] - b[0]) / cell) * ((b[3] - b[1]) / cell);
        if cells > 200_000.0 {
            return Err(format!("{cells:.0} {} {spacing} m", crate::lang::tr("punten is te veel: kies een grotere puntafstand dan", "points is too many: choose a spacing larger than")));
        }
        let grid = self.src.fetch(b, spacing, progress)?;
        let to = crate::gis::vector::data_to_site(&self.site, &self.src.crs, &[])?;
        let rect = self.drawing_rect_of(area);
        let mut out = Vec::with_capacity(grid.w * grid.h);
        for row in 0..grid.h {
            for col in 0..grid.w {
                let Some(z) = grid.at(col, row) else { continue };
                let Some(q) = to(grid.centre(col, row)) else { continue };
                let p = self.site.to_drawing(q, self.f);
                if crate::gis::vector::inside(p, rect) {
                    out.push([p[0], p[1], z * ctx.f]);
                }
            }
        }
        if out.is_empty() {
            return Err(format!("{} {}", self.src.label(), crate::lang::tr("heeft geen hoogtes in het importgebied", "has no heights in the import area")));
        }
        Ok((out, self.src.gaps_said(&grid)))
    }

    pub(crate) fn own_points(&self, area: [f64; 4], reading: crate::sources::heights::Reading, counted_from: Option<XY>, progress: &dyn Fn(String)) -> Result<(Vec<terrein::P3>, crate::sources::heights::OwnCells), String> {
        let mut cells = self.src.own_cells(&self.site, area, reading, counted_from, progress)?;
        let to = crate::gis::vector::data_to_site(&self.site, &self.src.ground_crs(), &[])?;
        let mut points = Vec::with_capacity(cells.heights.len());
        cells.heights.retain(|[x, y, z]| {
            let Some(q) = to([*x, *y]) else { return false };
            let p = self.site.to_drawing(q, self.f);
            points.push([p[0], p[1], z * self.f]);
            true
        });
        Ok((points, cells))
    }

    pub fn label(&self) -> String {
        match crate::sources::heights::any_form() {
            true => self.src.model_label(),
            false if self.src.reference().starts_with("ahn4@") => "AHN4 maaiveld (DTM)".into(),
            false => self.src.label(),
        }
    }

    pub fn described(&self) -> String {
        self.src.claim().after(self.label())
    }

    pub(crate) fn fetched(bron: &str) -> bool {
        let bron = crate::gis::ground_claim::without_caveat(bron);
        let number = |s: &str| s.parse::<f64>().is_ok() || s.replace(',', ".").parse::<f64>().is_ok();
        let grid = LABELS_BEFORE_NAMES.into_iter().any(|(label, _)| {
            bron.strip_prefix(label).and_then(|r| r.strip_prefix(" om de ").or_else(|| r.strip_prefix(" every "))).and_then(|r| r.strip_suffix(" m")).is_some_and(number)
        });
        let cloud = crate::gis::pointcloud::Edition::ALL.into_iter().any(|e| {
            [(format!("{}-puntenwolk, ", e.short()), ", cel "), (format!("{} point cloud, ", e.short()), ", cell ")].into_iter().any(|(head, cell)| {
                bron.strip_prefix(head.as_str()).and_then(|r| r.rsplit_once(cell)).and_then(|(_, r)| r.split_once(" m, tol ")).is_some_and(|(c, t)| number(c) && t.strip_suffix(" m").is_some_and(number))
            })
        });
        grid || cloud || bron == "CityGML"
    }

    pub fn attribution(&self) -> &str {
        self.src.attribution()
    }

    pub fn datum(&self) -> String {
        self.src.datum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GivenGround {
    Tin,
    Ahn,
    Auto,
}

impl GivenGround {
    pub fn from_args(args: &api::Args) -> Option<GivenGround> {
        match args.str("BRON")?.to_ascii_uppercase().as_str() {
            "TIN" => Some(GivenGround::Tin),
            "AHN" => Some(GivenGround::Ahn),
            "AUTO" => Some(GivenGround::Auto),
            _ => None,
        }
    }
}

pub enum Maaiveld {
    Tin(levering::Ground),
    Bron(Hoogtebron),
    Puntenwolk(puntenwolk::Strook),
}

impl Maaiveld {
    pub(crate) fn reference(&self) -> heights::HeightReference {
        match self {
            Self::Tin(g) => g.references().for_calculation().unwrap_or_default(),
            Self::Bron(b) => b.reference(),
            Self::Puntenwolk(_) => heights::HeightReference::default(),
        }
    }

    pub fn find(ctx: &Ctx, doc: &ocs_plugin_api::host::codec::CadDocument) -> Result<Maaiveld, String> {
        Self::find_again(ctx, &levering::Terrains::of(doc), &LaidOn::default())
    }

    fn find_again(ctx: &Ctx, terrains: &levering::Terrains, was: &LaidOn) -> Result<Maaiveld, String> {
        if let Some(g) = &ctx.opt.puntenwolk {
            return Ok(Maaiveld::Puntenwolk(puntenwolk::Strook::new(ctx, g)?));
        }
        if ctx.opt.grond == Some(GivenGround::Ahn) {
            return Ok(Maaiveld::Bron(hoogtebron_ahn(ctx)?));
        }
        let ground = terrains.ground(&['B'])?;
        match ground.is_empty() {
            false => Ok(Maaiveld::Tin(ground)),
            true if ctx.opt.grond == Some(GivenGround::Tin) => {
                Err(crate::lang::tr("geen TIN van het bestaande terrein in de tekening: maak er een (CIV_TIN) of laat BRON=TIN weg", "no TIN of the existing ground in the drawing: make one (CIV_TIN) or leave BRON=TIN out").into())
            }
            true if ctx.opt.grond == Some(GivenGround::Auto) => Ok(Maaiveld::Bron(hoogtebron(ctx)?)),
            true => match was.source(ctx)? {
                Some(bron) => Ok(Maaiveld::Bron(bron)),
                None => Ok(Maaiveld::Bron(hoogtebron(ctx)?)),
            },
        }
    }

    fn recorded(&self) -> [(&'static str, String); 2] {
        let area = match self {
            Maaiveld::Bron(b) => ProjectArea::of(&b.site),
            Maaiveld::Tin(_) | Maaiveld::Puntenwolk(_) => None,
        };
        [(GROUND_RECORD, self.id().unwrap_or_default()), (GROUND_PLACE_RECORD, area.map(|area| area.to_string()).unwrap_or_default())]
    }

    fn id(&self) -> Option<String> {
        match self {
            Maaiveld::Tin(_) => Some(TIN.into()),
            Maaiveld::Bron(b) => Some(b.id()),
            Maaiveld::Puntenwolk(_) => None,
        }
    }

    pub fn height(&mut self, p: XY, f: f64) -> Option<f64> {
        match self {
            Maaiveld::Tin(g) => g.sample(p).map(|(_, z)| z / f),
            Maaiveld::Bron(b) => b.height(p),
            Maaiveld::Puntenwolk(s) => s.height(p),
        }
    }

    pub fn load(&mut self, points: impl IntoIterator<Item = XY>) {
        if let Maaiveld::Bron(b) = self {
            b.load(points);
        }
    }

    pub fn label(&self) -> String {
        match self {
            Maaiveld::Tin(g) => g.label(),
            Maaiveld::Bron(b) => b.described(),
            Maaiveld::Puntenwolk(s) => s.label(),
        }
    }

    pub fn confirm(&self) -> Result<(), String> {
        let unread = match self {
            Maaiveld::Tin(_) => None,
            Maaiveld::Bron(b) => b.error().map(|why| b.src.not_answering(&why)),
            Maaiveld::Puntenwolk(s) => s.unread(),
        };
        unread.map_or_else(|| self.credit(), Err)
    }

    pub fn credit(&self) -> Result<(), String> {
        match self {
            Maaiveld::Tin(g) => g.check().map(drop),
            Maaiveld::Bron(b) => {
                bridge::note_source(b.attribution());
                Ok(())
            }
            Maaiveld::Puntenwolk(s) => {
                if let Some(a) = s.attribution() {
                    bridge::note_source(&a);
                }
                s.note_source();
                Ok(())
            }
        }
    }

    pub fn error(&self) -> Option<String> {
        match self {
            Maaiveld::Tin(_) => None,
            Maaiveld::Bron(b) => b.error(),
            Maaiveld::Puntenwolk(s) => s.error(),
        }
    }
}

pub fn info() -> Result<String, String> {
    use serde_json::json;
    let opt = settings();
    let ctx = Ctx::new(&opt)?;
    let doc = document(&["tin", "as", "lengteprofiel", "ontwerpprofiel", "corridor", "punten"], &[])?;
    let f = ctx.f;
    let h = |e: &EntityType| api::handle_text(e.common().handle);
    let mut axes = Vec::new();
    let mut frames = Vec::new();
    let mut designs = Vec::new();
    let mut corridors = Vec::new();
    for e in doc.model_space_entities() {
        if let Some(name) = data_value(e, "lengteprofiel") {
            frames.push(json!({"handle": h(e), "naam": crate::lang::shown_name("lengteprofiel", "lengteprofiel", &name), "as": data_value(e, "as")}));
        } else if let Some(name) = data_value(e, "ontwerpprofiel") {
            let design = as_profiel::design_of(e);
            let points = design.as_ref().ok();
            designs.push(json!({"handle": h(e), "naam": crate::lang::shown_name("ontwerpprofiel", "ontwerpprofiel", &name), "as": data_value(e, "as"), "pvi": points.as_ref().map(|p| as_profiel::points_written(p)), "boog_m": points.map(|p| p.iter().map(|p| p.l).collect::<Vec<_>>()), "fout": design.as_ref().err()}));
        } else if data_value(e, "corridor").is_some() && matches!(e, EntityType::Polyline3D(_)) {
            corridors.push(json!({"handle": h(e), "naam": data_value(e, "corridor"), "sjabloon": data_value(e, "sjabloon")}));
        } else if let (Some(name), Some(al)) = (data_value(e, "as"), as_profiel::Alignment::from_entity(e)) {
            if e.common().layer.contains("-AM-AS-") && matches!(e, EntityType::LwPolyline(_)) && data_value(e, "verschuiving_m").is_none() {
                let stations = al.stationing(f);
                let mut axis = json!({"handle": h(e), "naam": name, "lengte_m": al.length() / f, "beginstation": al.start});
                if stations.has_equations() {
                    axis["stationssprongen"] = stations.listed().into();
                }
                axes.push(axis);
            }
        }
    }
    let mut conflicts = Vec::new();
    let mut surface = |c: char| {
        let read = if c == 'N' { terrein::Tin::design(&doc) } else { levering::surface(&doc, c, levering::Scope::All).and_then(|s| {
                s.map(|mut s| s.check_all().map(|_| s.tin)).transpose()
            }) };
        match read {
            Ok(Some(t)) => {
                let (lo, hi) = t.range();
                let mut summary = json!({"driehoeken": t.triangles.len(), "punten": t.points.len(), "hoogte_min": lo / f, "hoogte_max": hi / f});
                if t.reference.known() && !t.reference.partial {
                    summary["hoogtereferentie"] = json!(t.reference.label());
                }
                Some(summary)
            }
            Ok(None) => None,
            Err(why) => {
                conflicts.push(format!("{c} — {why}"));
                Some(json!({"conflict": why}))
            }
        }
    };
    let existing = surface('B');
    let design = surface('N');
    if !conflicts.is_empty() {
        api::note("hoogtereferentie_melding", conflicts.join(". "));
    }
    let (deliveries, overlaps) = levering::info(&doc);
    let superseded = deliveries.iter().filter(|d| d["status"] == "vervangen").count();
    let points = doc.model_space_entities().filter(|e| crate::object_data::DrawingPoint::is_survey(e)).count();
    api::note_site(ctx.site.as_ref());
    api::note("eenheid_per_m", f);
    api::note("assen", axes.clone());
    api::note("lengteprofielen", frames.clone());
    api::note("ontwerpprofielen", designs.clone());
    api::note("corridors", corridors.clone());
    api::note("terrein_bestaand", existing.clone());
    api::note("terrein_ontwerp", design.clone());
    api::note("meetpunten", points);
    let surveys = if deliveries.is_empty() {
        String::new()
    } else {
        let label = |d: &serde_json::Value| d["label"].as_str().unwrap_or_default().to_owned();
        let current: Vec<String> = deliveries.iter().filter(|d| d["status"] == "actueel").map(label).collect();
        let mut text = format!(" {}: {}.", crate::lang::tr("Bestaand maaiveld van boven naar onder", "Existing ground from top to bottom"), current.join(", "));
        if superseded > 0 {
            let old: Vec<String> = deliveries.iter().filter(|d| d["status"] == "vervangen").map(label).collect();
            text.push_str(&format!(" {}: {}.", crate::lang::tr("Vervangen", "Superseded"), old.join(", ")));
        }
        let plain: Vec<String> = deliveries.iter().filter(|d| d["zonder_leveringsgegevens"] == true).map(label).collect();
        if !plain.is_empty() {
            text.push_str(&format!(" {}: {}.", crate::lang::tr("Zonder leveringsgegevens (3D-vlakken uit andere CAD, één terrein, op tekenvolgorde)", "Without delivery data (3D faces from other CAD, one terrain, in drawing order)"), plain.join(", ")));
        }
        text + &levering::overlap_text(&overlaps)
    };
    api::note("leveringen", deliveries);
    api::note("overlappingen", overlaps);
    let notes = surveys + &as_profiel::unusable_designs(doc.model_space_entities());
    Ok(tr_format!(
        "{} as(sen), {} lengteprofiel(en), {} ontwerpprofiel(en), {} corridor(s), {} meetpunten; terrein bestaand {}, ontwerp {}.{notes}",
        "{} alignment(s), {} long section(s), {} design profile(s), {} corridor(s), {} survey points; existing terrain {}, design {}.{notes}",
        axes.len(),
        frames.len(),
        designs.len(),
        corridors.len(),
        points,
        if existing.is_some() { tr("ja", "yes") } else { tr("nee", "no") },
        if design.is_some() { tr("ja", "yes") } else { tr("nee", "no") }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stations_are_kilometres_and_metres() {
        assert_eq!(station(0.0), "0+000");
        assert_eq!(station(120.0), "0+120");
        assert_eq!(station(1045.5), tr("1+045,50", "1+045.50"));
        assert_eq!(station(999.999), "1+000");
        assert_eq!(station(-20.0), "-0+020");
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(7.0), 10.0);
    }
}
