use ocs_plugin_api::host::codec::{Color, Handle};

use crate::bridge::{self, Delivery, Service, Target};
use crate::emit;
use crate::gis::caps::{WfsCaps, WfsType, WmsCaps, WmsLayer};
use crate::gis::foto::Photo;
use crate::gis::http::Caller;
use crate::gis::raster::{self, Options as RasterOptions, WmsImport};
use crate::gis::servers::{self, MapServer, ServerKind};
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature};
use crate::gis::{caps, crs, osm, wfs};
use crate::lang::DecimalMark;

fn target() -> Result<Target, String> {
    bridge::target().ok_or_else(|| crate::lang::tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no active drawing — click a button of the GIS tab in Open CAD Studio").into())
}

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
    delivery: Delivery,
    credit: Option<String>,
}

impl MapDestination {
    fn xyz(server: &MapServer) -> Self {
        let (layer, former) = bridge::map_layer("GIS", &server.name);
        Self { layer, former, group: format!("XYZ-{}", server.name), owner: None, delivery: Delivery::default(), credit: Some(server.credit()) }
    }

    fn named(name: &str, group: String) -> Self {
        let (layer, former) = bridge::map_layer("GIS", name);
        Self { layer, former, group, owner: None, delivery: Delivery::default(), credit: None }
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

fn asked_of(name: &str, narrowed: Option<String>) -> Vec<String> {
    vec![format!("{name}{}", narrowed.unwrap_or_default())]
}

fn wms_destination(server: &MapServer, layer: &WmsLayer, complete: bool) -> MapDestination {
    let mut destination = wms_destination_of(server, layer);
    destination.delivery.complete = complete;
    destination
}

fn wms_destination_of(server: &MapServer, layer: &WmsLayer) -> MapDestination {
    if layer.name.contains(',') {
        let (name, owner) = combination(&server.url, layer);
        let group = name.trim_start_matches("GIS-").to_owned();
        MapDestination { layer: name, former: None, group, owner: Some(owner), delivery: Delivery::default(), credit: Some(server.credit()) }
    } else {
        let (name, former) = bridge::map_layer("GIS-WMS", &layer.title);
        let (service, narrowed) = crate::gis::http::service_identity(&server.url);
        let delivery = Delivery { service: Service::Named(service), asked: asked_of(&layer.name, narrowed), ..Delivery::default() };
        MapDestination { layer: name, former, group: format!("WMS-{}", layer.title), owner: None, delivery, credit: Some(server.credit()) }
    }
}

pub fn wms(site: &Site, server: &MapServer, caps: &WmsCaps, layer: &WmsLayer, opt: &RasterOptions, fade: u8, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = target()?;
    let placement = crs::Placement::start();
    let result = raster::import_wms(&Caller::ANONYMOUS, &placement, site, caps, layer, opt, &bridge::image_dir(), progress).map_err(|e| format!("{}. {e}", server.name))?;
    let destination = wms_destination(server, layer, result.missing.is_empty());
    let label = format!("GIS WMS {}", layer.title);
    let (layer_name, refreshed) = place_map(site, std::slice::from_ref(&result.image), destination, t.unit_factor, fade, &label)?;
    bridge::zoom_extents();
    let summary = refreshed.tell(map_summary(site, false, &result.image, &wms_summary(server, &layer_name, &result)));
    Ok(with_note(summary, &placement, site))
}

fn map_summary(site: &Site, aerial: bool, image: &raster::PlacedImage, rest: &str) -> String {
    use crate::lang::tr;
    let what = if aerial { tr("Luchtfoto op", "Aerial photo at") } else { tr("Kaart op", "Map at") };
    let unit = crate::gis::crs::metres_per_unit(&site.crs).unwrap_or(1.0);
    let east = if crate::gis::crs::is_geographic(&site.crs) { unit * site.lat.to_radians().cos() } else { unit };
    let placed = format!("{what} {} m/px. {rest}", raster::image_resolution(image, [east, unit]));
    [Some(placed), bridge::image_apart_from_drawing()].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn wms_summary(server: &MapServer, layer: &str, result: &WmsImport) -> String {
    use crate::lang::tr;
    let received = result.parts as usize - result.missing.len();
    let mut message = format!(
        "{received}/{} {} {} {} {layer} ({}).",
        result.parts, tr("kaartdelen van", "map parts from"), server.name, tr("op laag", "on layer"), server.credit()
    );
    if !result.missing.is_empty() {
        let missing = result.missing.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
        message.push_str(&format!(
            " {} {missing}.",
            tr("Let op, deze kaartdelen kwamen niet goed binnen, ook niet bij de tweede poging:", "Warning, these map parts did not arrive properly, not at the second try either:")
        ));
    }
    if result.image.blank && result.missing.is_empty() {
        message.push_str(&format!(" {}", raster::blank_says()));
    }
    message
}

pub fn xyz(site: &Site, server: &MapServer, opt: &RasterOptions, fade: u8, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = target()?;
    let placement = crs::Placement::start();
    let placed = raster::import_xyz(&Caller::ANONYMOUS, &placement, site, server, opt, &bridge::image_dir(), progress)?.images;
    let (layer_name, refreshed) = place_map(site, &placed, MapDestination::xyz(server), t.unit_factor, fade, &format!("GIS {}", server.name))?;
    bridge::zoom_extents();
    Ok(with_note(refreshed.tell(xyz_summary(site, server, &layer_name, &placed)), &placement, site))
}

const ROWS_BETWEEN_LEGENDS: u32 = 12;

pub fn form_map(site: &Site, form: &crate::sources::form::Form, images: &[raster::PlacedImage], legends: &[(std::path::PathBuf, [u32; 2])], fade: u8, placement: &crs::Placement) -> Result<String, String> {
    let t = target()?;
    let first = images.first().ok_or_else(|| crate::lang::tr("geen beeld", "no image").to_string())?;
    let name = form.lasting_name().to_owned();
    let span = images.iter().fold(first.bbox, |b, i| [b[0].min(i.bbox[0]), b[1].min(i.bbox[1]), b[2].max(i.bbox[2]), b[3].max(i.bbox[3])]);
    let pixel = ((first.bbox[2] - first.bbox[0]) / f64::from(first.px[0])).max(site.height / 800.0);
    let rows_between = u32::try_from(legends.len().saturating_sub(1)).unwrap_or(u32::MAX).saturating_mul(ROWS_BETWEEN_LEGENDS);
    let legend_rows = legends.iter().map(|(_, px)| px[1]).fold(rows_between, u32::saturating_add);
    let legend_pixel = pixel.min((span[3] - span[1]) / f64::from(legend_rows.max(1)));
    let gap = (span[2] - span[0]) * 0.02;
    let mut top = span[3];
    let legend_images: Vec<raster::PlacedImage> = legends.iter().map(|(path, px)| {
        let bbox = [span[2] + gap, top - f64::from(px[1]) * legend_pixel, span[2] + gap + f64::from(px[0]) * legend_pixel, top];
        top = bbox[1] - f64::from(ROWS_BETWEEN_LEGENDS) * legend_pixel;
        raster::PlacedImage { path: path.clone(), bbox, px: *px, blank: false }
    }).collect();
    let mut destination = MapDestination::named(&name, format!("FORM-{}", form.id));
    let label = format!("GIS {name}");
    let text_m = (span[3] - span[1]) / 60.0;
    let (layer, refreshed) = bridge::credited(&label, [form.credit()], || {
        destination.reserve()?;
        let mut entities = emit::images(site, images, &destination.layer, t.unit_factor, fade);
        entities.extend(emit::images(site, &legend_images, &destination.layer, t.unit_factor, 0));
        let at = site.to_drawing([span[0], span[1] - text_m * 1.5], t.unit_factor);
        entities.push(emit::text(at, &form.credit(), text_m * t.unit_factor, 0.0, &destination.layer, None));
        let refreshed = bridge::refresh_map(&label, &destination.group, entities, &destination.delivery)?;
        Ok((destination.layer.clone(), refreshed))
    })?;
    bridge::zoom_extents();
    let rest = format!("{name} {} {layer} ({}).", crate::lang::tr("op laag", "on layer"), form.credit());
    Ok(with_note(refreshed.tell(map_summary(site, false, first, &rest)), placement, site))
}

pub(crate) fn with_note(message: String, placement: &crs::Placement, site: &Site) -> String {
    match placement.note(&site.crs) {
        Some(note) => format!("{message} {note}"),
        None => message,
    }
}

pub(crate) fn given_system<'a>(given: Option<&'a str>, site: Option<&Site>) -> Result<Option<&'a str>, String> {
    match (given, site) {
        (Some(code), None) => Err(crate::lang::tr_format!(
            "stel eerst de projectlocatie in (GIS → Locatie, of GIS_SITE): zonder is er geen stelsel om {code} naar om te rekenen",
            "set the project location first (GIS → Location, or GIS_SITE): without one there is no system to convert {code} to"
        )),
        _ => Ok(given),
    }
}

pub(crate) fn way_out(command: &str, stated: &str, site: &Site) -> String {
    if crs::without_height(stated) == crs::without_height(&site.crs) {
        return String::new();
    }
    let command = with_file(command);
    crate::lang::tr_format!(
        "Is {stated} niet het stelsel van dit bestand, geef dan het juiste mee: {command} EPSG:code. Met {} blijven de getallen zoals ze in het bestand staan.",
        "If {stated} is not the system of this file, give the right one: {command} EPSG:code. {} takes the numbers as they stand in the file.",
        site.crs
    )
}

pub(crate) fn with_file(command: &str) -> String {
    format!("{command}{}", crate::lang::tr("<bestand>", "<file>"))
}

pub(crate) fn followed_by(said: String, way_out: &str) -> String {
    if way_out.is_empty() { said } else { format!("{}. {way_out}", said.trim_end_matches('.')) }
}

fn xyz_summary(site: &Site, server: &MapServer, layer: &str, images: &[raster::PlacedImage]) -> String {
    let mut rest = format!("{} {} {layer} ({}).", server.name, crate::lang::tr("op laag", "on layer"), server.credit());
    if raster::all_blank(images) {
        rest.push_str(&format!(" {}", raster::blank_says()));
    }
    match images.first() {
        Some(image) => map_summary(site, false, image, &rest),
        None => rest,
    }
}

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
    pub text_m: f64,
    pub clip: bool,
}

