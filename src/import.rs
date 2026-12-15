//! Import operations shared by the workbench window and the command line:
//! fetch with the engine, convert with `emit`, write through `bridge`.

use ocs_plugin_api::host::codec::{Color, Handle};

use crate::bridge::{self, Target};
use crate::emit;
use crate::gis::caps::{WfsCaps, WfsType, WmsCaps, WmsLayer};
use crate::gis::foto::Photo;
use crate::gis::raster::{self, Options as RasterOptions, WmsImport};
use crate::gis::servers::{self, MapServer, ServerKind};
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature};
use crate::gis::{caps, crs, osm, wfs};

fn target() -> Result<Target, String> {
    bridge::target().ok_or_else(|| "geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad".into())
}

/// The layer name can be abbreviated. Its owner is a fingerprint of
/// the complete endpoint and ordered selection. URLs can contain tokens.
fn combination(url: &str, layer: &WmsLayer) -> (String, String) {
    let name = emit::layer_name("GIS-WMS", &layer.title);
    let key = format!("{}\n{}", url.trim(), layer.name);
    let digest = ring::digest::digest(&ring::digest::SHA256, key.as_bytes());
    let fingerprint: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    (bridge::coded(&name, &key, 60), format!("WMS/{fingerprint}"))
}

pub(crate) fn wms_combination_preview(url: &str, layer: &WmsLayer) -> Option<String> {
    let (name, owner) = combination(url, layer);
    bridge::combination_layer(&name, &owner, false).ok()
}

pub(crate) struct MapDestination {
    layer: String,
    former: Option<String>,
    group: String,
    owner: Option<String>,
}

impl MapDestination {
    fn xyz(server: &MapServer) -> Self {
        let (layer, former) = bridge::map_layer("GIS", &server.name);
        Self { layer, former, group: format!("XYZ-{}", server.name), owner: None }
    }

    fn reserve(&mut self) -> Result<(), String> {
        if let Some(key) = &self.owner {
            self.layer = bridge::combination_layer(&self.layer, key, true)?;
            self.group = self.layer.trim_start_matches("GIS-").to_owned();
            return Ok(());
        }
        ensure_map_layer(&self.layer, self.former.as_deref())
    }
}

fn wms_destination(server: &MapServer, layer: &WmsLayer) -> MapDestination {
    if layer.name.contains(',') {
        // Previously a combination used its first layer's name. Never
        // rename a drawing layer that may contain that individual map.
        let (name, owner) = combination(&server.url, layer);
        let group = name.trim_start_matches("GIS-").to_owned();
        MapDestination { layer: name, former: None, group, owner: Some(owner) }
    } else {
        let (name, former) = bridge::map_layer("GIS-WMS", &layer.title);
        MapDestination { layer: name, former, group: format!("WMS-{}", layer.title), owner: None }
    }
}

pub fn wms(site: &Site, server: &MapServer, caps: &WmsCaps, layer: &WmsLayer, opt: &RasterOptions, fade: u8, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = target()?;
    let result = raster::import_wms(site, caps, layer, opt, &bridge::image_dir(), progress)?;
    let destination = wms_destination(server, layer);
    let label = format!("GIS WMS {}", layer.title);
    let layer_name = place_map(site, std::slice::from_ref(&result.image), destination, t.unit_factor, fade, &label)?;
    bridge::zoom_extents();
    Ok(map_summary(site, false, &result.image, &wms_summary(server, &layer_name, &result)))
}

/// `rest` after the resolution of the imported `image`, in metres (the
/// image is placed in the units of the project CRS, feet for instance).
fn map_summary(site: &Site, aerial: bool, image: &raster::PlacedImage, rest: &str) -> String {
    use crate::lang::tr;
    let what = if aerial { tr("Luchtfoto op", "Aerial photo at") } else { tr("Kaart op", "Map at") };
    let unit = crate::gis::crs::metres_per_unit(&site.crs).unwrap_or(1.0);
    // A degree of longitude shortens away from the equator.
    let east = if crate::gis::crs::is_geographic(&site.crs) { unit * site.lat.to_radians().cos() } else { unit };
    format!("{what} {} m/px. {rest}", raster::image_resolution(image, [east, unit]))
}

fn wms_summary(server: &MapServer, layer: &str, result: &WmsImport) -> String {
    use crate::lang::tr;
    let received = result.parts as usize - result.missing.len();
    let mut message = format!(
        "{received}/{} {} {} {} {layer} ({}).",
        result.parts, tr("kaartdelen van", "map parts from"), server.name, tr("op laag", "on layer"), server.attribution
    );
    if !result.missing.is_empty() {
        let missing = result.missing.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        message.push_str(&format!(
            " {} {missing}.",
            tr("Let op, WMS-delen ontbreken na opnieuw proberen:", "Warning, WMS parts are missing after retrying:")
        ));
    }
    message
}

pub fn xyz(site: &Site, server: &MapServer, opt: &RasterOptions, fade: u8, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = target()?;
    let placed = raster::import_xyz(site, server, opt, &bridge::image_dir(), progress)?;
    let layer_name = place_map(site, &placed, MapDestination::xyz(server), t.unit_factor, fade, &format!("GIS {}", server.name))?;
    bridge::zoom_extents();
    Ok(xyz_summary(site, server, &layer_name, &placed))
}

fn xyz_summary(site: &Site, server: &MapServer, layer: &str, images: &[raster::PlacedImage]) -> String {
    let rest = format!("{} {} {layer} ({}).", server.name, crate::lang::tr("op laag", "on layer"), server.attribution);
    match images.first() {
        Some(image) => map_summary(site, false, image, &rest),
        None => rest,
    }
}

/// The layer of a map, taking over its layer from before #160 first.
fn ensure_map_layer(layer: &str, former: Option<&str>) -> Result<(), String> {
    if let Some(old) = former {
        bridge::adopt_layer(old, layer)?;
    }
    bridge::ensure_layer(layer, Color::from_index(8));
    Ok(())
}

pub struct VectorStyle {
    pub aci: i16,
    pub label_field: Option<String>,
    /// Text height in metres.
    pub text_m: f64,
    pub clip: bool,
}

fn place_map(site: &Site, images: &[raster::PlacedImage], mut destination: MapDestination, unit_factor: f64, fade: u8, label: &str) -> Result<String, String> {
    bridge::with_import_undo(label, || {
        destination.reserve()?;
        let entities = emit::images(site, images, &destination.layer, unit_factor, fade);
        bridge::add_imported_map(label, &destination.group, entities)?;
        Ok(destination.layer)
    })
}

