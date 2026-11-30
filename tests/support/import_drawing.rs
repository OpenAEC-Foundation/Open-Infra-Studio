// Kleine testhost voor de echte bestandsimport en de importpagina.
use std::sync::Mutex;
use ocs_plugin_api::host::{codec::{EntityType, Handle}, LayerConfig, PluginRequestError, PluginRequestSender, TableOperation};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};

#[derive(Default)]
pub struct Drawing {
    pub entities: Mutex<Vec<EntityType>>,
    pub undo: Mutex<Vec<String>>,
    pub layers: Mutex<Vec<String>>,
    /// The layers as asked for, with their style.
    pub layer_configs: Mutex<Vec<LayerConfig>>,
    /// Blocks the drawing defines.
    pub blocks: Mutex<Vec<String>>,
    pub unexpected: Mutex<Vec<String>>,
}

impl PluginRequestSender for Drawing {
    fn request(&self, request: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        Ok(match request {
            PluginRequest::AddLayer(layer) => {
                self.layers.lock().unwrap().push(layer.name.clone());
                self.layer_configs.lock().unwrap().push(layer);
                PluginResponse::OptHandle(Some(Handle::from(1000u64)))
            }
            PluginRequest::TableOperation { operation: TableOperation::BlockModify { name, description: None, explodable: None, scale_uniformly: None } } => {
                PluginResponse::TableResult(Err(if self.blocks.lock().unwrap().contains(&name) { "no block properties to change".into() } else { format!("block {name:?} does not exist") }))
            }
            PluginRequest::TableOperation { operation: TableOperation::LinetypeCreate { .. } } => PluginResponse::TableResult(Ok(Handle::from(1001u64))),
            PluginRequest::PushUndo { label } | PluginRequest::BeginUndoGroup { label } => {
                self.undo.lock().unwrap().push(label);
                PluginResponse::Ok
            }
            PluginRequest::EndUndoGroup => PluginResponse::Ok,
            PluginRequest::AddEntities(entities) => {
                let mut stored = self.entities.lock().unwrap();
                let handles = (stored.len()..stored.len() + entities.len()).map(|i| Handle::from(i as u64 + 1)).collect();
                stored.extend(entities);
                PluginResponse::Handles(handles)
            }
            PluginRequest::ModifyLayer(config) if self.layers.lock().unwrap().contains(&config.name) => PluginResponse::Bool(true),
            PluginRequest::WriteRecord { .. } => PluginResponse::Bool(true),
            PluginRequest::ReadXRecord { .. } => PluginResponse::XRecordEntries(Ok(Vec::new())),
            PluginRequest::UpdateXRecord { .. } => PluginResponse::XRecordUpdateResult(Ok(Handle::from(1002u64))),
            PluginRequest::SetDirty | PluginRequest::BumpGeometry => PluginResponse::Ok,
            PluginRequest::RunCommand { request: ocs_plugin_api::host::CommandRequest::Run { line } } if line == "ZOOMEXTENTS" => {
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

