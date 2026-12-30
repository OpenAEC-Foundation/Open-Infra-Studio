use std::collections::HashSet;

use ocs_plugin_api::host::codec::types::Vector3;
use ocs_plugin_api::host::codec::{objects::ObjectType, CadDocument, Color, EntityType, Handle};

use crate::beside::{self, Sheet, Shows};
use crate::bridge;
use crate::hoeveelheden;
use crate::lang::{tr, tr_format};
use crate::things::views::make_way::{hold_as_a_group, lie_where_it_lay, tie_together};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Counted {
    pub(crate) whole_drawing: bool,
    as_drawn: Option<u64>,
    said_to_lag_behind: bool,
    #[serde(default)]
    left_out: Option<String>,
}

struct Placed {
    sheet: Sheet,
    aside: bool,
}

struct Table {
    layers: Vec<(crate::nlcs::LayerSpec, Vec<EntityType>)>,
    rows: usize,
    left_out: Option<String>,
}

fn label() -> &'static str {
    tr("Hoeveelhedenstaat", "Bill of quantities")
}

impl Table {
    fn count(doc: &CadDocument, at: [f64; 2], selected: Option<&HashSet<Handle>>) -> Result<Table, String> {
        let unit = bridge::target().ok_or(tr("geen tekening actief", "no active drawing"))?.unit_factor;
        let counted = hoeveelheden::compute(doc, unit, selected);
        let rows = hoeveelheden::per_object(&counted);
        let k = crate::basisdata::NlcsOptions::default().scale / 1000.0 * unit;
        Ok(Table { layers: hoeveelheden::table(&rows, &counted.looks(), at, k, "XX"), rows: rows.len(), left_out: hoeveelheden::left_out_per_object(&counted) })
    }

    fn drawn(&self) -> impl Iterator<Item = &EntityType> {
        self.layers.iter().flat_map(|(_, drawn)| drawn)
    }

    fn place(self, whole_drawing: bool, former: &[EntityType], in_model_space: bool) -> Result<Placed, String> {
        let mut entities = Vec::new();
        for (spec, drawn) in self.layers {
            bridge::ensure_nlcs_layer(&spec);
            entities.extend(drawn);
        }
        tie_together(&mut entities, label());
        let aside = if in_model_space { beside::clear_of_the_others(former, &entities)? } else { None };
        if let Some(by) = aside {
            entities = beside::moved(entities, by);
        }
        let handles = bridge::add_entities_handles(label(), entities.clone())?;
        hold_as_a_group(&entities, &handles)?;
        let there: Vec<EntityType> = bridge::entities(&handles)?.into_iter().flatten().collect();
        lie_where_it_lay(&there, former);
        let counted = Counted { whole_drawing, as_drawn: look(&there), said_to_lag_behind: false, left_out: self.left_out };
        Ok(Placed { sheet: Sheet::new(Shows::Quantities(counted), &handles), aside: aside.is_some() })
    }
}

pub(crate) fn place(at: [f64; 2]) -> Result<String, String> {
    let selected: HashSet<Handle> = bridge::selection()?.into_iter().collect();
    let whole_drawing = selected.is_empty();
    let table = Table::count(&bridge::snapshot()?, at, (!whole_drawing).then_some(&selected))?;
    let rows = table.rows;
    let left_out = table.left_out.as_ref().map(|said| format!(" {said}.")).unwrap_or_default();
    if rows == 0 {
        return Err(format!("{}.{left_out}", tr("geen objecten of elementen op NLCS-lagen", "no objects and nothing on NLCS layers")).trim_end_matches('.').into());
    }
    let aside = bridge::with_import_undo(label(), || {
        let Placed { sheet, aside } = table.place(whole_drawing, &[], true)?;
        beside::placed(sheet).map(|()| aside)
    })?;
    let moved = if aside { format!(" {}", beside::told_that_it_moved()) } else { String::new() };
    Ok(if whole_drawing {
        tr_format!("Hoeveelhedenstaat: {rows} regels. Na elke import telt hij opnieuw. Heb je zelf iets getekend of gewist, teken de staat dan opnieuw.{moved}{left_out}", "Bill of quantities: {rows} rows. It is counted again after every import. After drawing or erasing something yourself, draw the table again.{moved}{left_out}")
    } else {
        tr_format!("Hoeveelhedenstaat: {rows} regels, van de selectie van nu.{moved}{left_out}", "Bill of quantities: {rows} rows, of what is selected now.{moved}{left_out}")
    })
}

