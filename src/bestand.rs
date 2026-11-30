//! Local GIS files into the drawing (GeoJSON, Shapefile, GeoPackage,
//! KML/KMZ, GPX, CSV), with each feature's attributes as object data
//! (XDATA `OPENINFRA`), like the base data imports. A file Open Infra
//! exported itself is put back as the drawing it came from ([`place_export`]).

use std::collections::HashMap;
use std::path::Path;

use ocs_plugin_api::host::codec::{Color, EntityType};

use crate::bridge;
use crate::emit;
use crate::geoexport::LayerStyle;
use crate::geoimport::{self, Export};
use crate::gis::files::{self, FileData};
use crate::gis::site::Site;
use crate::gis::vector;
use crate::lang::tr;
use crate::nlcs::{self, LayerSpec};

#[derive(Clone, Debug)]
pub struct FileOptions {
    /// The data's CRS (`EPSG:xxxx`).
    pub crs: String,
    /// Base layer name; with `split_by`, one layer per value of that attribute.
    pub layer: String,
    pub split_by: Option<String>,
    /// One layer per GeoPackage table, when several were read.
    pub per_table: bool,
    pub label_field: Option<String>,
    pub aci: i16,
    /// Text height in metres.
    pub text_m: f64,
    /// Clip to the site's import area.
    pub clip: bool,
}

impl FileOptions {
    pub fn for_file(path: &Path, data: &FileData, site: &Site) -> Self {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        FileOptions {
            crs: data.crs.clone().unwrap_or_else(|| site.crs.clone()),
            layer: emit::layer_name("GIS", stem),
            split_by: None,
            per_table: data.layers.len() > 1,
            label_field: None,
            aci: 3,
            text_m: 1.0,
            clip: false,
        }
    }
}

/// Read a file and draw it: an Open Infra export as the drawing it came
/// from, anything else as GIS features.
pub fn import_path(site: &Site, path: &Path, crs: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    progress(format!("{} {}…", tr("Lezen", "Reading"), path.display()));
    if let Some(export) = geoimport::read(path, &site.crs)? {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        return place_export(site, &export, &emit::layer_name("GIS", stem), 1.0, &path.display().to_string(), progress);
    }
    let data = files::read(path, None)?;
    let mut opt = FileOptions::for_file(path, &data, site);
    if let Some(c) = crs {
        opt.crs = c.to_ascii_uppercase();
    }
    place(site, &data, &opt, &path.display().to_string(), progress)
}

/// Draw file features: polylines and rings, points as small circles, labels,
/// all with their attributes as object data.
pub fn place(site: &Site, data: &FileData, opt: &FileOptions, source: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    if data.format == "IMRO" {
        if opt.clip { return Err("IMRO-vlakken worden met volledige binnenringen ingelezen; zet bijsnijden uit.".into()); }
        let mut plans = crate::gis::planning::Data::from_file_data(data).map_err(|e| data.report(e))?;
        plans.crs = opt.crs.clone();
        return crate::plannen::place_with_text(site, &plans, source, opt.text_m, progress).map_err(|e| data.report(e));
    }
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    let f = t.unit_factor;
    crate::gis::crs::ensure(&opt.crs)?;
    let to_site = vector::data_to_site(site, &opt.crs, &data.features)?;
    let text_h = opt.text_m * f;
    let mut layers: Vec<String> = Vec::new();
    let mut out: Vec<EntityType> = Vec::new();
    let mut n_features = 0;
    for (i, feat) in data.features.iter().enumerate() {
        if i % 2000 == 0 {
            progress(format!("{} {}/{}…", tr("Omzetten", "Converting"), i, data.features.len()));
        }
        let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
        if lines.is_empty() && points.is_empty() {
            continue;
        }
        n_features += 1;
        let table = feat.props.get(files::GPKG_TABLE).and_then(|v| v.as_str()).filter(|_| opt.per_table);
        let layer = match opt.split_by.as_ref().and_then(|k| feat.props.get(k)).and_then(emit::attribute_text) {
            Some(v) => emit::layer_name(&opt.layer, &v),
            None => match table {
                Some(t) => emit::layer_name(&opt.layer, t),
                None => opt.layer.clone(),
            },
        };
        if !layers.contains(&layer) {
            layers.push(layer.clone());
        }
        let record = emit::feature_data(feat);
        out.extend(emit::polylines(&lines, &layer, 1.0, Some(&record)));
        out.extend(emit::markers(&points, &layer, text_h * 0.25, Some(&record)));
        if let Some(text) = opt.label_field.as_ref().and_then(|k| feat.props.get(k)).and_then(emit::attribute_text) {
            let anchor = points
                .first()
                .copied()
                .or_else(|| lines.iter().find(|(_, closed)| *closed).and_then(|(r, _)| vector::label_point(r)))
                .or_else(|| lines.first().and_then(|(l, _)| emit::label_spot(l).map(|(p, _)| p)));
            if let Some(at) = anchor {
                let rot = if points.is_empty() && lines.iter().all(|(_, c)| !c) { lines.first().and_then(|(l, _)| emit::label_spot(l)).map(|(_, a)| emit::readable(a)).unwrap_or(0.0) } else { 0.0 };
                out.push(emit::text(at, &text, text_h, rot, &layer, Some(&record)));
            }
        }
    }
    if out.is_empty() {
        return Err(data.report(if opt.clip {
            tr("geen objecten binnen het importgebied (zet 'bijsnijden' uit of controleer het coördinatenstelsel)", "no features inside the import area (turn clipping off or check the coordinate system)").into()
        } else {
            tr("geen tekenbare objecten in het bestand", "no drawable features in the file").into()
        }));
    }
    let label = format!("GIS {source}");
    let handles = bridge::with_import_undo(&label, || {
        for l in &layers {
            bridge::ensure_layer(l, Color::from_index(opt.aci));
        }
        bridge::add_imported_entities(&label, out)
    })?;
    bridge::note_source(source);
    bridge::zoom_extents();
    Ok(data.report(format!(
        "{} {n_features} {} ({}, {}) — {} {} {}.",
        data.format,
        tr("objecten", "features"),
        opt.crs,
        source,
        handles.len(),
        tr("elementen op", "entities on"),
        if layers.len() == 1 { layers[0].clone() } else { format!("{} {}", layers.len(), tr("lagen", "layers")) }
    )))
}

