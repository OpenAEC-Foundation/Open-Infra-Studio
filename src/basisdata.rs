//! Dutch base data drawn conform NLCS: BGT (PDOK), the cadastral map
//! (Kadaster BRK) and KLIC deliveries. Every object lands on its NLCS layer
//! (`STATUS-DISCIPLINE-HOOFDGROEP-OBJECT-ELEMENT`) and carries its source
//! attributes as object data (XDATA "OPENINFRA").

use std::collections::BTreeMap;
use std::path::Path;

use ocs_plugin_api::host::codec::EntityType;
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::bridge::{self, Target};
use crate::emit;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature};
use crate::gis::{bgt, klic, ogcapi};
use crate::nlcs::{self, Element, LayerSpec, Status};

/// How NLCS objects are drawn.
#[derive(Clone, Debug)]
pub struct NlcsOptions {
    pub status: Status,
    pub discipline: String,
    /// Plot scale denominator (500 for 1:500): linetype scale and text sizes.
    pub scale: f64,
    /// Attach the source attributes as XDATA.
    pub object_data: bool,
    /// Texts: street names and house numbers, parcel numbers, cable labels.
    pub labels: bool,
    pub clip: bool,
}

impl Default for NlcsOptions {
    fn default() -> Self {
        Self { status: Status::B, discipline: "XX".into(), scale: 500.0, object_data: true, labels: true, clip: true }
    }
}

impl NlcsOptions {
    /// Paper millimetres → drawing units.
    fn paper(&self, mm: f64, unit_factor: f64) -> f64 {
        mm * self.scale / 1000.0 * unit_factor
    }
}

fn target() -> Result<Target, String> {
    bridge::target().ok_or_else(|| "geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad".into())
}

/// Collects entities per layer and writes them as one undo step.
pub(crate) struct Batch {
    entities: Vec<EntityType>,
    layers: BTreeMap<String, LayerSpec>,
}

impl Batch {
    pub(crate) fn new() -> Self {
        Self { entities: Vec::new(), layers: BTreeMap::new() }
    }

    pub(crate) fn push(&mut self, spec: &LayerSpec, ents: Vec<EntityType>) {
        if ents.is_empty() {
            return;
        }
        self.layers.entry(spec.name.clone()).or_insert_with(|| spec.clone());
        self.entities.extend(ents);
    }

    /// Write as one import; its layers go into layer group `group`.
    pub(crate) fn write(self, label: &str, group: &str) -> Result<(usize, usize), String> {
        if self.entities.is_empty() {
            return Ok((0, 0));
        }
        self.write_with(label, group, |_| Ok(()))
    }

    pub(crate) fn write_with(self, label: &str, group: &str, finish: impl FnOnce(&mut bridge::ImportLayers) -> Result<(), String>) -> Result<(usize, usize), String> {
        bridge::with_import_layers(label, Some(group), |layers| {
            for spec in self.layers.values() {
                bridge::ensure_nlcs_layer(spec);
            }
            let handles = layers.write_entities(self.entities)?;
            finish(layers)?;
            Ok((handles.len(), self.layers.len()))
        })
    }
}

fn record<'a>(on: bool, pairs: impl IntoIterator<Item = (&'a str, String)>) -> Option<ExtendedDataRecord> {
    on.then(|| bridge::object_data(pairs))
}

/// The provenance a KLIC extra-detailinfo area carries without its feature
/// attributes: what `nlcs::is_klic_detail` reads. Other kinds carry none.
fn klic_detail_tag(kind: &str) -> Option<ExtendedDataRecord> {
    (kind == "extra_detailinfo").then(|| bridge::object_data([("bron", "KLIC".to_string()), ("soort", kind.to_string())]))
}

// ── BGT ─────────────────────────────────────────────────────────────────────

/// Attributes not worth carrying into the drawing. `creation_date` (the
/// objectBeginTijd) stays: a BGT mutation of the object needs it.
fn bgt_skip(key: &str) -> bool {
    key.ends_with("_codespace")
        || key.ends_with("_leeg")
        || matches!(key, "version" | "lv_publicatiedatum" | "tijdstip_registratie" | "eind_registratie" | "termination_date" | "in_onderzoek")
}

