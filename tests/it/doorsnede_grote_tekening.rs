//! Cross sections on a drawing too large for the shared view (#61, point 6):
//! the BGT surfaces, KLIC cables and survey points along the axis must still
//! be cut, or the command must refuse.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ocs_plugin_api::host::{
    codec::{
        entities::{Face3D, LwPolyline, Point, Polyline3D},
        EntityType, Handle, Vector2, Vector3,
    },
    EntityPage, PluginRequestError, PluginRequestSender, XRecordEntry,
};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use open_infra::{bridge, civiel};

const AXIS: u64 = 0x10;

/// A drawing the host cannot share as a whole: the plugin reads it by handle
/// and, when the host supports it, by query.
struct Drawing {
    entities: Vec<EntityType>,
    queries: bool,
    added: Mutex<Vec<EntityType>>,
    /// XRecords the plugin wrote, such as the dependency graph.
    records: Mutex<HashMap<String, Vec<XRecordEntry>>>,
    /// Elements the plugin changed in place.
    updated: Mutex<Vec<EntityType>>,
}

fn bbox(e: &EntityType) -> Option<[f64; 4]> {
    let pts: Vec<[f64; 2]> = match e {
        EntityType::LwPolyline(p) => p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        EntityType::Point(p) => vec![[p.location.x, p.location.y]],
        EntityType::Face3D(f) => [f.first_corner, f.second_corner, f.third_corner, f.fourth_corner].iter().map(|v| [v.x, v.y]).collect(),
        _ => return None,
    };
    Some(pts.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]))
}

/// What the host's `query` operation answers (see Open CAD Studio
/// `entity_query`): type by DXF name, XDATA application, bounds overlap.
fn matches(e: &EntityType, q: &serde_json::Value) -> bool {
    let kind = match e {
        EntityType::LwPolyline(_) => "LWPOLYLINE",
        EntityType::Point(_) => "POINT",
        EntityType::Face3D(_) => "3DFACE",
        EntityType::Mesh(_) => "MESH",
        EntityType::Polyline3D(_) => "POLYLINE3D",
        _ => "",
    };
    if q["type"].as_str().is_some_and(|t| !t.eq_ignore_ascii_case(kind)) {
        return false;
    }
    // A layer pattern with `*` for any text, ignoring case.
    if let Some(pattern) = q["layer"].as_str() {
        let (pattern, layer) = (pattern.to_ascii_uppercase(), e.common().layer.to_ascii_uppercase());
        let parts: Vec<&str> = pattern.split('*').collect();
        let mut rest = layer.as_str();
        for (i, part) in parts.iter().enumerate() {
            match rest.find(part) {
                Some(at) if i > 0 || at == 0 => rest = &rest[at + part.len()..],
                _ => return false,
            }
        }
        if !pattern.ends_with('*') && !rest.is_empty() {
            return false;
        }
    }
    if q["xdata_app"].as_str().is_some_and(|a| e.common().extended_data.get_record(a).is_none()) {
        return false;
    }
    if let (Some(b), Some(q)) = (bbox(e), q["bounds"].as_array()) {
        let q: Vec<f64> = q.iter().filter_map(|v| v.as_f64()).collect();
        if b[2] < q[0] || b[3] < q[1] || b[0] > q[2] || b[1] > q[3] {
            return false;
        }
    }
    true
}

