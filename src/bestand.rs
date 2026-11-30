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
            crs: data.crs.clone().unwrap_or_else(|| site.crs.clone()),
            layer: emit::layer_name("GIS", stem),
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
    let stem = Path::new(source).file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    // The default layer, named after the file, has no spaces, so its layer
    // group can name it (#143); a drawing from before #143 has it with the
    // spaces of the file's name. A layer name the user typed is drawn on
    // exactly as typed, as on main: cleaning it could land on someone's
    // own layer (`Ontwerp wegen` on `Ontwerp_wegen`) and put that in the
    // import's group. One with a space stays out of the group.
    let typed = opt.layer.trim();
    let generated = typed == emit::layer_name("GIS", stem);
    let old_base = emit::spaced_layer_name("GIS", stem);
    // A file is its own source, by its name with the extension: `wegen.csv`
    // and `wegen.gpkg` are two sources, each with its own group (#143).
    let group = bridge::file_source(Path::new(source));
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
        let old = match (&value, generated) {
            (Some(v), true) => emit::spaced_layer_name(&old_base, v),
            (None, true) => old_base.clone(),
            (Some(v), false) => emit::spaced_layer_name(typed, v),
            (None, false) => typed.to_string(),
        };
        let layer = match chosen.iter().find(|(o, _)| *o == old) {
            Some((_, layer)) => layer.clone(),
            None if !generated => {
                let layer = value.as_deref().map_or_else(|| typed.to_string(), |v| emit::spaced_layer_name(typed, v));
                chosen.push((old, layer.clone()));
                layer
            }
            None => {
                let layer = bridge::import_layer(&value.as_deref().map_or_else(|| typed.to_string(), |v| emit::layer_name(typed, v)), &old);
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
        let target = bridge::Target { sender: drawing.clone(), tab_id, unit_factor: 1.0, doc_path: None };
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
