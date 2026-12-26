use ocs_plugin_api::host::codec::{EntityType, Handle};

use crate::bridge;
use crate::gis::crs::XY;
use crate::identity::Retiring;
use super::Out;

const KIND: &str = "run";

thread_local! {
    static GOING: std::cell::RefCell<std::collections::HashSet<Handle>> = std::cell::RefCell::default();
}

pub fn is_going(h: Handle) -> bool {
    GOING.with(|g| g.borrow().contains(&h))
}

pub fn with_going<R>(handles: &[Handle], draw: impl FnOnce() -> R) -> R {
    let before = GOING.with(|g| {
        let before = g.borrow().clone();
        g.borrow_mut().extend(handles);
        before
    });
    let drawn = draw();
    GOING.with(|g| *g.borrow_mut() = before);
    drawn
}

pub fn key(tool: &str, subject: &str) -> String {
    format!("{tool}:{subject}")
}

pub fn question(asked: impl std::fmt::Debug) -> String {
    format!("{:016x}", crate::identity::hash(&format!("{asked:?}")))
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

fn runs_drawing(handles: &std::collections::HashSet<Handle>) -> Vec<String> {
    bridge::index_read().into_iter().filter(|(k, _, hs)| k == KIND && hs.iter().any(|h| handles.contains(h))).map(|(_, n, _)| n).collect()
}

pub struct Left {
    pub handles: Vec<Handle>,
    pub beside_the_kerb: String,
}

pub fn replace<R>(
    label: &str,
    key: Option<&str>,
    earlier: impl FnOnce(Vec<Handle>) -> Result<Vec<Handle>, String>,
    draw: impl FnOnce() -> Result<R, String>,
) -> Result<(R, Vec<Handle>, Left), String> {
    replace_announced(Retiring::announce_same_only, label, key, earlier, draw)
}

fn replace_in_one_write(label: &str, earlier: impl FnOnce(Vec<Handle>) -> Result<Vec<Handle>, String>, out: Out) -> Result<(Vec<Handle>, Left), String> {
    replace_announced(Retiring::announce, label, None, earlier, || out.write_handles(label)).map(|(handles, _, left)| (handles, left))
}

fn replace_announced<R>(
    announce: fn(&Retiring),
    label: &str,
    key: Option<&str>,
    earlier: impl FnOnce(Vec<Handle>) -> Result<Vec<Handle>, String>,
    draw: impl FnOnce() -> Result<R, String>,
) -> Result<(R, Vec<Handle>, Left), String> {
    bridge::with_import_undo(label, || {
        let earlier = earlier(key.map(drawn).unwrap_or_default())?;
        let leaving = Retiring::of(&standing(&earlier)?);
        announce(&leaving);
        let replaced = replace_earlier(label, key, earlier, draw);
        if replaced.is_err() {
            leaving.done(None);
        }
        replaced
    })
}

fn standing(handles: &[Handle]) -> Result<Vec<EntityType>, String> {
    let mut found = Vec::with_capacity(handles.len());
    for part in handles.chunks(10_000) {
        found.extend(bridge::entities(part)?.into_iter().flatten());
    }
    Ok(found)
}

fn replace_earlier<R>(label: &str, key: Option<&str>, earlier: Vec<Handle>, draw: impl FnOnce() -> Result<R, String>) -> Result<(R, Vec<Handle>, Left), String> {
    let (r, drawn) = with_going(&earlier, || bridge::collect_drawn(draw));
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
        let fetched = standing(&old)?;
        super::levering::carry(label, &fetched, &drawn)?;
        Ok(fetched)
    })()
    .map_err(undo)?;
    let present: Vec<(Handle, String)> = old.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
    let removed = bridge::remove_drawn(label, &present)?;
    let removed_set: std::collections::HashSet<Handle> = removed.iter().copied().collect();
    let taken_over = runs_drawing(&removed_set);
    bridge::index_forget(&removed_set);
    let left: Vec<Handle> = present.iter().map(|(h, _)| *h).filter(|h| !removed_set.contains(h)).collect();
    if let Some(key) = key {
        keep(key, &[drawn.as_slice(), left.as_slice()].concat());
    }
    let gone: Vec<&EntityType> = old.iter().filter(|e| removed_set.contains(&e.common().handle)).collect();
    let beside_the_kerb = super::kerbs::left_by(key.unwrap_or_default(), &taken_over, &gone, &drawn);
    super::api::note("vervangen", removed.len());
    Ok((r, drawn, Left { handles: left, beside_the_kerb }))
}

pub fn place_of(key: &str, layer: &str, head: f64) -> Result<Option<XY>, String> {
    let corner = bridge::entities(&drawn(key))?.iter().flatten().find_map(|e| match e {
        EntityType::LwPolyline(l) if l.is_closed && l.common.layer == layer => {
            l.vertices.iter().map(|v| [v.location.x, v.location.y]).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])])
        }
        _ => None,
    });
    Ok(corner.map(|corner| [corner[0] + head, corner[1]]))
}

pub fn at(tool: &str, p: XY) -> String {
    key(tool, &format!("{:.3} {:.3}", p[0], p[1]))
}

pub fn over(tool: &str, area: [f64; 4]) -> String {
    let own = key(tool, &area.map(|v| format!("{v:.3}")).join(" "));
    let centre = |r: [f64; 4]| [(r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0];
    let same_place = |run: &str| {
        let numbers: Vec<f64> = run.rsplit(':').next().unwrap_or_default().split(' ').filter_map(|v| v.parse().ok()).collect();
        <[f64; 4]>::try_from(numbers).is_ok_and(|before| crate::gis::vector::inside(centre(before), area) && crate::gis::vector::inside(centre(area), before))
    };
    runs(tool).into_iter().map(|(run, _)| run).find(|run| same_place(run)).unwrap_or(own)
}

pub fn replace_each(label: &str, runs: Vec<(String, Out)>) -> Result<Vec<Handle>, String> {
    let keys: Vec<String> = runs.iter().map(|(key, _)| key.clone()).collect();
    let earlier = |_| Ok(bridge::index_read().into_iter().filter(|(k, n, _)| k == KIND && keys.contains(n)).flat_map(|(_, _, hs)| hs).collect());
    let mut all = Out::default();
    let mut owners: Vec<(String, Vec<usize>)> = Vec::new();
    for (run, (_, out)) in runs.into_iter().enumerate() {
        for (layer, count) in out.counts() {
            match owners.iter_mut().find(|(name, _)| *name == layer) {
                Some((_, of)) => of.extend(std::iter::repeat_n(run, count)),
                None => owners.push((layer, vec![run; count])),
            }
        }
        all.take(out);
    }
    bridge::with_import_undo(label, || {
        let (handles, left) = replace_in_one_write(label, earlier, all)?;
        let mut drawn: std::collections::BTreeMap<&str, Vec<Handle>> = keys.iter().map(|key| (key.as_str(), Vec::new())).collect();
        for (run, handle) in owners.into_iter().flat_map(|(_, of)| of).zip(&handles) {
            drawn.entry(&keys[run]).or_default().push(*handle);
        }
        if let Some(mut first) = drawn.first_entry() {
            first.get_mut().extend(left.handles);
        }
        bridge::index_set_many(KIND, &drawn.into_iter().map(|(key, handles)| (key.to_owned(), handles)).collect::<Vec<_>>());
        Ok(handles)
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