impl PluginRequestSender for Drawing {
    fn request(&self, request: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        Ok(match request {
            // Too large to share: the plugin falls back to reading by handle.
            PluginRequest::OpenDocumentViewV4 { .. } => PluginResponse::Error("de tekening is te groot voor de gedeelde weergave".into()),
            PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
            PluginRequest::ReadXRecord { name, .. } if name == "INDEX" && !self.records.lock().unwrap().contains_key("INDEX") => PluginResponse::XRecordEntries(Ok(vec![
                XRecordEntry::string(1, "tin\tB\t20 21"),
                XRecordEntry::string(1, "punten\t\t40"),
            ])),
            PluginRequest::ReadXRecord { name, .. } => PluginResponse::XRecordEntries(Ok(self.records.lock().unwrap().get(&name).cloned().unwrap_or_default())),
            PluginRequest::GetSelection => PluginResponse::Selection(Vec::new()),
            PluginRequest::GetEntitiesBatch { handles } => PluginResponse::GetEntitiesBatchResult(Ok(handles
                .iter()
                .map(|h| self.entities.iter().find(|e| e.common().handle == *h).cloned())
                .collect())),
            PluginRequest::QueryEntities { query } if self.queries => {
                let q: serde_json::Value = serde_json::from_str(&query).unwrap();
                let all: Vec<EntityType> = self.entities.iter().filter(|e| matches(e, &q)).cloned().collect();
                let offset = q["offset"].as_u64().unwrap_or(0) as usize;
                let limit = q["limit"].as_u64().unwrap_or(1000) as usize;
                let page: Vec<EntityType> = all.iter().skip(offset).take(limit).cloned().collect();
                let next = (offset + page.len() < all.len()).then_some((offset + page.len()) as u64);
                PluginResponse::EntityPage(Ok(EntityPage { entities: page, count: all.len() as u64, next_offset: next }))
            }
            PluginRequest::QueryEntities { .. } => PluginResponse::EntityPage(Err("query_entities is not supported by this host".into())),
            PluginRequest::AddLayer(_) => PluginResponse::OptHandle(Some(Handle::from(1000u64))),
            PluginRequest::TableOperation { .. } => PluginResponse::TableResult(Ok(Handle::from(1001u64))),
            PluginRequest::AddEntities(entities) => {
                let mut added = self.added.lock().unwrap();
                let handles = (added.len()..added.len() + entities.len()).map(|i| Handle::from(0x1000 + i as u64)).collect();
                added.extend(entities);
                PluginResponse::Handles(handles)
            }
            PluginRequest::UpdateXRecord { name, entries, .. } => {
                self.records.lock().unwrap().insert(name, entries);
                PluginResponse::XRecordUpdateResult(Ok(Handle::from(1002u64)))
            }
            PluginRequest::CreateXRecord { name, entries, .. } => {
                self.records.lock().unwrap().insert(name, entries);
                PluginResponse::XRecordCreateResult(Ok(Handle::from(1002u64)))
            }
            PluginRequest::UpdateEntitiesTransaction { entities, .. } => {
                self.updated.lock().unwrap().extend(entities);
                PluginResponse::EntityTransactionResult(Ok(()))
            }
            // A probe of a layer's lock: every layer is open.
            PluginRequest::AddEntity(_) => PluginResponse::Handle(Handle::from(0x2000u64)),
            PluginRequest::RemoveEntity { .. } | PluginRequest::ModifyLayer(_) => PluginResponse::Bool(true),
            PluginRequest::BeginUndoGroup { .. }
            | PluginRequest::EndUndoGroup
            | PluginRequest::WriteRecord { .. }
            | PluginRequest::SetDirty
            | PluginRequest::BumpGeometry
            | PluginRequest::PushInfo(_)
            | PluginRequest::PushError(_) => PluginResponse::Ok,
            other => return Err(PluginRequestError(format!("onverwacht hostverzoek: {other:?}"))),
        })
    }
}

fn polyline(handle: u64, layer: &str, pts: &[[f64; 2]], closed: bool, data: &[(&str, &str)]) -> EntityType {
    let mut p = LwPolyline::new();
    for q in pts {
        p.add_point_with_bulge(Vector2::new(q[0], q[1]), 0.0);
    }
    p.is_closed = closed;
    p.common.handle = Handle::from(handle);
    p.common.layer = layer.into();
    if !data.is_empty() {
        p.common.extended_data.add_record(bridge::object_data(data.iter().map(|(k, v)| (*k, v.to_string()))));
    }
    EntityType::LwPolyline(p)
}

/// A 100 m axis due east over flat ground at NAP +1 m. Sections every 20 m,
/// 20 m to both sides: the one at 20 m cuts a BGT road, the one at 60 m a
/// KLIC cable, the one at 80 m passes a survey point. Only the ground and
/// the survey point are in the Open Infra index; BGT and KLIC are not.
fn drawing(queries: bool) -> Drawing {
    let face = |h: u64, c: [[f64; 2]; 3]| {
        let v = |p: [f64; 2]| Vector3::new(p[0], p[1], 1.0);
        let mut f = Face3D::new(v(c[0]), v(c[1]), v(c[2]), v(c[2]));
        f.common.handle = Handle::from(h);
        f.common.layer = "B-OG-TRIANGULATIE-G".into();
        EntityType::Face3D(f)
    };
    let mut point = Point::new();
    point.location = Vector3::new(80.0, 0.5, 1.2);
    point.common.handle = Handle::from(0x40);
    point.common.layer = "B-ME-MEETPUNT-G".into();
    point.common.extended_data.add_record(bridge::object_data([("puntnummer", "101".to_string()), ("z", "1.2".to_string())]));
    Drawing {
        entities: vec![
            polyline(AXIS, "N-WE-AM-AS-G", &[[0.0, 0.0], [100.0, 0.0]], false, &[("as", "As 1")]),
            face(0x20, [[-50.0, -50.0], [150.0, -50.0], [150.0, 50.0]]),
            face(0x21, [[-50.0, -50.0], [150.0, 50.0], [-50.0, 50.0]]),
            polyline(0x30, "B-WE-RIJBAAN-V", &[[10.0, -5.0], [30.0, -5.0], [30.0, 5.0], [10.0, 5.0]], true, &[("bron", "BGT")]),
            polyline(0x31, "B-KL-LAAGSPANNING-G", &[[50.0, -30.0], [70.0, 30.0]], false, &[("bron", "KLIC"), ("thema", "laagspanning")]),
            EntityType::Point(point),
        ],
        queries,
        added: Mutex::new(Vec::new()),
        records: Mutex::new(HashMap::new()),
        updated: Mutex::new(Vec::new()),
    }
}

