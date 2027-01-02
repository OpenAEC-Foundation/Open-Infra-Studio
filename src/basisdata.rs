use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use ocs_plugin_api::host::codec::EntityType;
use ocs_plugin_api::host::ExtendedDataRecord;

use crate::bridge::{self, Target};
use crate::discipline;
use crate::emit;
use crate::gis::crs::{self, XY};
use crate::gis::site::Site;
use crate::gis::vector::{self, Feature, Rect};
use crate::gis::{bgt, imkl, klic, ogcapi};
use crate::klic_unrecorded;
use crate::nlcs::{self, Element, LayerSpec, Status};

#[derive(Clone, Debug)]
pub struct NlcsOptions {
    pub status: Status,
    pub discipline: String,
    pub scale: f64,
    pub object_data: bool,
    pub labels: bool,
    pub clip: bool,
}

impl Default for NlcsOptions {
    fn default() -> Self {
        Self { status: Status::B, discipline: discipline::USUAL.into(), scale: 500.0, object_data: true, labels: true, clip: true }
    }
}

pub(crate) const MAP_SCALES: [f64; 7] = [100.0, 200.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0];

impl NlcsOptions {
    pub(crate) fn for_map() -> Self {
        let mut options = Self::default();
        if let Some(scale) = crate::settings::map_scale().filter(|s| MAP_SCALES.contains(s)) {
            options.scale = scale;
        }
        options
    }

    pub(crate) fn following(self, source: &str) -> Result<Self, String> {
        Ok(self.as_in(&discipline::Disciplines::in_the_drawing()?, source))
    }

    pub(crate) fn as_in(self, disciplines: &discipline::Disciplines, source: &str) -> Self {
        Self { discipline: disciplines.of_source(source).into(), ..self }
    }

    pub(crate) fn for_drawing(source: &str) -> Result<Self, String> {
        Ok(Self::for_map().as_drawn(&bridge::own_elements()?.iter().collect::<Vec<_>>(), source, target()?.unit_factor))
    }

    pub(crate) fn as_drawn(mut self, drawn: &[&EntityType], source: &str, unit: f64) -> Self {
        let scale_of = |ours: fn(&EntityType) -> bool| bgt_scale(drawn.iter().copied().filter(|e| ours(e)), unit);
        let of_the_sewers = || if source == discipline::GWSW { scale_of(is_sewer_symbol) } else { None };
        if let Some(scale) = scale_of(active_bgt).or_else(of_the_sewers) {
            self.scale = scale;
        }
        self.as_in(&discipline::Disciplines::of(drawn.iter().copied()), source)
    }

    fn delivery(&self, area: Rect, asked: Vec<String>, position: crs::Position) -> bridge::Delivery {
        bridge::Delivery { asked, labels: self.labels, area: Some(area), clipped: self.clip, ..bridge::Delivery::placed(position) }
    }

    pub(crate) fn paper(&self, mm: f64, unit_factor: f64) -> f64 {
        mm * self.scale / 1000.0 * unit_factor
    }

    pub(crate) fn text_style(&self, mm: f64) -> String {
        format!("NLCS-ISO-M{}-T{:.0}", self.scale, mm * 10.0)
    }
}