fn place_map(site: &Site, images: &[raster::PlacedImage], mut destination: MapDestination, unit_factor: f64, fade: u8, label: &str) -> Result<(String, bridge::Refreshed), String> {
    bridge::credited(label, destination.credit.take(), || {
        destination.reserve()?;
        let entities = emit::images(site, images, &destination.layer, unit_factor, fade);
        let refreshed = bridge::refresh_map(label, &destination.group, entities, &destination.delivery)?;
        Ok((destination.layer, refreshed))
    })
}

struct Placed<'a> {
    objects: Vec<&'a Feature>,
    refreshed: bridge::Refreshed,
}

fn label_of(feature: &Feature, field: &str) -> Option<String> {
    let text = vector::prop_text(feature.props.get(field)?)?;
    let hectometres = (field == "hectomtrng").then(|| text.parse::<i64>().ok()).flatten();
    let Some(hectometres) = hectometres else { return Some(text) };
    let carriageway = feature.props.get("hectoLttr").and_then(vector::prop_text).filter(|letter| letter != "#").map(|letter| format!(" {letter}"));
    Some(format!("km {}{}", format!("{:.1}", hectometres as f64 / 10.0).with_decimal_mark(), carriageway.unwrap_or_default()))
}

#[allow(clippy::too_many_arguments)]
fn place_features<'a>(placement: &crs::Placement, site: &Site, features: &'a [Feature], data_crs: &str, layer: &str, label: &str, group: &str, style: &VectorStyle, with_data: bool, delivery: Delivery) -> Result<Placed<'a>, String> {
    let t = target()?;
    let to_site = vector::data_to_site_in(placement, site, data_crs, features)?;
    let text_h = style.text_m * t.unit_factor;
    let mut polylines = Vec::new();
    let mut markers = Vec::new();
    let mut labels = Vec::new();
    let mut objects = Vec::new();
    for feature in features {
        let (lines, points) = vector::feature_to_drawing(site, feature, &*to_site, t.unit_factor, style.clip);
        let placed = !lines.is_empty() || !points.is_empty();
        placement.end_object(placed);
        if !placed {
            continue;
        }
        objects.push(feature);
        let data = with_data.then(|| emit::feature_data(feature));
        let data = data.as_ref();
        polylines.extend(lines.iter().map(|(pts, stroke)| emit::polyline(pts, *stroke, false, layer, 1.0, data)));
        markers.extend(emit::markers(&points, layer, text_h * 0.25, data));
        if let Some(text) = style.label_field.as_ref().and_then(|field| label_of(feature, field)) {
            let anchor = lines.first().into_iter().flat_map(|(pts, _)| pts).chain(&points);
            let (x, y, n) = anchor.fold((0.0, 0.0, 0usize), |(x, y, n), p| (x + p[0], y + p[1], n + 1));
            let at = [x / n as f64, y / n as f64];
            labels.push(emit::text(at, &text, text_h, 0.0, layer, data));
        }
    }
    polylines.append(&mut markers);
    polylines.append(&mut labels);
    let delivery = Delivery { area: Some(site.drawing_rect(t.unit_factor)), clipped: style.clip, labels: style.label_field.is_some(), ..delivery };
    let refreshed = if polylines.is_empty() {
        bridge::refresh_import(label, group, polylines, &delivery)?
    } else {
        bridge::with_import_undo(label, || {
            bridge::ensure_layer(layer, Color::from_index(style.aci));
            bridge::refresh_import(label, group, polylines, &delivery)
        })?
    };
    Ok(Placed { objects, refreshed })
}

