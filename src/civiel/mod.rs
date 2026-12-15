//! Civil tools after Hakan Seven's FreeCAD Road workbench: survey points
//! (GeoPoints), terrain (TIN), alignments with stationing, length and cross
//! sections, LandXML. Drawn on NLCS layers like the rest of Open Infra.

pub mod api;
pub mod as_profiel;
pub mod corridor;
pub mod doorsnede;
pub mod graaf;
pub mod grading;
pub mod heights;
pub mod hoogteanalyse;
pub mod massa;
pub mod landmeten;
pub mod landxml;
pub mod levering;
pub mod model3d;
pub mod ondergrond;
pub mod rerun;
pub mod riool;
pub mod compare;
pub mod terrein;
// Plan production: sheets and labels.
pub mod bladen;
pub mod labels;
// Corridor stream: junctions and roundabouts, assemblies as JSON.
pub mod kruispunt;
pub mod profieltype;
pub mod hydrologie;
pub mod hydx;
pub mod percelen;
// Point clouds: TIN, profiles, ground filter (puntenwolk) and 3D meshes (mesh).
pub mod mesh;
pub mod puntenwolk;
// Exchange: LandXML export (stream uitwisseling).
pub mod uitwisseling;
// Clothoids, design criteria, rail and sight distance (as-spoor).
pub mod ontwerpcriteria;
pub mod spoor;
pub mod zicht;
// Geotechnics: soil profiles, slope stability and settlement (#78).
pub mod geotechnics;

use std::sync::{Mutex, OnceLock};

use ocs_plugin_api::host::codec::{EntityType, Vector3};
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::basisdata::NlcsOptions;
use crate::bridge;
use crate::gis::ahn::{self, Model};
use crate::gis::crs::{self, XY};
use crate::gis::site::Site;
use crate::nlcs::{self, Element, LayerSpec};

#[derive(Clone, Debug)]
pub struct CivielOptions {
    pub nlcs: NlcsOptions,
    /// Column order of point files.
    pub format: landmeten::Format,
    /// Point labels: number, height, code.
    pub point_labels: bool,
    /// TIN: longest triangle edge (m); longer ones (concave borders) drop.
    pub max_edge: f64,
    /// TIN from AHN without a selection: grid spacing (m).
    pub ahn_spacing: f64,
    /// Contours on the TIN (m); every `major_every`-th is a major line.
    pub interval: f64,
    pub major_every: u32,
    /// Stationing ticks and labels along an alignment (m).
    pub tick: f64,
    pub label_every: f64,
    /// Length profile: sample distance (m) and vertical exaggeration.
    pub step: f64,
    pub exaggeration: f64,
    /// Cross sections: distance along the alignment, widths left and right,
    /// vertical exaggeration, sections per row.
    pub section_every: f64,
    pub left: f64,
    pub right: f64,
    pub section_exaggeration: f64,
    pub per_row: usize,
    /// Offset lines beside the axis (m, right > 0), as offset alignments.
    pub offsets: Vec<f64>,
    /// Design profile: length of the vertical curves (m).
    pub vertical_curve: f64,
    /// Height analysis: number of bands.
    pub bands: usize,
    /// Earthwork: grid cell (m) and the level for "to level" volumes.
    pub volume_cell: f64,
    pub level: f64,
    /// Corridor: assembly name, section distance (m), section views.
    pub assembly: String,
    pub corridor_every: f64,
    pub corridor_views: bool,
    /// Profiles and sections: ground from a point cloud instead of the TIN
    /// or AHN (`BRON=PUNTENWOLK`); not kept between commands.
    pub puntenwolk: Option<puntenwolk::Grondbron>,
}

impl Default for CivielOptions {
    fn default() -> Self {
        // Road's defaults: sections every 10 m, 20 m both sides; contours 1 and 5 m.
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
        }
    }
}

/// The settings the window last used; ribbon commands use them too.
pub fn settings() -> CivielOptions {
    store().lock().unwrap().clone()
}

pub fn set_settings(o: CivielOptions) {
    *store().lock().unwrap() = o;
}

fn store() -> &'static Mutex<CivielOptions> {
    static S: OnceLock<Mutex<CivielOptions>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(CivielOptions::default()))
}