fn target() -> Result<Target, String> {
    bridge::target().ok_or_else(|| crate::lang::tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no active drawing — click a button of the GIS tab in Open CAD Studio").into())
}

pub(crate) struct Batch {
    entities: Vec<EntityType>,
    layers: BTreeMap<String, LayerSpec>,
    symbols: BTreeSet<&'static str>,
}

impl Batch {
    pub(crate) fn new() -> Self {
        Self { entities: Vec::new(), layers: BTreeMap::new(), symbols: BTreeSet::new() }
    }

    pub(crate) fn push(&mut self, spec: &LayerSpec, ents: Vec<EntityType>) {
        if ents.is_empty() {
            return;
        }
        self.layers.entry(spec.name.clone()).or_insert_with(|| spec.clone());
        self.entities.extend(ents);
    }

    fn prepare(&self) -> Result<(), String> {
        for spec in self.layers.values() {
            bridge::ensure_nlcs_layer(spec);
        }
        ensure_label_styles(&self.entities)?;
        for symbol in &self.symbols {
            ensure_official_symbol(symbol)?;
        }
        Ok(())
    }

    fn refresh(self, label: &str, group: &str, credit: String, delivery: &bridge::Delivery) -> Result<(bridge::Refreshed, usize), String> {
        if self.entities.is_empty() {
            return Ok((bridge::refresh_import(label, group, self.entities, delivery)?, 0));
        }
        bridge::credited(label, [credit], || bridge::with_import_undo(label, || {
            self.prepare()?;
            let refreshed = bridge::refresh_import(label, group, self.entities, delivery)?;
            Ok((refreshed, self.layers.len()))
        }))
    }

    pub(crate) fn write_with(self, label: &str, group: &str, credit: String, asked: Vec<String>, position: crs::Position, finish: impl FnOnce(&mut bridge::ImportLayers) -> Result<(), String>) -> Result<(bridge::Refreshed, usize), String> {
        bridge::credited(label, [credit], || bridge::with_import_layers(label, Some(group), |layers| {
            self.prepare()?;
            layers.asks(&asked);
            let written = layers.write_entities(self.entities, position)?;
            finish(layers)?;
            Ok((written, self.layers.len()))
        }))
    }
}

fn record<'a>(on: bool, pairs: impl IntoIterator<Item = (&'a str, String)>) -> Option<ExtendedDataRecord> {
    on.then(|| bridge::object_data(pairs))
}

fn in_parts(text: &str) -> Vec<String> {
    const LONGEST: usize = 230;
    let mut parts: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match parts.last_mut() {
            Some(part) if part.len() + word.len() < LONGEST => {
                part.push(' ');
                part.push_str(word);
            }
            _ => {
                let mut rest = word;
                while rest.len() > LONGEST {
                    let (piece, after) = rest.split_at(rest.floor_char_boundary(LONGEST));
                    parts.push(piece.to_string());
                    rest = after;
                }
                parts.push(rest.to_string());
            }
        }
    }
    parts
}

fn klic_detail_tag(kind: &str) -> Option<ExtendedDataRecord> {
    (kind == "extra_detailinfo").then(|| bridge::object_data([("bron", "KLIC".to_string()), ("soort", kind.to_string())]))
}

fn without_object_data(entity: &mut EntityType) {
    let tag = crate::object_data::value(entity, "soort").and_then(klic_detail_tag);
    let data = &mut entity.common_mut().extended_data;
    match tag {
        Some(tag) => data.upsert_record(tag),
        None => {
            data.remove_record(bridge::XDATA_APP);
        }
    }
}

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

pub fn bgt(site: &Site, collections: &[&str], opt: &NlcsOptions, progress: &dyn Fn(String)) -> Result<String, String> {
    let data = bgt::fetch(site, collections, progress)?;
    progress(crate::lang::tr("BGT tekenen…", "Drawing the BGT…").into());
    bgt_place(site, &data, opt)
}

