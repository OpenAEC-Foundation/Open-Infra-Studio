use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use ocs_plugin_api::host::codec::types::Vector3;
use ocs_plugin_api::host::codec::{EntityType, Handle};

use crate::beside::{self, Sheet, Shows};
use crate::bridge;
use crate::hoeveelheden;
use crate::lang::{tr, tr_format};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Counted {
    whole_drawing: bool,
    as_drawn: Option<u64>,
    said_to_lag_behind: bool,
}

struct Table {
    layers: Vec<(crate::nlcs::LayerSpec, Vec<EntityType>)>,
    rows: usize,
}

fn label() -> &'static str {
    tr("Hoeveelhedenstaat", "Bill of quantities")
}

impl Table {
    fn count(at: [f64; 2], selected: Option<&HashSet<Handle>>) -> Result<Table, String> {
        let unit = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?.unit_factor;
        let counted = hoeveelheden::compute(&bridge::snapshot()?, unit, selected);
        let rows = hoeveelheden::per_object(&counted);
        let k = crate::basisdata::NlcsOptions::default().scale / 1000.0 * unit;
        Ok(Table { layers: hoeveelheden::table(&rows, &counted.looks(), at, k, "XX"), rows: rows.len() })
    }

    fn drawn(&self) -> impl Iterator<Item = &EntityType> {
        self.layers.iter().flat_map(|(_, drawn)| drawn)
    }

    fn place(self, whole_drawing: bool) -> Result<Sheet, String> {
        let mut entities = Vec::new();
        for (spec, drawn) in self.layers {
            bridge::ensure_nlcs_layer(&spec);
            entities.extend(drawn);
        }
        let handles = bridge::add_entities_handles(label(), entities)?;
        let there: Vec<EntityType> = bridge::entities(&handles)?.into_iter().flatten().collect();
        Ok(Sheet::new(Shows::Quantities(Counted { whole_drawing, as_drawn: look(&there), said_to_lag_behind: false }), &handles))
    }
}

pub(crate) fn place(at: [f64; 2]) -> Result<String, String> {
    let selected: HashSet<Handle> = bridge::selection()?.into_iter().collect();
    let whole_drawing = selected.is_empty();
    let table = Table::count(at, (!whole_drawing).then_some(&selected))?;
    let rows = table.rows;
    if rows == 0 {
        return Err(tr("geen objecten of elementen op NLCS-lagen", "no objects and nothing on NLCS layers").into());
    }
    bridge::with_import_undo(label(), || beside::placed(table.place(whole_drawing)?))?;
    Ok(if whole_drawing {
        tr_format!("Hoeveelhedenstaat: {rows} regels. Na elke import telt hij opnieuw. Heb je zelf iets getekend of gewist, teken de staat dan opnieuw.", "Bill of quantities: {rows} rows. It is counted again after every import. After drawing or erasing something yourself, draw the table again.")
    } else {
        tr_format!("Hoeveelhedenstaat: {rows} regels, van de selectie van nu.", "Bill of quantities: {rows} rows, of what is selected now.")
    })
}

fn corner(there: &[EntityType]) -> Option<[f64; 2]> {
    there.iter().find_map(|e| if let EntityType::Line(line) = e { Some([line.start.x, line.start.y]) } else { None })
}

fn look(there: &[EntityType]) -> Option<u64> {
    const STEPS_PER_UNIT: f64 = 1e4;
    const BESIDE_A_HALF_STEP: f64 = 0.137;
    let [x, y] = corner(there)?;
    let steps = |v: f64| (v * STEPS_PER_UNIT + BESIDE_A_HALF_STEP).round() as i64;
    let from_the_corner = |at: Vector3| [steps(at.x - x), steps(at.y - y)];
    let mut hash = std::hash::DefaultHasher::new();
    for part in there {
        (&part.common().layer, format!("{:?}", part.common().color)).hash(&mut hash);
        match part {
            EntityType::Line(line) => (from_the_corner(line.start), from_the_corner(line.end)).hash(&mut hash),
            EntityType::Text(text) => (&text.value, from_the_corner(text.alignment_point.unwrap_or(text.insertion_point)), steps(text.height), steps(text.rotation)).hash(&mut hash),
            _ => return None,
        }
    }
    Some(hash.finish())
}

fn words<'a>(parts: impl IntoIterator<Item = &'a EntityType>) -> Vec<&'a str> {
    parts.into_iter().filter_map(|part| if let EntityType::Text(text) = part { Some(text.value.as_str()) } else { None }).collect()
}

enum Follows {
    Matches,
    CountedAgain(Sheet),
    LagsBehind(Sheet),
}

fn follows(sheet: &Sheet, counted: &Counted, there: &[EntityType]) -> Result<Follows, String> {
    let untouched = counted.as_drawn.is_some() && counted.as_drawn == look(there);
    let Some(at) = corner(there).filter(|_| untouched && counted.whole_drawing) else {
        let said = Counted { said_to_lag_behind: true, ..counted.clone() };
        return Ok(if counted.said_to_lag_behind { Follows::Matches } else { Follows::LagsBehind(Sheet { shows: Shows::Quantities(said), ..sheet.clone() }) });
    };
    let now = Table::count(at, None)?;
    if words(there) == words(now.drawn()) {
        return Ok(Follows::Matches);
    }
    let former: Vec<(Handle, String)> = there.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
    bridge::remove_drawn(label(), &former)?;
    Ok(Follows::CountedAgain(now.place(true)?))
}

pub(crate) fn follow() {
    let mut sheets = beside::sheets();
    let (mut counted_again, mut lags_behind, mut failed) = (false, false, None);
    for sheet in &mut sheets {
        let Shows::Quantities(counted) = &sheet.shows else { continue };
        let there = match sheet.parts() {
            Ok(there) if there.is_empty() => continue,
            there => there,
        };
        match there.and_then(|there| follows(sheet, counted, &there)) {
            Ok(Follows::Matches) => {}
            Ok(Follows::CountedAgain(now)) => (*sheet, counted_again) = (now, true),
            Ok(Follows::LagsBehind(said)) => (*sheet, lags_behind) = (said, true),
            Err(why) => failed = Some(why),
        }
    }
    if counted_again || lags_behind {
        failed = failed.or(beside::remember(&sheets).err());
    }
    if counted_again {
        bridge::push_info(tr("De hoeveelhedenstaat is mee bijgewerkt.", "The bill of quantities was updated along with it."));
    }
    if lags_behind {
        bridge::push_info(tr("Een hoeveelhedenstaat telt nog wat er eerst stond, omdat je hem zelf had veranderd of omdat hij alleen een selectie telt. Teken hem opnieuw voor de getallen van nu.", "A bill of quantities still counts what was there before, because you had changed it yourself or because it counts only a selection. Draw it again for the numbers of now."));
    }
    if let Some(why) = failed {
        bridge::push_error(&tr_format!("De hoeveelhedenstaat telt nog wat er eerst stond: {}.", "The bill of quantities still counts what was there before: {}.", why.trim_end_matches('.')));
    }
}