/// Put an Open Infra export back as the drawing it came from: every element
/// on its own layer, with that layer's style (as exported, else the NLCS
/// style of its name), rebuilt per kind, with its object data. Symbols take
/// their block when the drawing has it or Open Infra can make it.
/// `fallback_layer` and `text_m` serve elements without a layer and texts
/// without a height.
pub fn place_export(site: &Site, export: &Export, fallback_layer: &str, text_m: f64, source: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    progress(format!("{} {}…", tr("Terugzetten:", "Restoring:"), export.features.len()));
    let mut known: HashMap<String, bool> = HashMap::new();
    let mut block = |name: &str| *known.entry(name.to_string()).or_insert_with(|| bridge::block_exists(name) || own_symbol(name));
    let rebuilt = geoimport::entities(export, site, t.unit_factor, fallback_layer, text_m, &mut block)?;
    let mut warnings = export.warnings.clone();
    warnings.extend(rebuilt.warnings.iter().cloned());
    if rebuilt.entities.is_empty() {
        return Err(report(tr("geen tekenbare elementen in de export", "no drawable elements in the export").into(), &warnings));
    }
    let mut layers: Vec<String> = Vec::new();
    for e in &rebuilt.entities {
        if !layers.contains(&e.common().layer) {
            layers.push(e.common().layer.clone());
        }
    }
    let label = format!("GIS {source}");
    let n = rebuilt.entities.len();
    let handles = bridge::with_import_undo(&label, || {
        for l in &layers {
            ensure_export_layer(l, export.layers.get(l));
        }
        bridge::add_imported_entities(&label, rebuilt.entities)
    })?;
    bridge::note_source(source);
    bridge::zoom_extents();
    let mut message = format!(
        "{source}: {} ({} {}) — {} {} {} {}.",
        tr("Open Infra-export teruggezet", "Open Infra export restored"),
        tr("versie", "version"),
        export.version,
        handles.len().min(n),
        tr("elementen op", "entities on"),
        layers.len(),
        tr("lagen", "layers"),
    );
    if rebuilt.without_block > 0 {
        message.push_str(&format!(
            " {} {}",
            rebuilt.without_block,
            tr("symbolen zonder blokdefinitie in deze tekening staan als cirkel (de bloknaam staat in de objectgegevens).", "symbols without a block definition in this drawing are drawn as circles (the block name is in the object data).")
        ));
    }
    Ok(report(message, &warnings))
}

/// The message with the first warnings, one per line.
fn report(message: String, warnings: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut lines: Vec<String> = warnings.iter().take(SHOWN).cloned().collect();
    if warnings.len() > SHOWN {
        lines.push(format!("… {} {}", warnings.len() - SHOWN, tr("meldingen meer", "more warnings")));
    }
    files::report(message, &lines)
}

/// A survey symbol block of Open Infra (`OI_SYMBOOL_<vorm>`), made when the
/// drawing lacks it.
fn own_symbol(name: &str) -> bool {
    let Some(shape) = name.strip_prefix("OI_SYMBOOL_").map(str::to_ascii_lowercase) else { return false };
    crate::civiel::landmeten::SYMBOLS.contains(&shape.as_str()) && crate::civiel::landmeten::ensure_symbol(&shape).is_ok_and(|b| b == name)
}

/// A layer of an export: the style it had, else the NLCS style of its
/// name, else white.
fn ensure_export_layer(name: &str, style: Option<&LayerStyle>) {
    let base = nlcs::layer_named(name);
    let Some(style) = style else {
        match base {
            Some(spec) => bridge::ensure_nlcs_layer(&spec),
            None => bridge::ensure_layer(name, Color::from_index(7)),
        }
        return;
    };
    let mut spec = base.clone().unwrap_or(LayerSpec {
        name: name.to_string(),
        color: 7,
        rgb: nlcs::color_rgb(7),
        true_color: None,
        lineweight: None,
        linetype: "CONTINUOUS".into(),
        object_id: 0,
    });
    match crate::geoexport::color_from_text(&style.color) {
        Some(Color::Index(n)) => {
            spec.color = n;
            spec.rgb = nlcs::color_rgb(n);
            spec.true_color = None;
        }
        Some(Color::Rgb { r, g, b }) => spec.true_color = Some((r, g, b)),
        _ => {}
    }
    spec.lineweight = style.lineweight;
    if !style.linetype.is_empty() {
        spec.linetype = style.linetype.clone();
    }
    if base.is_some() {
        bridge::ensure_nlcs_layer(&spec);
    } else {
        bridge::ensure_styled_layer(&spec);
    }
}
