use std::sync::Mutex;
use ocs_plugin_api::host::{codec::{CadDocument, EntityType, Handle}, LayerConfig, PluginRequestError, PluginRequestSender, TableOperation};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::shm::{DocumentSnapshotStore, DocumentViewDataV4};

#[derive(Default)]
pub struct Drawing {
    pub entities: Mutex<Vec<EntityType>>,
    pub removed: Mutex<Vec<Handle>>,
    pub undo: Mutex<Vec<String>>,
    pub layers: Mutex<Vec<String>>,
    pub layer_configs: Mutex<Vec<LayerConfig>>,
    pub blocks: Mutex<Vec<String>>,
    pub block_changes: Mutex<Vec<String>>,
    pub linetypes: Mutex<Vec<(String, Vec<f64>)>>,
    pub outside_group: Mutex<Vec<String>>,
    group: Mutex<bool>,
    tables: Mutex<Option<(DocumentSnapshotStore<DocumentViewDataV4>, CadDocument)>>,
    pub unexpected: Mutex<Vec<String>>,
}

impl Drawing {
    pub fn standing(&self) -> Vec<EntityType> {
        let removed = self.removed.lock().unwrap();
        self.entities.lock().unwrap().iter().zip(1u64..).filter(|(_, at)| !removed.contains(&Handle::from(*at))).map(|(entity, at)| {
            let mut entity = entity.clone();
            entity.common_mut().handle = Handle::from(at);
            entity
        }).collect()
    }

    #[allow(dead_code)]
    pub fn with_tables(tab_id: u64, doc: CadDocument) -> Drawing {
        let document = ocs_plugin_api::host::Document::from(doc);
        let mut view = DocumentSnapshotStore::new(tab_id, 1 << 20).unwrap();
        view.publish(&DocumentViewDataV4::from(&document)).unwrap();
        let drawing = Drawing::default();
        *drawing.tables.lock().unwrap() = Some((view, document.into()));
        drawing
    }

    fn write(&self, what: String) {
        if !*self.group.lock().unwrap() {
            self.outside_group.lock().unwrap().push(what);
        }
    }

    fn has_layer(&self, name: &str) -> bool {
        self.tables.lock().unwrap().as_ref().is_some_and(|(_, doc)| doc.layers.get(name).is_some())
    }
}

