//! Local GIS files into the drawing (GeoJSON, Shapefile, GeoPackage,
//! KML/KMZ, GPX, CSV), with each feature's attributes as object data
//! (XDATA `OPENINFRA`), like the base data imports.

use std::path::Path;

use ocs_plugin_api::host::codec::{Color, EntityType};

use crate::bridge;
use crate::emit;
use crate::gis::files::{self, FileData};
use crate::gis::site::Site;
use crate::gis::vector;
use crate::lang::tr;

#[derive(Clone, Debug)]
pub struct FileOptions {
    /// The data's CRS (`EPSG:xxxx`).
    pub crs: String,
    /// Base layer name; with `split_by`, one layer per value of that attribute.
    pub layer: String,
    /// `layer` was typed, not the default named after the file: drawn on
    /// as typed, also when it reads like the default (review round 5 of
    /// #149, remark 3).
    pub typed_layer: bool,
    pub split_by: Option<String>,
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
            typed_layer: false,
            split_by: None,
            label_field: None,
            aci: 3,
            text_m: 1.0,
            clip: false,
        }
    }
}

/// Read a file and draw it.
pub fn import_path(site: &Site, path: &Path, crs: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    progress(format!("{} {}…", tr("Lezen", "Reading"), path.display()));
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
        let group = bridge::file_source(Path::new(source));
        return crate::plannen::place_with_text(site, &plans, source, &group, opt.text_m, progress).map_err(|e| data.report(e));
    }
    let t = bridge::target().ok_or_else(|| tr("geen tekening actief — klik in Open CAD Studio op een knop van het GIS-tabblad", "no drawing active — click a button of the GIS tab in Open CAD Studio").to_string())?;
    let f = t.unit_factor;
    crate::gis::crs::ensure(&opt.crs)?;
    let to_site = vector::data_to_site(site, &opt.crs, &data.features)?;
    let stem = Path::new(source).file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    // The default layer, named after the file, has no spaces, so its layer
    // group can name it (#143); a drawing from before #143 has it with the
    // spaces of the file's name. A layer name the user typed is drawn on
    // exactly as typed, as on main: cleaning it could land on someone's
    // own layer (`Ontwerp wegen` on `Ontwerp_wegen`) and put that in the
    // import's group. One with a space stays out of the group, with the
    // layers per value after it. After a typed name without a space, the
    // value's part has no spaces either, as after the default, so those
    // layers are in the group too.
    let typed = opt.layer.trim();
    let generated = !opt.typed_layer && typed == emit::layer_name("GIS", stem);
    let old_base = if generated { emit::spaced_layer_name("GIS", stem) } else { typed.to_string() };
    let spaced_base = !generated && typed.contains(char::is_whitespace);
    // A file is its own source, by its name with the extension: `wegen.csv`
    // and `wegen.gpkg` are two sources, each with its own group (#143).
    let group = bridge::file_source(Path::new(source));
    let renamed = if spaced_base { Default::default() } else { distinct_value_layers(typed, &old_base, opt.split_by.as_deref(), data) };
    let text_h = opt.text_m * f;
    let mut layers: Vec<String> = Vec::new();
    // Each value's layer from before #143, with the layer drawn on.
    let mut chosen: Vec<(String, String)> = Vec::new();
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
        let value = opt.split_by.as_ref().and_then(|k| feat.props.get(k)).and_then(emit::attribute_text);
        let old = value.as_deref().map_or_else(|| old_base.clone(), |v| emit::spaced_layer_name(&old_base, v));
        let layer = match chosen.iter().find(|(o, _)| *o == old) {
            Some((_, layer)) => layer.clone(),
            None if spaced_base || (!generated && value.is_none()) => {
                chosen.push((old.clone(), old.clone()));
                old
            }
            None => {
                let layer = match (renamed.get(&old), value.as_deref()) {
                    // Chosen already, the layer from before #143 included
                    // ([`bridge::value_layers`]). Not again: for a value
                    // without a space (`dicht_asfalt`) that layer has the
                    // name without spaces, so a layer another value drew
                    // there would pass for it.
                    (Some(layer), _) => layer.clone(),
                    (None, Some(v)) => bridge::import_layer(&emit::value_layer_name(typed, v), &old),
                    (None, None) => bridge::import_layer(typed, &old),
                };
                chosen.push((old, layer.clone()));
                layer
            }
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
        bridge::add_imported_entities(&label, &group, out)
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

/// The layer per value of `split_by` without spaces, for each value whose
/// name another value can share: one with a space or an underscore
/// (`dicht asfalt`, `dicht_asfalt`). They had a layer each before #143 and
/// keep one each, in every import: the name goes to the value that first
/// drew on it, another ends in a code of its layer from before #143
/// (`GIS-WEGEN-DICHT_ASFALT-1A2B3C`), see [`bridge::value_layers`]. Whatever
/// else the file holds, and in whatever order (#143). By that layer from
/// before #143.
fn distinct_value_layers(base: &str, old_base: &str, split_by: Option<&str>, data: &FileData) -> std::collections::HashMap<String, String> {
    let Some(key) = split_by else { return Default::default() };
    let values: std::collections::BTreeSet<String> = data
        .features
        .iter()
        .filter_map(|feat| feat.props.get(key))
        .filter_map(emit::attribute_text)
        .filter(|value| value.contains(|c: char| c.is_whitespace() || c == '_'))
        .collect();
    bridge::value_layers(values.into_iter().map(|value| {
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

    /// One point at the site, with `props`.
    fn one_feature(props: &[(&str, &str)]) -> FileData {
        let props = props.iter().map(|(k, v)| (k.to_string(), serde_json::Value::String(v.to_string()))).collect();
        let feature = vector::Feature { points: vec![[2600005.0, 1200005.0]], props, ..Default::default() };
        FileData { format: "GeoJSON", crs: Some("EPSG:2056".into()), features: vec![feature], ..Default::default() }
    }

    /// Import `file` with the dialog's options, as `change` sets them.
    fn import(drawing: &Arc<Drawing>, tab_id: u64, file: &str, data: &FileData, change: impl FnOnce(&mut FileOptions)) -> String {
        let site = Site { crs: "EPSG:2056".into(), origin_e: 2600000.0, origin_n: 1200000.0, ..Site::default() };
        let mut opt = FileOptions::for_file(Path::new(file), data, &site);
        change(&mut opt);
        let target = bridge::Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None, writes: Default::default() };
        let mut message = String::new();
        crate::settings::with_test_file(|| {
            message = bridge::with_command_context(target, Some(site.clone()), None, || place(&site, data, &opt, file, &|_| {}).unwrap());
        });
        message
    }

    /// One point per value of `soort`.
    fn per_value(values: &[&str]) -> FileData {
        let mut data = one_feature(&[]);
        data.features = values.iter().flat_map(|v| one_feature(&[("soort", *v)]).features).collect();
        data
    }

    /// A line someone drew on `layer`.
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

    /// A file named like a fixed source keeps its own layer group, also when
    /// imported again: OCS compares group names without case, and `bgt.csv`
    /// is not BGT (#143).
    #[test]
    fn a_file_named_like_a_source_keeps_its_own_layer_group() {
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        drawing.groups.lock().unwrap().push(group("BGT", &["B-XX-WE-RIJBAAN-G"]));
        for _ in 0..2 {
            import(&drawing, 143_201, "bgt.csv", &one_feature(&[]), |_| {});
            assert_eq!(groups(&drawing), [group("BGT", &["B-XX-WE-RIJBAAN-G"]), group("Bestand-bgt.csv", &["GIS-BGT"])]);
        }
    }

    /// A drawing from before #143 has a layer per value with the spaces of
    /// the file's name: a re-import draws on it as it is, as on main, and a
    /// layer group cannot hold it. A new value gets a layer without spaces,
    /// in the group. No layer is renamed (#143).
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

    /// A typed layer name that, cleaned, is the file's default: the import
    /// draws on the name as typed (#143).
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

    /// A layer name typed with a space and a layer per value: a re-import
    /// draws on the layer an import from before #143 made from that name,
    /// spaces and all, also with someone's own drawing on it (#143).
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

    /// A first import onto a typed layer name with a space (and one after
    /// it) where someone drew by hand: the import draws on that layer, as on
    /// main; it keeps its name and stays out of the layer group (#143).
    #[test]
    fn a_first_import_draws_on_a_layer_with_a_space_as_it_is() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("Ontwerp wegen")).unwrap();
        let line = doc.add_entity(by_hand("Ontwerp wegen")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        let message = import(&drawing, 143_206, "metingen.csv", &one_feature(&[]), |opt| opt.layer = "Ontwerp wegen ".into());
        assert!(message.ends_with("Ontwerp wegen."), "{message}");
        assert!(groups(&drawing).is_empty());
        let doc = drawing.doc.lock().unwrap();
        assert!(!doc.layers.contains("Ontwerp_wegen"));
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "Ontwerp wegen");
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp wegen").count(), 2);
    }

    /// Two values that differ only in a space and an underscore: the one
    /// whose layer from before #143 exists draws on it, the other on its own
    /// layer without spaces, whichever comes first in the file (#143).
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

    /// Review round 4 of #149, item 3: in a drawing without their layers
    /// from before #143, `dicht asfalt` and `dicht_asfalt` keep a layer
    /// each, as on main: `dicht_asfalt` the name without spaces, `dicht
    /// asfalt` that name with a code. The same layers in either row order
    /// and when imported again, without a layer for nothing.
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
                    drawn.len() == round + 1 && drawn.iter().all(|e| crate::civiel::data_value(e, "soort").as_deref() == Some(value))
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

    /// Review round 5 of #149, item 3: `dicht asfalt` and `dicht_asfalt`
    /// imported apart keep a layer each, as on main, and a later import
    /// with both keeps each on the layer it had: the first to draw on the
    /// name without spaces keeps it, the other has it with a code.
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
                assert_eq!(drawn.len(), 2, "{layer} {first:?} first");
                assert!(drawn.iter().all(|e| crate::civiel::data_value(e, "soort").as_deref() == Some(value)), "{layer} {first:?} first");
            }
            assert_eq!(doc.layers.iter().filter(|l| l.name.starts_with("GIS-")).count(), 2, "{first:?} first");
        }
    }

    /// A drawing from before #143 with the layer of `dicht_asfalt`: a new
    /// `dicht asfalt` gets a layer of its own, as on main, not that one.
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

    /// A layer name typed with a space is drawn on as typed, as on main,
    /// also when the drawing has someone's own work on the same name with an
    /// underscore: that layer stays as it is and out of the import's layer
    /// group (#143).
    #[test]
    fn a_typed_layer_name_with_a_space_is_drawn_as_typed() {
        let mut doc = CadDocument::new();
        doc.layers.add(Layer::new("Ontwerp_wegen")).unwrap();
        let line = doc.add_entity(by_hand("Ontwerp_wegen")).unwrap();
        let drawing = Arc::new(Drawing::new(doc, false));
        let message = import(&drawing, 143_203, "metingen.csv", &one_feature(&[]), |opt| opt.layer = "Ontwerp wegen".into());
        assert!(message.ends_with("Ontwerp wegen."), "{message}");
        assert!(groups(&drawing).is_empty(), "{:?}", groups(&drawing));
        let doc = drawing.doc.lock().unwrap();
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp wegen").count(), 1);
        assert_eq!(doc.model_space_entities().filter(|e| e.common().layer == "Ontwerp_wegen").count(), 1);
        assert_eq!(doc.get_entity(line).unwrap().common().layer, "Ontwerp_wegen");
    }

    /// Review round 5 of #149, item 4: two local IMRO files are a source
    /// each, by their name with the extension, like any other local file;
    /// they do not share the planning service's layer group.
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

    /// Review round 5 of #149, remark 3: the default's name typed for
    /// `wegen west.csv` in a drawing with `GIS-WEGEN WEST` is drawn on as
    /// typed, in the file's layer group, not on the layer with a space.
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

    /// Review round 1 of #149 (new process), item 4: after a typed layer
    /// name without a space, a value's layer has no spaces either, so it is
    /// in the file's layer group; one from before #143 with the value's
    /// spaces is drawn on as it is (#143).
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

    /// A typed layer name without spaces is the user's choice of layer: the
    /// import draws on it and puts it in its layer group (#143).
    #[test]
    fn a_typed_layer_name_without_spaces_fills_the_group() {
        let drawing = Arc::new(Drawing::new(CadDocument::new(), false));
        let message = import(&drawing, 143_209, "wegen.gpkg", &one_feature(&[]), |opt| opt.layer = "Ontwerp_wegen".into());
        assert!(message.ends_with("Ontwerp_wegen."), "{message}");
        assert_eq!(groups(&drawing), [group("Bestand-wegen.gpkg", &["Ontwerp_wegen"])]);
    }
}