#[allow(clippy::too_many_arguments)]
fn place_features(site: &Site, features: &[Feature], data_crs: &str, layer: &str, label: &str, group: &str, style: &VectorStyle, with_data: bool) -> Result<usize, String> {
    let t = target()?;
    let to_site = vector::data_to_site(site, data_crs, features)?;
    let text_h = style.text_m * t.unit_factor;
    // Preserve the draw order: polylines, point markers, then labels.
    let mut polylines = Vec::new();
    let mut markers = Vec::new();
    let mut labels = Vec::new();
    for feature in features {
        let (lines, points) = vector::feature_to_drawing(site, feature, &*to_site, t.unit_factor, style.clip);
        if lines.is_empty() && points.is_empty() {
            continue;
        }
        let data = with_data.then(|| emit::feature_data(feature));
        let data = data.as_ref();
        polylines.extend(lines.iter().map(|(pts, closed)| emit::polyline(pts, *closed, false, layer, 1.0, data)));
        markers.extend(points.iter().map(|&point| emit::marker(point, layer, text_h * 0.25, data)));
        if let Some(text) = style.label_field.as_ref().and_then(|key| feature.props.get(key)).and_then(vector::prop_text) {
            let anchor = lines.first().into_iter().flat_map(|(pts, _)| pts).chain(&points);
            let (x, y, n) = anchor.fold((0.0, 0.0, 0usize), |(x, y, n), p| (x + p[0], y + p[1], n + 1));
            let at = [x / n as f64, y / n as f64];
            labels.push(emit::text(at, &text, text_h, 0.0, layer, data));
        }
    }
    polylines.append(&mut markers);
    polylines.append(&mut labels);
    if polylines.is_empty() {
        return Ok(0);
    }
    bridge::with_import_undo(label, || {
        bridge::ensure_layer(layer, Color::from_index(style.aci));
        Ok(bridge::add_imported_entities(label, group, polylines)?.len())
    })
}

pub fn wfs_fetch(site: &Site, caps: &WfsCaps, ft: &WfsType, limit: usize, progress: &dyn Fn(String)) -> Result<wfs::WfsResult, String> {
    wfs::fetch(site, caps, ft, limit, progress)
}

pub fn wfs_place(site: &Site, ft: &WfsType, result: &wfs::WfsResult, style: &VectorStyle) -> Result<String, String> {
    let message = write_wfs(site, ft, result, style)?;
    bridge::zoom_extents();
    Ok(message)
}

fn write_wfs(site: &Site, ft: &WfsType, result: &wfs::WfsResult, style: &VectorStyle) -> Result<String, String> {
    let name = ft.name.rsplit(':').next().unwrap_or(&ft.name);
    let group = format!("WFS-{name}");
    let layer = bridge::gis_layer("GIS", name);
    let n = place_features(site, &result.features, &result.data_crs, &layer, &format!("GIS WFS {}", ft.title), &group, style, true)?;
    Ok(format!("{n} objecten van {} op laag {layer}.", ft.title))
}

/// A selection from a service (service browser, `GIS_SERVICE_LOAD`) for the
/// project area: WMS and tiles as images, WFS as features with their
/// attributes. Capabilities are fetched when not given; `layer` defaults to
/// the server's preset layer, then the first. Without a `resolution` a map
/// picks its own from the area, as the quick map commands do.
#[allow(clippy::too_many_arguments)]
pub fn service_layer(site: &Site, server: &MapServer, wms_caps: Option<&WmsCaps>, wfs_caps: Option<&WfsCaps>, layer: Option<&str>, resolution: Option<f64>, limit: usize, progress: &dyn Fn(String)) -> Result<String, String> {
    match server.kind {
        ServerKind::Xyz => {
            let resolution = match resolution {
                Some(r) => r,
                None => raster::xyz_map_resolution(site, server)?,
            };
            xyz(site, server, &RasterOptions { resolution, format: "image/png".into(), confirmed_large: false }, 0, progress)
        }
        ServerKind::Wms => {
            let fetched;
            let c = match wms_caps {
                Some(c) => c,
                None => {
                    progress("Capabilities ophalen…".into());
                    fetched = caps::fetch_wms(&server.url)?;
                    &fetched
                }
            };
            let l = c.resolve_layer(layer, &server.default_layer)?;
            let res = service_wms_resolution(site, c, &l, resolution)?;
            wms(site, server, c, &l, &RasterOptions { resolution: res, format: raster::default_format(c, &l.name), confirmed_large: false }, 0, progress)
        }
        ServerKind::Wfs => {
            let fetched;
            let c = match wfs_caps {
                Some(c) => c,
                None => {
                    progress("Capabilities ophalen…".into());
                    fetched = caps::fetch_wfs(&server.url)?;
                    &fetched
                }
            };
            let t = c.resolve_type(layer, server)?;
            let res = wfs_fetch(site, c, t, limit, progress)?;
            let names = vector::property_names(&res.features);
            const HINTS: &[&str] = &["perceelnummer", "flurstueckskennzeichen", "flurstuecksnummer", "nationalCadastralReference", "label", "huisnummer", "naam", "name"];
            let label = HINTS.iter().find(|h| names.iter().any(|n| n == *h)).map(|h| h.to_string());
            wfs_place(site, t, &res, &VectorStyle { aci: 2, label_field: label, text_m: 1.0, clip: true })
        }
    }
}

/// The resolution of a WMS layer of [`service_layer`]: `given`, made coarser
/// where the image or the source it is reprojected from would exceed the
/// pixel limit the import checks; else chosen from the area.
pub(crate) fn service_wms_resolution(site: &Site, caps: &WmsCaps, layer: &WmsLayer, given: Option<f64>) -> Result<f64, String> {
    match given {
        Some(res) => {
            crs::ensure(&raster::request_crs(layer, &site.crs))?;
            raster::wms_fit(site, layer, res)
        }
        None => raster::wms_map_resolution(site, caps, layer),
    }
}

/// Fetch OpenStreetMap features for `theme_ids`; `clip`: they will be
/// clipped to the site, so they need not be complete beyond it.
pub fn osm_fetch(site: &Site, theme_ids: &[&str], clip: bool, progress: &dyn Fn(String)) -> Result<osm::Fetched, String> {
    let themes: Vec<&osm::Theme> = osm::THEMES.iter().filter(|t| theme_ids.contains(&t.id)).collect();
    if themes.is_empty() {
        return Err("kies minstens één thema".into());
    }
    osm::fetch(site, &themes, !clip, progress)
}