/// The drawing these tools work in: units, scale, project location.
pub struct Ctx {
    /// Drawing units per metre.
    pub f: f64,
    /// Paper millimetre in drawing units (scale / 1000 × f).
    pub k: f64,
    pub site: Option<Site>,
    pub opt: CivielOptions,
}

impl Ctx {
    pub fn new(opt: &CivielOptions) -> Result<Ctx, String> {
        let t = bridge::target().ok_or("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad")?;
        Ok(Ctx { f: t.unit_factor, k: opt.nlcs.scale / 1000.0 * t.unit_factor, site: bridge::site(), opt: opt.clone() })
    }

    /// Project coordinates (metres in the site's CRS) → drawing. Without a
    /// project location the coordinates are taken as they are.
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

    pub fn layer(&self, group: &str, name: &str, el: Element) -> Result<LayerSpec, String> {
        self.layer_in(self.opt.nlcs.status, group, name, el)
    }

    /// [`Ctx::layer`] at drawing status `status` (an existing object among new work).
    pub fn layer_in(&self, status: nlcs::Status, group: &str, name: &str, el: Element) -> Result<LayerSpec, String> {
        let obj = nlcs::object_by_name(group, name).ok_or_else(|| format!("NLCS-object {group} {name} ontbreekt"))?;
        Ok(nlcs::layer(obj, status, &self.opt.nlcs.discipline, el))
    }

    /// A text at paper size `mm` in the NLCS text class pen.
    pub fn text(&self, at: XY, value: &str, mm: f64, rotation: f64, spec: &LayerSpec, data: Option<&ExtendedDataRecord>) -> EntityType {
        let mut t = crate::emit::text(at, value, mm * self.k, rotation, &spec.name, data);
        crate::tekenblad::text_pen(&mut t, mm);
        t
    }
}

/// What a civil command reads: the whole drawing when Open CAD Studio can
/// share it, otherwise the Open Infra objects of these index kinds ("tin",
/// "as", "lengteprofiel", "ontwerpprofiel", "corridor", "punten"), the
/// selection and `extra`, fetched by handle — drawings of any size.
pub fn document(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    read_document(needs, extra, true)
}

/// [`document`] without the selection: for a step that follows its own
/// writes, such as an import checking what its new terrain overlaps.
pub(crate) fn document_without_selection(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    read_document(needs, extra, false)
}

fn read_document(needs: &[&str], extra: &[ocs_plugin_api::host::codec::Handle], selection: bool) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    if let Some(doc) = bridge::view() {
        return Ok(doc);
    }
    let mut small: Vec<ocs_plugin_api::host::codec::Handle> = extra.to_vec();
    if selection {
        small.extend(bridge::selection().unwrap_or_default());
    }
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
    // Every part of the existing ground and the designs: the index lists
    // the meshes as they were imported, not a copy, a city model's relief,
    // 3D faces from other CAD, or the outlines. A host without queries
    // gives the index alone.
    if needs.contains(&"tin") {
        if let Ok(found) = terrain_objects() {
            for e in found {
                if seen.insert(e.common().handle) {
                    put(&mut doc, e);
                }
            }
        }
    }
    meshes.retain(|h| doc.get_entity(*h).is_none());
    // Terrain meshes are large: a few at a time.
    for chunk in meshes.chunks(4) {
        for e in bridge::entities(chunk)?.into_iter().flatten() {
            put(&mut doc, e);
        }
    }
    Ok(doc)
}

/// The meshes and 3D faces on the terrain layers and their outlines, by
/// host query: all or nothing.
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

/// The Open Infra lines and points whose extents touch `area` (drawing
/// units, `[x0, y0, x1, y1]`) that `doc` does not hold: on a drawing too
/// large to share, the BGT, KLIC and survey points the index does not list.
pub fn read_area(doc: &ocs_plugin_api::host::codec::CadDocument, area: [f64; 4]) -> Result<ocs_plugin_api::host::codec::CadDocument, String> {
    let mut out = ocs_plugin_api::host::codec::CadDocument::new();
    // By DXF name: the host also matches revision clouds and centre marks by it.
    for kind in ["LWPOLYLINE", "POLYLINE2D", "POLYLINE3D", "LINE", "POINT"] {
        let query = serde_json::json!({"type": kind, "xdata_app": bridge::XDATA_APP, "bounds": area});
        for e in bridge::query(query)? {
            if doc.get_entity(e.common().handle).is_none() {
                put(&mut out, e);
            }
        }
    }
    Ok(out)
}