fn without_labels(objects: &[&Feature], style: &VectorStyle) -> Option<String> {
    let field = style.label_field.as_ref().filter(|field| !objects.is_empty() && objects.iter().all(|object| !object.props.contains_key(*field)))?;
    Some(crate::lang::tr_format!("Zonder tekst: de bron levert het veld {field} niet.", "Without text: the source does not deliver the field {field}."))
}

fn by_status(objects: &[&Feature]) -> Option<String> {
    const FIELDS: [&str; 2] = ["levenscyclusStatus", "status"];
    const MOST_TOLD: usize = 6;
    let counts = |field: &str| {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for status in objects.iter().filter_map(|object| object.props.get(field)).filter_map(vector::prop_text) {
            *counts.entry(status).or_default() += 1;
        }
        counts
    };
    let counts = FIELDS.into_iter().map(counts).find(|counts| !counts.is_empty()).filter(|counts| (2..=MOST_TOLD).contains(&counts.len()))?;
    let told = counts.iter().map(|(status, count)| format!("{status} {count}")).collect::<Vec<_>>().join(", ");
    Some(crate::lang::tr_format!("Naar status: {told}.", "By status: {told}."))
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
    let (service, narrowed) = crate::gis::http::service_identity(&result.address);
    let delivery = Delivery { service: Service::Named(service), asked: asked_of(&ft.name, narrowed), complete: result.is_complete(), ..Delivery::default() };
    let label = format!("GIS WFS {}", ft.title);
    let Placed { objects, refreshed } = bridge::credited(&label, result.credit.clone(), || place_features(&result.placement, site, &result.features, &result.data_crs, &layer, &label, &group, style, true, delivery))?;
    let drawn = crate::lang::tr_format!("{} objecten van {} ({} elementen) op laag {layer}.", "{} objects of {} ({} entities) on layer {layer}.", objects.len(), ft.title, refreshed.in_drawing());
    let message = refreshed.tell([Some(drawn), by_status(&objects), without_labels(&objects, style)].into_iter().flatten().collect::<Vec<_>>().join(" "));
    Ok(with_note(result.with_gaps(message), &result.placement, site))
}

