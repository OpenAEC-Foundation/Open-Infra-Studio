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
//! index under kind `run` and the key, as plain hex handles.

use ocs_plugin_api::host::codec::Handle;

use crate::bridge;

const KIND: &str = "run";

/// The key of a tool's run on one subject: the tool and the subject's name.
pub fn key(tool: &str, subject: &str) -> String {
    format!("{tool}:{subject}")
}

/// What the last run on `key` drew, as the index keeps it.
pub fn drawn(key: &str) -> Vec<Handle> {
    bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && n == key).flat_map(|(_, _, hs)| hs).collect()
}

/// Draw a result with `draw` in place of `earlier`, and keep under `key`
/// (when given) what it drew. An entity of `earlier` that `draw` drew again
/// stays; one the user erased already is gone. One OCS refuses to remove
/// stays in the record, so the next run tries again. Returns what `draw`
/// returned and the handles it drew.
pub fn replace<R>(label: &str, key: Option<&str>, earlier: Vec<Handle>, draw: impl FnOnce() -> Result<R, String>) -> Result<(R, Vec<Handle>), String> {
    bridge::with_import_undo(label, || {
        let (r, drawn) = bridge::collect_drawn(draw);
        // A run that fails leaves the earlier result as it was, and takes
        // back what it drew before it failed.
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                return Err(match bridge::take_back_drawn(label, &drawn) {
                    Ok(()) => e,
                    Err(more) => format!("{e}\n{more}"),
                })
            }
        };
        let new: std::collections::HashSet<Handle> = drawn.iter().copied().collect();
        let mut seen = std::collections::HashSet::new();
        let old: Vec<Handle> = earlier.into_iter().filter(|h| !new.contains(h) && seen.insert(*h)).collect();
        // A large earlier result in parts, each well under a host message.
        let mut fetched = Vec::with_capacity(old.len());
        for part in old.chunks(10_000) {
            fetched.extend(bridge::entities(part)?.into_iter().flatten());
        }
        let old = fetched;
        // A terrain delivery drawn again keeps its place and its links.
        super::levering::carry(label, &old, &drawn)?;
        let present: Vec<(Handle, String)> = old.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
        // Also from a layer an import locked; not from one the designer did.
        let removed = bridge::remove_drawn(label, &present)?;
        let removed_set: std::collections::HashSet<Handle> = removed.iter().copied().collect();
        bridge::index_forget(&removed_set);
        if let Some(key) = key {
            let mut kept = drawn.clone();
            kept.extend(present.iter().map(|(h, _)| *h).filter(|h| !removed_set.contains(h)));
            bridge::index_set_many(KIND, &[(key.to_string(), kept)]);
        }
        super::api::note("vervangen", removed.len());
        Ok((r, drawn))
    })
}
