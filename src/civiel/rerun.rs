use ocs_plugin_api::host::codec::{EntityType, Handle};

use crate::bridge;
use crate::gis::crs::XY;

const KIND: &str = "run";

pub fn key(tool: &str, subject: &str) -> String {
    format!("{tool}:{subject}")
}

pub fn drawn(key: &str) -> Vec<Handle> {
    bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && n == key).flat_map(|(_, _, hs)| hs).collect()
}

pub fn keep(key: &str, handles: &[Handle]) {
    bridge::index_set_many(KIND, &[(key.to_string(), handles.to_vec())]);
}

pub fn runs(tool: &str) -> Vec<(String, Vec<Handle>)> {
    let prefix = key(tool, "");
    bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && n.starts_with(&prefix)).map(|(_, n, hs)| (n, hs)).collect()
}

pub fn frames(key: &str, layer: &str) -> Result<Vec<XY>, String> {
    let found = bridge::entities(&drawn(key))?;
    Ok(found.iter().flatten().filter_map(|e| match e {
        EntityType::LwPolyline(l) if l.is_closed && l.common.layer == layer => {
            l.vertices.iter().map(|v| [v.location.x, v.location.y]).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])])
        }
        _ => None,
    }).collect())
}

pub fn replace<R>(
    label: &str,
    key: Option<&str>,
    earlier: impl FnOnce(Vec<Handle>) -> Result<Vec<Handle>, String>,
    draw: impl FnOnce() -> Result<R, String>,
) -> Result<(R, Vec<Handle>, Vec<Handle>), String> {
    bridge::with_import_undo(label, || {
        let earlier = earlier(key.map(drawn).unwrap_or_default())?;
        let (r, drawn) = bridge::collect_drawn(draw);
        let undo = |e: String| -> String {
            match bridge::take_back_drawn(label, &drawn) {
                Ok(()) => e,
                Err(more) => format!("{e}\n{more}"),
            }
        };
        let r = r.map_err(undo)?;
        let new: std::collections::HashSet<Handle> = drawn.iter().copied().collect();
        let mut seen = std::collections::HashSet::new();
        let old: Vec<Handle> = earlier.into_iter().filter(|h| !new.contains(h) && seen.insert(*h)).collect();
        let old = (|| {
            let mut fetched = Vec::with_capacity(old.len());
            for part in old.chunks(10_000) {
                fetched.extend(bridge::entities(part)?.into_iter().flatten());
            }
            super::levering::carry(label, &fetched, &drawn)?;
            Ok(fetched)
        })()
        .map_err(undo)?;
        let present: Vec<(Handle, String)> = old.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
        let removed = bridge::remove_drawn(label, &present)?;
        let removed_set: std::collections::HashSet<Handle> = removed.iter().copied().collect();
        bridge::index_forget(&removed_set);
        let left: Vec<Handle> = present.iter().map(|(h, _)| *h).filter(|h| !removed_set.contains(h)).collect();
        if let Some(key) = key {
            keep(key, &[drawn.as_slice(), left.as_slice()].concat());
        }
        super::api::note("vervangen", removed.len());
        Ok((r, drawn, left))
    })
}

pub fn edited(owner: Handle, gone: &[Handle], new: &[Handle]) {
    let changed: Vec<(String, Vec<Handle>)> = bridge::index_read()
        .into_iter()
        .filter(|(k, _, hs)| k == KIND && hs.contains(&owner))
        .map(|(_, key, hs)| (key, hs.into_iter().filter(|h| !gone.contains(h)).chain(new.iter().copied()).collect()))
        .collect();
    bridge::index_set_many(KIND, &changed);
}