#[allow(clippy::too_many_arguments)]
pub fn service_layer(site: &Site, server: &MapServer, wms_caps: Option<&WmsCaps>, wfs_caps: Option<&WfsCaps>, layer: Option<&str>, resolution: Option<f64>, limit: usize, progress: &dyn Fn(String)) -> Result<String, String> {
    match server.kind {
        ServerKind::Xyz => {
            let resolution = match resolution {
                Some(r) => site.metres_to_crs(r),
                None => raster::xyz_map_resolution(&Caller::ANONYMOUS, site, server)?,
            };
            xyz(site, server, &RasterOptions { resolution, format: "image/png".into(), confirmed_large: false }, 0, progress)
        }
        ServerKind::Wms => {
            let fetched;
            let c = match wms_caps {
                Some(c) => c,
                None => {
                    progress(crate::lang::tr("Capabilities ophalen…", "Fetching capabilities…").into());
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
                    progress(crate::lang::tr("Capabilities ophalen…", "Fetching capabilities…").into());
                    fetched = caps::fetch_wfs(&server.url)?;
                    &fetched
                }
            };
            let t = c.resolve_type(layer, server)?;
            let res = wfs::WfsResult { credit: Some(server.credit()), ..wfs_fetch(site, c, t, limit, progress)? };
            let names = vector::property_names(&res.features);
            const HINTS: &[&str] = &["perceelnummer", "flurstueckskennzeichen", "flurstuecksnummer", "nationalCadastralReference", "label", "huisnummer", "naam", "name"];
            let label = HINTS.iter().find(|h| names.iter().any(|n| n == *h));
            wfs_place(site, t, &res, &VectorStyle { aci: 2, label_field: label.map(|h| h.to_string()), text_m: 1.0, clip: true })
        }
    }
}

pub(crate) fn service_wms_resolution(site: &Site, caps: &WmsCaps, layer: &WmsLayer, given: Option<f64>) -> Result<f64, String> {
    match given {
        Some(res) => {
            crs::ensure(&raster::request_crs(layer, &site.crs))?;
            raster::wms_fit(site, layer, site.metres_to_crs(res))
        }
        None => raster::wms_map_resolution(site, caps, layer),
    }
}

pub fn osm_fetch(site: &Site, theme_ids: &[&str], clip: bool, progress: &dyn Fn(String)) -> Result<osm::Fetched, String> {
    let themes: Vec<&osm::Theme> = osm::THEMES.iter().filter(|t| theme_ids.contains(&t.id)).collect();
    if themes.is_empty() {
        return Err(crate::lang::tr("kies minstens één thema", "choose at least one theme").into());
    }
    osm::fetch(site, &themes, !clip, progress)
}

pub fn osm_place(site: &Site, theme_ids: &[&str], fetched: &osm::Fetched, labels: bool, text_m: f64, clip: bool) -> Result<String, String> {
    target()?;
    let placement = crs::Placement::start();
    let (summary, placed) = bridge::credited("OpenStreetMap", [fetched.attribution(crate::lang::current())], || {
        let mut summary = Vec::new();
        let mut placed = bridge::Refreshed::default();
        for (id, features) in theme_ids.iter().zip(&fetched.per_theme) {
            let Some(theme) = osm::THEMES.iter().find(|t| t.id == *id) else { continue };
            let style = VectorStyle { aci: theme.aci, label_field: labels.then(|| theme.label_tag.map(str::to_string)).flatten(), text_m, clip };
            let Placed { objects, refreshed } = place_features(&placement, site, features, "EPSG:4326", theme.layer, &format!("GIS OSM {}", theme.label), "OSM", &style, false, Delivery { asked: vec![theme.id.to_owned()], ..Delivery::default() })?;
            summary.push(format!("{}: {}", crate::lang::tr(theme.label, theme.label_en), objects.len()));
            placed.include(refreshed);
        }
        Ok((summary, placed))
    })?;
    bridge::zoom_extents();
    Ok(placed.tell(format!("OpenStreetMap — {} — {} {} ({}).", summary.join(", "), placed.in_drawing(), crate::lang::tr("elementen", "entities"), fetched.attribution(crate::lang::current()))))
}

