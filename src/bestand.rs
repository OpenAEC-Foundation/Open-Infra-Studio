//! Local GIS files into the drawing (GeoJSON, Shapefile, GeoPackage,
//! KML/KMZ, GPX, CSV), with each feature's attributes as object data
//! (XDATA `OPENINFRA`), like the base data imports. A file Open Infra
//! exported itself is put back as the drawing it came from ([`place_export`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use ocs_plugin_api::host::codec::tables::{Layer, LineType, Table};
use ocs_plugin_api::host::codec::{Color, EntityType, LineWeight};

use crate::bridge;
use crate::civiel::landmeten::survey_block_shape;
use crate::emit;
use crate::geoexport::{self, LayerStyle};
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
            // The system the geometry was read in, when that mattered;
            // otherwise the file's own, or the project's.
            crs: data.source_crs.clone().or_else(|| data.crs.clone()).unwrap_or_else(|| site.crs.clone()),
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
/// from, anything else as GIS features. An explicit `crs` overrides the
/// file's own: the file is then read as GIS features in that CRS, also an
/// export, whose exact shapes are in the CRS the file states.
pub fn import_path(site: &Site, path: &Path, crs: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    progress(format!("{} {}…", tr("Lezen", "Reading"), path.display()));
    if crs.is_none() {
        if let Some(export) = geoimport::read(path, &site.crs)? {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            return place_export(site, &export, &emit::layer_name("GIS", stem), 1.0, &path.display().to_string(), progress);
        }
    }
    let data = files::read_in(path, None, files::Source { chosen: crs, fallback: Some(&site.crs) })?;
    let mut opt = FileOptions::for_file(path, &data, site);
    if let Some(c) = crs {
        opt.crs = crate::gis::crs::normalize(c);
    }
    place(site, &data, &opt, &path.display().to_string(), progress)
}