/// Place OpenStreetMap features fetched for `theme_ids` (same order).
pub fn osm_place(site: &Site, theme_ids: &[&str], fetched: &osm::Fetched, labels: bool, text_m: f64, clip: bool) -> Result<String, String> {
    target()?;
    let summary = bridge::with_import_undo("OpenStreetMap", || {
        let mut summary = Vec::new();
        for (id, features) in theme_ids.iter().zip(&fetched.per_theme) {
            let Some(theme) = osm::THEMES.iter().find(|t| t.id == *id) else { continue };
            let style = VectorStyle { aci: theme.aci, label_field: labels.then(|| theme.label_tag.map(str::to_string)).flatten(), text_m, clip };
            let n = place_features(site, features, "EPSG:4326", theme.layer, &format!("GIS OSM {}", theme.label), "OSM", &style, false)?;
            summary.push(format!("{}: {n}", crate::lang::tr(theme.label, theme.label_en)));
        }
        Ok(summary)
    })?;
    bridge::zoom_extents();
    Ok(format!("OpenStreetMap — {} ({}).", summary.join(", "), fetched.attribution(crate::lang::current())))
}

pub fn osm(site: &Site, theme_ids: &[&str], labels: bool, text_m: f64, clip: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    target()?;
    let fetched = osm_fetch(site, theme_ids, clip, progress)?;
    osm_place(site, theme_ids, &fetched, labels, text_m, clip)
}

/// A base point marker in the drawing (the GeoOrigin of the FreeCAD workbench):
/// cross, circle and the coordinates, on layer GIS-BASISPUNT.
pub fn geo_origin(site: &Site) -> Result<String, String> {
    use ocs_plugin_api::host::codec::{Circle, EntityType, Line, Text, Vector3};
    let t = target()?;
    let f = t.unit_factor;
    let p = site.to_drawing([site.origin_e, site.origin_n], f);
    let r = (site.width.max(site.height) / 100.0).clamp(0.5, 25.0) * f;
    let layer = "GIS-BASISPUNT";
    let mut ents = vec![
        EntityType::Line(Line::from_points(Vector3::new(p[0] - 2.0 * r, p[1], 0.0), Vector3::new(p[0] + 2.0 * r, p[1], 0.0))),
        EntityType::Line(Line::from_points(Vector3::new(p[0], p[1] - 2.0 * r, 0.0), Vector3::new(p[0], p[1] + 2.0 * r, 0.0))),
        EntityType::Circle(Circle::from_center_radius(Vector3::new(p[0], p[1], 0.0), r)),
        EntityType::Text(
            Text::with_value(format!("GIS-basispunt {}  X {:.3}  Y {:.3}", site.crs, site.origin_e, site.origin_n), Vector3::new(p[0] + 2.2 * r, p[1] + 0.4 * r, 0.0))
                .with_height(0.6 * r),
        ),
    ];
    for e in &mut ents {
        e.common_mut().layer = layer.into();
        e.common_mut().color = Color::ByLayer;
    }
    let label = "GIS basispunt";
    bridge::with_import_undo(label, || {
        bridge::ensure_layer(layer, Color::from_index(1));
        // No layer group: the marker belongs to the project, not to a source.
        bridge::append_entities(label, None, ents, &[])
    })?;
    Ok(format!("Basispunt geplaatst op laag {layer}."))
}