/// An entity fetched from the host, into a partial document's model space.
fn put(doc: &mut ocs_plugin_api::host::codec::CadDocument, mut e: EntityType) {
    e.common_mut().owner_handle = ocs_plugin_api::host::codec::Handle::NULL;
    if !doc.layers.iter().any(|l| l.name == e.common().layer) {
        let _ = doc.layers.add(ocs_plugin_api::host::codec::tables::Layer::new(e.common().layer.as_str()));
    }
    let _ = doc.add_entity(e);
}

/// Entities per NLCS layer, written as one undo step.
#[derive(Default)]
pub struct Out {
    layers: Vec<(LayerSpec, Vec<EntityType>)>,
}

enum LayerWrite<'a> {
    Draw,
    /// An import into this layer group.
    Import(&'a str),
    /// Added without locking, in this layer group, after which the
    /// originals go.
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

    /// Everything put so far, to change before it is written.
    pub(crate) fn entities_mut(&mut self) -> impl Iterator<Item = &mut EntityType> {
        self.layers.iter_mut().flat_map(|(_, e)| e.iter_mut())
    }

    /// Put everything of `other` after what is here.
    pub(crate) fn take(&mut self, other: Out) {
        for (spec, e) in other.layers {
            self.put(&spec, e);
        }
    }

    pub fn write(self, label: &str) -> Result<usize, String> {
        self.write_handles(label).map(|h| h.len())
    }

    /// Write and return the new handles, in the order the entities were put
    /// (layer by layer, as first used).
    pub fn write_handles(self, label: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Draw)
    }

    pub(crate) fn write_import(self, label: &str, group: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Import(group))
    }

    /// Drawn from an outside source (AHN, a point cloud, survey codes): in
    /// layer group `group`, and its layers stay open for the next design
    /// write.
    pub(crate) fn write_from(self, label: &str, group: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Append(Some(group), &[]))
    }

    fn append(self, label: &str) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        self.write_to(label, LayerWrite::Append(None, &[]))
    }

    fn write_to(self, label: &str, mode: LayerWrite<'_>) -> Result<Vec<ocs_plugin_api::host::codec::Handle>, String> {
        bridge::with_import_undo(label, || {
            let all = self.into_entities();
            let first_data = if matches!(mode, LayerWrite::Draw) {
                all.iter().find_map(|e| e.common().extended_data.get_record(bridge::XDATA_APP).cloned())
            } else {
                None
            };
            let handles = match mode {
                LayerWrite::Draw => bridge::add_entities_handles(label, all)?,
                LayerWrite::Import(group) => bridge::add_imported_entities(label, group, all)?,
                LayerWrite::Append(group, originals) => bridge::append_entities(label, group, all, originals)?,
            };
            // The host registers the XDATA application only through a record write.
            if let (Some(h), Some(r)) = (handles.first(), first_data) {
                bridge::register_object_data(*h, r);
            }
            api::note("elementen", handles.len());
            Ok(handles)
        })
    }

    fn into_entities(self) -> Vec<EntityType> {
        self.layers.into_iter().flat_map(|(spec, entities)| {
            bridge::ensure_nlcs_layer(&spec);
            entities
        }).collect()
    }
}

/// Object data (XDATA "OPENINFRA") from key/value pairs.
pub fn record(pairs: &[(&str, String)]) -> ExtendedDataRecord {
    bridge::object_data(pairs.iter().map(|(k, v)| (*k, v.clone())))
}

/// One value of an entity's object data.
pub fn data_value(e: &EntityType, key: &str) -> Option<String> {
    crate::object_data::value(e, key).map(str::to_owned)
}

pub fn v3(p: XY, z: f64) -> Vector3 {
    Vector3::new(p[0], p[1], z)
}