fn prop_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Fetch the BGT collections and draw them.
pub fn bgt(site: &Site, collections: &[&str], opt: &NlcsOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let data = bgt::fetch(site, collections, progress)?;
    progress("BGT tekenen…".into());
    bgt_place(site, &data, opt)
}

pub fn bgt_place(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Result<String, String> {
    bgt_place_with(site, data, opt, |_, _| Ok(()))
}

pub(crate) fn bgt_place_with(
    site: &Site,
    data: &[(String, Vec<Feature>)],
    opt: &NlcsOptions,
    finish: impl FnOnce(&mut bridge::ImportLayers, &std::collections::HashSet<&str>) -> Result<(), String>,
) -> Result<String, String> {
    let t = target()?;
    let f = t.unit_factor;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let ltscale = opt.scale / 1000.0 * f;
    let mut batch = Batch::new();
    let mut prepared = std::collections::HashSet::new();
    let mut unmapped = 0usize;
    for (collection, features) in data {
        for feat in features {
            let before = batch.entities.len();
            let mut pairs: Vec<(&str, String)> = vec![("bron", "BGT".into()), ("objecttype", collection.clone())];
            for (k, v) in &feat.props {
                if !bgt_skip(k) {
                    if let Some(s) = prop_string(v) {
                        pairs.push((k.as_str(), s));
                    }
                }
            }
            if bgt::is_label(collection) {
                if !opt.labels {
                    continue;
                }
                let (Some(obj), Some((text, angle))) = (nlcs::bgt_label_object(collection), bgt::label(collection, feat)) else { continue };
                let spec = nlcs::layer(obj, opt.status, &opt.discipline, Element::T);
                let mm = if collection == "openbareruimtelabel" { 2.5 } else { 1.8 };
                let (_, pts) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
                pairs.push(("nlcs", obj.id.to_string()));
                let d = record(opt.object_data, pairs);
                let ents = pts.iter().map(|p| emit::text(*p, &text, opt.paper(mm, f), emit::readable(angle), &spec.name, d.as_ref())).collect();
                batch.push(&spec, ents);
                continue;
            }
            let id = nlcs::bgt_lookup(collection, &feat.props).map(|(id, _)| id).or_else(|| nlcs::bgt_default(collection));
            let Some(obj) = id.and_then(nlcs::object) else {
                unmapped += 1;
                continue;
            };
            pairs.push(("nlcs", obj.id.to_string()));
            let d = record(opt.object_data, pairs);
            let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
            if !lines.is_empty() {
                let spec = nlcs::layer(obj, opt.status, &opt.discipline, Element::G);
                batch.push(&spec, emit::polylines(&lines, &spec.name, ltscale, d.as_ref()));
            }
            if !points.is_empty() {
                let spec = nlcs::layer(obj, opt.status, &opt.discipline, Element::S);
                batch.push(&spec, emit::markers(&points, &spec.name, opt.paper(0.5, f), d.as_ref()));
            }
            if batch.entities.len() > before {
                if let Some(id) = feat.props.get("lokaal_id").and_then(|v| v.as_str()) {
                    prepared.insert(id);
                }
            }
        }
    }
    let total: usize = data.iter().map(|(_, v)| v.len()).sum();
    let (n, layers) = if batch.entities.is_empty() {
        (0, 0)
    } else {
        batch.write_with("BGT (NLCS)", "BGT", |layers| finish(layers, &prepared))?
    };
    bridge::note_source("BGT (PDOK, CC0)");
    let mut msg = format!("BGT: {total} objecten → {n} elementen op {layers} NLCS-lagen.");
    if unmapped > 0 {
        msg.push_str(&format!(" {unmapped} zonder NLCS-object overgeslagen."));
    }
    Ok(msg)
}

// ── Kadastrale kaart ────────────────────────────────────────────────────────

pub const BRK_API: &str = "https://api.pdok.nl/kadaster/brk-kadastrale-kaart/ogc/v1";

pub struct Cadastre {
    pub boundaries: Vec<Feature>,
    pub parcels: Vec<Feature>,
}

pub fn cadastre_fetch(site: &Site, numbers: bool, progress: &dyn Fn(String)) -> Result<Cadastre, String> {
    let b = rd_bbox(site)?;
    let (boundaries, _) = ogcapi::fetch_items(BRK_API, "kadastralegrens", b, 28992, None, 50_000, progress)?;
    let parcels = if numbers { ogcapi::fetch_items(BRK_API, "perceel", b, 28992, None, 50_000, progress)?.0 } else { Vec::new() };
    Ok(Cadastre { boundaries, parcels })
}

pub fn rd_bbox(site: &Site) -> Result<[f64; 4], String> {
    if site.crs == "EPSG:28992" {
        Ok(site.bbox())
    } else {
        crate::gis::site::envelope(site.bbox(), &crate::gis::crs::Transformer::new(&site.crs, "EPSG:28992")?)
    }
}

pub fn cadastre(site: &Site, opt: &NlcsOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let data = cadastre_fetch(site, opt.labels, progress)?;
    cadastre_place(site, &data, opt)
}

pub fn cadastre_place(site: &Site, data: &Cadastre, opt: &NlcsOptions) -> Result<String, String> {
    let t = target()?;
    let f = t.unit_factor;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let obj = nlcs::object_by_name("KG", "GRENS_PERCEEL").ok_or("NLCS-object KG GRENS_PERCEEL ontbreekt")?;
    let line_spec = nlcs::layer(obj, opt.status, &opt.discipline, Element::G);
    let text_spec = nlcs::layer(obj, opt.status, &opt.discipline, Element::T);
    let ltscale = opt.scale / 1000.0 * f;
    let mut batch = Batch::new();
    for g in &data.boundaries {
        let (lines, _) = vector::feature_to_drawing(site, g, &*to_site, f, opt.clip);
        let get = |k: &str| g.props.get(k).and_then(prop_string).unwrap_or_default();
        let d = data_pairs(opt.object_data, &[("bron", "BRK".into()), ("objecttype", "kadastralegrens".into()), ("lokaal_id", get("identificatie_lokaal_id")), ("kwaliteit", get("classificatie_kwaliteit_waarde")), ("perceel_links", get("perceel_links_identificatie_lokaal_id")), ("perceel_rechts", get("perceel_rechts_identificatie_lokaal_id"))]);
        batch.push(&line_spec, emit::polylines(&lines, &line_spec.name, ltscale, d.as_ref()));
    }
    for p in &data.parcels {
        let get = |k: &str| p.props.get(k).and_then(prop_string).unwrap_or_default();
        let number = get("perceelnummer");
        if number.is_empty() {
            continue;
        }
        let Some(ring) = p.lines.iter().find(|(_, closed)| *closed).map(|(r, _)| r) else { continue };
        let Some(at) = vector::label_point(ring).and_then(|q| to_site(q)).map(|q| site.to_drawing(q, f)) else { continue };
        if opt.clip && !vector::inside(at, site.drawing_rect(f)) {
            continue;
        }
        let rot = p.props.get("perceelnummer_rotatie").and_then(|v| v.as_f64()).unwrap_or(0.0).to_radians();
        let aanduiding = format!("{} {} {}", get("akr_kadastrale_gemeente_code_waarde"), get("sectie"), number);
        let d = data_pairs(opt.object_data, &[("bron", "BRK".into()), ("objecttype", "perceel".into()), ("kadastrale_aanduiding", aanduiding), ("gemeente", get("kadastrale_gemeente_waarde")), ("grootte_m2", get("kadastrale_grootte_waarde")), ("lokaal_id", get("identificatie_lokaal_id"))]);
        batch.push(&text_spec, vec![emit::text(at, &number, opt.paper(1.8, f), emit::readable(rot), &text_spec.name, d.as_ref())]);
    }
    let (n, _) = batch.write("Kadastrale kaart (NLCS)", "Kadaster")?;
    bridge::note_source("BRK kadastrale kaart (Kadaster, CC BY 4.0)");
    Ok(format!("Kadastrale kaart: {} grenzen en {} perceelnummers ({n} elementen) op {}.", data.boundaries.len(), data.parcels.len(), line_spec.name))
}

fn data_pairs(on: bool, pairs: &[(&str, String)]) -> Option<ExtendedDataRecord> {
    record(on, pairs.iter().map(|(k, v)| (*k, v.clone())))
}

// ── KLIC ────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct KlicOptions {
    pub nlcs: NlcsOptions,
    /// IMKL theme colours instead of the NLCS colours.
    pub imkl_colors: bool,
    /// Themes to draw (empty: all).
    pub themes: Vec<String>,
}