pub fn osm(site: &Site, theme_ids: &[&str], labels: bool, text_m: f64, clip: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    target()?;
    let fetched = osm_fetch(site, theme_ids, clip, progress)?;
    osm_place(site, theme_ids, &fetched, labels, text_m, clip)
}

const ORIGIN_LAYER: &str = "GIS-BASISPUNT";

fn origin_layers(site: &Site) -> Option<[crate::nlcs::LayerSpec; 2]> {
    use crate::nlcs::{self, Element};
    let in_nlcs = site.region == crate::localisation::Region::Netherlands && !bridge::layer_exists(ORIGIN_LAYER);
    let point = nlcs::object_by_name("AL", "COORDINAATPUNT").filter(|_| in_nlcs)?;
    let opt = crate::basisdata::NlcsOptions::default();
    Some([Element::G, Element::T].map(|element| nlcs::layer(point, opt.status, &opt.discipline, element)))
}

pub fn geo_origin(site: &Site, scale: f64) -> Result<String, String> {
    use ocs_plugin_api::host::codec::{Circle, EntityType, Line, Text, Vector3};
    let t = target()?;
    let f = t.unit_factor;
    let p = site.to_drawing([site.origin_e, site.origin_n], f);
    let [width, height] = site.drawing_size_in_metres();
    const LABEL_TO_RADIUS: f64 = 0.6;
    let fitting_height = LABEL_TO_RADIUS * (width.max(height) / 100.0).clamp(0.5, 25.0) * f;
    let nlcs = origin_layers(site);
    let paper = scale / 1000.0 * f;
    let text_mm = crate::nlcs_check::TEXT_CLASSES.iter().copied().min_by(|a, b| (a * paper - fitting_height).abs().total_cmp(&(b * paper - fitting_height).abs())).unwrap_or(2.5);
    let text_height = if nlcs.is_some() { text_mm * paper } else { fitting_height };
    let r = text_height / LABEL_TO_RADIUS;
    let mut ents = vec![
        EntityType::Line(Line::from_points(Vector3::new(p[0] - 2.0 * r, p[1], 0.0), Vector3::new(p[0] + 2.0 * r, p[1], 0.0))),
        EntityType::Line(Line::from_points(Vector3::new(p[0], p[1] - 2.0 * r, 0.0), Vector3::new(p[0], p[1] + 2.0 * r, 0.0))),
        EntityType::Circle(Circle::from_center_radius(Vector3::new(p[0], p[1], 0.0), r)),
        EntityType::Text(
            Text::with_value(format!("GIS-basispunt {}  X {:.3}  Y {:.3}", site.crs, site.origin_e, site.origin_n), Vector3::new(p[0] + 2.2 * r, p[1] + 0.4 * r, 0.0))
                .with_height(text_height),
        ),
    ];
    for e in &mut ents {
        let words = matches!(e, EntityType::Text(_));
        let common = e.common_mut();
        common.color = Color::ByLayer;
        common.layer = nlcs.as_ref().map_or(ORIGIN_LAYER, |[lines, text]| if words { &text.name } else { &lines.name }).into();
        if nlcs.is_some() && words {
            crate::tekenblad::text_pen(e, text_mm);
        }
    }
    let layer = ents[0].common().layer.clone();
    let label = crate::lang::tr("GIS basispunt", "GIS base point");
    bridge::with_import_undo(label, || {
        match &nlcs {
            Some(layers) => layers.iter().for_each(bridge::ensure_nlcs_layer),
            None => bridge::ensure_layer(ORIGIN_LAYER, Color::from_index(1)),
        }
        bridge::append_entities(label, None, ents, &[])
    })?;
    Ok(crate::lang::tr_format!("Basispunt geplaatst op laag {layer}.", "Base point placed on layer {layer}."))
}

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
    Catalogued { id: "nwb", label: "NWB wegvakken (met straatnaam)", label_en: "NWB road sections (with street names)", group: "Infra", group_en: "Infrastructure", default_on: true, data: Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:wegvakken", label: Some("sttNaam"), aci: 2 } },
    Catalogued { id: "hecto", label: "NWB hectometerpunten op de wegas", label_en: "NWB hectometre points on the road axis", group: "Infra", group_en: "Infrastructure", default_on: false, data: Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:hectopunten", label: Some("hectomtrng"), aci: 2 } },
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
            Self::Map { images, mut destination, mut summary, label } => {
                let suggested = destination.layer.clone();
                destination.reserve()?;
                if destination.layer != suggested {
                    summary = summary.replacen(&format!(" {suggested} ("), &format!(" {} (", destination.layer), 1);
                }
                let entities = emit::images(site, &images, &destination.layer, target()?.unit_factor, 0);
                let other = layers.group.replace(destination.group);
                let refreshed = bridge::credited(&label, destination.credit.take(), || layers.refresh_map_entities(entities, &destination.delivery));
                layers.group = other;
                let refreshed = refreshed?;
                rasters.extend(refreshed.drawn.iter().copied());
                Ok(refreshed.tell(summary))
            }
            Self::Vector { features, feature_type, style } => write_wfs(site, &feature_type, &features, &style),
        }
    }
}