/// `CIV_PROFILES_UPDATE CONTROLE`.
fn check(d: Arc<Drawing>, tab: u64) -> Result<String, String> {
    let target = bridge::Target { sender: d, tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, None, None, || civiel::graaf::update(&civiel::CivielOptions::default(), &[], true, &|_| {}))
}

fn run(d: Arc<Drawing>, tab: u64) -> Result<String, String> {
    let target = bridge::Target { sender: d, tab_id: tab, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, None, None, || {
        civiel::as_profiel::cross_sections(&civiel::CivielOptions::default(), Some(Handle::from(AXIS)), Some([0.0, -200.0]), &|_| {})
    })
}

#[test]
fn large_drawing_cross_sections_cut_bgt_klic_and_survey_points() {
    let d = Arc::new(drawing(true));
    let msg = run(d.clone(), 61_601).unwrap();
    assert!(msg.contains("Gesneden: 1 BGT-vlakdelen, 1 kabel- en leidingkruisingen"), "{msg}");
    assert!(msg.contains("1 meetpunten binnen 1 m"), "{msg}");
}

#[test]
fn large_drawing_without_query_support_refuses_cross_sections() {
    let d = Arc::new(drawing(false));
    let err = run(d.clone(), 61_602).unwrap_err();
    assert!(err.contains(&open_infra::lang::tr("BGT, KLIC en meetpunten", "BGT, KLIC and survey points")), "{err}");
    assert!(d.added.lock().unwrap().is_empty(), "er is toch een onvolledige doorsnede getekend");
}

#[test]
fn large_drawing_check_sees_a_moved_cable() {
    // The cable is not in the index: the check must read it around the axis,
    // as the cross sections did (#61, point 5).
    let d = Arc::new(drawing(true));
    run(d.clone(), 61_603).unwrap();
    let msg = check(d.clone(), 61_604).unwrap();
    assert!(msg.contains(open_infra::lang::tr("alle actueel", "all up to date")), "{msg}");
    let mut moved = drawing(true);
    *moved.records.lock().unwrap() = d.records.lock().unwrap().clone();
    let cable = moved.entities.iter_mut().find(|e| e.common().handle == Handle::from(0x31u64)).unwrap();
    *cable = polyline(0x31, "B-KL-LAAGSPANNING-G", &[[55.0, -30.0], [75.0, 30.0]], false, &[("bron", "KLIC"), ("thema", "laagspanning")]);
    let msg = check(Arc::new(moved), 61_605).unwrap();
    assert!(msg.contains("KLIC"), "{msg}");
}

#[test]
fn large_drawing_check_refuses_without_query_support() {
    let d = Arc::new(drawing(true));
    run(d.clone(), 61_606).unwrap();
    let blind = drawing(false);
    *blind.records.lock().unwrap() = d.records.lock().unwrap().clone();
    let err = check(Arc::new(blind), 61_607).unwrap_err();
    assert!(err.contains(open_infra::lang::tr("gesneden objecten", "cut objects")), "{err}");
}