pub(crate) fn bgt_from_window(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Result<String, String> {
    let f = target()?.unit_factor;
    let area = site.drawing_rect(f);
    let omitted = bridge::elements_from(BGT_GROUP, |e| {
        matches!(e, EntityType::Insert(_) | EntityType::Circle(_)) && active_bgt(e)
            && (!bridge::reaches(e, area) || crate::object_data::value(e, "objecttype").is_some_and(|kind| !data.iter().any(|(collection, _)| collection == kind)))
    })?;
    let mut result = bgt_place(site, data, opt)?;
    if let Some(old) = omitted.iter().filter_map(|e| bgt_scale_index(e, f)).map(|i| MAP_SCALES[i]).find(|s| *s != opt.scale) {
        result.push_str(&crate::lang::tr_format!(
            " BGT-punten buiten deze import blijven op schaal 1:{old} totdat u in GIS_BGT ook hun gebied en groepen kiest en opnieuw importeert.",
            " BGT points outside this import stay at 1:{old} until you include their area and groups in GIS_BGT and import again."
        ));
    }
    Ok(result)
}

pub fn bgt_place(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Result<String, String> {
    let drawn = bgt_draw(site, data, opt, &HashMap::new())?;
    let delivery = opt.delivery(site.drawing_rect(target()?.unit_factor), bgt_asked(data, opt), crs::position("EPSG:28992", &site.crs));
    let (refreshed, layers) = drawn.batch.refresh(BGT_LABEL, BGT_GROUP, BGT_CREDIT.into(), &delivery)?;
    Ok(refreshed.tell(bgt_summary(data, refreshed.in_drawing(), layers, drawn.unmapped, opt.scale)))
}

fn bgt_asked(data: &[(String, Vec<Feature>)], opt: &NlcsOptions) -> Vec<String> {
    data.iter().map(|(collection, _)| collection.clone()).filter(|collection| opt.labels || !bgt::is_label(collection)).collect()
}

const BGT_LABEL: &str = "BGT (NLCS)";
pub(crate) const BGT_GROUP: &str = "BGT";
const BGT_CREDIT: &str = "BGT (PDOK, CC0)";

fn bgt_summary(data: &[(String, Vec<Feature>)], elements: usize, layers: usize, unmapped: usize, scale: f64) -> String {
    let total: usize = data.iter().map(|(_, v)| v.len()).sum();
    let mut msg = crate::lang::tr_format!("BGT: {total} objecten → {elements} elementen op {layers} NLCS-lagen, schaal 1:{scale}.", "BGT: {total} objects → {elements} entities on {layers} NLCS layers at 1:{scale}.");
    if unmapped > 0 {
        msg.push_str(&crate::lang::tr_format!(" {unmapped} zonder NLCS-object overgeslagen.", " {unmapped} without an NLCS object skipped."));
    }
    msg
}

pub(crate) type BgtKey = (String, String);

struct BgtDrawn {
    batch: Batch,
    prepared: std::collections::HashSet<BgtKey>,
    unmapped: usize,
}

pub(crate) struct Before {
    pub(crate) area: Rect,
    pub(crate) status: Status,
}

pub(crate) fn bgt_place_with(
    site: &Site,
    data: &[(String, Vec<Feature>)],
    opt: &NlcsOptions,
    before: &HashMap<BgtKey, Before>,
    finish: impl FnOnce(&mut bridge::ImportLayers, &std::collections::HashSet<BgtKey>) -> Result<(), String>,
) -> Result<String, String> {
    let BgtDrawn { batch, prepared, unmapped } = bgt_draw(site, data, opt, before)?;
    let (written, layers) = if batch.entities.is_empty() {
        (bridge::Refreshed::default(), 0)
    } else {
        batch.write_with(BGT_LABEL, BGT_GROUP, BGT_CREDIT.into(), bgt_asked(data, opt), crs::position("EPSG:28992", &site.crs), |layers| finish(layers, &prepared))?
    };
    Ok(written.tell(bgt_summary(data, written.in_drawing(), layers, unmapped, opt.scale)))
}

pub(crate) fn ensure_label_styles(entities: &[EntityType]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for entity in entities {
        let EntityType::Text(t) = entity else { continue };
        if t.style.starts_with("NLCS-ISO-M") && seen.insert(&t.style) {
            ensure_text_style(&t.style, t.height)?;
        }
    }
    Ok(())
}

fn ensure_text_style(name: &str, height: f64) -> Result<(), String> {
    use ocs_plugin_api::host::{TableOperation, TextStyleConfig};
    let config = TextStyleConfig {
        name: name.into(),
        height: Some(height),
        font_file: Some("NLCS-ISO.ttf".into()),
        true_type_font: Some("NLCS-ISO".into()),
        ..Default::default()
    };
    match bridge::change_table(TableOperation::TextStyleCreate { config }) {
        Ok(_) => Ok(()),
        Err(e) if e.contains("already exists") => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) const POINT_WITHOUT_SYMBOL: &str = "OI_SYMBOOL_KRUIS";

pub(crate) fn bgt_symbol(id: Option<u32>, opt: &NlcsOptions, f: f64) -> (&'static str, f64) {
    placed_symbol(id.and_then(nlcs::bgt_block), opt, f)
}

pub(crate) fn placed_symbol(block: Option<&'static str>, opt: &NlcsOptions, f: f64) -> (&'static str, f64) {
    let name = block.unwrap_or(POINT_WITHOUT_SYMBOL);
    let scale = if paper_symbol(name) { opt.paper(1.0, f) } else { f };
    (name, scale)
}

fn paper_symbol(name: &str) -> bool {
    name.ends_with("-SO") || name == POINT_WITHOUT_SYMBOL
}

pub(crate) fn active_bgt(e: &EntityType) -> bool {
    crate::object_data::value(e, "bron") == Some(BGT_GROUP) && !crate::bijwerken::is_retired(e)
}

pub(crate) fn is_bgt_cross(e: &EntityType) -> bool {
    matches!(e, EntityType::Insert(i) if i.block_name == POINT_WITHOUT_SYMBOL) && active_bgt(e)
}

fn is_sewer_symbol(e: &EntityType) -> bool {
    matches!(e, EntityType::Insert(_)) && discipline::source_of(e) == Some(discipline::GWSW)
}

fn bgt_scale_index(e: &EntityType, f: f64) -> Option<usize> {
    let scale = match e {
        EntityType::Text(t) => {
            let style = t.style.strip_prefix("NLCS-ISO-M").and_then(|s| s.split_once("-T")).and_then(|(scale, _)| scale.parse::<f64>().ok());
            let mm = if crate::object_data::value(e, "objecttype") == Some(STREET_NAMES) { NEW_TEXT_MM } else { EXISTING_TEXT_MM };
            style.unwrap_or(t.height * 1000.0 / (mm * f))
        }
        EntityType::Insert(i) if paper_symbol(&i.block_name) => i.x_scale() * 1000.0 / f,
        EntityType::Circle(c) => c.radius * 1000.0 / (LEGACY_MARKER_MM * f),
        EntityType::LwPolyline(l) => l.common.linetype_scale * 1000.0 / f,
        _ => return None,
    };
    MAP_SCALES.iter().position(|s| (s - scale).abs() < 0.01)
}

pub(crate) fn bgt_scale<'a>(entities: impl Iterator<Item = &'a EntityType>, f: f64) -> Option<f64> {
    let mut counts = [0usize; MAP_SCALES.len()];
    for index in entities.filter_map(|e| bgt_scale_index(e, f)) {
        counts[index] += 1;
    }
    MAP_SCALES.into_iter().zip(counts).filter(|(_, n)| *n > 0).max_by_key(|(_, n)| *n).map(|(scale, _)| scale)
}

pub(crate) fn is_imported_symbol(name: &str) -> bool {
    name == POINT_WITHOUT_SYMBOL || nlcs::is_official_symbol(name)
}

pub(crate) fn known_symbol(name: &str) -> bool {
    nlcs::is_official_symbol(name) || crate::civiel::landmeten::survey_block_shape(name).is_some()
}

pub(crate) fn symbol_geometry(name: &str) -> Result<Vec<EntityType>, String> {
    use ocs_plugin_api::host::codec::DxfReader;
    use std::io::{Cursor, Read};

    let mut archive = zip::ZipArchive::new(Cursor::new(include_bytes!("../assets/nlcs/symbols.zip"))).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    archive.by_name(&format!("{name}.dxf")).map_err(|e| format!("{name}: {e}"))?.read_to_end(&mut data).map_err(|e| e.to_string())?;
    let doc = DxfReader::from_reader(Cursor::new(data)).and_then(DxfReader::read).map_err(|e| format!("{name}: {e}"))?;
    Ok(doc.model_space_entities().cloned().collect())
}

pub(crate) fn ensure_official_symbol(name: &str) -> Result<(), String> {
    use ocs_plugin_api::host::codec::{Color, LineWeight};

    if name == POINT_WITHOUT_SYMBOL {
        return crate::civiel::landmeten::ensure_symbol("kruis").map(|_| ());
    }
    if bridge::block_exists(name) {
        return Ok(());
    }
    let mut geometry = symbol_geometry(name)?;
    if geometry.iter().any(|e| matches!(e, EntityType::Text(_) | EntityType::AttributeDefinition(_))) {
        ensure_text_style("NLCS-ISO", 0.0)?;
    }
    for e in &mut geometry {
        if let EntityType::AttributeDefinition(definition) = e {
            definition.default_value.clear();
        }
        let c = e.common_mut();
        *c = Default::default();
        c.layer = "0".into();
        c.color = Color::ByBlock;
        c.line_weight = LineWeight::ByBlock;
    }
    bridge::create_symbol(name, format!("NLCS 5.0.2 — {name}"), geometry)
}

pub(crate) const STREET_NAMES: &str = "openbareruimtelabel";
pub(crate) const LEGACY_MARKER_MM: f64 = 0.5;
const EXISTING_TEXT_MM: f64 = 1.8;
const NEW_TEXT_MM: f64 = 2.5;
const WIDTH_OF_A_LETTER: f64 = 0.6;

pub(crate) fn text_mm(status: Status) -> f64 {
    if status == Status::N { NEW_TEXT_MM } else { EXISTING_TEXT_MM }
}

pub(crate) struct StreetNames {
    width_of_a_letter: f64,
    standing: HashMap<String, Vec<[f64; 2]>>,
}

impl StreetNames {
    pub(crate) fn none_yet(opt: &NlcsOptions, unit_factor: f64) -> Self {
        Self { width_of_a_letter: opt.paper(NEW_TEXT_MM, unit_factor) * WIDTH_OF_A_LETTER, standing: HashMap::new() }
    }

    pub(crate) fn stands(&mut self, name: &str, at: [f64; 2]) {
        self.standing.entry(name.to_owned()).or_default().push(at);
    }

    pub(crate) fn finds_room(&mut self, name: &str, at: [f64; 2]) -> bool {
        let length = self.width_of_a_letter * name.chars().count() as f64;
        let leaves_a_name_between = |other: &[f64; 2]| (at[0] - other[0]).hypot(at[1] - other[1]) > 2.0 * length;
        let room = self.standing.get(name).is_none_or(|same| same.iter().all(leaves_a_name_between));
        if room {
            self.stands(name, at);
        }
        room
    }
}

fn bgt_draw(site: &Site, data: &[(String, Vec<Feature>)], opt: &NlcsOptions, before: &HashMap<BgtKey, Before>) -> Result<BgtDrawn, String> {
    let t = target()?;
    let f = t.unit_factor;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let ltscale = opt.scale / 1000.0 * f;
    let mut batch = Batch::new();
    let own_area = site.drawing_rect(f);
    let mut prepared = std::collections::HashSet::new();
    let mut unmapped = 0usize;
    let mut names = StreetNames::none_yet(opt, f);
    for (collection, features) in data {
        for feat in features {
            let drawn = batch.entities.len();
            let key = feat.props.get("lokaal_id").and_then(|v| v.as_str()).map(|id| (collection.clone(), id.to_owned()));
            let before = key.as_ref().and_then(|key| before.get(key));
            let area = opt.clip.then(|| before.map_or(own_area, |before| before.area));
            let status = before.map_or(opt.status, |before| before.status);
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
                let street = collection == STREET_NAMES;
                let mm = if street { NEW_TEXT_MM } else { text_mm(status) };
                let spec = nlcs::text_layer(obj, status, &opt.discipline, mm);
                let style = opt.text_style(mm);
                let height = opt.paper(mm, f);
                let (_, pts) = vector::feature_within(site, feat, &*to_site, f, area);
                pairs.push(("nlcs", obj.id.to_string()));
                let d = record(opt.object_data, pairs);
                let ents = pts
                    .into_iter()
                    .filter(|p| !street || names.finds_room(&text, *p))
                    .map(|p| {
                        let mut e = emit::text(p, &text, height, emit::readable(angle), &spec.name, d.as_ref());
                        if let EntityType::Text(t) = &mut e {
                            t.style.clone_from(&style);
                        }
                        e
                    })
                    .collect();
                batch.push(&spec, ents);
                if batch.entities.len() > drawn {
                    prepared.extend(key);
                }
                continue;
            }
            let mapping = nlcs::bgt_lookup(collection, &feat.props);
            let id = mapping.map(|(id, _)| id).or_else(|| nlcs::bgt_default(collection));
            let Some(obj) = id.and_then(nlcs::object) else {
                unmapped += 1;
                continue;
            };
            pairs.push(("nlcs", obj.id.to_string()));
            let d = record(opt.object_data, pairs);
            let (lines, points) = vector::feature_within(site, feat, &*to_site, f, area);
            if !lines.is_empty() {
                let spec = nlcs::layer(obj, status, &opt.discipline, Element::G);
                batch.push(&spec, emit::polylines(&lines, &spec.name, ltscale, d.as_ref()));
            }
            if !points.is_empty() {
                let spec = nlcs::layer(obj, status, &opt.discipline, nlcs::element_for(obj, Element::S));
                let (block, scale) = bgt_symbol(mapping.and_then(|(_, symbol)| symbol), opt, f);
                batch.symbols.insert(block);
                batch.push(&spec, points.into_iter().map(|p| emit::symbol(p, block, scale, &spec.name, d.as_ref())).collect());
            }
            if batch.entities.len() > drawn {
                prepared.extend(key);
            }
        }
    }
    Ok(BgtDrawn { batch, prepared, unmapped })
}

pub const BRK_API: &str = "https://api.pdok.nl/kadaster/brk-kadastrale-kaart/ogc/v1";

pub struct Cadastre {
    pub boundaries: Vec<Feature>,
    pub parcels: Vec<Feature>,
}

pub fn cadastre_fetch(site: &Site, numbers: bool, progress: &dyn Fn(String)) -> Result<Cadastre, String> {
    let b = rd_bbox(site)?;
    let collections: &[&str] = if numbers { &["kadastralegrens", "perceel"] } else { &["kadastralegrens"] };
    let mut found = ogcapi::fetch_collections(BRK_API, collections, b, None, progress)?.into_iter().map(|(_, features)| features);
    let (boundaries, parcels) = (found.next().unwrap_or_default(), found.next().unwrap_or_default());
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
    let obj = nlcs::object_by_name("KG", "GRENS_PERCEEL").ok_or(crate::lang::tr("NLCS-object KG GRENS_PERCEEL ontbreekt", "NLCS object KG GRENS_PERCEEL is missing"))?;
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
    let asked = ["kadastralegrens", "perceel"].into_iter().take(if opt.labels { 2 } else { 1 }).map(str::to_owned).collect();
    let (refreshed, _) = batch.refresh(crate::lang::tr("Kadastrale kaart (NLCS)", "Cadastral map (NLCS)"), "Kadaster", "BRK kadastrale kaart (Kadaster, CC BY 4.0)".into(), &opt.delivery(site.drawing_rect(f), asked, crs::position("EPSG:28992", &site.crs)))?;
    Ok(refreshed.tell(crate::lang::tr_format!("Kadastrale kaart: {} grenzen en {} perceelnummers ({} elementen) op {}.", "Cadastral map: {} boundaries and {} parcel numbers ({} entities) on {}.", data.boundaries.len(), data.parcels.len(), refreshed.in_drawing(), line_spec.name)))
}

fn data_pairs(on: bool, pairs: &[(&str, String)]) -> Option<ExtendedDataRecord> {
    record(on, pairs.iter().map(|(k, v)| (*k, v.clone())))
}

#[derive(Clone, Debug)]
pub struct KlicOptions {
    pub nlcs: NlcsOptions,
    pub imkl_colors: bool,
    pub themes: Vec<String>,
}

impl Default for KlicOptions {
    fn default() -> Self {
        Self { nlcs: NlcsOptions { discipline: "OI".into(), clip: false, ..NlcsOptions::default() }, imkl_colors: false, themes: Vec::new() }
    }
}

pub fn klic(site: &Site, path: &Path, opt: &KlicOptions) -> Result<String, String> {
    klic_place(site, &klic::read(path)?, opt)
}

pub fn klic_place(site: &Site, lev: &klic::Levering, opt: &KlicOptions) -> Result<String, String> {
    let t = target()?;
    let f = t.unit_factor;
    let o = &opt.nlcs;
    let to_site = vector::data_to_site(site, "EPSG:28992", &[])?;
    let ltscale = o.scale / 1000.0 * f;
    let mut batch = Batch::new();
    let mut drawn = klic::Drawn::default();
    let mut placed: Vec<(String, &str, Option<&str>, XY)> = Vec::new();
    for feat in &lev.features {
        let thema = klic::thema(feat);
        let kind = klic::kind(feat);
        if !opt.themes.is_empty() && !opt.themes.iter().any(|t| klic::themes(feat).any(|of| of == t)) {
            drawn.not_chosen(kind);
            continue;
        }
        let request_area = thema == imkl::REQUEST_AREA_THEME;
        let obj = if request_area { nlcs::object_by_name("ZZ", "GRENS_WERK") } else { klic::object(feat) };
        let Some(obj) = obj else { continue };
        let paint = |mut spec: LayerSpec| {
            if opt.imkl_colors && !request_area {
                spec.true_color = Some(nlcs::imkl_rgb(thema));
            }
            spec
        };
        let mut pairs: Vec<(String, String)> = vec![("bron".into(), "KLIC".into()), ("meldnummer".into(), lev.meldnummer.clone())];
        pairs.extend(klic::attributes(feat));
        pairs.push(("nlcs".into(), obj.id.to_string()));
        let d = record(true, pairs.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, o.clip);
        if lines.is_empty() && points.is_empty() {
            continue;
        }
        drawn.add(feat);
        if !lines.is_empty() {
            let spec = paint(nlcs::layer(obj, o.status, &o.discipline, Element::G));
            batch.push(&spec, emit::polylines(&lines, &spec.name, ltscale, d.as_ref()));
            if o.labels && !imkl::is_container(kind) && !request_area {
                let text = klic::label(feat);
                let operator = klic::attr(feat, "netbeheerder");
                if let Some((at, angle)) = lines.iter().max_by(|a, b| length(&a.0).total_cmp(&length(&b.0))).filter(|(l, _)| length(l) > o.paper(12.0, f)).and_then(|(l, _)| emit::label_spot(l)) {
                    if !text.is_empty() {
                        let spec = paint(nlcs::layer(obj, o.status, &o.discipline, Element::T));
                        let h = o.paper(1.8, f);
                        let off = [-angle.sin() * h * 0.9, angle.cos() * h * 0.9];
                        let spot = [at[0] + off[0], at[1] + off[1]];
                        let near = o.paper(20.0, f);
                        let duplicate = placed.iter().any(|(t, of, by, p)| *t == text && *of == thema && *by == operator && (p[0] - spot[0]).hypot(p[1] - spot[1]) < near);
                        if !duplicate {
                            placed.push((text.clone(), thema, operator, spot));
                            let ents = vec![emit::text(spot, &text, h, emit::readable(angle), &spec.name, d.as_ref())];
                            batch.push(&spec, ents);
                        }
                    }
                }
            }
        }
        if !points.is_empty() {
            let spec = paint(nlcs::layer(obj, o.status, &o.discipline, nlcs::element_for(obj, Element::S)));
            batch.push(&spec, emit::markers(&points, &spec.name, o.paper(0.6, f), d.as_ref()));
        }
    }
    let precautions = klic_extras(site, lev, opt, &*to_site, &mut batch, &mut drawn);
    let label = lev.import_label();
    let mut standing = klic_unrecorded::standing(klic_unrecorded::IN_PLAN, lev, &klic_unrecorded::ids(lev))?;
    if !opt.themes.is_empty() {
        let chosen: std::collections::HashSet<&str> = batch.entities.iter().filter_map(klic_unrecorded::id).collect();
        standing.entities.retain(|old| klic_unrecorded::id(old).is_some_and(|id| chosen.contains(id)));
    }
    let unrecorded = klic_unrecorded::in_plan(standing.entities, &batch.entities, site.drawing_rect(f), o.clip, bridge::is_recorded(&label), f);
    klic_unrecorded::refuse_to_draw_twice(&label, &unrecorded, batch.entities.iter())?;
    let kept_labels = klic_unrecorded::told_of_the_kept_labels(&unrecorded, &batch.entities);
    if !o.object_data {
        batch.entities.iter_mut().for_each(without_object_data);
    }
    let delivery = bridge::Delivery {
        service: bridge::Service::Named(label.clone()),
        once_named: lev.once_labelled(),
        asked: if opt.themes.is_empty() { vec![bridge::EVERYTHING.to_owned()] } else { opt.themes.clone() },
        complete: lev.contents.is_complete(),
        labels: o.labels,
        area: o.clip.then(|| site.drawing_rect(f)),
        clipped: o.clip,
        unrecorded,
        on_its_earlier_layer: klic_unrecorded::on_its_earlier_layer,
        ..bridge::Delivery::placed(crs::position("EPSG:28992", &site.crs))
    };
    let (refreshed, layers) = batch.refresh(&label, bridge::KLIC_GROUP, format!("KLIC-levering {} (Kadaster)", lev.meldnummer), &delivery)?;
    let mut extra = lev.lies_elsewhere(site)? + &klic::before_digging(&precautions, o.object_data) + &lev.told(&drawn, klic::View::Plan) + &standing.told + &kept_labels;
    if !lev.extras.attachments.is_empty() {
        extra.push_str(&format!(" {} {}.", lev.extras.attachments.len(), crate::lang::tr("bijlagen: open ze op de pagina BGT · Kadaster · KLIC", "attachments: open them on the BGT · Kadaster · KLIC page")));
    }
    crate::klic_file::remember(lev);
    let (total, in_file) = (drawn.total(), lev.with_a_place());
    Ok(refreshed.tell(crate::lang::tr_format!("KLIC {}: {total} van de {in_file} objecten getekend → {} elementen op {layers} NLCS-lagen ({} netbeheerders).{extra}", "KLIC {}: {total} of the {in_file} objects drawn → {} entities on {layers} NLCS layers ({} network operators).{extra}", lev.meldnummer, refreshed.in_drawing(), lev.operators.len())))
}

fn klic_extras<'a>(site: &Site, lev: &'a klic::Levering, opt: &KlicOptions, to_site: &dyn Fn(XY) -> Option<XY>, batch: &mut Batch, drawn: &mut klic::Drawn) -> Vec<&'a crate::gis::klic_extra::Area> {
    use crate::gis::klic_extra::{THEME_DETAIL, THEME_EV};
    let Ok(t) = target() else { return Vec::new() };
    let f = t.unit_factor;
    let o = &opt.nlcs;
    let want = |theme: &str| opt.themes.is_empty() || opt.themes.iter().any(|x| x == theme);
    let mut precautions = Vec::new();
    for a in &lev.extras.areas {
        let is_ev = a.kind == "eis_voorzorgsmaatregel";
        let kind = if is_ev { "AanduidingEisVoorzorgsmaatregel" } else { "ExtraDetailinfo" };
        if !want(if is_ev { THEME_EV } else { THEME_DETAIL }) {
            drawn.not_chosen(kind);
            continue;
        }
        let Some(obj) = nlcs::object_by_name("ZZ", if is_ev { "GRENS" } else { "DETAIL1" }) else { continue };
        let file = a.file.as_deref().map(|p| p.rsplit('/').next().unwrap_or(p).to_string());
        let mut pairs: Vec<(&str, String)> = vec![("bron", "KLIC".into()), ("meldnummer", lev.meldnummer.clone()), ("soort", a.kind.into())];
        if is_ev {
            pairs.push(("voor_het_graven", a.before_digging()));
        }
        for (k, v) in [(if is_ev { "eis" } else { "type" }, &if is_ev { a.demand_in_words() } else { a.value.clone() }), ("contact", &a.contact), ("omschrijving", &a.about), ("thema", &a.thema), ("netbeheerder", &a.owner_in_words()), ("bronhoudercode", &a.operator), ("id", &a.id)] {
            if !v.is_empty() {
                pairs.push((k, v.clone()));
            }
        }
        let explained = in_parts(&a.explained);
        let keys: Vec<String> = (1..=explained.len()).map(|n| if n == 1 { "toelichting".to_string() } else { format!("toelichting_{n}") }).collect();
        pairs.extend(keys.iter().map(String::as_str).zip(explained));
        if let Some(p) = &a.file {
            pairs.push(("bijlage", p.clone()));
        }
        let d = record(true, pairs);
        let mut areas = Feature::default();
        for p in &a.polygons {
            areas.push_area(p.iter().cloned());
        }
        let polygons = vector::feature_polygons(site, &areas, to_site, f, o.clip);
        let rest = Feature { points: a.points.clone(), lines: a.lines.iter().map(|r| (r.clone(), false)).collect(), ..Default::default() };
        let (rest_lines, points) = vector::feature_to_drawing(site, &rest, to_site, f, o.clip);
        let lines: vector::Drawn = polygons.iter().flat_map(|rings| {
            let area = vector::AreaId::of(rings);
            rings.iter().enumerate().map(move |(i, r)| (r.clone(), vector::Stroke::of_ring(area, i)))
        }).chain(rest_lines).collect();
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
            let hatches = polygons.iter().map(|rings| {
                let mut h = ocs_plugin_api::host::codec::EntityType::Hatch(Box::new(crate::plannen::hatch(rings, true, f)));
                h.common_mut().layer = fill.name.clone();
                if let Some(d) = &d {
                    h.common_mut().extended_data.add_record(d.clone());
                }
                h
            });
            batch.push(&fill, hatches.collect());
            precautions.push(a);
        }
        drawn.add_kind(kind);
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
    precautions
}

fn length(pts: &[XY]) -> f64 {
    pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

#[cfg(test)]
mod tests {
    use ocs_plugin_api::host::codec::{EntityType, Line, Vector3};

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