pub(crate) fn corner(there: &[EntityType]) -> Option<[f64; 2]> {
    there.iter().find_map(|e| if let EntityType::Line(line) = e { Some([line.start.x, line.start.y]) } else { None })
}

fn colour(colour: Color) -> String {
    match colour {
        Color::ByLayer => "layer".into(),
        Color::ByBlock => "block".into(),
        Color::None => "none".into(),
        Color::Index(index) => index.to_string(),
        Color::Rgb { r, g, b } => format!("{r} {g} {b}"),
    }
}

fn steps(v: f64) -> i64 {
    const STEPS_PER_UNIT: f64 = 1e4;
    const BESIDE_A_HALF_STEP: f64 = 0.137;
    (v * STEPS_PER_UNIT + BESIDE_A_HALF_STEP).round() as i64
}

pub(crate) fn pen(part: &EntityType) -> String {
    let common = part.common();
    let linetype = if common.linetype.is_empty() { "bylayer".into() } else { common.linetype.to_lowercase() };
    format!("{} {} {} {linetype} {} {}", common.layer, colour(common.color), common.line_weight.value(), steps(common.linetype_scale), common.transparency.to_alpha_value())
}

pub(crate) fn look(there: &[EntityType]) -> Option<u64> {
    let [x, y] = corner(there)?;
    let from_the_corner = |at: Vector3| format!("{} {}", steps(at.x - x), steps(at.y - y));
    let told = there.iter().map(|part| {
        let drawn = match part {
            EntityType::Line(line) => format!("line {} {}", from_the_corner(line.start), from_the_corner(line.end)),
            EntityType::Wipeout(paper) => format!("paper {} {} {}", from_the_corner(paper.insertion_point), steps(paper.width()), steps(paper.height())),
            EntityType::Text(text) => format!(
                "text {} {} {} {} {} {} {} {} {}",
                from_the_corner(text.alignment_point.unwrap_or(text.insertion_point)), steps(text.height), steps(text.rotation), steps(text.width_factor), steps(text.oblique_angle),
                text.horizontal_alignment as u8, text.vertical_alignment as u8, text.style.to_lowercase(), text.value,
            ),
            EntityType::LwPolyline(line) => {
                let corners = line.vertices.iter().map(|corner| from_the_corner(Vector3::new(corner.location.x, corner.location.y, 0.0))).collect::<Vec<_>>().join(" ");
                format!("polyline {corners} {}", steps(line.constant_width))
            }
            _ => return None,
        };
        Some(format!("{} {drawn}\n", pen(part)))
    }).collect::<Option<String>>()?;
    Some(crate::identity::hash(&told))
}

fn words<'a>(parts: impl IntoIterator<Item = &'a EntityType>) -> Vec<&'a str> {
    parts.into_iter().filter_map(|part| if let EntityType::Text(text) = part { Some(text.value.as_str()) } else { None }).collect()
}

enum Follows {
    Matches,
    CountedAgain(Placed, Option<String>),
    LeavesOut(Sheet, Option<String>),
    LagsBehind(Sheet),
}

fn follows(sheet: &Sheet, counted: &Counted, there: &[EntityType]) -> Result<Follows, String> {
    let untouched = counted.as_drawn.is_some() && counted.as_drawn == look(there);
    let Some(at) = corner(there).filter(|_| untouched && counted.whole_drawing) else {
        let said = Counted { said_to_lag_behind: true, ..counted.clone() };
        return Ok(if counted.said_to_lag_behind { Follows::Matches } else { Follows::LagsBehind(Sheet { shows: Shows::Quantities(said), ..sheet.clone() }) });
    };
    let doc = bridge::snapshot()?;
    let now = Table::count(&doc, at, None)?;
    if words(there) == words(now.drawn()) {
        let as_told = now.left_out == counted.left_out;
        let said = Counted { left_out: now.left_out.clone(), ..counted.clone() };
        return Ok(if as_told { Follows::Matches } else { Follows::LeavesOut(Sheet { shows: Shows::Quantities(said), ..sheet.clone() }, now.left_out) });
    }
    let former: Vec<(Handle, String)> = there.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect();
    bridge::refuse_locked(label(), &former.iter().map(|(_, layer)| layer.clone()).collect::<Vec<_>>())?;
    let left_out = now.left_out.clone();
    let space = there[0].common().owner_handle;
    let block = doc.block_records.iter().find(|b| b.handle == space);
    let placed = match block {
        Some(b) if b.name.eq_ignore_ascii_case("*Model_Space") => now.place(true, there, true)?,
        _ => {
            let Some(ObjectType::Layout(layout)) = block.and_then(|b| doc.objects.get(&b.layout)) else {
                return Err(tr("de plaats van de staat is onbekend", "could not find the layout of the bill").into());
            };
            bridge::on_layout(&layout.name, || now.place(true, there, false))?
        }
    };
    bridge::remove_drawn(label(), &former)?;
    Ok(Follows::CountedAgain(placed, left_out))
}