impl PluginRequestSender for Drawing {
    fn request(&self, request: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        Ok(match request {
            PluginRequest::AddLayer(layer) => {
                self.write(format!("AddLayer {}", layer.name));
                if self.has_layer(&layer.name) {
                    return Ok(PluginResponse::OptHandle(None));
                }
                self.layers.lock().unwrap().push(layer.name.clone());
                self.layer_configs.lock().unwrap().push(layer);
                PluginResponse::OptHandle(Some(Handle::from(1000u64)))
            }
            PluginRequest::OpenDocumentViewV4 { .. } => match self.tables.lock().unwrap().as_ref() {
                Some((view, _)) => PluginResponse::DocumentViewV4 { path: view.path().display().to_string(), version: 1 },
                None => PluginResponse::Error("geen gedeelde weergave".into()),
            },
            PluginRequest::CloseDocumentViewV4 { .. } => PluginResponse::Ok,
            PluginRequest::ListXRecords { .. } => PluginResponse::XRecordNames(Ok(Vec::new())),
            PluginRequest::DocumentSnapshot if self.tables.lock().unwrap().is_some() => {
                PluginResponse::Document(Box::new(self.tables.lock().unwrap().as_ref().unwrap().1.clone().into()))
            }
            PluginRequest::TableOperation { operation: TableOperation::BlockModify { name, description, explodable, scale_uniformly } } => {
                let change = description.is_some() || explodable.is_some() || scale_uniformly.is_some();
                if change {
                    self.write(format!("BlockModify {name}"));
                }
                let known = self.blocks.lock().unwrap().contains(&name);
                if known && change {
                    self.block_changes.lock().unwrap().push(name.clone());
                }
                PluginResponse::TableResult(match (known, change) {
                    (false, _) => Err(format!("block {name:?} does not exist")),
                    (true, false) => Err("no block properties to change".into()),
                    (true, true) => Ok(Handle::from(1003u64)),
                })
            }
            PluginRequest::TableOperation { operation: TableOperation::BlockCreate { name, entities, erase_originals: true, .. } } => {
                self.write(format!("BlockCreate {name}"));
                let mut stored = self.entities.lock().unwrap();
                let first = stored.len().saturating_sub(entities.len());
                if entities.iter().enumerate().all(|(i, h)| *h == Handle::from((first + i) as u64 + 1)) {
                    stored.truncate(first);
                    self.blocks.lock().unwrap().push(name);
                    PluginResponse::TableResult(Ok(Handle::from(1004u64)))
                } else {
                    self.unexpected.lock().unwrap().push(format!("BlockCreate {name} van andere elementen: {entities:?}"));
                    PluginResponse::TableResult(Err("not the last added entities".into()))
                }
            }
            PluginRequest::TableOperation { operation: TableOperation::LinetypeCreate { name, pattern, .. } } => {
                self.write(format!("LinetypeCreate {name}"));
                let exists = self.tables.lock().unwrap().as_ref().is_some_and(|(_, doc)| doc.line_types.get(&name).is_some());
                if exists {
                    return Ok(PluginResponse::TableResult(Err(format!("linetype {name:?} already exists"))));
                }
                self.linetypes.lock().unwrap().push((name, pattern));
                PluginResponse::TableResult(Ok(Handle::from(1001u64)))
            }
            PluginRequest::TableOperation { operation: TableOperation::LayerRename { from, to } } if from == to => {
                PluginResponse::TableResult(Err(if self.has_layer(&from) {
                    "the new layer name is the same as the current one".into()
                } else {
                    format!("layer {from:?} does not exist")
                }))
            }
            PluginRequest::BeginUndoGroup { label } => {
                *self.group.lock().unwrap() = true;
                self.undo.lock().unwrap().push(label);
                PluginResponse::Ok
            }
            PluginRequest::PushUndo { label } => {
                self.undo.lock().unwrap().push(label);
                PluginResponse::Ok
            }
            PluginRequest::EndUndoGroup => {
                *self.group.lock().unwrap() = false;
                PluginResponse::Ok
            }
            PluginRequest::AddEntities(entities) => {
                self.write(format!("AddEntities {}", entities.len()));
                let mut stored = self.entities.lock().unwrap();
                let handles = (stored.len()..stored.len() + entities.len()).map(|i| Handle::from(i as u64 + 1)).collect();
                stored.extend(entities);
                PluginResponse::Handles(handles)
            }
            PluginRequest::GetEntitiesBatch { handles } => {
                let stored = self.entities.lock().unwrap();
                PluginResponse::GetEntitiesBatchResult(Ok(handles.iter().map(|h| stored.get((u64::from(*h) as usize).wrapping_sub(1)).cloned()).collect()))
            }
            PluginRequest::ModifyLayer(config) if self.layers.lock().unwrap().contains(&config.name) || self.has_layer(&config.name) => PluginResponse::Bool(true),
            PluginRequest::WriteRecord { .. } => PluginResponse::Bool(true),
            PluginRequest::PushInfo(_) => PluginResponse::Ok,
            PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
            PluginRequest::QueryEntities { .. } if self.entities.lock().unwrap().is_empty() && self.tables.lock().unwrap().is_none() => {
                PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: vec![], count: 0, next_offset: None }))
            }
            PluginRequest::QueryEntities { query } if query.contains("\"layout\":\"Model\"") => {
                let entities = self.standing();
                let count = entities.len() as u64;
                PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities, count, next_offset: None }))
            }
            PluginRequest::QueryEntities { query } if query.contains("LEADER") => {
                PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: vec![], count: 0, next_offset: None }))
            }
            PluginRequest::RemoveEntities { handles } => {
                self.write(format!("RemoveEntities {}", handles.len()));
                let gone = vec![true; handles.len()];
                self.removed.lock().unwrap().extend(handles);
                PluginResponse::Bools(gone)
            }
            PluginRequest::QueryEntities { query } if query.contains("-OG-") => {
                let q: serde_json::Value = serde_json::from_str(&query).unwrap();
                let layer = q["layer"].as_str().unwrap_or_default().trim_matches('*').to_ascii_uppercase();
                let kind = |e: &EntityType| match e {
                    EntityType::Mesh(_) => "MESH",
                    EntityType::Face3D(_) => "3DFACE",
                    EntityType::Polyline3D(_) => "POLYLINE3D",
                    _ => "",
                };
                let found: Vec<EntityType> = self.entities.lock().unwrap().iter().enumerate()
                    .filter(|(_, e)| kind(e) == q["type"].as_str().unwrap_or_default() && e.common().layer.to_ascii_uppercase().contains(&layer))
                    .map(|(i, e)| {
                        let mut e = e.clone();
                        e.common_mut().handle = Handle::from(i as u64 + 1);
                        e
                    })
                    .collect();
                let count = found.len() as u64;
                PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: found, count, next_offset: None }))
            }
            PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
            PluginRequest::GetSystemVariable { .. } => PluginResponse::SystemVariable(None),
            PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::from(1002u64))),
            PluginRequest::SetDirty | PluginRequest::BumpGeometry => PluginResponse::Ok,
            PluginRequest::GetSelection => PluginResponse::Selection(Vec::new()),
            PluginRequest::RunCommand { request: ocs_plugin_api::host::CommandRequest::Run { line } } if line == "ZOOMEXTENTS" => {
                PluginResponse::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
            }
            PluginRequest::RunCommand { request: ocs_plugin_api::host::CommandRequest::RunQuiet { .. } } => {
                PluginResponse::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
            }
            other => {
                let error = format!("onverwacht hostverzoek: {other:?}");
                self.unexpected.lock().unwrap().push(error.clone());
                return Err(PluginRequestError(error));
            }
        })
    }
}