/// Station the Dutch way: "0+120", or "0+120,50" between whole metres.
pub fn station(m: f64) -> String {
    let neg = m < -1e-9;
    let m = m.abs();
    let km = (m / 1000.0).floor();
    let rest = m - km * 1000.0;
    let rest_s = if (rest - rest.round()).abs() < 0.005 { format!("{:03.0}", rest.round()) } else { format!("{:06.2}", rest).replace('.', ",") };
    // 999,996 rounds up into the next kilometre.
    let (km, rest_s) = if rest_s.starts_with("1000") { (km + 1.0, "000".to_string()) } else { (km, rest_s) };
    format!("{}{}+{}", if neg { "-" } else { "" }, km, rest_s)
}

/// The plan extent of a legend's or summary's text or filled box; a
/// text's width estimated from its characters.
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

/// How far a block of annotation (a legend, a summary) wanted at `want`
/// ([x0, y0, x1, y1]) moves, to the right or up, to lie clear of the texts
/// and boxes on `layers` (layer queries, `*` allowed) that are not `own`:
/// the legend of one subject never lies on that of another. `own` is what
/// the run drew before, which this one replaces.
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
    // Past each block it would lie on, until it lies on none.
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

/// 1, 2 or 5 × 10ⁿ at or above `v`.
pub fn nice_step(v: f64) -> f64 {
    let v = v.max(1e-3);
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|s| *s >= v * 0.999).unwrap_or(10.0 * p)
}

/// Where heights come from when the drawing has no TIN: AHN for now.
/// Kept in this one place so a worldwide source (`gis::terrain`) can take
/// over without touching the tools.
pub struct Hoogtebron {
    /// AHN in the Netherlands, Terrain Tiles elsewhere ([`crate::gis::terrain`]).
    src: crate::gis::terrain::Source,
    ground: crate::gis::terrain::Sampler,
    /// AHN's surface model (DSM); outside the Netherlands the ground serves.
    surface: Option<ahn::Sampler>,
    site: Site,
    f: f64,
}

pub fn hoogtebron(ctx: &Ctx) -> Result<Hoogtebron, String> {
    let site = ctx.site.clone().ok_or_else(|| crate::lang::tr("stel eerst de projectlocatie in (GIS → Locatie): daar hangen de hoogtes aan", "set the project location first (GIS → Location): the heights depend on it").to_string())?;
    let src = crate::gis::terrain::Source::for_site(&site, Model::Dtm);
    let ground = src.sampler(site.lat, 1.0)?;
    let surface = src.is_ahn().then(|| ahn::Sampler::new(Model::Dsm, 1.0));
    Ok(Hoogtebron { src, ground, surface, site, f: ctx.f })
}