impl Default for KlicOptions {
    fn default() -> Self {
        Self { nlcs: NlcsOptions { discipline: "OI".into(), clip: false, ..NlcsOptions::default() }, imkl_colors: false, themes: Vec::new() }
    }
}

/// The KLIC delivery read last (for KLIC in 3D, which runs in the Civiel
/// plugin's own process): kept in the config directory.
pub fn last_klic() -> Option<std::path::PathBuf> {
    let p = std::fs::read_to_string(crate::gis::servers::config_dir().join("laatste-klic.txt")).ok()?;
    let p = std::path::PathBuf::from(p.trim());
    p.exists().then_some(p)
}

pub fn klic(site: &Site, path: &Path, opt: &KlicOptions) -> Result<String, String> {
    let lev = klic::read(path)?;
    let dir = crate::gis::servers::config_dir();
    let _ = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("laatste-klic.txt"), path.to_string_lossy().as_bytes()));
    klic_place(site, &lev, opt)
}

pub fn klic_place(site: &Site, lev: &klic::Levering, opt: &KlicOptions) -> Result<String, String> {
    let t = target()?;
    let f = t.unit_factor;
    let o = &opt.nlcs;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let ltscale = o.scale / 1000.0 * f;
    let mut batch = Batch::new();
    let mut drawn = 0usize;
    let mut placed: Vec<(String, XY)> = Vec::new();
    for feat in &lev.features {
        let thema = klic::thema(feat);
        if !opt.themes.is_empty() && !opt.themes.iter().any(|t| t == thema) {
            continue;
        }
        let kind = klic::kind(feat);
        let obj = if thema == "graafpolygoon" { nlcs::object_by_name("ZZ", "GRENS_WERK") } else { nlcs::klic_object(thema, kind) };
        let Some(obj) = obj else { continue };
        let paint = |mut spec: LayerSpec| {
            if opt.imkl_colors && thema != "graafpolygoon" {
                spec.true_color = Some(nlcs::imkl_rgb(thema));
            }
            spec
        };
        let mut pairs: Vec<(String, String)> = vec![("bron".into(), "KLIC".into()), ("meldnummer".into(), lev.meldnummer.clone())];
        pairs.extend(klic::attributes(feat));
        pairs.push(("nlcs".into(), obj.id.to_string()));
        let d = record(o.object_data, pairs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, o.clip);
        if lines.is_empty() && points.is_empty() {
            continue;
        }
        drawn += 1;
        if !lines.is_empty() {
            let spec = paint(nlcs::layer(obj, o.status, &o.discipline, Element::G));
            batch.push(&spec, emit::polylines(&lines, &spec.name, ltscale, d.as_ref()));
            let casing = matches!(kind, "Mantelbuis" | "Kabelbed");
            if o.labels && !casing && thema != "graafpolygoon" {
                let text = klic::label(feat);
                if let Some((at, angle)) = lines.iter().max_by(|a, b| length(&a.0).total_cmp(&length(&b.0))).and_then(|(l, _)| emit::label_spot(l)) {
                    if !text.is_empty() && length(&lines[0].0) > o.paper(12.0, f) {
                        let spec = paint(nlcs::layer(obj, o.status, &o.discipline, Element::T));
                        let h = o.paper(1.8, f);
                        // Beside the line, not on it; one label for parallel
                        // cables of the same operator.
                        let off = [-angle.sin() * h * 0.9, angle.cos() * h * 0.9];
                        let spot = [at[0] + off[0], at[1] + off[1]];
                        let near = o.paper(20.0, f);
                        let duplicate = placed.iter().any(|(t, p): &(String, XY)| *t == text && (p[0] - spot[0]).hypot(p[1] - spot[1]) < near);
                        if !duplicate {
                            placed.push((text.clone(), spot));
                            let ents = vec![emit::text(spot, &text, h, emit::readable(angle), &spec.name, d.as_ref())];
                            batch.push(&spec, ents);
                        }
                    }
                }
            }
        }
        if !points.is_empty() {
            let spec = paint(nlcs::layer(obj, o.status, &o.discipline, Element::S));
            batch.push(&spec, emit::markers(&points, &spec.name, o.paper(0.6, f), d.as_ref()));
        }
    }
    let (ev, details) = klic_extras(site, lev, opt, &*to_site, &mut batch);
    drawn += ev + details;
    let (n, layers) = batch.write(&format!("KLIC {}", lev.meldnummer), "KLIC")?;
    bridge::note_source(&format!("KLIC-levering {} (Kadaster)", lev.meldnummer));
    let mut extra = String::new();
    if ev > 0 {
        extra.push_str(&format!(" {ev} {}.", crate::lang::tr("gebieden met een eis voorzorgsmaatregel (gearceerd op ZZ-GRENS)", "areas with a precaution requirement (hatched on ZZ-GRENS)")));
    }
    if !lev.extras.attachments.is_empty() {
        extra.push_str(&format!(" {} {}.", lev.extras.attachments.len(), crate::lang::tr("bijlagen: open ze op de pagina BGT · Kadaster · KLIC", "attachments: open them on the BGT · Kadaster · KLIC page")));
    }
    Ok(format!("KLIC {}: {drawn} objecten → {n} elementen op {layers} NLCS-lagen ({} netbeheerders).{extra}", lev.meldnummer, lev.operators.len()))
}