pub(crate) fn prepare_dataset(site: &Site, data: &Dataset, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    match data {
        Dataset::Raster { server } => {
            let srv = servers::find(server).ok_or_else(|| crate::lang::tr_format!("server {server} onbekend", "server {server} unknown"))?;
            if *server == "pdok-luchtfoto" {
                return prepare_aerial_wms(site, &srv, site.metres_to_crs(Photo::Pdok.finest()), progress);
            }
            if srv.kind == ServerKind::Xyz {
                let opt = RasterOptions { resolution: raster::xyz_map_resolution(&Caller::ANONYMOUS, site, &srv)?, format: "image/png".into(), confirmed_large: false };
                let images = raster::import_xyz(&Caller::ANONYMOUS, &crs::Placement::start(), site, &srv, &opt, &bridge::image_dir(), progress)?.images;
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
            let srv = servers::find(server).ok_or_else(|| crate::lang::tr_format!("server {server} onbekend", "server {server} unknown"))?;
            let caps = caps::fetch_wfs(&srv.url)?;
            let ft = caps.selected_type(Some(typename), &srv.default_layer)?;
            let res = wfs_fetch(site, &caps, ft, 20_000, progress)?;
            let style = VectorStyle { aci: *aci, label_field: label.map(str::to_string), text_m: 1.0, clip: true };
            Ok(PreparedDataset::Vector { features: res, feature_type: ft.clone(), style })
        }
    }
}

fn prepare_wms(site: &Site, server: &MapServer, caps: &WmsCaps, layer: &WmsLayer, opt: &RasterOptions, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let result = raster::import_wms(&Caller::ANONYMOUS, &crs::Placement::start(), site, caps, layer, opt, &bridge::image_dir(), progress)?;
    Ok(prepared_wms(site, server, layer, result, false))
}

fn prepared_wms(site: &Site, server: &MapServer, layer: &WmsLayer, result: WmsImport, aerial: bool) -> PreparedDataset {
    let destination = wms_destination(server, layer, result.missing.is_empty());
    let label = format!("GIS WMS {}", layer.title);
    let summary = map_summary(site, aerial, &result.image, &wms_summary(server, &destination.layer, &result));
    PreparedDataset::Map { images: vec![result.image], destination, label, summary }
}

pub(crate) fn place_datasets(site: &Site, label: &str, origin_scale: Option<f64>, datasets: Vec<PreparedDataset>) -> Result<Vec<String>, String> {
    if origin_scale.is_none() && datasets.is_empty() {
        return Ok(Vec::new());
    }
    let messages = bridge::with_import_layers(label, None, |layers| {
        let mut messages = Vec::new();
        let mut rasters = Vec::new();
        for dataset in datasets {
            messages.push(dataset.write(site, layers, &mut rasters)?);
        }
        if let Some(scale) = origin_scale {
            messages.push(geo_origin(site, scale)?);
        }
        bridge::image_to_back(&rasters, layers)?;
        Ok(messages)
    })?;
    bridge::zoom_extents();
    Ok(messages)
}

pub fn run_dataset(site: &Site, data: &Dataset, progress: &dyn Fn(String)) -> Result<String, String> {
    target()?;
    let dataset = prepare_dataset(site, data, progress)?;
    let label = match &dataset {
        PreparedDataset::Map { label, .. } => label.clone(),
        PreparedDataset::Vector { feature_type, .. } => format!("GIS WFS {}", feature_type.title),
    };
    Ok(place_datasets(site, &label, None, vec![dataset])?.join(" "))
}

pub fn run_server(site: &Site, id: &str, layer: Option<&str>, res: Option<f64>, progress: &dyn Fn(String)) -> Result<String, String> {
    let srv = servers::find(id).ok_or_else(|| crate::lang::tr_format!("server {id} onbekend (zie de serverlijst in het werkvenster)", "server {id} unknown (see the server list in the panel)"))?;
    let given = res.map(|r| site.metres_to_crs(r).max(site.width.max(site.height) / 4096.0));
    match srv.kind {
        ServerKind::Xyz => {
            let resolution = match given {
                Some(r) => r,
                None => raster::xyz_map_resolution(&Caller::ANONYMOUS, site, &srv)?,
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

pub(crate) fn prepare_aerial(site: &Site, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let in_nl = site.lon > 3.2 && site.lon < 7.3 && site.lat > 50.7 && site.lat < 53.7;
    if in_nl {
        return prepare_dataset(site, &Dataset::Raster { server: "pdok-luchtfoto" }, progress);
    }
    let srv = servers::find("eox-s2-wms").ok_or(crate::lang::tr("server eox-s2-wms onbekend", "server eox-s2-wms unknown"))?;
    let resolution = (site.width.max(site.height) / 2048.0).max(site.metres_to_crs(5.0));
    prepare_aerial_wms(site, &srv, resolution, progress)
}

fn prepare_aerial_wms(site: &Site, srv: &MapServer, finest: f64, progress: &dyn Fn(String)) -> Result<PreparedDataset, String> {
    let caps = caps::fetch_wms(&srv.url)?;
    let layer = caps.resolve_layer(None, &srv.default_layer)?;
    let result = raster::import_aerial_wms(&crs::Placement::start(), site, &caps, &layer, finest, &bridge::image_dir(), progress)?;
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
                Q::RemoveEntities { handles } => A::Bools(handles.into_iter().map(|h| doc.remove_entity(h).is_some()).collect()),
                Q::GetEntitiesBatch { handles } => A::GetEntitiesBatchResult(Ok(handles.iter().map(|h| doc.get_entity(*h).cloned()).collect())),
                Q::PushUndo { .. } | Q::BeginUndoGroup { .. } | Q::EndUndoGroup | Q::SetDirty | Q::BumpGeometry => A::Ok,
                Q::RunCommand { .. } => A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() })),
                Q::ReadXRecord { .. } => A::XRecordEntries(Ok(Vec::new())),
                Q::ListXRecords { .. } => A::XRecordNames(Ok(Vec::new())),
                Q::UpdateXRecord { .. } => A::XRecordUpdateResult(Ok(Handle::new(1002))),
                Q::OpenDocumentViewV4 { .. } => A::Error("no shared view in the test host".into()),
                Q::CloseDocumentViewV4 { .. } => A::Ok,
                Q::DocumentSnapshot => A::Document(Box::new(doc.clone().into())),
                Q::TableOperation { operation: ocs_plugin_api::host::TableOperation::LayerRename { from, .. } } => {
                    A::TableResult(Err(if doc.layers.contains(&from) { "the new layer name is the same as the current one".into() } else { format!("layer {from:?} does not exist") }))
                }
                Q::PushInfo(_) => A::Ok,
                Q::GetSystemVariable { .. } => A::SystemVariable(None),
                other => panic!("unexpected host request: {other:?}"),
            })
        }
    }

    fn import_point(layer: &str) -> Result<usize, String> {
        let site = Site::default();
        let feature = Feature { points: vec![[site.lon, site.lat]], ..Default::default() };
        let style = VectorStyle { aci: 7, label_field: None, text_m: 1.0, clip: false };
        place_features(&crs::Placement::default(), &site, &[feature], "EPSG:4326", layer, "WFS", "WFS", &style, false, Delivery::default()).map(|placed| placed.refreshed.in_drawing())
    }

    #[test]
    fn a_prepared_map_fills_its_own_layer_group() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        crate::settings::with_test_file(|| {
            let host = Arc::new(Host::new(CadDocument::new(), false));
            let target = Target { sender: host.clone(), tab_id: 143_101, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let image = raster::PlacedImage { path: "luchtfoto.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10], blank: false };
                let map = PreparedDataset::Map {
                    images: vec![image],
                    destination: MapDestination { layer: "GIS-WMS-LUCHTFOTO".into(), former: None, group: "Luchtfoto".into(), owner: None, credit: None, delivery: Delivery::default() },
                    label: "GIS WMS Luchtfoto".into(),
                    summary: String::new(),
                };
                bridge::with_import_layers("PDOK", None, |layers| map.write(&Site::default(), layers, &mut Vec::new())).unwrap();
            });
            assert_eq!(host.groups.lock().unwrap().clone(), [("Luchtfoto".to_string(), vec!["GIS-WMS-LUCHTFOTO".to_string()])]);
        });
    }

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
                let result = wfs::WfsResult { features: vec![feature], data_crs: "EPSG:4326".into(), truncated: false, gaps: Vec::new(), address: String::new(), credit: None, placement: Default::default() };
                write_wfs(&site, &ft, &result, &VectorStyle { aci: 7, label_field: None, text_m: 1.0, clip: false }).unwrap();
            });
            let groups = host.groups.lock().unwrap().clone();
            assert_eq!(groups, [("BGT".to_string(), vec!["B-XX-WE-RIJBAAN-G".to_string()]), ("WFS-bgt".to_string(), vec!["GIS-BGT".to_string()])]);
        });
    }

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
                let image = raster::PlacedImage { path: "luchtfoto.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10], blank: false };
                let map = prepared_wms(&Site::default(), &server, &layer, WmsImport { image, parts: 1, missing: vec![] }, false);
                let summary = bridge::with_import_layers("PDOK", None, |layers| map.write(&Site::default(), layers, &mut Vec::new())).unwrap();
                assert!(summary.contains("GIS-WMS-LUCHTFOTO 2025 "), "{summary}");
            });
            let doc = host.doc.lock().unwrap();
            assert!(!doc.layers.contains("GIS-WMS-LUCHTFOTO_2025"));
            assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WMS-LUCHTFOTO 2025").count(), 1);
        });
    }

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
                let image = raster::PlacedImage { path: "dtm.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10], blank: false };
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
            image: raster::PlacedImage { path: "photo.png".into(), bbox: [0.0, 0.0, 160.0, 120.0], px: [2000, 1500], blank: false },
            parts: 3,
            missing: vec![2],
        };
        let prepared = bridge::with_workbench_document(None, None, || prepared_wms(&Site::default(), &server, &layer, result, true));
        let PreparedDataset::Map { images, summary, destination, .. } = prepared else {
            panic!("an aerial import must prepare a map");
        };
        assert_eq!(destination.group, format!("WMS-{}", server.name));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].px, [2000, 1500]);
        assert!(summary.contains("0.080 m/px."));
        assert!(summary.contains("2/3"));
        assert!(summary.ends_with(crate::lang::tr(
            "ook niet bij de tweede poging: 2.",
            "not at the second try either: 2.",
        )));
    }

    #[test]
    fn a_geographic_project_reports_ground_metres_per_axis() {
        let site = Site { crs: "EPSG:4326".into(), ..Site::default() };
        let image = raster::PlacedImage { path: "map.png".into(), bbox: [4.659612, 51.813158, 4.661612, 51.815158], px: [745, 745], blank: false };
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
                geo_origin(&site, 500.0).unwrap();
                {
                    let mut doc = drawing.0.lock().unwrap();
                    assert_eq!(doc.model_space_entities().count(), 4);
                    let layer = doc.layers.get_mut("B-XX-AL-COORDINAATPUNT-G").unwrap();
                    assert!(!layer.is_locked(), "a new origin marker must be editable");
                    layer.flags.locked = true;
                }
                geo_origin(&site, 500.0).unwrap();
                let doc = drawing.0.lock().unwrap();
                assert_eq!(doc.model_space_entities().count(), 8);
                assert!(doc.layers.get("B-XX-AL-COORDINAATPUNT-G").unwrap().is_locked());
            });
        });
    }

    #[test]
    fn the_check_leaves_out_a_picture_with_its_own_caption_and_no_other_text() {
        use crate::bridge::replacement_test_host::Drawing as Host;
        use crate::nlcs_check::{check, Options, Rule};
        use ocs_plugin_api::host::codec::tables::Layer;
        crate::settings::with_test_file(|| {
            let layer = "TEKENING";
            let mut doc = CadDocument::new();
            doc.layers.add(Layer::new(layer)).unwrap();
            let host = Arc::new(Host::new(doc, false));
            let checked = || {
                let doc = host.doc.lock().unwrap().clone();
                check(&doc, &Options::default())
            };
            let target = Target { sender: host.clone(), tab_id: 143_105, unit_factor: 1.0, doc_path: None, writes: Default::default() };
            bridge::with_command_context(target, None, None, || {
                let image = raster::PlacedImage { path: "photo.png".into(), bbox: [0.0, 0.0, 10.0, 10.0], px: [10, 10], blank: false };
                let mut entities = emit::images(&Site::default(), &[image], layer, 1.0, 0);
                entities.push(emit::text([0.0, -2.0], "attribution", 1.0, 0.0, layer, None));
                bridge::with_import_layers("GIS photo", Some("FORM-photo"), |layers| layers.refresh_map_entities(entities, &Delivery::default())).unwrap();
                let placed = checked();
                assert_eq!((placed.entities, placed.pictures.as_slice(), placed.findings.len()), (0, &[layer.to_string()][..], 0), "{:?}", placed.findings);
                let own = emit::text([5.0, 5.0], "own note", 1.25, 0.0, layer, None);
                let own = host.doc.lock().unwrap().add_entity(own).unwrap();
                let noted = checked();
                assert_eq!((noted.entities, noted.conform_entities), (1, 0));
                assert!(noted.findings.iter().any(|f| f.rule == Rule::LayerName && f.layer == layer && f.handles == [own]), "{:?}", noted.findings);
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
    use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender, XDataValue};
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Drawing {
        entities: Mutex<Vec<EntityType>>,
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
                PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
                _ => PluginResponse::Ok,
            })
        }
    }

    #[test]
    fn wfs_bag_pand_carries_source_attributes() {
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
        let result = wfs::WfsResult { features: vector::parse_geojson(&response), data_crs: site.crs.clone(), truncated: false, gaps: Vec::new(), address: String::new(), credit: None, placement: Default::default() };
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
        let result = wfs::WfsResult { features: vector::parse_geojson(&response), data_crs: site.crs.clone(), truncated: false, gaps: Vec::new(), address: String::new(), credit: None, placement: Default::default() };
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
    }
}
