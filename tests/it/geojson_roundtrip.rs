//! Eigen GeoJSON via de echte bestandsimport opnieuw exporteren zonder attribuutverlies.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use ocs_plugin_api::host::{codec::{CadDocument, EntityType, Handle}, PluginRequestError, PluginRequestSender, XRecordEntry};
use ocs_plugin_api::ipc::protocol::{PluginRequest as Q, PluginResponse as A};
use open_infra::{bestand, bridge, geoexport::{self, GeoFeature, Geom, Options}, gis::site::Site};

/// The entities, and the records the import keeps (the layers it locked).
#[derive(Default)]
struct Drawing(Mutex<Vec<EntityType>>, Mutex<HashMap<String, Vec<XRecordEntry>>>);
impl PluginRequestSender for Drawing {
    fn request(&self, req: Q) -> Result<A, PluginRequestError> {
        Ok(match req {
            Q::AddLayer(_) => A::OptHandle(Some(Handle::from(1000u64))),
            Q::BeginUndoGroup { .. } | Q::EndUndoGroup | Q::SetDirty | Q::BumpGeometry => A::Ok,
            // The import's layer group (#143).
            Q::RunCommand { request: ocs_plugin_api::host::CommandRequest::RunQuiet { .. } } => A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() })),
            Q::ModifyLayer(config) if config.locked == Some(true) => A::Bool(true),
            Q::AddEntities(entities) => {
                let mut all = self.0.lock().unwrap();
                let mut handles = Vec::new();
                for mut e in entities {
                    let handle = Handle::from(all.len() as u64 + 1);
                    e.common_mut().handle = handle;
                    handles.push(handle);
                    all.push(e);
                }
                A::Handles(handles)
            }
            // Imported entities already carry the same object data; this
            // second write registers its application with the real host.
            Q::WriteRecord { handle, .. } => {
                assert!(self.0.lock().unwrap().iter().any(|e| e.common().handle == handle));
                A::Bool(true)
            }
            Q::ReadXRecord { name, .. } => A::XRecordEntries(Ok(self.1.lock().unwrap().get(&name).cloned().unwrap_or_default())),
            Q::UpdateXRecord { name, entries, .. } => match self.1.lock().unwrap().get_mut(&name) {
                Some(slot) => {
                    *slot = entries;
                    A::XRecordUpdateResult(Ok(Handle::from(1002u64)))
                }
                None => A::XRecordUpdateResult(Err("no such record".into())),
            },
            Q::CreateXRecord { name, entries, .. } => {
                self.1.lock().unwrap().insert(name, entries);
                A::XRecordCreateResult(Ok(Handle::from(1002u64)))
            }
            Q::RunCommand { request: ocs_plugin_api::host::CommandRequest::Run { line } } => {
                assert_eq!(line, "ZOOMEXTENTS");
                A::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
            }
            other => return Err(PluginRequestError(format!("onverwacht verzoek: {other:?}"))),
        })
    }
}

/// A GeoJSON with a height property but without the Open Infra marker goes
/// through the plain GIS import: its heights stay object data.
#[test]
fn own_geojson_import_can_be_exported_again_without_replacing_its_source_heights() {
    let mut site = Site::default();
    site.crs = "EPSG:4326".into();
    site.absolute = true;
    let input = GeoFeature { geom: Geom::Line(vec![[4.0, 52.0, -2.25], [4.1, 52.1, -2.15]]),
        props: BTreeMap::from([("naam".into(), "originele lijn".into())]) };
    let mut first: serde_json::Value = serde_json::from_str(&geoexport::geojson(&[input], &site, &Default::default()).unwrap()).unwrap();
    first.as_object_mut().unwrap().remove("openinfra");
    let first = first.to_string();
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("oi-geojson-{}-{nonce}.geojson", std::process::id()));
    std::fs::write(&path, &first).unwrap();
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 119001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, Some(site.clone()), None, || {
        bestand::import_path(&site, &path, None, &|_| {}).unwrap();
    });
    let _ = std::fs::remove_file(&path);
    let mut doc = CadDocument::new();
    for e in drawing.0.lock().unwrap().iter() { doc.add_entity(e.clone()).unwrap(); }
    let imported = geoexport::features(&doc, &site, 1.0, &Options::default());
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].props["openaec:project_z"], "[-2.25,-2.15]");
    let second: serde_json::Value = serde_json::from_str(&geoexport::geojson(&imported, &site, &Default::default()).unwrap()).unwrap();
    assert_eq!(second["openaec:project_z_property"], "openaec:project_z_1");
    let props = &second["features"][0]["properties"];
    assert_eq!(props["naam"], "originele lijn");
    assert_eq!(props["openaec:project_z"], "[-2.25,-2.15]", "eerdere hoogten blijven behouden");
    // The existing reader imports XY geometry. Its current zero heights
    // are distinct from the source height attribute, never substituted for it.
    assert_eq!(props["openaec:project_z_1"], serde_json::json!([0.0, 0.0]));
    assert!(second["features"][0]["geometry"]["coordinates"].as_array().unwrap().iter().all(|p| p.as_array().unwrap().len() == 2));
}

/// With the marker, the same file is put back as a drawing: the heights
/// return to the geometry, and a second export carries them as heights.
#[test]
fn own_marked_geojson_comes_back_with_its_heights_in_the_geometry() {
    let mut site = Site::default();
    site.crs = "EPSG:4326".into();
    site.absolute = true;
    let input = GeoFeature { geom: Geom::Line(vec![[4.0, 52.0, -2.25], [4.1, 52.1, -2.15]]),
        props: BTreeMap::from([("naam".into(), "originele lijn".into())]) };
    let first = geoexport::geojson(&[input], &site, &Default::default()).unwrap();
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("oi-geojson-marked-{}-{nonce}.geojson", std::process::id()));
    std::fs::write(&path, &first).unwrap();
    let drawing = Arc::new(Drawing::default());
    let target = bridge::Target { sender: drawing.clone(), tab_id: 119002, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, Some(site.clone()), None, || {
        bestand::import_path(&site, &path, None, &|_| {}).unwrap();
    });
    let _ = std::fs::remove_file(&path);
    let mut doc = CadDocument::new();
    for e in drawing.0.lock().unwrap().iter() { doc.add_entity(e.clone()).unwrap(); }
    let imported = geoexport::features(&doc, &site, 1.0, &Options::default());
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].props["naam"], "originele lijn");
    assert!(!imported[0].props.contains_key("openaec:project_z"), "heights are geometry again, not object data");
    let second: serde_json::Value = serde_json::from_str(&geoexport::geojson(&imported, &site, &Default::default()).unwrap()).unwrap();
    assert_eq!(second["openaec:project_z_property"], "openaec:project_z");
    assert_eq!(second["features"][0]["properties"]["openaec:project_z"], serde_json::json!([-2.25, -2.15]));
}