/// The areas with an eis voorzorgsmaatregel (outline and a diagonal hatch on
/// ZZ-GRENS) and the extra detailinfo (outline or marker on ZZ-DETAIL1 with
/// the attachment's name), each with its object data. Returns how many of each.
fn klic_extras(site: &Site, lev: &klic::Levering, opt: &KlicOptions, to_site: &dyn Fn(XY) -> Option<XY>, batch: &mut Batch) -> (usize, usize) {
    use crate::gis::klic_extra::{THEME_DETAIL, THEME_EV};
    let Ok(t) = target() else { return (0, 0) };
    let f = t.unit_factor;
    let o = &opt.nlcs;
    let want = |theme: &str| opt.themes.is_empty() || opt.themes.iter().any(|x| x == theme);
    let (mut ev, mut details) = (0, 0);
    for a in &lev.extras.areas {
        let is_ev = a.kind == "eis_voorzorgsmaatregel";
        if !want(if is_ev { THEME_EV } else { THEME_DETAIL }) {
            continue;
        }
        let Some(obj) = nlcs::object_by_name("ZZ", if is_ev { "GRENS" } else { "DETAIL1" }) else { continue };
        let file = a.file.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p).to_string());
        let mut pairs: Vec<(&str, String)> = vec![("bron", "KLIC".into()), ("meldnummer", lev.meldnummer.clone()), ("soort", a.kind.into())];
        for (k, v) in [(if is_ev { "eis" } else { "type" }, &a.value), ("thema", &a.thema), ("netbeheerder", &a.operator), ("id", &a.id)] {
            if !v.is_empty() {
                pairs.push((k, v.clone()));
            }
        }
        if let Some(p) = &a.file {
            pairs.push(("bijlage", p.clone()));
        }
        // Detail geometry on ZZ-DETAIL1 is told from sheet linework there by
        // its provenance (`nlcs::is_klic_detail`), so it carries that even
        // with the feature attributes off.
        let d = if o.object_data { record(true, pairs) } else { klic_detail_tag(a.kind) };
        let mut feat = Feature { points: a.points.clone(), ..Default::default() };
        for p in &a.polygons {
            feat.push_area(p.iter().cloned());
        }
        feat.lines.extend(a.lines.iter().map(|r| (r.clone(), false)));
        let (lines, points) = vector::feature_to_drawing(site, &feat, to_site, f, o.clip);
        // Areas go to the project area: an operator's detail area can be a
        // whole region of 18 km, which would swamp the drawing.
        // Only closed areas are clipped, and only to a project area that has a size.
        let rect = site.drawing_rect(f);
        let has_area = rect[2] > rect[0] && rect[3] > rect[1];
        let lines: Vec<(Vec<XY>, bool)> = lines
            .into_iter()
            .filter_map(|(r, closed)| {
                if !(closed && has_area) {
                    return Some((r, closed));
                }
                let mut r = crate::civiel::model3d::clip_ring(&r, rect);
                if r.len() > 2 && r.first() != r.last() {
                    r.push(r[0]);
                }
                (r.len() >= 3).then_some((r, closed))
            })
            .collect();
        let points: Vec<XY> = if has_area { points.into_iter().filter(|p| vector::inside(*p, rect)).collect() } else { points };
        if lines.is_empty() && points.is_empty() {
            continue;
        }
        let paint = |mut spec: LayerSpec| {
            if is_ev {
                spec.true_color = Some((220, 40, 40));
            }
            spec
        };
        let outline = paint(nlcs::layer(obj, o.status, &o.discipline, Element::G));
        batch.push(&outline, emit::polylines(&lines, &outline.name, o.scale / 1000.0 * f, d.as_ref()));
        if is_ev && !lines.is_empty() {
            let fill = paint(nlcs::layer(obj, o.status, &o.discipline, Element::A));
            let rings: Vec<Vec<XY>> = lines.iter().map(|(r, _)| r.clone()).collect();
            let mut h = ocs_plugin_api::host::codec::EntityType::Hatch(Box::new(crate::plannen::hatch(&rings, true, f)));
            h.common_mut().layer = fill.name.clone();
            if let Some(d) = &d {
                h.common_mut().extended_data.add_record(d.clone());
            }
            batch.push(&fill, vec![h]);
            ev += 1;
        } else {
            details += 1;
        }
        // The attachment's name at the detail, so it can be found among the attachments.
        if let (false, Some(name)) = (is_ev, &file) {
            let at = points.first().copied().or_else(|| lines.first().map(|(r, _)| [r.iter().map(|p| p[0]).sum::<f64>() / r.len() as f64, r.iter().map(|p| p[1]).sum::<f64>() / r.len() as f64]));
            if let Some(at) = at {
                let spec = nlcs::layer(obj, o.status, &o.discipline, Element::T);
                batch.push(&spec, vec![emit::text(at, &format!("{} {name}", crate::lang::tr("Detail:", "Detail:")), o.paper(1.8, f), 0.0, &spec.name, d.as_ref())]);
            }
            if !points.is_empty() {
                batch.push(&outline, emit::markers(&points, &outline.name, o.paper(1.2, f), d.as_ref()));
            }
        }
    }
    (ev, details)
}

fn length(pts: &[XY]) -> f64 {
    pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

#[cfg(test)]
mod tests {
    use ocs_plugin_api::host::codec::{EntityType, Line, Vector3};

    /// With Feature attributes (XDATA) cleared, a KLIC detail outline still
    /// carries the provenance that keeps it in the quantities and the map
    /// export; a precaution area carries none.
    #[test]
    fn klic_detail_is_tagged_without_feature_attributes() {
        let mut e = EntityType::Line(Line::from_points(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.0, 0.0)));
        e.common_mut().extended_data.add_record(super::klic_detail_tag("extra_detailinfo").expect("tagged"));
        let data = crate::library::infra::host::data(&e);
        assert!(crate::nlcs::is_klic_detail("B-XX-ZZ-DETAIL1-G", &data), "{data:?}");
        assert_eq!(data.len(), 2, "only the provenance: {data:?}");
        assert!(super::klic_detail_tag("eis_voorzorgsmaatregel").is_none());
    }
}