/// A dataset that can be imported in one go (ribbon "Snel", PDOK (NL) page).
pub enum Dataset {
    Raster { server: &'static str },
    Wfs { server: &'static str, typename: &'static str, label: Option<&'static str>, aci: i16 },
}

pub struct Catalogued {
    pub id: &'static str,
    pub label: &'static str,
    pub label_en: &'static str,
    pub group: &'static str,
    pub group_en: &'static str,
    pub default_on: bool,
    pub data: Dataset,
}

pub const PDOK: &[Catalogued] = &[
    Catalogued { id: "luchtfoto", label: "Luchtfoto 8 cm (Beeldmateriaal)", label_en: "8 cm aerial imagery (Beeldmateriaal)", group: "Kaartbeelden", group_en: "Map imagery", default_on: true, data: Dataset::Raster { server: "pdok-luchtfoto" } },
    Catalogued { id: "kadasterkaart", label: "Kadastrale kaart", label_en: "Cadastral map", group: "Kaartbeelden", group_en: "Map imagery", default_on: false, data: Dataset::Raster { server: "pdok-kadastralekaart-wms" } },
    Catalogued { id: "ahn", label: "AHN hoogtekaart (DTM 0,5 m)", label_en: "AHN elevation map (0.5 m DTM)", group: "Kaartbeelden", group_en: "Map imagery", default_on: false, data: Dataset::Raster { server: "pdok-ahn-wms" } },
    Catalogued { id: "bag", label: "BAG panden", label_en: "BAG buildings", group: "Vectordata", group_en: "Vector data", default_on: true, data: Dataset::Wfs { server: "pdok-bag-wfs", typename: "bag:pand", label: None, aci: 30 } },
    Catalogued { id: "percelen", label: "Kadastrale percelen (met perceelnummer)", label_en: "Cadastral parcels (with parcel numbers)", group: "Vectordata", group_en: "Vector data", default_on: true, data: Dataset::Wfs { server: "pdok-kadastralekaart-wfs", typename: "kadastralekaart:Perceel", label: Some("perceelnummer"), aci: 3 } },
    Catalogued { id: "nwb", label: "NWB wegvakken (met straatnaam)", label_en: "NWB road sections (with street names)", group: "Infra", group_en: "Infrastructure", default_on: true, data: Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:wegvakken", label: Some("stt_naam"), aci: 2 } },
    Catalogued { id: "hecto", label: "NWB hectometerpunten", label_en: "NWB hectometre markers", group: "Infra", group_en: "Infrastructure", default_on: false, data: Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:hectopunten", label: Some("hectomtrng"), aci: 2 } },
    Catalogued { id: "spoor", label: "Spoorassen (ProRail)", label_en: "Railway centrelines (ProRail)", group: "Infra", group_en: "Infrastructure", default_on: false, data: Dataset::Wfs { server: "pdok-spoorwegen-wfs", typename: "spoorwegen:spooras", label: None, aci: 6 } },
    Catalogued { id: "spoorkm", label: "Spoorkilometrering (ProRail)", label_en: "Railway kilometre markers (ProRail)", group: "Infra", group_en: "Infrastructure", default_on: false, data: Dataset::Wfs { server: "pdok-spoorwegen-wfs", typename: "spoorwegen:kilometrering", label: Some("kmGeocodeT"), aci: 6 } },
    Catalogued { id: "vaarwegen", label: "NWB vaarwegen", label_en: "NWB waterways", group: "Infra", group_en: "Infrastructure", default_on: false, data: Dataset::Wfs { server: "pdok-nwbvaarwegen-wfs", typename: "", label: None, aci: 5 } },
];

pub(crate) enum PreparedDataset {
    Map { images: Vec<raster::PlacedImage>, destination: MapDestination, label: String, summary: String },
    Vector { features: wfs::WfsResult, feature_type: WfsType, style: VectorStyle },
}

impl PreparedDataset {
    fn write(self, site: &Site, layers: &mut bridge::ImportLayers, rasters: &mut Vec<Handle>) -> Result<String, String> {
        match self {
            Self::Map { images, mut destination, mut summary, .. } => {
                let suggested = destination.layer.clone();
                destination.reserve()?;
                if destination.layer != suggested {
                    summary = summary.replacen(&format!(" {suggested} ("), &format!(" {} (", destination.layer), 1);
                }
                let entities = emit::images(site, &images, &destination.layer, target()?.unit_factor, 0);
                // One writer for all datasets (one undo step): its group
                // for this map only.
                let other = layers.group.replace(destination.group);
                let written = layers.write_entities(entities);
                layers.group = other;
                rasters.extend(written?);
                Ok(summary)
            }
            Self::Vector { features, feature_type, style } => write_wfs(site, &feature_type, &features, &style),
        }
    }
}

/// Fetch everything before asking the host to start recording the import.
pub(crate) fn prepare_dataset(site: &Site, data: &Dataset, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    match data {
        Dataset::Raster { server } => {
            let srv = servers::find(server).ok_or_else(|| format!("server {server} onbekend"))?;
            if *server == "pdok-luchtfoto" {
                return prepare_aerial_wms(site, &srv, Photo::Pdok.finest(), progress);
            }
            if srv.kind == ServerKind::Xyz {
                let opt = RasterOptions { resolution: raster::xyz_map_resolution(site, &srv)?, format: "image/png".into(), confirmed_large: false };
                let images = raster::import_xyz(site, &srv, &opt, &bridge::image_dir(), progress)?;
                let destination = MapDestination::xyz(&srv);
                let label = format!("GIS {}", srv.name);
                let summary = xyz_summary(site, &srv, &destination.layer, &images);
                return Ok(PreparedDataset::Map { images, destination, label, summary });
            }
            let caps = caps::fetch_wms(&srv.url)?;
            let layer = caps.resolve_layer(None, &srv.default_layer)?;
            let opt = RasterOptions { resolution: raster::wms_map_resolution(site, &caps, &layer)?, format: raster::default_format(&caps, &layer.name), confirmed_large: false };
            prepare_wms(site, &srv, &caps, &layer, &opt, progress)
        }
        Dataset::Wfs { server, typename, label, aci } => {
            let srv = servers::find(server).ok_or_else(|| format!("server {server} onbekend"))?;
            let caps = caps::fetch_wfs(&srv.url)?;
            let ft = caps.selected_type(Some(typename), &srv.default_layer)?;
            let res = wfs_fetch(site, &caps, ft, 20_000, progress)?;
            let style = VectorStyle { aci: *aci, label_field: label.map(str::to_string), text_m: 1.0, clip: true };
            Ok(PreparedDataset::Vector { features: res, feature_type: ft.clone(), style })
        }
    }
}

fn prepare_wms(site: &Site, server: &MapServer, caps: &WmsCaps, layer: &WmsLayer, opt: &RasterOptions, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let result = raster::import_wms(site, caps, layer, opt, &bridge::image_dir(), progress)?;
    Ok(prepared_wms(site, server, layer, result, false))
}

fn prepared_wms(site: &Site, server: &MapServer, layer: &WmsLayer, result: WmsImport, aerial: bool) -> PreparedDataset {
    let destination = wms_destination(server, layer);
    let label = format!("GIS WMS {}", layer.title);
    let summary = map_summary(site, aerial, &result.image, &wms_summary(server, &destination.layer, &result));
    PreparedDataset::Map { images: vec![result.image], destination, label, summary }
}

pub(crate) fn place_datasets(site: &Site, label: &str, origin: bool, datasets: Vec<PreparedDataset>) -> Result<Vec<String>, String> {
    if !origin && datasets.is_empty() {
        return Ok(Vec::new());
    }
    // Each dataset fills its own layer group (`PreparedDataset::write`).
    let messages = bridge::with_import_layers(label, None, |layers| {
        let mut messages = Vec::new();
        let mut rasters = Vec::new();
        for dataset in datasets {
            messages.push(dataset.write(site, layers, &mut rasters)?);
        }
        if origin {
            // Draw the marker above the new aerial image in the default order.
            messages.push(geo_origin(site)?);
        }
        bridge::image_to_back(&rasters, layers)?;
        Ok(messages)
    })?;
    bridge::zoom_extents();
    Ok(messages)
}

/// Import one catalogued dataset with sensible defaults.
pub fn run_dataset(site: &Site, data: &Dataset, progress: &dyn Fn(String)) -> Result<String, String> {
    target()?;
    let dataset = prepare_dataset(site, data, progress)?;
    let label = match &dataset {
        PreparedDataset::Map { label, .. } => label.clone(),
        PreparedDataset::Vector { feature_type, .. } => format!("GIS WFS {}", feature_type.title),
    };
    Ok(place_datasets(site, &label, false, vec![dataset])?.join(" "))
}

/// Import any server (preset, worldwide list or the user's own) by id: an
/// XYZ/tile server or WMS layer as image, a WFS feature type as vectors.
/// `layer` overrides the server's default layer; `res` the resolution (m/px),
/// which is otherwise chosen as for the quick map commands.
pub fn run_server(site: &Site, id: &str, layer: Option<&str>, res: Option<f64>, progress: &dyn Fn(String)) -> Result<String, String> {
    let srv = servers::find(id).ok_or_else(|| format!("server {id} onbekend (zie de serverlijst in het werkvenster)"))?;
    // Large areas at a given resolution: no more pixels than a 4096-wide image.
    let given = res.map(|r| r.max(site.width.max(site.height) / 4096.0));
    match srv.kind {
        ServerKind::Xyz => {
            let resolution = match given {
                Some(r) => r,
                None => raster::xyz_map_resolution(site, &srv)?,
            };
            xyz(site, &srv, &RasterOptions { resolution, format: "image/png".into(), confirmed_large: false }, 0, progress)
        }
        ServerKind::Wms => {
            let caps = caps::fetch_wms(&srv.url)?;
            let l = caps.resolve_layer(layer, &srv.default_layer)?;
            let resolution = match given {
                Some(r) => r,
                None => raster::wms_map_resolution(site, &caps, &l)?,
            };
            let opt = RasterOptions { resolution, format: raster::default_format(&caps, &l.name), confirmed_large: false };
            wms(site, &srv, &caps, &l, &opt, 0, progress)
        }
        ServerKind::Wfs => {
            let caps = caps::fetch_wfs(&srv.url)?;
            let ft = caps.resolve_type(layer, &srv)?;
            let r = wfs_fetch(site, &caps, ft, 20_000, progress)?;
            wfs_place(site, ft, &r, &VectorStyle { aci: 3, label_field: None, text_m: 1.0, clip: true })
        }
    }
}

/// Aerial photo for the site: PDOK 8 cm in the Netherlands, Sentinel-2
/// (10 m) elsewhere — the "Import Aerialphoto" option of the location dialog.
pub(crate) fn prepare_aerial(site: &Site, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let in_nl = site.lon > 3.2 && site.lon < 7.3 && site.lat > 50.7 && site.lat < 53.7;
    if in_nl {
        return prepare_dataset(site, &Dataset::Raster { server: "pdok-luchtfoto" }, progress);
    }
    let srv = servers::find("eox-s2-wms").ok_or("server eox-s2-wms onbekend")?;
    let resolution = (site.width.max(site.height) / 2048.0).max(5.0);
    prepare_aerial_wms(site, &srv, resolution, progress)
}

fn prepare_aerial_wms(site: &Site, srv: &MapServer, finest: f64, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let caps = caps::fetch_wms(&srv.url)?;
    let layer = caps.resolve_layer(None, &srv.default_layer)?;
    let result = raster::import_aerial_wms(site, &caps, &layer, finest, &bridge::image_dir(), progress)?;
    Ok(prepared_wms(site, srv, &layer, result, true))
}

#[cfg(test)]
mod import_layer_tests {
    use super::*;
    use ocs_plugin_api::host::{codec::{CadDocument, Handle}, PluginRequestError, PluginRequestSender};
    use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};
    use std::sync::{Arc, Mutex};

    struct Drawing(Mutex<CadDocument>);

    impl PluginRequestSender for Drawing {
        fn request(&self, req: Q) -> Result<A, PluginRequestError> {
            let mut doc = self.0.lock().unwrap();
            Ok(match req {
                Q::AddLayer(config) => {
                    let mut layer = ocs_plugin_api::host::codec::tables::Layer::new(&config.name);
                    layer.flags.locked = config.locked.unwrap_or_default();
                    let handle = doc.allocate_handle();
                    layer.handle = handle;
                    A::OptHandle(doc.layers.add(layer).ok().map(|()| handle))
                }
                Q::ModifyLayer(config) => {
                    let layer = doc.layers.get_mut(&config.name).unwrap();
                    layer.flags.locked = config.locked.unwrap();
                    A::Bool(true)
                }
                Q::AddEntities(entities) => A::Handles(entities.into_iter().map(|e| {
                    if doc.layers.get(&e.common().layer).is_some_and(|l| l.is_locked()) || e.common().layer == "GIS-REFUSED" {
                        Handle::NULL
                    } else {
                        doc.add_entity(e).unwrap()
                    }
                }).collect()),
                Q::AddEntity(entity) => {
                    if doc.layers.get(&entity.common().layer).is_some_and(|layer| layer.is_locked()) {
                        A::Handle(Handle::NULL)
                    } else {
                        A::Handle(doc.add_entity(entity).unwrap())
                    }
                }
                Q::RemoveEntity { handle } => A::Bool(doc.remove_entity(handle).is_some()),
                Q::GetEntitiesBatch { handles } => A::GetEntitiesBatchResult(Ok(handles.iter().map(|h| doc.get_entity(*h).cloned()).collect())),
                Q::PushUndo { .. } | Q::BeginUndoGroup { .. } | Q::EndUndoGroup | Q::SetDirty | Q::BumpGeometry => A::Ok,
                Q::RunCommand { .. } => A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() })),
                // The import records and layer groups (#143): a new source
                // reads the drawing's groups from a snapshot.
                Q::ReadXRecord { .. } => A::XRecordEntries(Ok(Vec::new())),
                Q::UpdateXRecord { .. } => A::XRecordUpdateResult(Ok(Handle::new(1002))),
                Q::OpenDocumentViewV4 { .. } => A::Error("no shared view in the test host".into()),
                Q::CloseDocumentViewV4 { .. } => A::Ok,
                Q::DocumentSnapshot => A::Document(Box::new(doc.clone().into())),
                Q::TableOperation { operation: ocs_plugin_api::host::TableOperation::LayerRename { from, .. } } => {
                    A::TableResult(Err(if doc.layers.contains(&from) { "the new layer name is the same as the current one".into() } else { format!("layer {from:?} does not exist") }))
                }
                Q::PushInfo(_) => A::Ok,
                other => panic!("unexpected host request: {other:?}"),
            })
        }
    }

