use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use ocs_plugin_api::drawing::{LayerDef, OP_DRAWING_LAYERS};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
use ocs_plugin_api::ops::{read_with_grant, OpItemOutcome, OpRequest, OpResponse, ReadGrant, OP_READ_GRANT};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::{request, target};
use crate::lang::tr_format;

static GRANTS: Mutex<Option<HashMap<u64, ReadGrant>>> = Mutex::new(None);

pub(super) fn writes_nothing(asked: &OpRequest) -> bool {
    [OP_READ_GRANT, OP_DRAWING_LAYERS].contains(&asked.op_id.as_str())
}

fn invoke(asked: &OpRequest) -> Result<OpResponse, String> {
    match request(PluginRequest::OpInvoke { request: Box::new(asked.clone()) })? {
        PluginResponse::OpResult(answer) => Ok(*answer),
        other => Err(format!("{}: {other:?}", asked.op_id)),
    }
}

fn read<T: DeserializeOwned>(op: &str, item: Value) -> Result<T, String> {
    let tab = target().map_or(0, |target| target.tab_id);
    let mut grant = GRANTS.lock().unwrap().get_or_insert_default().remove(&tab);
    let answer = read_with_grant(invoke, &mut grant, &OpRequest::new(1, op, 1, item.to_string()));
    if let Some(grant) = grant {
        GRANTS.lock().unwrap().get_or_insert_default().insert(tab, grant);
    }
    match answer?.results.first().map(|result| &result.outcome) {
        Some(OpItemOutcome::Applied { summary_json }) => serde_json::from_str(summary_json).map_err(|e| e.to_string()),
        other => Err(tr_format!("onverwacht antwoord: {other:?}", "unexpected answer: {other:?}")),
    }
}

#[derive(serde::Deserialize)]
struct LayerPage {
    layers: Vec<LayerDef>,
    next: Option<String>,
}

pub(crate) fn hidden_layers() -> Result<HashSet<String>, String> {
    let (mut hidden, mut after) = (HashSet::new(), None::<String>);
    loop {
        let page: LayerPage = read(OP_DRAWING_LAYERS, after.map_or(json!({}), |after| json!({ "after": after })))?;
        hidden.extend(page.layers.into_iter().filter(|layer| layer.off == Some(true) || layer.frozen == Some(true)).map(|layer| layer.name));
        after = page.next;
        if after.is_none() {
            return Ok(hidden);
        }
    }
}

#[cfg(test)]
pub(super) fn answer_of_a_test_drawing(asked: &OpRequest, doc: &ocs_plugin_api::host::codec::CadDocument) -> PluginResponse {
    let answer = match asked.op_id.as_str() {
        OP_READ_GRANT => json!({ "grant_id": "test", "row_cap": u64::MAX, "byte_cap": u64::MAX, "expires_at_ms": u64::MAX }),
        OP_DRAWING_LAYERS => {
            let layers: Vec<LayerDef> = doc.layers.iter().map(|layer| LayerDef { name: layer.name.clone(), off: Some(layer.flags.off), frozen: Some(layer.flags.frozen), ..Default::default() }).collect();
            json!({ "layers": layers, "next": null })
        }
        other => panic!("unexpected operation: {other}"),
    };
    let outcome = OpItemOutcome::Applied { summary_json: answer.to_string() };
    PluginResponse::OpResult(Box::new(OpResponse { request_id: asked.request_id, results: vec![ocs_plugin_api::ops::OpItemResult { item_id: 0, outcome }], undo_step: None }))
}
