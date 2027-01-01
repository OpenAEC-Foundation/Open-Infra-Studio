use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use ocs_plugin_api::host::codec::tables::{Layer, LineType, Table};
use ocs_plugin_api::host::codec::entities::EntityCommon;
use ocs_plugin_api::host::codec::{Color, EntityType, LineWeight};

use crate::bridge;
use crate::civiel::landmeten::survey_block_shape;
use crate::emit;
use crate::geoexport::{self, LayerStyle};
use crate::geoimport::{self, Export};
use crate::gis::files::{self, FileData};
use crate::gis::site::Site;
use crate::gis::crs::XY;
use crate::gis::vector;
use crate::lang::tr;
use crate::nlcs::{self, LayerSpec};

#[derive(Clone, Debug)]
pub struct FileOptions {
    pub crs: String,
    pub crs_given: bool,
    pub layer: String,
    pub typed_layer: bool,
    pub split_by: Option<String>,
    pub per_table: bool,
    pub label_field: Option<String>,
    pub aci: i16,
    pub text_m: f64,
    pub clip: bool,
}

impl FileOptions {
    pub fn for_file(path: &Path, data: &FileData, site: &Site, given: Option<&str>) -> Self {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
        FileOptions {
            crs: given.map(crate::gis::crs::normalize).or_else(|| data.source_crs.clone()).or_else(|| data.crs.clone()).unwrap_or_else(|| match data.unread_crs {
                Some(_) => String::new(),
                None => site.crs.clone(),
            }),
            crs_given: given.is_some(),
            layer: emit::layer_name("GIS", stem),
            typed_layer: false,
            split_by: None,
            per_table: data.layers.len() > 1,
            label_field: None,
            aci: 3,
            text_m: 1.0,
            clip: false,
        }
    }
}

pub fn import_path(site: &Site, path: &Path, crs: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    import_described(site, path, crs, None, progress)
}

pub fn import_described(site: &Site, path: &Path, crs: Option<&str>, survey: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    let typed = format!("GIS_FILE_IMPORT \"{}\"", path.display());
    import_line(site, path, crs, survey, None, &typed, progress)
}