    fn import_point(layer: &str) -> Result<usize, String> {
        let site = Site::default();
        let feature = Feature { points: vec![[site.lon, site.lat]], ..Default::default() };
        let style = VectorStyle { aci: 7, label_field: None, text_m: 1.0, clip: false };
        place_features(&site, &[feature], "EPSG:4326", layer, "WFS", "WFS", &style, false)
    }

    /// A map of a PDOK import fills its own layer group through the writer
    /// the import's datasets share (#143).
    #[test]
    fn a_prepared_map_fills_its_own_layer_group() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        crate::settings::with_test_file(|| {
            let host = Arc::new(Host::new(CadDocument::new(), false));
            let target = Target { sender: host.clone(), tab_id: 143_101, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let image = raster::PlacedImage { path: "luchtfoto.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10] };
                let map = PreparedDataset::Map {
                    images: vec![image],
                    destination: MapDestination { layer: "GIS-WMS-LUCHTFOTO".into(), former: None, group: "Luchtfoto".into(), owner: None },
                    label: "GIS WMS Luchtfoto".into(),
                    summary: String::new(),
                };
                bridge::with_import_layers("PDOK", None, |layers| map.write(&Site::default(), layers, &mut Vec::new())).unwrap();
            });
            assert_eq!(host.groups.lock().unwrap().clone(), [("Luchtfoto".to_string(), vec!["GIS-WMS-LUCHTFOTO".to_string()])]);
        });
    }

    /// A feature type named like a fixed source keeps its own layer group:
    /// OCS compares group names without case (#143).
    #[test]
    fn a_feature_type_named_like_a_source_keeps_its_own_layer_group() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        crate::settings::with_test_file(|| {
            let host = Arc::new(Host::new(CadDocument::new(), false));
            host.groups.lock().unwrap().push(("BGT".into(), vec!["B-XX-WE-RIJBAAN-G".into()]));
            let target = Target { sender: host.clone(), tab_id: 143_102, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let site = Site::default();
            bridge::with_command_context(target, None, None, || {
                let ft = WfsType { name: "bgt:bgt".into(), title: "BGT".into(), crs: vec![], bbox: None };
                let feature = Feature { points: vec![[site.lon, site.lat]], ..Default::default() };
                let result = wfs::WfsResult { features: vec![feature], data_crs: "EPSG:4326".into(), truncated: false };
                write_wfs(&site, &ft, &result, &VectorStyle { aci: 7, label_field: None, text_m: 1.0, clip: false }).unwrap();
            });
            let groups = host.groups.lock().unwrap().clone();
            assert_eq!(groups, [("BGT".to_string(), vec!["B-XX-WE-RIJBAAN-G".to_string()]), ("WFS-bgt".to_string(), vec!["GIS-BGT".to_string()])]);
        });
    }

    /// A map in a drawing from before #143 draws on its old layer with
    /// spaces as it is, renames nothing, and names that layer (#143).
    #[test]
    fn a_map_draws_on_its_old_layer_with_spaces() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        use ocs_plugin_api::host::codec::tables::Layer;
        crate::settings::with_test_file(|| {
            let mut doc = CadDocument::new();
            doc.layers.add(Layer::new("GIS-WMS-LUCHTFOTO 2025")).unwrap();
            let host = Arc::new(Host::new(doc, false));
            let target = Target { sender: host.clone(), tab_id: 143_104, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let server = servers::find("pdok-luchtfoto").unwrap();
                let layer = WmsLayer { name: server.default_layer.clone(), title: "Luchtfoto 2025".into(), crs: vec![], bbox: None };
                let image = raster::PlacedImage { path: "luchtfoto.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10] };
                let map = prepared_wms(&Site::default(), &server, &layer, WmsImport { image, parts: 1, missing: vec![] }, false);
                let summary = bridge::with_import_layers("PDOK", None, |layers| map.write(&Site::default(), layers, &mut Vec::new())).unwrap();
                assert!(summary.contains("GIS-WMS-LUCHTFOTO 2025 "), "{summary}");
            });
            let doc = host.doc.lock().unwrap();
            assert!(!doc.layers.contains("GIS-WMS-LUCHTFOTO_2025"));
            assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WMS-LUCHTFOTO 2025").count(), 1);
        });
    }

    /// A map's layer from before #160 is renamed when the map is written, as
    /// on main, to the name without spaces: one layer, in the map's group,
    /// as in a new drawing (#143, #160).
    #[test]
    fn a_map_takes_over_its_layer_from_before_160() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        use ocs_plugin_api::host::codec::tables::Layer;
        let write = |doc: CadDocument, tab: u64| {
            let host = Arc::new(Host::new(doc, false));
            let target = Target { sender: host.clone(), tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            let summary = bridge::with_command_context(target, None, None, || {
                let server = servers::find("pdok-luchtfoto").unwrap();
                let layer = WmsLayer { name: server.default_layer.clone(), title: "DTM 0,5m".into(), crs: vec![], bbox: None };
                let image = raster::PlacedImage { path: "dtm.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10] };
                let map = prepared_wms(&Site::default(), &server, &layer, WmsImport { image, parts: 1, missing: vec![] }, false);
                bridge::with_import_layers("PDOK", None, |layers| map.write(&Site::default(), layers, &mut Vec::new())).unwrap()
            });
            (host, summary)
        };
        crate::settings::with_test_file(|| {
            let mut doc = CadDocument::new();
            doc.layers.add(Layer::new("GIS-WMS-DTM 0-5M")).unwrap();
            let group = [("WMS-DTM_0.5m".to_string(), vec!["GIS-WMS-DTM_0.5M".to_string()])];
            for (tab, doc) in [(160_143, doc), (160_144, CadDocument::new())] {
                let (host, summary) = write(doc, tab);
                assert!(summary.contains("GIS-WMS-DTM_0.5M "), "{summary}");
                let doc = host.doc.lock().unwrap();
                assert!(!doc.layers.contains("GIS-WMS-DTM 0-5M"));
                assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WMS-DTM_0.5M").count(), 1);
                assert_eq!(*host.groups.lock().unwrap(), group);
            }
        });
    }

    #[test]
    fn prepared_aerial_keeps_resolution_and_missing_parts() {
        let server = servers::find("pdok-luchtfoto").unwrap();
        let layer = WmsLayer { name: server.default_layer.clone(), title: server.name.clone(), crs: vec![], bbox: None };
        let result = WmsImport {
            image: raster::PlacedImage { path: "photo.png".into(), bbox: [0.0, 0.0, 160.0, 120.0], px: [2000, 1500] },
            parts: 3,
            missing: vec![2],
        };
        let PreparedDataset::Map { images, summary, destination, .. } = prepared_wms(&Site::default(), &server, &layer, result, true) else {
            panic!("an aerial import must prepare a map");
        };
        // A map's group names its kind: never the group of a fixed source (#143).
        assert_eq!(destination.group, format!("WMS-{}", server.name));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].px, [2000, 1500]);
        assert!(summary.contains("0.080 m/px."));
        assert!(summary.contains("2/3"));
        assert!(summary.ends_with(crate::lang::tr(
            "WMS-delen ontbreken na opnieuw proberen: 2.",
            "WMS parts are missing after retrying: 2.",
        )));
    }

    #[test]
    fn a_geographic_project_reports_ground_metres_per_axis() {
        // 0.002° around Dordrecht in 745 px: 0.185 m east, 0.299 m north.
        let site = Site { crs: "EPSG:4326".into(), ..Site::default() };
        let image = raster::PlacedImage { path: "map.png".into(), bbox: [4.659612, 51.813158, 4.661612, 51.815158], px: [745, 745] };
        assert!(map_summary(&site, false, &image, "").contains("0.185 × 0.299 m/px."));
    }

    #[test]
    fn origin_marker_leaves_new_layer_editable_and_preserves_existing_lock() {
        crate::settings::with_test_file(|| {
            assert!(crate::settings::lock_imported_layers());
            let drawing = Arc::new(Drawing(Mutex::new(CadDocument::new())));
            let target = Target { sender: drawing.clone(), tab_id: 141, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let site = Site::default();
                geo_origin(&site).unwrap();
                {
                    let mut doc = drawing.0.lock().unwrap();
                    assert_eq!(doc.model_space_entities().count(), 4);
                    let layer = doc.layers.get_mut("GIS-BASISPUNT").unwrap();
                    assert!(!layer.is_locked(), "a new origin marker must be editable");
                    layer.flags.locked = true;
                }
                geo_origin(&site).unwrap();
                let doc = drawing.0.lock().unwrap();
                assert_eq!(doc.model_space_entities().count(), 8);
                assert!(doc.layers.get("GIS-BASISPUNT").unwrap().is_locked());
            });
        });
    }

    #[test]
    fn combined_vector_import_groups_layer_locks_and_geometry() {
        struct RecordingDrawing {
            drawing: Drawing,
            boundaries: Mutex<Vec<bool>>,
        }
        impl PluginRequestSender for RecordingDrawing {
            fn request(&self, req: Q) -> Result<A, PluginRequestError> {
                match &req {
                    Q::BeginUndoGroup { .. } => self.boundaries.lock().unwrap().push(true),
                    Q::EndUndoGroup => self.boundaries.lock().unwrap().push(false),
                    Q::AddLayer(_) | Q::AddEntities(_) | Q::ModifyLayer(_) => {
                        assert_eq!(*self.boundaries.lock().unwrap(), [true]);
                    }
                    _ => {}
                }
                self.drawing.request(req)
            }
        }

        crate::settings::with_test_file(|| {
            let drawing = Arc::new(RecordingDrawing {
                drawing: Drawing(Mutex::new(CadDocument::new())),
                boundaries: Mutex::new(Vec::new()),
            });
            let target = Target { sender: drawing.clone(), tab_id: 141, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                bridge::with_import_undo("Combined import", || {
                    assert_eq!(import_point("GIS-FIRST")?, 1);
                    assert_eq!(import_point("GIS-SECOND")?, 1);
                    Ok(())
                }).unwrap();
            });
            assert_eq!(*drawing.boundaries.lock().unwrap(), [true, false]);
            let doc = drawing.drawing.0.lock().unwrap();
            assert_eq!(doc.model_space_entities().count(), 2);
            assert!(doc.layers.get("GIS-FIRST").unwrap().is_locked());
            assert!(doc.layers.get("GIS-SECOND").unwrap().is_locked());
        });
    }

    #[test]
    fn vector_import_locks_layer_and_can_append_to_it() {
        crate::settings::with_test_file(|| {
            let drawing = Arc::new(Drawing(Mutex::new(CadDocument::new())));
            let target = Target { sender: drawing.clone(), tab_id: 136, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                for expected in 1..=2 {
                    assert_eq!(import_point("GIS-TEST").unwrap(), 1);
                    let doc = drawing.0.lock().unwrap();
                    assert!(doc.layers.get("GIS-TEST").unwrap().is_locked(), "the GIS layer must be locked after import");
                    assert_eq!(doc.model_space_entities().count(), expected);
                }
                drawing.0.lock().unwrap().layers.get_mut("GIS-TEST").unwrap().flags.locked = false;
                assert_eq!(import_point("GIS-TEST").unwrap(), 1);
                assert!(drawing.0.lock().unwrap().layers.get("GIS-TEST").unwrap().is_locked());
            });
        });
    }

    #[test]
    fn import_layer_preference_off_preserves_existing_locks() {
        use crate::settings;
        settings::with_test_file(|| {
            settings::update(&settings::path(), |s| { s.insert("language".into(), "nl".into()); }).unwrap();
            assert!(settings::lock_imported_layers());
            settings::save_lock_imported_layers(false).unwrap();
            assert!(!settings::lock_imported_layers());
            let settings: serde_json::Value = serde_json::from_slice(&std::fs::read(settings::path()).unwrap()).unwrap();
            assert_eq!(settings["language"], "nl");
            let drawing = Arc::new(Drawing(Mutex::new(CadDocument::new())));
            let target = Target { sender: drawing.clone(), tab_id: 137, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                assert_eq!(import_point("GIS-OPEN").unwrap(), 1);
                assert!(!drawing.0.lock().unwrap().layers.get("GIS-OPEN").unwrap().is_locked());
                drawing.0.lock().unwrap().layers.get_mut("GIS-OPEN").unwrap().flags.locked = true;
                assert_eq!(import_point("gis-open").unwrap(), 1);
                let doc = drawing.0.lock().unwrap();
                assert!(doc.layers.get("GIS-OPEN").unwrap().is_locked());
                assert_eq!(doc.model_space_entities().count(), 2);
            });
        });
    }

    #[test]
    fn refused_import_restores_the_previous_layer_lock() {
        crate::settings::with_test_file(|| {
            let mut doc = CadDocument::new();
            let mut layer = ocs_plugin_api::host::codec::tables::Layer::new("GIS-REFUSED");
            layer.flags.locked = true;
            doc.layers.add(layer).unwrap();
            let drawing = Arc::new(Drawing(Mutex::new(doc)));
            let target = Target { sender: drawing.clone(), tab_id: 138, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                assert!(import_point("GIS-REFUSED").is_err());
                let doc = drawing.0.lock().unwrap();
                assert!(doc.layers.get("GIS-REFUSED").unwrap().is_locked());
                assert_eq!(doc.model_space_entities().count(), 0);
            });
        });
    }

    #[test]
    fn lock_changes_keep_distinct_cad_layer_names() {
        crate::settings::with_test_file(|| {
            let drawing = Arc::new(Drawing(Mutex::new(CadDocument::new())));
            let target = Target { sender: drawing.clone(), tab_id: 139, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                bridge::ensure_layer("STRASSE", Color::from_index(7));
                assert_eq!(import_point("Straße").unwrap(), 1);
                assert_eq!(import_point("Straße").unwrap(), 1);
                let doc = drawing.0.lock().unwrap();
                assert!(doc.layers.get("Straße").unwrap().is_locked());
                assert!(!doc.layers.get("STRASSE").unwrap().is_locked());
                assert_eq!(doc.model_space_entities().count(), 2);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::{EntityType, Handle};
    use ocs_plugin_api::host::{ExtendedDataRecord, PluginRequestError, PluginRequestSender, XDataValue};
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Drawing {
        entities: Mutex<Vec<EntityType>>,
        records_written: Mutex<Vec<(Handle, ExtendedDataRecord)>>,
    }

    impl Drawing {
        /// The object data records written (the identity has its own).
        fn object_data_written(&self) -> Vec<(Handle, ExtendedDataRecord)> {
            self.records_written.lock().unwrap().iter().filter(|(_, r)| r.application_name == bridge::XDATA_APP).cloned().collect()
        }
    }

    impl PluginRequestSender for Drawing {
        fn request(&self, request: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
            Ok(match request {
                PluginRequest::AddEntities(entities) => {
                    let mut placed = self.entities.lock().unwrap();
                    let first = placed.len() as u64 + 1;
                    let handles = (first..first + entities.len() as u64).map(Handle::new).collect();
                    placed.extend(entities);
                    PluginResponse::Handles(handles)
                }
                PluginRequest::WriteRecord { handle, record } => {
                    self.records_written.lock().unwrap().push((handle, record));
                    PluginResponse::Bool(true)
                }
                PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                _ => PluginResponse::Ok,
            })
        }
    }

    #[test]
    fn wfs_bag_pand_carries_source_attributes() {
        // Synthetic GetFeature response in RD, with the BAG field names.
        let response = serde_json::json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "properties": { "identificatie": "0503100000000001", "bouwjaar": 1984 },
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[[105000, 425000], [105010, 425000], [105010, 425010], [105000, 425000]]]
                }
            }]
        });
        let site = Site { origin_e: 105000.0, origin_n: 425000.0, ..Site::default() };
        let ft = WfsType { name: "bag:pand".into(), title: "Pand".into(), crs: vec![site.crs.clone()], bbox: None };
        let result = wfs::WfsResult { features: vector::parse_geojson(&response), data_crs: site.crs.clone(), truncated: false };
        let style = VectorStyle { aci: 30, label_field: None, text_m: 1.0, clip: true };
        let drawing = Arc::new(Drawing::default());
        let target = Target { sender: drawing.clone(), tab_id: 139, unit_factor: 1.0, doc_path: None, writes: Default::default() };

        bridge::with_command_context(target, None, None, || wfs_place(&site, &ft, &result, &style)).unwrap();

        let placed = drawing.entities.lock().unwrap();
        assert_eq!(placed.len(), 1);
        assert!(matches!(&placed[0], EntityType::LwPolyline(p) if p.is_closed));
        assert_eq!(placed[0].common().layer, "GIS-PAND");
        let record = placed[0].common().extended_data.get_record(bridge::XDATA_APP)
            .expect("GIS-PAND must carry OPENINFRA XDATA");
        assert!(record.values.contains(&XDataValue::String("bouwjaar=1984".into())));
        assert!(record.values.contains(&XDataValue::String("identificatie=0503100000000001".into())));
        assert_eq!(drawing.object_data_written(), vec![(Handle::new(1), record.clone())]);
    }

    #[test]
    fn wfs_parts_keep_their_own_attributes_after_clipping() {
        let response = serde_json::json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "properties": { "name": null },
                    "geometry": { "type": "LineString", "coordinates": [[1,1],[2,2]] }
                },
                {
                    "type": "Feature",
                    "properties": { "name": "outside" },
                    "geometry": { "type": "Point", "coordinates": [20,20] }
                },
                {
                    "type": "Feature",
                    "properties": { "name": "road" },
                    "geometry": { "type": "LineString", "coordinates": [[-1,3],[5,3],[11,3],[11,4],[5,4]] }
                },
                {
                    "type": "Feature",
                    "properties": { "name": "stops", "active": true },
                    "geometry": { "type": "MultiPoint", "coordinates": [[2,3],[4,3],[20,20]] }
                }
            ]
        });
        let site = Site { origin_e: 5.0, origin_n: 5.0, width: 10.0, height: 10.0, ..Site::default() };
        let ft = WfsType { name: "test:features".into(), title: "Test".into(), crs: vec![site.crs.clone()], bbox: None };
        let result = wfs::WfsResult { features: vector::parse_geojson(&response), data_crs: site.crs.clone(), truncated: false };
        let style = VectorStyle { aci: 2, label_field: Some("name".into()), text_m: 1.0, clip: true };
        let drawing = Arc::new(Drawing::default());
        let target = Target { sender: drawing.clone(), tab_id: 139, unit_factor: 1.0, doc_path: None, writes: Default::default() };

        bridge::with_command_context(target, None, None, || wfs_place(&site, &ft, &result, &style)).unwrap();

        let placed = drawing.entities.lock().unwrap();
        assert!(matches!(placed.as_slice(), [
            EntityType::LwPolyline(_), EntityType::LwPolyline(_), EntityType::LwPolyline(_),
            EntityType::Circle(_), EntityType::Circle(_), EntityType::Text(_), EntityType::Text(_),
        ]));
        let records: Vec<_> = placed.iter().map(|entity| entity.common().extended_data.get_record(bridge::XDATA_APP)).collect();
        assert!(records[0].is_none());
        let expected = |name: &str| XDataValue::String(format!("name={name}"));
        for i in [1, 2, 5] {
            assert_eq!(records[i].unwrap().values, [expected("road")]);
        }
        for i in [3, 4, 6] {
            assert_eq!(records[i].unwrap().values, [XDataValue::String("active=true".into()), expected("stops")]);
        }
        assert_eq!(drawing.object_data_written(), vec![(Handle::new(2), records[1].unwrap().clone())]);
    }
}