#[test]
fn cross_section_graphics_stay_out_of_the_map_export_and_the_quantities() {
    // CIV_CROSS_SECTIONS draws each section's axis on AM-AS and its ground
    // trace on GW-MAAIVELD, inside the section frames beside the project. A
    // second survey point lies 0.2 m inside the edge of the section at 80 m:
    // its mark there reaches past the frame.
    let mut drawing = drawing(true);
    let mut edge = Point::new();
    edge.location = Vector3::new(80.0, 19.8, 1.1);
    edge.common.handle = Handle::from(0x41u64);
    edge.common.layer = "B-ME-MEETPUNT-G".into();
    edge.common.extended_data.add_record(bridge::object_data([("puntnummer", "103".to_string()), ("z", "1.1".to_string())]));
    drawing.entities.push(EntityType::Point(edge));
    let d = Arc::new(drawing);
    run(d.clone(), 61_608).unwrap();
    let mut doc = ocs_plugin_api::host::codec::CadDocument::new();
    for e in d.entities.iter().chain(d.added.lock().unwrap().iter()) {
        let _ = doc.add_entity(e.clone());
    }
    // A section frame; next to it a surveyed point and above it a kerb: real objects.
    let frame = d.added.lock().unwrap().iter().filter(|e| e.common().layer.contains("PROFIELBALK")).find_map(|e| match e {
        EntityType::LwPolyline(p) if p.vertices.len() >= 4 => bbox(e),
        _ => None,
    }).unwrap();
    let mut point = Point::new();
    point.location = Vector3::new(frame[0] - 2.0, (frame[1] + frame[3]) / 2.0, 1.1);
    point.common.layer = "B-ME-MEETPUNT-G".into();
    point.common.extended_data.add_record(bridge::object_data([("puntnummer", "102".to_string())]));
    let _ = doc.add_entity(EntityType::Point(point));
    let _ = doc.add_entity(polyline(0, "B-WE-BANDEN-G", &[[frame[0] + 1.0, frame[3] + 1.0], [frame[0] + 5.0, frame[3] + 1.0]], false, &[]));
    // A ground trace in the frame as an older version drew it, without a mark.
    let (cx, cy) = ((frame[0] + frame[2]) / 2.0, (frame[1] + frame[3]) / 2.0);
    let old_handle = doc.add_entity(polyline(0, "B-GW-MAAIVELD-G", &[[cx - 1.0, cy], [cx + 1.0, cy]], false, &[])).unwrap();
    // A sewer profile's last shaft, across the frame's right edge (CIV_SEWER).
    let (x, y) = (frame[2], (frame[1] + frame[3]) / 2.0);
    let shaft = polyline(0, "B-RI-PUT-G", &[[x - 0.5, y], [x + 0.5, y], [x + 0.5, y + 3.0], [x - 0.5, y + 3.0]], true, &[("rioolprofiel", "R1"), ("rol", "profiel")]);
    let _ = doc.add_entity(shaft);
    let mut site = open_infra::gis::site::Site::default();
    site.crs = "EPSG:28992".into();
    site.set_origin(155000.0, 463000.0);
    site.absolute = false;
    site.width = 300.0;
    site.height = 120.0;
    let open_infra::geoexport::Report { features: feats, unmarked_in_frames: unmarked, .. } = open_infra::geoexport::features_reporting(&doc, &site, 1.0, &Default::default());
    let q = open_infra::hoeveelheden::compute(&doc, 1.0, None);
    let on = |object: &str| feats.iter().filter(|f| f.props["laag"].contains(object)).count();
    assert_eq!(on("AM-AS"), 1, "only the axis in plan is a map feature");
    // Of the ground traces only the unmarked one, as before, and named.
    assert_eq!(on("MAAIVELD"), 1, "a plotted ground trace is no map feature");
    assert_eq!(unmarked, [format!("{:X}", old_handle.value())]);
    let survey = feats.iter().filter(|f| f.props["laag"].contains("MEETPUNT"));
    assert_eq!(survey.clone().count(), 3, "the survey points, not their marks in the sections");
    assert!(survey.clone().all(|f| matches!(f.geom, open_infra::geoexport::Geom::Point(_))));
    assert_eq!(on("BANDEN"), 1, "a kerb above a frame is a map feature");
    assert_eq!(on("RI-PUT"), 0, "a shaft drawn in a profile is no map feature");
    let count = |object: &str| q.rows.iter().filter(|r| r.layer.contains(object)).map(|r| r.count).sum::<usize>();
    assert_eq!((count("MEETPUNT"), count("BANDEN"), count("RI-PUT")), (3, 1, 0));
    let length = |object: &str| q.rows.iter().filter(|r| r.layer.contains(object)).map(|r| r.length).sum::<f64>();
    assert!((length("AM-AS") - 100.0).abs() < 1e-6, "axis length {}", length("AM-AS"));
    assert!((length("MAAIVELD") - 2.0).abs() < 1e-6, "ground length {}", length("MAAIVELD"));
}