pub(crate) fn follow() {
    let mut sheets = beside::sheets();
    let (mut counted_again, mut lags_behind, mut left_out, mut failed) = (false, false, None, None);
    let (mut leaves_out, mut aside) = (false, false);
    for sheet in &mut sheets {
        let Shows::Quantities(counted) = &sheet.shows else { continue };
        let there = match sheet.parts() {
            Ok(there) if there.is_empty() => continue,
            there => there,
        };
        match there.and_then(|there| follows(sheet, counted, &there)) {
            Ok(Follows::Matches) => {}
            Ok(Follows::CountedAgain(now, not_in_it)) => {
                aside |= now.aside;
                (*sheet, counted_again, left_out) = (now.sheet, true, not_in_it);
            }
            Ok(Follows::LeavesOut(said, not_in_it)) => (*sheet, leaves_out, left_out) = (said, true, not_in_it),
            Ok(Follows::LagsBehind(said)) => (*sheet, lags_behind) = (said, true),
            Err(why) => failed = Some(why),
        }
    }
    if counted_again || lags_behind || leaves_out {
        failed = failed.or(beside::remember(&sheets).err());
    }
    if counted_again {
        let updated = if aside {
            tr("De hoeveelhedenstaat is mee bijgewerkt. Hij is groter geworden en staat nu op een vrije plek.", "The bill of quantities was updated along with it. It takes more room now and stands in a free place.")
        } else {
            tr("De hoeveelhedenstaat is mee bijgewerkt.", "The bill of quantities was updated along with it.")
        }.to_owned();
        bridge::push_info(&left_out.iter().fold(updated, |said, left_out| format!("{said} {left_out}.")));
    } else if let Some(left_out) = left_out {
        bridge::push_info(&format!("{left_out}."));
    }
    if lags_behind {
        bridge::push_info(tr("Een hoeveelhedenstaat telt nog wat er eerst stond, omdat je hem zelf had veranderd of omdat hij alleen een selectie telt. Teken hem opnieuw voor de getallen van nu.", "A bill of quantities still counts what was there before, because you had changed it yourself or because it counts only a selection. Draw it again for the numbers of now."));
    }
    if let Some(why) = failed {
        bridge::push_error(&tr_format!("De hoeveelhedenstaat telt nog wat er eerst stond: {}.", "The bill of quantities still counts what was there before: {}.", why.trim_end_matches('.')));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ocs_plugin_api::host::codec::{Line, Text};

    #[test]
    fn a_later_version_still_knows_the_table_in_a_saved_drawing() {
        let table = |x: f64, y: f64| {
            let mut line = EntityType::Line(Line::from_points(Vector3::new(x, y, 0.0), Vector3::new(x + 95.0, y, 0.0)));
            line.common_mut().layer = "B-XX-AL-X-G".into();
            let mut count = EntityType::Text(Text::with_value("142", Vector3::new(x + 1.0, y - 1.5, 0.0)).with_height(1.25).into());
            (count.common_mut().layer, count.common_mut().color) = ("B-XX-AL-X-T".into(), Color::Index(7));
            [line, count]
        };
        assert_eq!(look(&table(0.0, 0.0)), Some(0xed1e839d70e4aaae));
        assert_eq!(look(&table(136757.0, 456224.0)), Some(0xed1e839d70e4aaae));
    }
}
