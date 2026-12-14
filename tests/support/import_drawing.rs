// Kleine testhost voor de echte bestandsimport en de importpagina.
use std::sync::Mutex;
use ocs_plugin_api::host::{codec::{CadDocument, EntityType, Handle}, LayerConfig, PluginRequestError, PluginRequestSender, TableOperation};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::shm::{DocumentSnapshotStore, DocumentViewDataV4};

#[derive(Default)]
pub struct Drawing {
    pub entities: Mutex<Vec<EntityType>>,
    pub undo: Mutex<Vec<String>>,
    pub layers: Mutex<Vec<String>>,
    /// The layers as asked for, with their style.
    pub layer_configs: Mutex<Vec<LayerConfig>>,
    /// Blocks the drawing defines.
    pub blocks: Mutex<Vec<String>>,
    /// Changes asked of an existing block's settings (description,
    /// explodability, scaling).
    pub block_changes: Mutex<Vec<String>>,
    /// Linetypes made, with their pattern.
    pub linetypes: Mutex<Vec<(String, Vec<f64>)>>,
    /// Writes (entities, layers, table changes) made outside an undo group.
    pub outside_group: Mutex<Vec<String>>,
    group: Mutex<bool>,
    /// The initial drawing, both in the shared view and as a full snapshot.
    tables: Mutex<Option<(DocumentSnapshotStore<DocumentViewDataV4>, CadDocument)>>,
    pub unexpected: Mutex<Vec<String>>,
}

impl Drawing {
    /// A drawing that already has the layers and linetypes of `doc`, and
    /// shares them as a small drawing does: the host declines to make
    /// those layers again.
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
            // Defined from the elements just added, which it takes away.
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
            // Each import reads back what it drew, for its record (#143).
            PluginRequest::GetEntitiesBatch { handles } => {
                let stored = self.entities.lock().unwrap();
                PluginResponse::GetEntitiesBatchResult(Ok(handles.iter().map(|h| stored.get((u64::from(*h) as usize).wrapping_sub(1)).cloned()).collect()))
            }
            PluginRequest::ModifyLayer(config) if self.layers.lock().unwrap().contains(&config.name) || self.has_layer(&config.name) => PluginResponse::Bool(true),
            PluginRequest::WriteRecord { .. } => PluginResponse::Bool(true),
            PluginRequest::DocumentSnapshot => PluginResponse::Document(Box::new(ocs_plugin_api::host::codec::CadDocument::new().into())),
            // A described delivery checks for existing observations before
            // it writes any points to the empty drawing.
            PluginRequest::QueryEntities { .. } if self.entities.lock().unwrap().is_empty() && self.tables.lock().unwrap().is_none() => {
                PluginResponse::EntityPage(Ok(ocs_plugin_api::host::EntityPage { entities: vec![], count: 0, next_offset: None }))
            }
            // The terrain an import places itself among: every mesh or face
            // on the terrain layers, as a host answers it.
            PluginRequest::QueryEntities { query } if query.contains("-OG-") => {
                let q: serde_json::Value = serde_json::from_str(&query).unwrap();
                let layer = q["layer"].as_str().unwrap_or_default().trim_matches('*').to_ascii_uppercase();
                let kind = |e: &EntityType| match e {
                    EntityType::Mesh(_) => "MESH",
                    EntityType::Face3D(_) => "3DFACE",
                    EntityType::Polyline3D(_) => "POLYLINE3D",
                    _ => "",
                };
                // An entity's handle is its place in the list, as AddEntities gave it.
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
            PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::from(1002u64))),
            PluginRequest::SetDirty | PluginRequest::BumpGeometry => PluginResponse::Ok,
            PluginRequest::RunCommand { request: ocs_plugin_api::host::CommandRequest::Run { line } } if line == "ZOOMEXTENTS" => {
                PluginResponse::CommandResult(Ok(ocs_plugin_api::host::CommandOutcome { status: "completed".into(), ..Default::default() }))
            }
            // The layer group of an import (#143).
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