/// Two surveys of one street, R1 0.5 m above R0, each a mesh and an outline
/// with the same delivery id; a copy of R0 200 m east and a CityGML relief
/// 300 m east. Only the two surveys' meshes are in the index.
fn surveys() -> Drawing {
    let mesh = |handle: u64, name: &str, id: &str, x0: f64, z: f64, extra: &[(&str, &str)]| -> Vec<EntityType> {
        let mut pairs: Vec<(&str, String)> = vec![("terrein", name.into()), ("oi.terrain.v1.id", id.into()), ("bron", format!("{name}.xml")), ("punten", "4".into()), ("driehoeken", "2".into())];
        pairs.extend(extra.iter().map(|(k, v)| (*k, v.to_string())));
        let record = bridge::object_data(pairs.iter().map(|(k, v)| (*k, v.clone())));
        let mut m = civiel::model3d::MeshBuilder::default();
        let p = |x: f64, y: f64| [x0 + x, y, z];
        m.tri(p(0.0, 0.0), p(100.0, 0.0), p(100.0, 50.0));
        m.tri(p(0.0, 0.0), p(100.0, 50.0), p(0.0, 50.0));
        let mut out = m.finish("B-XX-OG-TRIANGULATIE-G", None, Some(&record));
        out[0].common_mut().handle = Handle::from(handle);
        let mut outline = Polyline3D::from_points(vec![Vector3::new(x0, 0.0, z), Vector3::new(x0 + 100.0, 0.0, z), Vector3::new(x0 + 100.0, 50.0, z), Vector3::new(x0, 50.0, z)]);
        outline.flags.closed = true;
        outline.common.handle = Handle::from(handle + 1);
        outline.common.layer = "B-XX-OG-GRENS-G".into();
        outline.common.extended_data.add_record(record);
        out.push(EntityType::Polyline3D(outline));
        out
    };
    let mut entities = Vec::new();
    entities.extend(mesh(0x50, "Inmeting R0", "r0", 0.0, 2.0, &[]));
    entities.extend(mesh(0x52, "Inmeting R1", "r1", 0.0, 2.5, &[]));
    // COPY 200,0 of R0's mesh and outline: the same object data.
    let copy = mesh(0x70, "Inmeting R0", "r0", 200.0, 2.0, &[]);
    entities.extend(copy);
    // A CityGML relief: its own object data, no delivery id.
    let mut relief = civiel::model3d::MeshBuilder::default();
    relief.tri([300.0, 0.0, 1.0], [400.0, 0.0, 1.0], [400.0, 50.0, 1.0]);
    let record = bridge::object_data([("bron", "CityGML".to_string()), ("objecttype", "ReliefFeature".to_string())]);
    let mut relief = relief.finish("B-XX-OG-TRIANGULATIE-G", None, Some(&record));
    relief[0].common_mut().handle = Handle::from(0x60u64);
    entities.extend(relief);
    let records = HashMap::from([("INDEX".to_string(), vec![XRecordEntry::string(1, "tin\tB\t50 52")])]);
    Drawing { entities, queries: true, added: Mutex::new(Vec::new()), records: Mutex::new(records), updated: Mutex::new(Vec::new()) }
}

#[test]
fn large_drawing_reads_and_moves_every_part_of_the_existing_ground() {
    let d = Arc::new(surveys());
    let target = bridge::Target { sender: d.clone(), tab_id: 61_620, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    bridge::with_command_context(target, None, None, || {
        let doc = civiel::document(&["tin"], &[]).unwrap();
        let mut ground = civiel::levering::Ground::read(&doc, &['B']).unwrap();
        // The relief and the copy are ground, though not in the index.
        assert_eq!(ground.sample([350.0, 10.0]).map(|h| h.1), Some(1.0), "the CityGML relief is not read");
        assert_eq!(ground.sample([250.0, 10.0]).map(|h| h.1), Some(2.0), "the copied survey is not read");
        // By name the original and its copy cannot be told apart: the
        // designer is asked for a handle, and the original's goes.
        let by_name = civiel::levering::revise("Inmeting R1", "Inmeting R0").unwrap_err();
        assert!(by_name.contains("50") && by_name.contains("70"), "{by_name}");
        civiel::levering::revise("Inmeting R1", "50").unwrap();
    });
    let updated = d.updated.lock().unwrap();
    let layer = |h: u64| updated.iter().find(|e| e.common().handle == Handle::from(h)).map(|e| e.common().layer.clone());
    // R0's mesh and its outline go to the V layers; the copy is its own
    // survey and stays.
    assert_eq!(layer(0x50).as_deref(), Some("V-XX-OG-TRIANGULATIE-G"));
    assert_eq!(layer(0x51).as_deref(), Some("V-XX-OG-GRENS-G"), "the outline of the replaced survey stays current");
    assert_eq!((layer(0x70), layer(0x71)), (None, None), "the copy of R0 was replaced with it");
}