impl Hoogtebron {
    pub(super) fn reference(&self) -> heights::HeightReference {
        // Terrain Tiles combines several sources. Its approximate MSL
        // label is not a declaration of one shared vertical datum.
        if self.src.is_ahn() { heights::HeightReference::nap() } else { heights::HeightReference::default() }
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

    /// A drawing point in the height source's CRS.
    fn in_src(&self, p: XY) -> Option<XY> {
        let q = self.site.from_drawing(p, self.f);
        if self.site.crs == self.src.crs { Some(q) } else { crs::transform(&self.site.crs, &self.src.crs, q).ok() }
    }

    /// Ground height (m) at a drawing point.
    pub fn height(&mut self, p: XY) -> Option<f64> {
        let q = self.in_src(p)?;
        self.ground.height(q[0], q[1])
    }

    /// Surface height (m) at a drawing point: roofs, trees, bridge decks
    /// (AHN DSM); elsewhere the ground.
    pub fn surface(&mut self, p: XY) -> Option<f64> {
        let q = self.in_src(p)?;
        match self.surface.as_mut() {
            Some(s) => s.height(q[0], q[1]),
            None => self.ground.height(q[0], q[1]),
        }
    }

    /// The ground as an AHN grid of `cell` m over an RD box (the Dutch 3D model).
    pub fn grid(&self, bbox_rd: [f64; 4], cell: f64, progress: &dyn Fn(String)) -> Result<ahn::Grid, String> {
        ahn::fetch(bbox_rd, Model::Dtm, cell, progress)
    }

    pub fn error(&self) -> Option<String> {
        self.ground.error()
    }

    /// Ground points every `spacing` m in the import area, in drawing
    /// coordinates and units (for a TIN without survey points).
    pub fn grid_points(&self, ctx: &Ctx, spacing: f64, progress: &dyn Fn(String)) -> Result<Vec<terrein::P3>, String> {
        let b = self.src.bbox(&self.site)?;
        let cells = ((b[2] - b[0]) / spacing) * ((b[3] - b[1]) / spacing);
        if cells > 200_000.0 {
            return Err(format!("{cells:.0} {} {spacing} m", crate::lang::tr("punten is te veel: kies een grotere puntafstand dan", "points is too many: choose a spacing larger than")));
        }
        let grid = self.src.fetch(b, spacing, progress)?;
        let to = crate::gis::vector::data_to_site(&self.site, &self.src.crs, &[])?;
        let rect = self.site.drawing_rect(self.f);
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
        Ok(out)
    }

    pub fn label(&self) -> String {
        Self::label_of(&self.src)
    }

    fn label_of(src: &crate::gis::terrain::Source) -> String {
        if src.is_ahn() { "AHN4 maaiveld (DTM)".into() } else { src.label() }
    }

    /// Whether the `bron` of a terrain is what the importers of models
    /// wrote before the origin was recorded: `CIV_TIN` from a source of the
    /// catalogue (`AHN4 maaiveld (DTM) om de 5 m`), a TIN from a point cloud
    /// of the catalogue (`AHN4-puntenwolk, klassen 2, cel 0,5 m, tol 0,1 m`)
    /// or a CityGML relief (`CityGML`, for CityJSON too). Such a terrain
    /// describes an area, not the work. A LandXML survey wrote its file
    /// name, which never takes these forms: it ends in its extension.
    pub(crate) fn fetched(bron: &str) -> bool {
        use crate::gis::terrain::{Kind, Source};
        let number = |s: &str| s.parse::<f64>().is_ok() || s.replace(',', ".").parse::<f64>().is_ok();
        let grid = [Kind::Ahn, Kind::Terrarium].into_iter().any(|kind| {
            let label = Self::label_of(&Source { kind, crs: String::new(), model: Model::Dtm });
            bron.strip_prefix(label.as_str()).and_then(|r| r.strip_prefix(" om de ")).and_then(|r| r.strip_suffix(" m")).is_some_and(number)
        });
        let cloud = crate::gis::pointcloud::Edition::ALL.into_iter().any(|e| {
            [(format!("{}-puntenwolk, ", e.short()), ", cel "), (format!("{} point cloud, ", e.short()), ", cell ")].into_iter().any(|(head, cell)| {
                bron.strip_prefix(head.as_str()).and_then(|r| r.rsplit_once(cell)).and_then(|(_, r)| r.split_once(" m, tol ")).is_some_and(|(c, t)| number(c) && t.strip_suffix(" m").is_some_and(number))
            })
        });
        grid || cloud || bron == "CityGML"
    }

    pub fn attribution(&self) -> &'static str {
        self.src.attribution()
    }

    /// The height reference: NAP or (about) mean sea level.
    pub fn datum(&self) -> &'static str {
        self.src.datum()
    }
}

/// Heights for profiles and sections: the existing ground in the drawing
/// when there is one (read per place, see [`levering::Ground`]), AHN
/// otherwise.
pub enum Maaiveld {
    Tin(levering::Ground),
    Bron(Hoogtebron),
    /// A strip of ground points along the axis (`BRON=PUNTENWOLK`).
    Puntenwolk(puntenwolk::Strook),
}

impl Maaiveld {
    /// The reference of the heights sampled so far, or of the source.
    pub(crate) fn reference(&self) -> heights::HeightReference {
        match self {
            Self::Tin(g) => g.references().for_calculation().unwrap_or_default(),
            Self::Bron(b) => b.reference(),
            Self::Puntenwolk(_) => heights::HeightReference::default(),
        }
    }

