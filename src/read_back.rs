use std::cell::RefCell;
use std::collections::HashSet;

use ocs_plugin_api::host::codec::{EntityType, Handle};

use crate::bridge;
use crate::lang::{tr, tr_format};
use crate::tekenblad::front::front;

const LOOKED_AT_MOST: usize = 200;

thread_local! { static STANDS: RefCell<HashSet<Handle>> = RefCell::new(HashSet::new()); }

pub fn starts() {
    STANDS.take();
}

pub fn stands(handles: &[Handle]) {
    STANDS.with(|stands| stands.borrow_mut().extend(handles.iter().filter(|handle| !handle.is_null())));
}

pub fn took_out(handles: &[Handle]) {
    STANDS.with(|stands| stands.borrow_mut().retain(|one| !handles.contains(one)));
}

fn out_of_sight(there: &[EntityType]) -> Option<String> {
    let off = bridge::hidden_layers().ok()?;
    let is_on = |e: &EntityType| !e.common().invisible && !off.contains(&e.common().layer);
    if !there.iter().any(is_on) {
        return Some(tr("Je ziet het niet: de laag staat uit.", "You do not see it: the layer is switched off.").into());
    }
    let front = front().filter(|front| !there.iter().any(|e| is_on(e) && front.shows(e)))?;
    Some(tr_format!("Op blad {} zie je het niet. Het staat in het model, buiten wat het blad laat zien.", "You do not see it on sheet {}. It is in the model, outside what the sheet shows.", front.name))
}

fn cautions() -> Result<Vec<String>, String> {
    let stands = STANDS.take();
    if stands.is_empty() {
        return Ok(Vec::new());
    }
    let mut handles: Vec<Handle> = stands.into_iter().collect();
    handles.sort_unstable();
    let looked_at: Vec<Handle> = handles.iter().step_by(handles.len().div_ceil(LOOKED_AT_MOST)).copied().collect();
    let Ok(found) = bridge::entities(&looked_at) else { return Ok(Vec::new()) };
    let there: Vec<EntityType> = found.into_iter().flatten().collect();
    if there.is_empty() {
        return Err(tr("Het staat niet in de tekening. Open CAD Studio heeft het niet bewaard. Probeer het opnieuw.", "It is not in the drawing. Open CAD Studio did not keep it. Try again.").into());
    }
    let lost = (there.len() < looked_at.len()).then(|| tr("Een deel staat niet in de tekening. Maak het ongedaan en probeer het opnieuw.", "Part of it is not in the drawing. Undo it and try again.").to_owned());
    bridge::back_to_the_sheet();
    Ok(lost.into_iter().chain(out_of_sight(&there)).collect())
}

pub fn said(message: &str) -> Result<String, String> {
    let cautions: Vec<String> = cautions()?.into_iter().chain(bridge::told_of_texts_left_out()).collect();
    if cautions.is_empty() || message.is_empty() {
        return Ok(message.to_owned());
    }
    let stop = if message.ends_with(['.', '!', '?']) { "" } else { "." };
    Ok(format!("{message}{stop} {}", cautions.join(" ")))
}