/// `data` as read in the system `crs` it will be placed from: a GML file
/// read in another one (edited in the dialog) is read again in `crs`, since
/// its arcs given by a radius depend on it.
pub fn in_source_crs(path: &Path, layer: Option<&str>, data: FileData, crs: &str) -> Result<FileData, String> {
    let crs = crate::gis::crs::normalize(crs);
    if !matches!(data.format, "GML" | "IMRO") || data.source_crs.as_deref() == Some(crs.as_str()) {
        return Ok(data);
    }
    files::read_in(path, layer, files::Source { chosen: Some(&crs), fallback: None })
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
    let table_layers = if opt.per_table { table_layers(&opt.layer, &data.layers) } else { HashMap::new() };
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
        let layer = feature_layer(feat, &opt.layer, opt.split_by.as_deref(), &table_layers);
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

/// The layer of `feat`: its table's (`table_layers`, else `base`), and
/// within that one per value of the attribute `split_by`, so the two
/// choices hold together.
fn feature_layer(feat: &vector::Feature, base: &str, split_by: Option<&str>, table_layers: &HashMap<String, String>) -> String {
    let base = feat.table.as_ref().and_then(|t| table_layers.get(t)).map(String::as_str).unwrap_or(base);
    match split_by.and_then(|k| feat.props.get(k)).and_then(emit::attribute_text) {
        Some(v) => emit::layer_name(base, &v),
        None => base.to_string(),
    }
}

/// One drawing layer per GeoPackage table, each its own: where two tables
/// would get the same name (a long file name cuts both to the same 60
/// bytes, or names that differ only in case), the later one gets a suffix
/// `~2`, `~3`, …, with room made for it.
fn table_layers(base: &str, tables: &[String]) -> HashMap<String, String> {
    let mut taken: Vec<String> = Vec::new();
    let mut out = HashMap::new();
    for t in tables {
        let name = emit::layer_name(base, t);
        let free = |n: &String, taken: &[String]| !taken.iter().any(|o| o.eq_ignore_ascii_case(n));
        let name = if free(&name, &taken) { name } else { (2..).map(|i| with_suffix(&name, &format!("~{i}"))).find(|n| free(n, &taken)).expect("a free suffix") };
        taken.push(name.clone());
        out.insert(t.clone(), name);
    }
    out
}

/// `name` cut to leave room for `suffix` within the 60 bytes of a layer
/// name (never inside a character), then `suffix`.
fn with_suffix(name: &str, suffix: &str) -> String {
    let mut end = name.len().min(60 - suffix.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &name[..end])
}

/// Put an Open Infra export back as the drawing it came from: every element
/// on its own layer, with that layer's style (as exported, else the NLCS
/// style of its name), rebuilt per kind, with its object data. The
/// linetypes the export defines come with it, and symbols take their block
/// when the drawing has it or Open Infra can make it, all in the one undo
/// step of the restore. `fallback_layer` and `text_m` serve elements
/// without a layer and texts without a height.
///
/// A layer the drawing already has keeps its style, and so do the elements
/// already on it. Where that style differs from the exported one, the
/// restored elements take the exported style as their own properties, and
/// the message names the layer.
pub fn place_export(site: &Site, export: &Export, fallback_layer: &str, text_m: f64, source: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    progress(format!("{} {}…", tr("Terugzetten:", "Restoring:"), export.features.len()));
    // What the drawing has, read before the undo group: its layers and
    // linetypes (`None` for a drawing too large to read whole) and blocks.
    let tables = bridge::style_tables();
    let symbols: BTreeSet<String> = export
        .features
        .iter()
        .filter(|f| f.props.get("cad_type").is_some_and(|k| k == "symbool"))
        .filter_map(|f| f.props.get("blok"))
        .filter(|b| !b.is_empty())
        .cloned()
        .collect();
    let present: HashSet<String> = symbols.iter().filter(|b| bridge::block_exists(b)).cloned().collect();
    let to_make: Vec<String> = symbols.iter().filter(|b| !present.contains(*b) && survey_block_shape(b).is_some()).cloned().collect();
    let rebuild = |made: &HashSet<String>| geoimport::entities(export, site, t.unit_factor, fallback_layer, text_m, &mut |name: &str| present.contains(name) || made.contains(name));
    // As it comes out when every missing survey symbol can be made.
    let mut rebuilt = rebuild(&to_make.iter().cloned().collect::<HashSet<_>>())?;
    if rebuilt.entities.is_empty() {
        let mut warnings = export.warnings.clone();
        warnings.extend(rebuilt.warnings.iter().cloned());
        return Err(report(tr("geen tekenbare elementen in de export", "no drawable elements in the export").into(), &warnings));
    }
    let label = format!("GIS {source}");
    let n = rebuilt.entities.len();
    let (handles, n_layers, notes) = bridge::with_import_undo(&label, || {
        let mut notes: Vec<String> = Vec::new();
        // The survey symbols the drawing lacks, inside the step: one undo
        // takes them away with the rest.
        let mut made = HashSet::new();
        for b in &to_make {
            match make_symbol(b) {
                Ok(()) => {
                    made.insert(b.clone());
                }
                Err(e) => notes.push(format!("{} {b}: {e}", tr("symboolblok niet gemaakt", "symbol block not made"))),
            }
        }
        if made.len() < to_make.len() {
            rebuilt = rebuild(&made)?;
        }
        let mut layers: Vec<String> = Vec::new();
        for e in &rebuilt.entities {
            if !layers.contains(&e.common().layer) {
                layers.push(e.common().layer.clone());
            }
        }
        // Linetypes before the layers and elements that use them. A name the
        // drawing already has for another pattern keeps that pattern; the
        // exported one comes under a free name, which the restored layers
        // and elements then use.
        let mut linetypes: BTreeSet<String> = layers.iter().filter_map(|l| export.layers.get(l)).map(|s| s.linetype.clone()).collect();
        linetypes.extend(rebuilt.entities.iter().map(|e| e.common().linetype.clone()));
        let mut renamed: HashMap<String, String> = HashMap::new();
        // The export's own names are no free names for another of its
        // patterns, nor is a name this restore already defined.
        let mut taken: HashMap<String, Vec<f64>> = HashMap::new();
        let own: HashSet<String> = export.linetypes.keys().chain(linetypes.iter()).map(|n| n.to_ascii_uppercase()).collect();
        for name in linetypes.iter().filter(|n| !geoexport::builtin_linetype(n)) {
            let has = tables.as_ref().map(|(_, lt)| lt.get(name).is_some());
            let Some(def) = export.linetypes.get(name) else {
                if has != Some(true) && bridge::ensure_linetype(name).is_none() && has == Some(false) {
                    notes.push(format!("{} {name}: {}", tr("lijntype", "linetype"), tr("niet in de export en niet in deze tekening; doorgetrokken getekend", "neither in the export nor in this drawing; drawn continuous")));
                }
                continue;
            };
            let pattern: Vec<f64> = def.pattern.iter().map(|v| v * t.unit_factor).collect();
            let target = match tables.as_ref() {
                Some((_, table)) => {
                    let free = linetype_for(name, &pattern, table, &own, &taken);
                    if !free.eq_ignore_ascii_case(name) {
                        notes.push(format!(
                            "{} {name}: {} {free}",
                            tr("lijntype", "linetype"),
                            tr("bestond al in deze tekening met een ander patroon, dat bleef; het geëxporteerde patroon kwam terug als", "already existed in this drawing with another pattern, which stayed; the exported pattern came back as")
                        ));
                        renamed.insert(name.to_ascii_uppercase(), free.clone());
                    }
                    if table.get(&free).is_some() || taken.contains_key(&free.to_ascii_uppercase()) {
                        // The drawing has this very pattern under that name.
                        continue;
                    }
                    taken.insert(free.to_ascii_uppercase(), pattern.clone());
                    free
                }
                None => name.clone(),
            };
            match bridge::define_linetype(&target, &def.description, pattern) {
                Ok(true) if def.simplified => notes.push(format!("{} {target}: {}", tr("lijntype", "linetype"), tr("teruggezet zonder zijn symbolen en teksten", "restored without its shapes and texts"))),
                Ok(true) => {}
                Ok(false) => notes.push(format!(
                    "{} {target}: {}",
                    tr("lijntype", "linetype"),
                    tr(
                        "bestond al in deze tekening; die definitie bleef en kon niet met de export vergeleken worden (tekening te groot om te lezen)",
                        "already existed in this drawing; that definition stayed and could not be compared with the export (drawing too large to read)"
                    )
                )),
                Err(e) => notes.push(format!("{} {target} {}: {e}", tr("lijntype", "linetype"), tr("niet teruggezet", "not restored"))),
            }
        }
        let linetype = |name: &str| renamed.get(&name.to_ascii_uppercase()).cloned();
        for e in rebuilt.entities.iter_mut() {
            let c = e.common_mut();
            if let Some(n) = linetype(&c.linetype) {
                c.linetype = n;
            }
        }
        let layer_style = |l: &str| {
            export.layers.get(l).map(|s| {
                let mut s = s.clone();
                if let Some(n) = linetype(&s.linetype) {
                    s.linetype = n;
                }
                s
            })
        };
        // Layers: a new one gets the exported style; an existing one keeps
        // its own, and where that differs the restored elements carry the
        // exported style themselves.
        let mut restyle: HashMap<String, Restyle> = HashMap::new();
        for l in &layers {
            let wanted = layer_style(l);
            match tables.as_ref().map(|(table, _)| table.get(l)) {
                Some(Some(existing)) => {
                    let Some(style) = &wanted else { continue };
                    let r = Restyle::between(style, existing);
                    if !r.is_empty() {
                        notes.push(format!(
                            "{} {l} {} ({}); {}",
                            tr("laag", "layer"),
                            tr("bestond al met een andere stijl", "already existed with another style"),
                            r.what(),
                            tr("de laag bleef zoals ze was, de teruggezette elementen kregen de geëxporteerde stijl als eigen eigenschap", "the layer was left as it was, the restored elements got the exported style as their own property")
                        ));
                        restyle.insert(l.clone(), r);
                    }
                }
                Some(None) => {
                    ensure_export_layer(l, wanted.as_ref());
                }
                None => {
                    if !ensure_export_layer(l, wanted.as_ref()) && wanted.is_some() {
                        notes.push(format!(
                            "{} {l}: {}",
                            tr("laag", "layer"),
                            tr("bestond al; haar stijl bleef en kon niet met de export vergeleken worden (tekening te groot om te lezen)", "already existed; its style stayed and could not be compared with the export (drawing too large to read)")
                        ));
                    }
                }
            }
        }
        for e in rebuilt.entities.iter_mut() {
            if let Some(r) = restyle.get(&e.common().layer) {
                r.apply(e);
            }
        }
        let handles = bridge::add_imported_entities(&label, std::mem::take(&mut rebuilt.entities))?;
        Ok((handles, layers.len(), notes))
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
        n_layers,
        tr("lagen", "layers"),
    );
    if rebuilt.without_block > 0 {
        message.push_str(&format!(
            " {} {}",
            rebuilt.without_block,
            tr("symbolen zonder blokdefinitie in deze tekening staan als cirkel (de bloknaam staat in de objectgegevens).", "symbols without a block definition in this drawing are drawn as circles (the block name is in the object data).")
        ));
    }
    if rebuilt.approximated > 0 {
        message.push_str(&format!(
            " {} {} ({} → {}): {}",
            rebuilt.approximated,
            tr("elementen benaderd, want de tekening heeft een ander coördinatenstelsel dan de export", "elements approximated, as the drawing has another coordinate system than the export"),
            export.shape_crs.as_deref().unwrap_or("?"),
            site.crs,
            tr(
                "bogen en cirkels gaan door hun omgerekende punten, ellipsen werden polylijnen, maten en hoeken volgen de plaatselijke schaal en draaiing.",
                "arcs and circles pass through their transformed points, ellipses became polylines, sizes and angles follow the local scale and rotation."
            )
        ));
    }
    if rebuilt.circles_as_polylines > 0 {
        message.push_str(&format!(
            " {} {}",
            rebuilt.circles_as_polylines,
            tr(
                "cirkels waren na het omrekenen geen cirkel meer en staan als gesloten polylijn door hun punten.",
                "circles were no longer circles after the transformation and are drawn as a closed polyline through their points."
            )
        ));
    }
    let mut warnings = notes;
    warnings.extend(export.warnings.iter().cloned());
    warnings.extend(rebuilt.warnings.iter().cloned());
    Ok(report(message, &warnings))
}

/// The exported style of a layer, where the drawing's layer of that name
/// has another.
#[derive(Debug, Default, PartialEq)]
struct Restyle {
    color: Option<Color>,
    linetype: Option<String>,
    lineweight: Option<LineWeight>,
}

impl Restyle {
    fn between(style: &LayerStyle, layer: &Layer) -> Restyle {
        let linetype = |s: &str| if s.trim().is_empty() { "CONTINUOUS".to_string() } else { s.trim().to_ascii_uppercase() };
        let have = match layer.line_weight {
            LineWeight::Value(v) => Some(v),
            _ => None,
        };
        Restyle {
            color: geoexport::color_from_text(&style.color).filter(|c| *c != layer.color),
            linetype: (linetype(&style.linetype) != linetype(&layer.line_type)).then(|| if style.linetype.trim().is_empty() { "Continuous".to_string() } else { style.linetype.clone() }),
            lineweight: (style.lineweight != have).then(|| style.lineweight.map(LineWeight::Value).unwrap_or(LineWeight::Default)),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Restyle::default()
    }

    /// What differs, in words.
    fn what(&self) -> String {
        let mut parts = Vec::new();
        if self.color.is_some() {
            parts.push(tr("kleur", "colour"));
        }
        if self.linetype.is_some() {
            parts.push(tr("lijntype", "linetype"));
        }
        if self.lineweight.is_some() {
            parts.push(tr("lijndikte", "lineweight"));
        }
        parts.join(", ")
    }

    /// The exported style on an element where it follows its layer.
    fn apply(&self, e: &mut EntityType) {
        let c = e.common_mut();
        if let Some(color) = self.color.filter(|_| c.color == Color::ByLayer) {
            c.color = color;
        }
        if let Some(lt) = self.linetype.as_ref().filter(|_| c.linetype.is_empty() || c.linetype.eq_ignore_ascii_case("ByLayer")) {
            c.linetype = lt.clone();
        }
        if let Some(w) = self.lineweight.filter(|_| c.line_weight == LineWeight::ByLayer) {
            c.line_weight = w;
        }
    }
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

/// Make the survey symbol block `name`, which the drawing lacks.
fn make_symbol(name: &str) -> Result<(), String> {
    let shape = survey_block_shape(name).ok_or_else(|| name.to_string())?;
    let made = crate::civiel::landmeten::ensure_symbol(&shape)?;
    if made.eq_ignore_ascii_case(name) {
        Ok(())
    } else {
        Err(made)
    }
}

/// The name under which linetype `name` with `pattern` (drawing units)
/// comes into a drawing with linetype table `table`, where this restore
/// already defined `made` (by name in capitals): its own name when neither
/// has it or one has it with this pattern, else the first of `name~2`,
/// `name~3`, … that is free or has this pattern and that is none of `own`,
/// the export's own names (in capitals), which its own patterns need.
fn linetype_for(name: &str, pattern: &[f64], table: &Table<LineType>, own: &HashSet<String>, made: &HashMap<String, Vec<f64>>) -> String {
    (1..)
        .map(|i| if i == 1 { name.to_string() } else { format!("{name}~{i}") })
        .find(|n| {
            let key = n.to_ascii_uppercase();
            (n == name || !own.contains(&key))
                && table.get(n).is_none_or(|have| same_pattern(&have.elements.iter().map(|e| e.length).collect::<Vec<_>>(), pattern))
                && made.get(&key).is_none_or(|have| same_pattern(have, pattern))
        })
        .expect("a free linetype name")
}

/// Whether `have` and `pattern` are the same (both in drawing units).
fn same_pattern(have: &[f64], pattern: &[f64]) -> bool {
    let scale = have.iter().chain(pattern).map(|v| v.abs()).fold(0.0, f64::max);
    have.len() == pattern.len() && have.iter().zip(pattern).all(|(e, p)| (e - p).abs() <= 1e-9 * scale.max(1e-9))
}

/// A layer of an export: the style it had, else the NLCS style of its
/// name, else white. False when the drawing had a layer by that name.
fn ensure_export_layer(name: &str, style: Option<&LayerStyle>) -> bool {
    let base = nlcs::layer_named(name);
    let Some(style) = style else {
        return match base {
            Some(spec) => bridge::ensure_nlcs_layer(&spec),
            None => bridge::ensure_layer(name, Color::from_index(7)),
        };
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
    match geoexport::color_from_text(&style.color) {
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
        bridge::ensure_nlcs_layer(&spec)
    } else {
        bridge::ensure_styled_layer(&spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tables whose names a long file name cuts to the same 60 bytes
    /// still get a layer each (#194).
    #[test]
    fn long_file_name_keeps_a_layer_per_table() {
        let base = emit::layer_name("GIS", "municipality-cycle-network-existing-conditions-survey-2026");
        let tables = ["roads".to_string(), "trees".to_string(), "Roads".to_string()];
        let layers = table_layers(&base, &tables);
        let names: Vec<&String> = tables.iter().map(|t| &layers[t]).collect();
        assert_eq!(names[0], &emit::layer_name(&base, "roads"));
        assert!(names.iter().all(|n| n.len() <= 60), "{names:?}");
        assert!(names[1].ends_with("~2") && names[2].ends_with("~3"), "{names:?}");
        let unique: HashSet<String> = names.iter().map(|n| n.to_ascii_uppercase()).collect();
        assert_eq!(unique.len(), 3);
    }

    /// One layer per table and per value together: a line and a point
    /// with the same value keep a layer per table (#194).
    #[test]
    fn layer_per_value_stays_within_the_layer_per_table() {
        let layers = table_layers("GIS", &["lijnen".to_string(), "punten".to_string()]);
        let feat = |table: &str| vector::Feature {
            lines: Vec::new(),
            points: Vec::new(),
            props: serde_json::json!({"laag": "WEG"}).as_object().unwrap().clone(),
            table: Some(table.into()),
        };
        let (line, point) = (feature_layer(&feat("lijnen"), "GIS", Some("laag"), &layers), feature_layer(&feat("punten"), "GIS", Some("laag"), &layers));
        assert_eq!((line.as_str(), point.as_str()), ("GIS-LIJNEN-WEG", "GIS-PUNTEN-WEG"));
        assert_eq!(feature_layer(&feat("lijnen"), "GIS", None, &layers), "GIS-LIJNEN");
        assert_eq!(feature_layer(&feat("lijnen"), "GIS", Some("laag"), &HashMap::new()), "GIS-WEG");
    }

    #[test]
    fn short_table_names_stay_as_they_were() {
        let layers = table_layers("GIS-VREEMD", &["a_mix".to_string(), "b_good".to_string()]);
        assert_eq!((layers["a_mix"].as_str(), layers["b_good"].as_str()), ("GIS-VREEMD-A_MIX", "GIS-VREEMD-B_GOOD"));
    }

    #[test]
    fn restyle_names_only_what_differs() {
        let mut layer = Layer::new("0");
        layer.color = Color::Index(7);
        layer.line_type = "Continuous".into();
        let style = LayerStyle { color: "1".into(), linetype: "CONTINUOUS".into(), lineweight: None };
        let r = Restyle::between(&style, &layer);
        assert_eq!(r, Restyle { color: Some(Color::Index(1)), ..Restyle::default() });
        let mut line = EntityType::Line(ocs_plugin_api::host::codec::Line::default());
        r.apply(&mut line);
        assert_eq!(line.common().color, Color::Index(1));
        let mut own = EntityType::Line(ocs_plugin_api::host::codec::Line::default());
        own.common_mut().color = Color::Index(3);
        r.apply(&mut own);
        assert_eq!(own.common().color, Color::Index(3), "an element's own colour stays");
        assert!(Restyle::between(&LayerStyle { color: "7".into(), linetype: String::new(), lineweight: None }, &layer).is_empty());
    }
}