    /// The current deliveries of the existing ground (status B) of the
    /// drawing, or AHN when it has none; a point cloud when the command
    /// asks for one.
    pub fn find(ctx: &Ctx, doc: &ocs_plugin_api::host::codec::CadDocument) -> Result<Maaiveld, String> {
        if let Some(g) = &ctx.opt.puntenwolk {
            return Ok(Maaiveld::Puntenwolk(puntenwolk::Strook::new(ctx, g)?));
        }
        let ground = levering::Ground::read(doc, &['B'])?;
        if ground.is_empty() { Ok(Maaiveld::Bron(hoogtebron(ctx)?)) } else { Ok(Maaiveld::Tin(ground)) }
    }

    /// Height in metres at a drawing point (the TIN stores drawing units).
    pub fn height(&mut self, p: XY, f: f64) -> Option<f64> {
        match self {
            Maaiveld::Tin(g) => g.sample(p).map(|(_, z)| z / f),
            Maaiveld::Bron(b) => b.height(p),
            Maaiveld::Puntenwolk(s) => s.height(p),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Maaiveld::Tin(g) => g.label(),
            Maaiveld::Bron(b) => b.label().to_string(),
            Maaiveld::Puntenwolk(s) => s.label(),
        }
    }

    /// What was sampled may be drawn: different height references among
    /// the deliveries that gave the heights stop the command here.
    /// Notes the source of downloaded heights. Call before drawing.
    pub fn confirm(&self) -> Result<(), String> {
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

/// What the drawing holds for the civil tools, for scripts and agents:
/// project location, axes, profiles, terrains, corridors.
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
            frames.push(json!({"handle": h(e), "naam": name, "as": data_value(e, "as")}));
        } else if let Some(name) = data_value(e, "ontwerpprofiel") {
            designs.push(json!({"handle": h(e), "naam": name, "as": data_value(e, "as"), "pvi": data_value(e, "pvi")}));
        } else if data_value(e, "corridor").is_some() && matches!(e, EntityType::Polyline3D(_)) {
            corridors.push(json!({"handle": h(e), "naam": data_value(e, "corridor"), "sjabloon": data_value(e, "sjabloon")}));
        } else if let (Some(name), Some(al)) = (data_value(e, "as"), as_profiel::Alignment::from_entity(e)) {
            if e.common().layer.contains("-AM-AS-") && matches!(e, EntityType::LwPolyline(_)) && data_value(e, "verschuiving_m").is_none() {
                axes.push(json!({"handle": h(e), "naam": name, "lengte_m": al.length() / f, "beginstation": al.start}));
            }
        }
    }
    // Inspection must remain available precisely when a calculation is
    // refused. Do not combine extrema measured from different zeroes.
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
    // Every delivery of the existing ground from top to bottom, the
    // superseded ones, and where two overlap the largest height step.
    let (deliveries, overlaps) = levering::info(&doc);
    let superseded = deliveries.iter().filter(|d| d["status"] == "vervangen").count();
    let points = doc.model_space_entities().filter(|e| crate::object_data::DrawingPoint::is_survey(e)).count();
    api::note("projectlocatie", ctx.site.as_ref().map(|s| json!({"naam": s.label, "crs": s.crs, "x": s.origin_e, "y": s.origin_n, "breedte": s.width, "hoogte": s.height, "absoluut": s.absolute})).unwrap_or(serde_json::Value::Null));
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
    Ok(format!(
        "{} as(sen), {} lengteprofiel(en), {} ontwerpprofiel(en), {} corridor(s), {} meetpunten; terrein bestaand {}, ontwerp {}.{surveys}",
        axes.len(),
        frames.len(),
        designs.len(),
        corridors.len(),
        points,
        if existing.is_some() { "ja" } else { "nee" },
        if design.is_some() { "ja" } else { "nee" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stations_read_the_dutch_way() {
        assert_eq!(station(0.0), "0+000");
        assert_eq!(station(120.0), "0+120");
        assert_eq!(station(1045.5), "1+045,50");
        assert_eq!(station(999.999), "1+000");
        assert_eq!(station(-20.0), "-0+020");
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(7.0), 10.0);
    }
}