pub(crate) fn import_line(site: &Site, path: &Path, crs: Option<&str>, survey: Option<&str>, columns: Option<&[String; 2]>, typed: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    progress(format!("{} {}…", tr("Lezen", "Reading"), path.display()));
    if columns.is_none() && (survey.is_some() || crs.is_none()) {
        if let Some(export) = geoimport::read(path, &site.crs)? {
            if survey.is_some() {
                return Err(tr("Open deze Open Infra-export zonder meetpuntbeschrijving.", "Open this Open Infra export without a survey description.").into());
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            return place_export(site, &export, &emit::layer_name("GIS", stem), 1.0, &bridge::file_name(path), progress);
        }
    }
    let data = if let Some(columns) = columns {
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase();
        if !matches!(ext.as_str(), "csv" | "tsv" | "txt") {
            return Err(tr("X= en Y= zijn voor een CSV-bestand.", "X= and Y= are for a CSV file.").into());
        }
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        files::csv_preferring(&text, false, Some(columns))?
    } else {
        files::read_for_project(path, None, crs, site)?
    };
    if let Some(said) = data.needs_system(crs) {
        return Err(said.question(data.format, Some(typed), &site.crs));
    }
    let opt = FileOptions::for_file(path, &data, site, crs);
    if let Some(description) = survey {
        return crate::survey::Description::load(description)?.place_file(site, path, &data, crs);
    }
    let mut message = place(site, &data, &opt, &bridge::file_name(path), progress)?;
    if let Some([x, y]) = columns.filter(|_| crs.is_none() && !crate::gis::crs::is_geographic(&site.crs)) {
        let far = data.bounds().and_then(|bounds @ [w, s, e, n]| {
            if w < -180.0 || e > 180.0 || s < -90.0 || n > 90.0 { return None; }
            metres_outside(site, bounds, &Some)
        });
        if far.is_some_and(|metres| metres >= SHOW_KM_FROM) {
            let quote = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
            let again = format!("GIS_FILE_IMPORT {} X={} Y={} CRS=EPSG:4326", quote(&path.to_string_lossy()), quote(x), quote(y));
            message.push_str(&format!("\n{}\n{again}", tr(
                "Zijn dit lengte- en breedtegraden in WGS 84? Maak dan eerst deze import ongedaan (UNDO) en voer dit commando uit.",
                "Are these WGS 84 longitude and latitude values? If so, undo this import first (UNDO), then run this command.")));
        }
    }
    let fitting = if data.format == "GeoJSON" { crate::survey::fitting(&data, crs) } else { Vec::new() };
    Ok(match fitting.as_slice() {
        [] => message,
        ids => format!("{message} · {} SURVEY={}", tr("Als meetpunten:", "As survey points:"), ids.join(" | SURVEY=")),
    })
}

pub fn in_source_crs(path: &Path, layer: Option<&str>, data: FileData, crs: &str) -> Result<FileData, String> {
    Ok(reread_in(path, layer, &data, crs)?.unwrap_or(data))
}

pub(crate) fn reread_in(path: &Path, layer: Option<&str>, data: &FileData, crs: &str) -> Result<Option<FileData>, String> {
    let crs = crate::gis::crs::normalize(crs);
    if !matches!(data.format, "GML" | "IMRO") || data.source_crs.as_deref() == Some(crs.as_str()) {
        return Ok(None);
    }
    files::read_in(path, layer, files::Source { chosen: Some(&crs), fallback: None }).map(Some)
}

pub fn place(site: &Site, data: &FileData, opt: &FileOptions, source: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    if data.format == "IMRO" {
        if opt.clip { return Err(crate::lang::tr("IMRO-vlakken worden met volledige binnenringen ingelezen; zet bijsnijden uit.", "IMRO areas are read with complete inner rings; turn clipping off.").into()); }
        let mut plans = crate::gis::planning::Data::from_file_data(data).map_err(|e| data.report(e))?;
        plans.crs = opt.crs.clone();
        let group = bridge::file_source(Path::new(source));
        return crate::plannen::place_with_text(site, &plans, source, &group, opt.text_m, progress).map_err(|e| data.report(e));
    }
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    let f = t.unit_factor;
    crate::gis::crs::ensure(&opt.crs)?;
    let placement = crate::gis::crs::Placement::start();
    let to_site = vector::data_to_site_in(&placement, site, &opt.crs, &data.features)?;
    let stem = Path::new(source).file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let typed = opt.layer.trim();
    let generated = !opt.typed_layer && typed == emit::layer_name("GIS", stem);
    let old_base = if generated { emit::spaced_layer_name("GIS", stem) } else { typed.to_string() };
    let spaced_base = !generated && typed.contains(char::is_whitespace);
    let group = bridge::file_source(Path::new(source));
    let names = generated.then(|| bridge::ImportNames::read(&group, None)).transpose()?;
    let mut resolved = HashMap::<String, String>::new();
    let mut value_layers = bridge::ValueLayers::default();
    let renamed = if spaced_base { Default::default() } else { distinct_value_layers(&mut value_layers, typed, &old_base, opt.split_by.as_deref(), data) };
    let text_h = opt.text_m * f;
    let table_layers = if opt.per_table { table_layers(&opt.layer, &data.layers) } else { HashMap::new() };
    let table_value_layers = table_value_layers(&mut value_layers, data, opt.split_by.as_deref(), &table_layers);
    let overlong = overlong_value_layers(typed, &old_base, data.features.iter().filter_map(|feat| value_of(feat, opt.split_by.as_deref())).collect());
    let mut layers: Vec<String> = Vec::new();
    let mut chosen: Vec<(String, String)> = Vec::new();
    let mut out: Vec<EntityType> = Vec::new();
    let mut n_features = 0;
    for (i, feat) in data.features.iter().enumerate() {
        if i % 2000 == 0 {
            progress(format!("{} {}/{}…", tr("Omzetten", "Converting"), i, data.features.len()));
        }
        let (lines, points) = vector::feature_to_drawing(site, feat, &*to_site, f, opt.clip);
        let placed = !lines.is_empty() || !points.is_empty();
        placement.end_object(placed);
        if !placed {
            continue;
        }
        n_features += 1;
        let layer = match table_layer(feat, opt.split_by.as_deref(), &table_layers, &table_value_layers) {
            Some(layer) => layer,
            None => {
                let value = value_of(feat, opt.split_by.as_deref());
                let old = value.as_deref().map_or_else(|| old_base.clone(), |v| emit::spaced_layer_name(&old_base, v));
                match chosen.iter().find(|(o, _)| *o == old) {
                    _ if value.as_ref().is_some_and(|v| overlong.contains_key(v)) => overlong[&value.unwrap_or_default()].clone(),
                    Some((_, layer)) => layer.clone(),
                    None if spaced_base || (!generated && value.is_none()) => {
                        chosen.push((old.clone(), old.clone()));
                        old
                    }
                    None => {
                        let layer = match (renamed.get(&old), value.as_deref()) {
                            (Some(layer), _) => layer.clone(),
                            (None, Some(v)) => bridge::import_layer(&emit::value_layer_name(typed, v), &old),
                            (None, None) => bridge::import_layer(typed, &old),
                        };
                        chosen.push((old, layer.clone()));
                        layer
                    }
                }
            }
        };
        let layer = match &names {
            Some(names) => match resolved.get(&layer) {
                Some(previous) => previous.clone(),
                None => {
                    let chosen = names.layer(&layer)?;
                    resolved.insert(layer, chosen.clone());
                    chosen
                }
            },
            None => layer,
        };
        if !layers.contains(&layer) {
            layers.push(layer.clone());
        }
        let record = emit::feature_data(feat);
        out.extend(emit::polylines(&lines, &layer, 1.0, Some(&record)));
        out.extend(emit::markers(&points, &layer, text_h * emit::POINT_MARKER_RADIUS, Some(&record)));
        if let Some(text) = opt.label_field.as_ref().and_then(|k| feat.props.get(k)).and_then(emit::attribute_text) {
            if let Some(point) = points.first() {
                out.push(emit::text_beside_point(*point, &text, text_h, &layer, Some(&record)));
                continue;
            }
            let anchor = lines
                .iter()
                .find(|(_, stroke)| stroke.is_closed())
                .and_then(|(r, _)| vector::label_point(r))
                .or_else(|| lines.first().and_then(|(l, _)| emit::label_spot(l).map(|(p, _)| p)));
            if let Some(at) = anchor {
                let rot = if lines.iter().all(|(_, stroke)| !stroke.is_closed()) { lines.first().and_then(|(l, _)| emit::label_spot(l)).map(|(_, a)| emit::readable(a)).unwrap_or(0.0) } else { 0.0 };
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
    let refreshed = bridge::credited(&label, [source.to_owned()], || {
        value_layers.remember()?;
        for l in &layers {
            bridge::ensure_layer(l, Color::from_index(opt.aci));
        }
        bridge::refresh_import(&label, &group, out, &bridge::Delivery {
            service: bridge::Service::File,
            asked: data.features.iter().filter_map(|feat| feat.table.clone()).collect::<BTreeSet<_>>().into_iter().collect(),
            complete: data.skipped == 0 && data.warnings.is_empty(),
            labels: opt.label_field.is_some(),
            area: opt.clip.then(|| site.drawing_rect(f)),
            clipped: opt.clip,
            ..bridge::Delivery::placed(placement.position_of_a_file(opt.crs_given || data.system_is_known(), &opt.crs, &site.crs))
        })
    })?;
    bridge::zoom_extents();
    let summary = format!(
        "{} {n_features} {} ({}, {}) — {} {} {}.",
        data.format,
        tr("objecten", "features"),
        opt.crs,
        source,
        refreshed.in_drawing(),
        tr("elementen op", "entities on"),
        if layers.len() == 1 { layers[0].clone() } else { format!("{} {}", layers.len(), tr("lagen", "layers")) }
    );
    let outside = data.bounds().filter(|_| !opt.clip).and_then(|there| metres_outside(site, there, &*to_site));
    let summary = outside.map_or(summary.clone(), |metres| format!("{summary} {}", said_of_the_distance(metres)));
    Ok(data.report(refreshed.tell(summary)))
}

fn metres_outside(site: &Site, [w, s, e, n]: [f64; 4], to_site: &dyn Fn(XY) -> Option<XY>) -> Option<f64> {
    let corners = [[w, s], [e, s], [e, n], [w, n]].into_iter().map(to_site).collect::<Option<Vec<_>>>()?;
    let there = corners.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |[w, s, e, n], [x, y]| [w.min(*x), s.min(*y), e.max(*x), n.max(*y)]);
    let here = site.bbox();
    let gap = |low: usize, high: usize| (there[low] - here[high]).max(here[low] - there[high]).max(0.0);
    Some(gap(0, 2).hypot(gap(1, 3)) * site.crs_unit_in_metres()).filter(|metres| *metres >= 1.0)
}

const SHOW_KM_FROM: f64 = 2_000.0;

fn said_of_the_distance(metres: f64) -> String {
    let far = if metres < SHOW_KM_FROM { format!("{metres:.0} m") } else { format!("{} km", crate::lang::grouped((metres / 1000.0).round(), 0)) };
    crate::lang::tr_format!("Let op: dit ligt buiten je projectgebied, {far} ervandaan.", "Note: this lies outside your project area, {far} away.")
}

fn value_of(feat: &vector::Feature, split_by: Option<&str>) -> Option<String> {
    split_by.and_then(|k| feat.props.get(k)).and_then(emit::attribute_text)
}

fn table_layer(feat: &vector::Feature, split_by: Option<&str>, table_layers: &HashMap<String, String>, value_layers: &HashMap<(String, String), String>) -> Option<String> {
    let base = table_layers.get(feat.table.as_ref()?)?;
    Some(match value_of(feat, split_by) {
        Some(v) => value_layers.get(&(base.clone(), v))?.clone(),
        None => base.clone(),
    })
}

fn table_value_layers(chosen: &mut bridge::ValueLayers, data: &FileData, split_by: Option<&str>, table_layers: &HashMap<String, String>) -> HashMap<(String, String), String> {
    let mut values: BTreeMap<&String, BTreeSet<String>> = BTreeMap::new();
    for feat in &data.features {
        if let (Some(base), Some(value)) = (feat.table.as_ref().and_then(|t| table_layers.get(t)), value_of(feat, split_by)) {
            values.entry(base).or_default().insert(value);
        }
    }
    let owner = |base: &str, value: &str| format!("{base}\u{1f}{value}");
    let mut out = HashMap::new();
    let mut fitting = Vec::new();
    for (base, values) in values {
        let overlong = overlong_value_layers(base, base, values.clone());
        for value in values {
            match overlong.get(&value) {
                Some(layer) => {
                    out.insert((base.clone(), value), layer.clone());
                }
                None => fitting.push((base.clone(), value)),
            }
        }
    }
    let layers = chosen.choose(fitting.iter().map(|(base, value)| (emit::value_layer_name(base, value), owner(base, value), false)));
    out.extend(fitting.into_iter().filter_map(|(base, value)| Some((layers.get(&owner(&base, &value))?.clone(), base, value))).map(|(layer, base, value)| ((base, value), layer)));
    out
}

fn overlong_value_layers(base: &str, old_base: &str, values: BTreeSet<String>) -> HashMap<String, String> {
    let mut sharing: HashMap<String, usize> = HashMap::new();
    for v in &values {
        *sharing.entry(emit::value_layer_name(base, v)).or_default() += 1;
    }
    values
        .into_iter()
        .filter_map(|v| {
            let name = emit::overlong_value_layer(base, &v)?;
            let short = emit::value_layer_name(base, &v);
            let shared = sharing[&short] > 1;
            let drawn = || [&short, &emit::spaced_layer_name(old_base, &v)].into_iter().any(|l| bridge::layer_exists(l));
            (shared || !drawn()).then_some((v, name))
        })
        .collect()
}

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

fn with_suffix(name: &str, suffix: &str) -> String {
    let mut end = name.len().min(60 - suffix.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &name[..end])
}

pub fn place_export(site: &Site, export: &Export, fallback_layer: &str, text_m: f64, source: &str, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    progress(format!("{} {}…", tr("Terugzetten:", "Restoring:"), export.features.len()));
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
    let to_make: Vec<String> = symbols.iter().filter(|b| !present.contains(*b) && crate::basisdata::known_symbol(b)).cloned().collect();
    let rebuild = |made: &HashSet<String>| geoimport::entities(export, site, t.unit_factor, fallback_layer, text_m, &mut |name: &str| present.contains(name) || made.contains(name));
    let mut rebuilt = rebuild(&to_make.iter().cloned().collect::<HashSet<_>>())?;
    if rebuilt.entities.is_empty() {
        let mut warnings = export.warnings.clone();
        warnings.extend(rebuilt.warnings.iter().cloned());
        return Err(report(tr("geen tekenbare elementen in de export", "no drawable elements in the export").into(), &warnings));
    }
    let label = format!("GIS {source}");
    let n = rebuilt.entities.len();
    let (refreshed, n_layers, notes) = bridge::credited(&label, [source.to_owned()], || {
        let mut notes: Vec<String> = Vec::new();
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
        crate::basisdata::ensure_label_styles(&rebuilt.entities)?;
        let mut layers: Vec<String> = Vec::new();
        for c in rebuilt.entities.iter().flat_map(commons) {
            if !layers.contains(&c.layer) {
                layers.push(c.layer.clone());
            }
        }
        let mut linetypes: BTreeSet<String> = layers.iter().filter_map(|l| export.layers.get(l)).map(|s| s.linetype.clone()).collect();
        linetypes.extend(rebuilt.entities.iter().flat_map(commons).map(|c| c.linetype.clone()));
        let mut renamed: HashMap<String, String> = HashMap::new();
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
        for c in rebuilt.entities.iter_mut().flat_map(commons_mut) {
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
                Some(None) => ensure_export_layer(l, wanted.as_ref()),
                None => {
                    let existed = wanted.is_some() && bridge::layer_exists(l);
                    ensure_export_layer(l, wanted.as_ref());
                    if existed {
                        notes.push(format!(
                            "{} {l}: {}",
                            tr("laag", "layer"),
                            tr("bestond al; haar stijl bleef en kon niet met de export vergeleken worden (tekening te groot om te lezen)", "already existed; its style stayed and could not be compared with the export (drawing too large to read)")
                        ));
                    }
                }
            }
        }
        for c in rebuilt.entities.iter_mut().flat_map(commons_mut) {
            if let Some(r) = restyle.get(&c.layer) {
                r.apply(c);
            }
        }
        let refreshed = bridge::add_imported_entities(&label, &bridge::file_source(Path::new(source)), std::mem::take(&mut rebuilt.entities), export.position.clone())?;
        Ok((refreshed, layers.len(), notes))
    })?;
    bridge::zoom_extents();
    let mut message = format!(
        "{source}: {} ({} {}) — {} {} {} {}.",
        tr("Open Infra-export teruggezet", "Open Infra export restored"),
        tr("versie", "version"),
        export.version,
        refreshed.in_drawing().min(n),
        tr("elementen op", "entities on"),
        n_layers,
        tr("lagen", "layers"),
    );
    if rebuilt.without_block > 0 {
        message.push_str(&format!(
            " {} {}",
            rebuilt.without_block,
            tr("symbolen zonder blokdefinitie in deze tekening staan als cirkel (de bloknaam en de attribuutwaarden staan in de objectgegevens).", "symbols without a block definition in this drawing are drawn as circles (the block name and the attribute values are in the object data).")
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
                "bogen en cirkels gaan door hun omgerekende punten, ellipsen en splines werden polylijnen, maten en hoeken volgen de plaatselijke schaal en draaiing.",
                "arcs and circles pass through their transformed points, ellipses and splines became polylines, sizes and angles follow the local scale and rotation."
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
    Ok(report(refreshed.tell(message), &warnings))
}

fn commons(e: &EntityType) -> Vec<&EntityCommon> {
    let attributes = if let EntityType::Insert(i) = e { i.attributes.as_slice() } else { &[] };
    std::iter::once(e.common()).chain(attributes.iter().map(|a| &a.common)).collect()
}

fn commons_mut(e: &mut EntityType) -> Vec<&mut EntityCommon> {
    match e {
        EntityType::Insert(i) => std::iter::once(&mut i.common).chain(i.attributes.iter_mut().map(|a| &mut a.common)).collect(),
        e => vec![e.common_mut()],
    }
}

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

    fn apply(&self, c: &mut EntityCommon) {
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

fn report(message: String, warnings: &[String]) -> String {
    const SHOWN: usize = 20;
    let mut lines: Vec<String> = warnings.iter().take(SHOWN).cloned().collect();
    if warnings.len() > SHOWN {
        lines.push(format!("… {} {}", warnings.len() - SHOWN, tr("meldingen meer", "more warnings")));
    }
    files::report(message, &lines)
}

fn make_symbol(name: &str) -> Result<(), String> {
    if crate::nlcs::is_official_symbol(name) {
        return crate::basisdata::ensure_official_symbol(name);
    }
    let shape = survey_block_shape(name).ok_or_else(|| name.to_string())?;
    let made = crate::civiel::landmeten::ensure_symbol(&shape)?;
    if made.eq_ignore_ascii_case(name) {
        Ok(())
    } else {
        Err(made)
    }
}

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

fn same_pattern(have: &[f64], pattern: &[f64]) -> bool {
    let scale = have.iter().chain(pattern).map(|v| v.abs()).fold(0.0, f64::max);
    have.len() == pattern.len() && have.iter().zip(pattern).all(|(e, p)| (e - p).abs() <= 1e-9 * scale.max(1e-9))
}

fn ensure_export_layer(name: &str, style: Option<&LayerStyle>) {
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

fn distinct_value_layers(chosen: &mut bridge::ValueLayers, base: &str, old_base: &str, split_by: Option<&str>, data: &FileData) -> std::collections::HashMap<String, String> {
    let Some(key) = split_by else { return Default::default() };
    let values: std::collections::BTreeSet<String> = data
        .features
        .iter()
        .filter_map(|feat| feat.props.get(key))
        .filter_map(emit::attribute_text)
        .filter(|value| value.contains(|c: char| c.is_whitespace() || c == '_'))
        .collect();
    chosen.choose(values.into_iter().map(|value| {
        let spaced = value.contains(char::is_whitespace);
        (emit::value_layer_name(base, &value), emit::spaced_layer_name(old_base, &value), spaced)
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ocs_plugin_api::host::codec::{tables::Layer, CadDocument, Line};

    use super::*;
    use crate::bridge::replacement_test_host::Drawing;

    fn one_feature(props: &[(&str, &str)]) -> FileData {
        let props = props.iter().map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string()))).collect();
        let feature = vector::Feature { points: vec![[2600005.0, 1200005.0]], props, ..Default::default() };
        FileData { format: "GeoJSON", crs: Some("EPSG:2056".into()), features: vec![feature], ..Default::default() }
    }

    fn import(drawing: &Arc<Drawing>, tab_id: u64, file: &str, data: &FileData, change: impl FnOnce(&mut FileOptions)) -> String {
        let site = Site { crs: "EPSG:2056".into(), origin_e: 2600000.0, origin_n: 1200000.0, ..Site::default() };
        let mut opt = FileOptions::for_file(Path::new(file), data, &site, None);
        change(&mut opt);
        let target = bridge::Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let mut message = String::new();
        crate::settings::with_test_file(|| {
            message = bridge::with_command_context(target, Some(site.clone()), None, || place(&site, data, &opt, file, &|_| {}).unwrap());
        });
        message
    }

    fn per_value(values: &[&str]) -> FileData {
        let mut data = one_feature(&[]);
        data.features = values.iter().flat_map(|v| one_feature(&[("soort", *v)]).features).collect();
        data
    }

    fn by_hand(layer: &str) -> EntityType {
        let mut line = Line::default();
        line.common.layer = layer.into();
        EntityType::Line(line)
    }

    fn groups(drawing: &Drawing) -> Vec<(String, Vec<String>)> {
        drawing.groups.lock().unwrap().clone()
    }

    fn group(name: &str, layers: &[&str]) -> (String, Vec<String>) {
        (name.into(), layers.iter().map(|l| l.to_string()).collect())
    }

    #[test]
    fn geojson_without_a_system_keeps_project_coordinates_only_inside_the_project() {
        let path = std::env::temp_dir().join(format!("bgt-{}.geojson", std::process::id()));
        std::fs::write(&path, r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[121091.705,486995.879]}}"#).unwrap();
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let target = bridge::Target { sender: drawing.clone(), tab_id: 143_250, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let site = Site { crs: "EPSG:28992".into(), origin_e: 121100.0, origin_n: 487000.0, width: 1000.0, height: 1000.0, absolute: true, ..Site::default() };
        crate::settings::with_test_file(|| bridge::with_command_context(target, Some(site.clone()), None, || {
            let away = Site { origin_e: 155000.0, ..site.clone() };
            assert!(import_path(&away, &path, None, &|_| {}).is_err());
            import_path(&site, &path, None, &|_| {}).unwrap();
        }));
        std::fs::remove_file(path).unwrap();
        let doc = drawing.doc.lock().unwrap();
        let centres: Vec<_> = doc.model_space_entities().filter_map(|e| match e {
            EntityType::Circle(c) => Some([c.center.x, c.center.y]),
            _ => None,
        }).collect();
        assert_eq!(centres, [[121091.705, 486995.879]]);
    }

    #[test]
    fn a_file_named_like_a_source_keeps_its_own_layer_group() {
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        drawing.groups.lock().unwrap().push(group("BGT", &["B-XX-WE-RIJBAAN-G"]));
        for _ in 0..2 {
            import(&drawing, 143_201, "bgt.csv", &one_feature(&[]), |_| {});
            assert_eq!(groups(&drawing), [group("BGT", &["B-XX-WE-RIJBAAN-G"]), group("Bestand-bgt.csv", &["GIS-BGT"])]);
        }
    }

    #[test]
    fn a_reimport_per_value_draws_on_the_layer_with_spaces_from_before() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("GIS-WEGEN WEST-DICHT ASFALT")).unwrap();
        let line = doc.add_entity(by_hand("GIS-WEGEN WEST-DICHT ASFALT")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_202, "wegen west.gpkg", &per_value(&["dicht asfalt", "open asfalt"]), |opt| opt.split_by = Some("soort".into()));
        assert_eq!(groups(&drawing), [group("Bestand-wegen_west.gpkg", &["GIS-WEGEN_WEST-OPEN_ASFALT"])]);
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "GIS-WEGEN WEST-DICHT ASFALT");
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WEGEN WEST-DICHT ASFALT").count(), 2);
        assert!(!doc.layers.contains("GIS-WEGEN_WEST-DICHT_ASFALT"));
    }

    #[test]
    fn a_typed_name_like_the_default_finds_its_layer_with_spaces() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("GIS-WEGEN WEST-DICHT ASFALT")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_205, "wegen_west.gpkg", &one_feature(&[("soort", "dicht asfalt")]), |opt| {
            opt.layer = "GIS-WEGEN WEST".into();
            opt.split_by = Some("soort".into());
        });
        assert!(groups(&drawing).is_empty());
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WEGEN WEST-DICHT ASFALT").count(), 1);
        assert!(!doc.layers.contains("GIS-WEGEN_WEST-DICHT_ASFALT"));
    }

    #[test]
    fn a_reimport_with_a_typed_base_draws_on_its_layers_with_spaces() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("ONTWERP WEGEN-DICHT ASFALT")).unwrap();
        let line = doc.add_entity(by_hand("ONTWERP WEGEN-DICHT ASFALT")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_204, "wegen.gpkg", &per_value(&["dicht asfalt", "open asfalt"]), |opt| {
            opt.layer = "Ontwerp wegen".into();
            opt.split_by = Some("soort".into());
        });
        assert!(groups(&drawing).is_empty(), "{:?}", groups(&drawing));
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "ONTWERP WEGEN-OPEN ASFALT").count(), 1);
        assert!(!doc.layers.contains("ONTWERP_WEGEN-OPEN_ASFALT"));
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "ONTWERP WEGEN-DICHT ASFALT");
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "ONTWERP WEGEN-DICHT ASFALT").count(), 2);
    }

    #[test]
    fn a_first_import_draws_on_a_layer_with_a_space_as_it_is() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("Ontwerp wegen")).unwrap();
        let line = doc.add_entity(by_hand("Ontwerp wegen")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        let message = import(&drawing, 143_206, "metingen.csv", &one_feature(&[]), |opt| opt.layer = "Ontwerp wegen ".into());
        assert!(message.contains(" Ontwerp wegen. "), "{message}");
        assert!(groups(&drawing).is_empty());
        let doc = drawing.doc.lock().unwrap();
        assert!(!doc.layers.contains("Ontwerp_wegen"));
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "Ontwerp wegen");
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp wegen").count(), 2);
    }

    #[test]
    fn values_that_differ_only_in_a_space_keep_their_own_layer() {
        for (tab, values) in [(143_207, ["dicht asfalt", "dicht_asfalt"]), (143_208, ["dicht_asfalt", "dicht asfalt"])] {
            let mut doc = CadDocument::new();
            doc.layers.add(Layer::new("GIS-WEGEN-DICHT ASFALT")).unwrap();
            let drawing = Arc::new(Drawing::new(doc, false));
            import(&drawing, tab, "wegen.csv", &per_value(&values), |opt| opt.split_by = Some("soort".into()));
            assert_eq!(groups(&drawing), [group("Bestand-wegen.csv", &["GIS-WEGEN-DICHT_ASFALT"])], "{values:?}");
            let doc = drawing.doc.lock().unwrap();
            for layer in ["GIS-WEGEN-DICHT ASFALT", "GIS-WEGEN-DICHT_ASFALT"] {
                assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == layer).count(), 1, "{layer} {values:?}");
            }
        }
    }

    #[test]
    fn values_that_differ_only_in_a_space_keep_their_own_layer_in_a_new_drawing() {
        let coded = crate::bridge::coded("GIS-WEGEN-DICHT_ASFALT", "GIS-WEGEN-DICHT ASFALT", 60);
        assert_ne!(coded, "GIS-WEGEN-DICHT_ASFALT");
        for (tab, values) in [(143_210, ["dicht asfalt", "dicht_asfalt"]), (143_211, ["dicht_asfalt", "dicht asfalt"])] {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            for (round, order) in [values, [values[1], values[0]]].into_iter().enumerate() {
                import(&drawing, tab, "wegen.csv", &per_value(&order), |opt| opt.split_by = Some("soort".into()));
                let doc = drawing.doc.lock().unwrap();
                let on = |layer: &str, value: &str| {
                    let drawn: Vec<&EntityType> = doc.model_space_entities().filter(|e| e.common().layer == layer).collect();
                    drawn.len() == 1 && drawn.iter().all(|e| crate::civiel::data_value(e, "soort").as_deref() == Some(value))
                };
                assert!(on("GIS-WEGEN-DICHT_ASFALT", "dicht_asfalt"), "{values:?} round {round}");
                assert!(on(&coded, "dicht asfalt"), "{values:?} round {round}");
                assert_eq!(doc.layers.iter().filter(|l| l.name.starts_with("GIS-")).count(), 2, "{values:?} round {round}");
            }
            let mut layers = groups(&drawing).pop().unwrap().1;
            layers.sort();
            assert_eq!(layers, ["GIS-WEGEN-DICHT_ASFALT".to_string(), coded.clone()]);
        }
    }

    #[test]
    fn values_that_differ_only_in_a_space_keep_their_layer_across_imports() {
        for (tab, first, second) in [(143_213, "dicht asfalt", "dicht_asfalt"), (143_214, "dicht_asfalt", "dicht asfalt")] {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let split = |opt: &mut FileOptions| opt.split_by = Some("soort".into());
            import(&drawing, tab, "wegen.csv", &per_value(&[first]), split);
            import(&drawing, tab, "wegen.csv", &per_value(&[second]), split);
            import(&drawing, tab, "wegen.csv", &per_value(&[second, first]), split);
            let old = emit::spaced_layer_name("GIS-WEGEN", second);
            let coded = crate::bridge::coded("GIS-WEGEN-DICHT_ASFALT", &old, 60);
            let doc = drawing.doc.lock().unwrap();
            for (layer, value) in [("GIS-WEGEN-DICHT_ASFALT", first), (coded.as_str(), second)] {
                let drawn: Vec<&EntityType> = doc.model_space_entities().filter(|e| e.common().layer == layer).collect();
                assert_eq!(drawn.len(), 1, "{layer} {first:?} first");
                assert!(drawn.iter().all(|e| crate::civiel::data_value(e, "soort").as_deref() == Some(value)), "{layer} {first:?} first");
            }
            assert_eq!(doc.layers.iter().filter(|l| l.name.starts_with("GIS-")).count(), 2, "{first:?} first");
        }
    }

    #[test]
    fn a_value_with_a_space_leaves_the_layer_of_its_twin_from_before() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("GIS-WEGEN-DICHT_ASFALT")).unwrap();
        let line = doc.add_entity(by_hand("GIS-WEGEN-DICHT_ASFALT")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_215, "wegen.csv", &per_value(&["dicht asfalt"]), |opt| opt.split_by = Some("soort".into()));
        let coded = crate::bridge::coded("GIS-WEGEN-DICHT_ASFALT", "GIS-WEGEN-DICHT ASFALT", 60);
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WEGEN-DICHT_ASFALT").count(), 1);
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "GIS-WEGEN-DICHT_ASFALT");
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == coded).count(), 1);
    }

    #[test]
    fn a_typed_layer_name_with_a_space_is_drawn_as_typed() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("Ontwerp_wegen")).unwrap();
        let line = doc.add_entity(by_hand("Ontwerp_wegen")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        let message = import(&drawing, 143_203, "metingen.csv", &one_feature(&[]), |opt| opt.layer = "Ontwerp wegen".into());
        assert!(message.contains(" Ontwerp wegen. "), "{message}");
        assert!(groups(&drawing).is_empty(), "{:?}", groups(&drawing));
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp wegen").count(), 1);
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp_wegen").count(), 1);
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "Ontwerp_wegen");
    }

    #[test]
    fn local_imro_files_keep_a_layer_group_each() {
        let plan = crate::gis::planning::Data {
            crs: "EPSG:2056".into(),
            warnings: vec![],
            skipped: 0,
            objects: vec![crate::gis::planning::Object {
                id: "zone-1".into(),
                kind: "Enkelbestemming".into(),
                group: "wonen".into(),
                name: "Wonen".into(),
                geometry: serde_json::json!({"type": "Polygon", "coordinates": [[
                    [2600000.0, 1200000.0], [2600020.0, 1200000.0], [2600020.0, 1200020.0], [2600000.0, 1200020.0], [2600000.0, 1200000.0]
                ]]}),
                properties: Default::default(),
            }],
        };
        let data = plan.file_data();
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        for file in ["plan_a.gml", "plan_b.gml"] {
            import(&drawing, 143_212, file, &data, |_| {});
        }
        let names: Vec<String> = groups(&drawing).into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["Bestand-plan_a.gml", "Bestand-plan_b.gml"]);
    }

    #[test]
    fn a_typed_name_that_reads_like_the_default_is_drawn_as_typed() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("GIS-WEGEN WEST")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_216, "wegen west.csv", &one_feature(&[]), |opt| {
            opt.layer = "GIS-WEGEN_WEST".into();
            opt.typed_layer = true;
        });
        assert_eq!(groups(&drawing), [group("Bestand-wegen_west.csv", &["GIS-WEGEN_WEST"])]);
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WEGEN_WEST").count(), 1);
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "GIS-WEGEN WEST").count(), 0);
    }

    #[test]
    fn a_typed_base_without_spaces_puts_its_value_layers_in_the_group() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("ADRESSEN-OUDE WEG")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        import(&drawing, 143_217, "adressen.gpkg", &per_value(&["Hoofd straat", "Oude weg"]), |opt| {
            opt.layer = "Adressen".into();
            opt.typed_layer = true;
            opt.split_by = Some("soort".into());
        });
        assert_eq!(groups(&drawing), [group("Bestand-adressen.gpkg", &["ADRESSEN-HOOFD_STRAAT"])]);
        let doc = drawing.doc.lock().unwrap();
        for layer in ["ADRESSEN-HOOFD_STRAAT", "ADRESSEN-OUDE WEG"] {
            assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == layer).count(), 1, "{layer}");
        }
        assert!(!doc.layers.contains("ADRESSEN-HOOFD STRAAT"));
    }

    #[test]
    fn a_typed_layer_name_without_spaces_fills_the_group() {
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let message = import(&drawing, 143_209, "wegen.gpkg", &one_feature(&[]), |opt| opt.layer = "Ontwerp_wegen".into());
        assert!(message.contains(" Ontwerp_wegen. "), "{message}");
        assert_eq!(groups(&drawing), [group("Bestand-wegen.gpkg", &["Ontwerp_wegen"])]);
    }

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

    #[test]
    fn every_value_of_every_table_gets_its_own_layer_whatever_the_file_is_called() {
        let mut data = FileData { layers: vec!["lijnen".into(), "punten".into()], ..one_feature(&[]) };
        let rows = [("lijnen", "WEG"), ("lijnen", "WATER"), ("punten", "WEG"), ("punten", "A/B"), ("punten", "A-B")];
        data.features = rows
            .iter()
            .flat_map(|(table, value)| one_feature(&[("laag", *value)]).features.into_iter().map(|f| vector::Feature { table: Some((*table).into()), ..f }))
            .collect();
        for (tab_id, file, plain) in [
            (143_210, "net.gpkg", ["GIS-NET-LIJNEN-WEG", "GIS-NET-LIJNEN-WATER", "GIS-NET-PUNTEN-WEG"].as_slice()),
            (143_211, "Project Reconstruction Main Street Phase Two Final Design.gpkg", &[]),
        ] {
            let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
            let mut before = None;
            for _ in 0..2 {
                import(&drawing, tab_id, file, &data, |opt| opt.split_by = Some("laag".into()));
                let layers: BTreeSet<String> = drawing.doc.lock().unwrap().model_space_entities().map(|e| e.common().layer.to_uppercase()).collect();
                assert_eq!(layers.len(), rows.len(), "{layers:?}");
                assert!(layers.iter().all(|l| l.len() <= 60) && plain.iter().all(|l| layers.contains(*l)), "{layers:?}");
                assert!(before.replace(layers.clone()).is_none_or(|b| b == layers), "a second import draws elsewhere: {layers:?}");
            }
        }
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
        r.apply(line.common_mut());
        assert_eq!(line.common().color, Color::Index(1));
        let mut own = EntityType::Line(ocs_plugin_api::host::codec::Line::default());
        own.common_mut().color = Color::Index(3);
        r.apply(own.common_mut());
        assert_eq!(own.common().color, Color::Index(3), "an element's own colour stays");
        assert!(Restyle::between(&LayerStyle { color: "7".into(), linetype: String::new(), lineweight: None }, &layer).is_empty());
    }
}
