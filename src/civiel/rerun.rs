//! A tool run again on the same subject replaces what it drew before.
//!
//! A corridor computed again on its axis, a plateau drawn again under its
//! name, a design profile entered again: the designer means the same
//! object, changed. [`replace`] draws the new result, then removes the
//! earlier one, in the command's one undo step ([`crate::bridge::as_one_step`]).
//! What it removes hands its identity to what it drew ([`crate::identity`]),
//! so each object keeps its `oi.id` and its IFC GlobalId. What another run
//! drew, under another key, is not touched.
//!
//! Which entities make the earlier result is the tool's to say: its own
//! record where it keeps one (the dependency graph of a length profile),
//! else what the last run on the same key drew. That is kept in the drawing
//! index under kind `run` and the key, as plain hex handles. Both are read
//! inside the step, under the write lock: of two runs started at the same
//! time, the second replaces the first.

use ocs_plugin_api::host::codec::Handle;

use crate::bridge;

const KIND: &str = "run";

/// The key of a tool's run on one subject: the tool and the subject.
pub fn key(tool: &str, subject: &str) -> String {
    format!("{tool}:{subject}")
}

/// What the last run on `key` drew, as the index keeps it: to place a new
/// result where it lay. [`replace`] reads it again for what it replaces.
pub fn drawn(key: &str) -> Vec<Handle> {
    bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && n == key).flat_map(|(_, _, hs)| hs).collect()
}

/// Keep `handles` as what the run on `key` drew: for a run whose key is
/// known only once it has drawn, such as a new axis by its own handle.
pub fn keep(key: &str, handles: &[Handle]) {
    bridge::index_set_many(KIND, &[(key.to_string(), handles.to_vec())]);
}

/// Every key of `tool`'s runs with what each drew.
pub fn runs(tool: &str) -> Vec<(String, Vec<Handle>)> {
    let prefix = key(tool, "");
    bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && n.starts_with(&prefix)).map(|(_, n, hs)| (n, hs)).collect()
}

/// Draw a result with `draw` in place of the earlier one, and keep under
/// `key` (when given) what it drew. `earlier` names the earlier result,
/// given what the last run on `key` drew (empty without a key); it runs in
/// the step, before `draw`. An entity of the earlier result that `draw`
/// drew again stays; one the user erased already is gone. One OCS refuses
/// to remove stays in the record, so the next run tries again. All or
/// nothing: a run that fails before the earlier result is removed takes
/// back what it drew. Returns what `draw` returned, the handles it drew,
/// and those of the earlier result OCS refused to remove.
pub fn replace<R>(
    label: &str,
    key: Option<&str>,
    earlier: impl FnOnce(Vec<Handle>) -> Result<Vec<Handle>, String>,
    draw: impl FnOnce() -> Result<R, String>,
) -> Result<(R, Vec<Handle>, Vec<Handle>), String> {
    bridge::with_import_undo(label, || {
        let earlier = earlier(key.map(drawn).unwrap_or_default())?;
        let (r, drawn) = bridge::collect_drawn(draw);
        // A run that fails leaves the earlier result as it was, and takes
        // back what it drew before it failed.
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
            // A large earlier result in parts, each well under a host message.
            let mut fetched = Vec::with_capacity(old.len());
            for part in old.chunks(10_000) {
                fetched.extend(bridge::entities(part)?.into_iter().flatten());
            }
            // A terrain delivery drawn again keeps its place and its links.
            super::levering::carry(label, &fetched, &drawn)?;
            Ok(fetched)
        })()
        .map_err(undo)?;
        let present: Vec<(Handle, String)> = old.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
        // Also from a layer an import locked; not from one the designer did.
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
