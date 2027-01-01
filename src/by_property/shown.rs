use std::collections::{BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::Mesh;
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};

use super::{decimals_that_matter, matched, nothing_matches, Matched, Object, Objects, Property, Question, Swatch, Value};
use crate::beside::{self, FoundItsPlace, Landed, Sheet, Shows, Stood};
use crate::bridge::{self, ImportRecord};
use crate::coloured;
use crate::hoeveelheden::{above, drawn_table, table_size, Column, Line, TABLE_TEXT};
use crate::lang::{tr, tr_format};
use crate::nlcs::LayerSpec;
use crate::quantity_table::{corner, look, pen};
use crate::things::views::make_way::{hold_as_a_group, lie_where_it_lay, tie_together};

const CLASSES: usize = 6;
const UNKNOWN: (u8, u8, u8) = (150, 150, 150);
const LOW_TO_HIGH: [(u8, u8, u8); CLASSES] = [(112, 72, 180), (82, 110, 200), (52, 148, 190), (52, 180, 140), (140, 210, 90), (253, 231, 60)];
const APART: [(u8, u8, u8); 8] = [(31, 119, 180), (255, 127, 14), (44, 160, 44), (214, 39, 40), (148, 103, 189), (140, 86, 75), (227, 119, 194), (23, 190, 207)];
const LABELS: &str = "Label · ";
const LABEL_LAYER: &str = "laag";

pub(super) struct Asking<'a> {
    pub(super) question: &'a Question,
    pub(super) selected: Option<BTreeSet<u64>>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Told {
    pub(crate) title: String,
    pub(crate) place: Option<FoundItsPlace>,
    question: Question,
    selected: Option<BTreeSet<u64>>,
    language: String,
    lines: u64,
    as_drawn: Option<u64>,
    said_to_lag_behind: bool,
}

impl Told {
    pub(crate) fn still_stands(&self, parts: &[EntityType]) -> bool {
        self.is_as_drawn(parts) && self.place.as_ref().is_some_and(|place| place.still_stands(parts))
    }

    fn is_as_drawn(&self, parts: &[EntityType]) -> bool {
        self.as_drawn.is_some() && self.as_drawn == look(parts)
    }
}

#[derive(Debug, PartialEq)]
struct Class {
    name: String,
    colour: (u8, u8, u8),
    upto: Option<f64>,
    text: Option<String>,
}

fn round_step(spread: f64, highest: f64) -> f64 {
    let finest = 10f64.powi(-(decimals_that_matter(highest) as i32));
    let size = 10f64.powf((spread.max(20.0 * finest) / 20.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|times| times * size).find(|step| *step >= spread / 20.0).unwrap_or(size)
}

fn classes(values: &[&Value], property: &Property) -> Vec<Class> {
    let mut numbers: Vec<f64> = values.iter().filter_map(|value| value.number()).collect();
    numbers.sort_by(f64::total_cmp);
    if numbers.len() == values.len() && !numbers.is_empty() {
        let at = |share: f64| numbers[((numbers.len() - 1) as f64 * share).round() as usize];
        let (lowest, highest) = (numbers[0], numbers[numbers.len() - 1]);
        let step = round_step(at(0.95) - at(0.05), highest);
        let mut edges: Vec<f64> = (1..CLASSES).map(|i| (at(i as f64 / CLASSES as f64) / step).round() * step).map(|edge| (edge * 1e4).round() / 1e4).collect();
        edges.dedup();
        edges.retain(|edge| *edge > lowest && *edge <= highest);
        if edges.is_empty() {
            edges.extend(numbers.iter().copied().find(|n| *n > lowest));
        }
        let all_the_same = |upto: Option<f64>| numbers.iter().take_while(|n| upto.is_none_or(|upto| **n < upto)).all(|n| *n == lowest);
        let last = edges.len();
        return (0..=last).map(|i| Class {
            name: match (i.checked_sub(1).map(|below| property.told(edges[below])), edges.get(i).map(|edge| property.told(*edge))) {
                (None, _) if all_the_same(edges.first().copied()) => property.told(lowest),
                (None, Some(to)) => tr_format!("minder dan {to}", "less than {to}"),
                (Some(from), Some(to)) => tr_format!("{from} tot {to}", "{from} to {to}"),
                (Some(from), None) => tr_format!("{from} of meer", "{from} or more"),
                (None, None) => tr_format!("{} tot en met {}", "{} up to {}", property.told(lowest), property.told(highest)),
            },
            colour: LOW_TO_HIGH[if last == 0 { 0 } else { i * (CLASSES - 1) / last }],
            upto: edges.get(i).copied(),
            text: None,
        }).collect();
    }
    let mut counted: HashMap<String, usize> = HashMap::new();
    for value in values {
        *counted.entry(value.worded(property)).or_default() += 1;
    }
    let mut counted: Vec<(String, usize)> = counted.into_iter().collect();
    counted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let shown = if counted.len() > APART.len() { APART.len() - 1 } else { counted.len() };
    let mut found: Vec<Class> = counted.iter().take(shown).zip(APART).map(|((text, _), colour)| Class { name: text.clone(), colour, upto: None, text: Some(text.clone()) }).collect();
    if counted.len() > shown {
        found.push(Class { name: tr_format!("{} andere waarden", "{} other values", counted.len() - shown), colour: APART[shown], upto: None, text: None });
    }
    found
}

fn class_of(classes: &[Class], value: &Value, property: &Property) -> usize {
    let by_text = classes.iter().any(|class| class.text.is_some());
    classes.iter().position(|class| match (value, by_text) {
        (Value::Number(n), false) => class.upto.is_none_or(|upto| *n < upto),
        _ => class.text.as_ref().is_none_or(|text| *text == value.worded(property)),
    }).unwrap_or(classes.len().saturating_sub(1))
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::Rgb { r, g, b }
}

fn not_known() -> String {
    tr("niet bekend", "not known").to_owned()
}

fn scale() -> f64 {
    beside::scale(unit_factor())
}

fn unit_factor() -> f64 {
    bridge::target().map_or(1.0, |t| t.unit_factor)
}

fn heading(groups: &[Matched], asking: &Asking) -> String {
    let names = groups.iter().map(|group| group.group.to_uppercase()).collect::<Vec<_>>().join(", ");
    let property = groups[0].property;
    let selection = asking.selected.as_ref().map(|_| tr("SELECTIE", "SELECTION").to_owned()).unwrap_or_default();
    [names, property.name.to_uppercase(), asking.question.asked.told(property), selection].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub(super) fn select(groups: &[Matched]) -> Result<String, String> {
    let handles: Vec<Handle> = groups.iter().flat_map(|group| &group.hits).flat_map(|(object, _)| object.parts.iter().copied()).collect();
    bridge::select(&handles)?;
    Ok(tr_format!("{} elementen geselecteerd.", "{} entities selected.", handles.len()))
}

pub(super) fn is_coloured(doc: &CadDocument) -> bool {
    doc.model_space_entities().any(coloured::is_covered)
}

pub(super) fn has_a_legend(doc: &CadDocument) -> bool {
    beside::sheets().iter().any(|sheet| matches!(sheet.shows, Shows::Legend(_)) && sheet.handles.iter().any(|handle| doc.get_entity(Handle::from(*handle)).is_some()))
}

#[derive(Default)]
struct Repaint {
    before: Vec<EntityType>,
    after: Vec<EntityType>,
}

impl Repaint {
    fn of<'a>(changing: impl Iterator<Item = &'a EntityType>, paint: impl Fn(&mut EntityType)) -> Repaint {
        let before: Vec<EntityType> = changing.cloned().collect();
        let mut after = before.clone();
        after.iter_mut().for_each(paint);
        Repaint { before, after }
    }
}

struct Drawn<'a> {
    columns: Vec<Column>,
    lines: Vec<Line>,
    at: Option<[f64; 2]>,
    title: String,
    asking: &'a Asking<'a>,
    shows: fn(Told) -> Shows,
}

struct Placed {
    layers: Vec<(LayerSpec, Vec<EntityType>)>,
    place: Option<FoundItsPlace>,
    landed: Landed,
}

impl Drawn<'_> {
    fn placed(&self, doc: &CadDocument, stood: Option<(Stood, bool)>) -> Result<Placed, String> {
        let k = scale();
        let above = above(TABLE_TEXT) * k;
        let size = table_size(&self.title, &self.columns, &self.lines, TABLE_TEXT).map(|mm| mm * k);
        let put_by_hand = stood.as_ref().filter(|(_, by_hand)| *by_hand).map(|(stood, _)| stood.corner);
        let mut landed = match &stood {
            Some((Stood { corner: [x, y], handles }, true)) if self.at.is_none() => beside::put_by_hand(doc, handles, beside::hanging_from([*x, y + above], size)),
            _ => Landed::WhereAsked,
        };
        let free = || {
            let stood = stood.map(|(stood, _)| Stood { corner: [stood.corner[0], stood.corner[1] + above], ..stood });
            let ([x, y], now) = beside::free_spot(doc, size, unit_factor(), stood)?;
            landed = now;
            Some([x, y - above])
        };
        let at = self.at.or(put_by_hand);
        let place = at.is_none();
        let at = at.or_else(free).ok_or(tr("geef AT=x,y: de tekening is leeg", "give AT=x,y: the drawing is empty"))?;
        let mut layers = drawn_table(&self.title, &self.columns, &self.lines, at, k, TABLE_TEXT, "XX");
        tie_together(layers.iter_mut().flat_map(|(_, drawn)| drawn), &self.title);
        Ok(Placed { layers, place: if place { FoundItsPlace::at(at) } else { None }, landed })
    }

    fn told(&self, place: Option<FoundItsPlace>, there: &[EntityType]) -> Told {
        Told {
            title: self.title.clone(),
            place,
            question: self.asking.question.clone(),
            selected: self.asking.selected.clone(),
            language: crate::lang::code().to_owned(),
            lines: counted(&self.lines),
            as_drawn: look(there),
            said_to_lag_behind: false,
        }
    }
}

fn what_is_left_of(sheet: &Sheet, rest: &[EntityType]) -> Sheet {
    let mut sheet = Sheet::new(sheet.shows.clone(), &rest.iter().map(|e| e.common().handle).collect::<Vec<_>>());
    if let Some(told) = sheet.told_mut() {
        told.as_drawn = look(rest);
    }
    sheet
}

fn counted(lines: &[Line]) -> u64 {
    crate::identity::hash(&lines.iter().map(|line| line.cells.join("\t") + "\n").collect::<String>())
}

fn replace(doc: &CadDocument, label: &str, repaint: Repaint, is_former: impl Fn(&Shows) -> bool, new: Option<Drawn>) -> Result<String, String> {
    let standing = beside::sheets();
    let (mut former, mut kept, mut by_hand, mut changed_by_the_user) = (Vec::new(), Vec::new(), false, false);
    for sheet in &standing {
        let Some(told) = sheet.told().filter(|_| is_former(&sheet.shows)) else {
            kept.push(sheet.clone());
            continue;
        };
        let parts = sheet.parts()?;
        if parts.is_empty() {
            continue;
        }
        if told.is_as_drawn(&parts) {
            by_hand = !told.still_stands(&parts);
            former.push((sheet.clone(), parts));
        } else {
            changed_by_the_user = true;
        }
    }
    let going: Vec<EntityType> = former.iter().flat_map(|(_, parts)| parts).cloned().collect();
    let stood = corner(&going).map(|corner| (Stood { corner, handles: going.iter().map(|e| e.common().handle).collect() }, by_hand));
    let placed = new.as_ref().map(|new| new.placed(doc, stood)).transpose()?;
    let touched: BTreeSet<String> = repaint.after.iter().chain(&going).map(|e| e.common().layer.clone())
        .chain(placed.iter().flat_map(|placed| placed.layers.iter().map(|(spec, _)| spec.name.clone()))).collect();
    let landed = placed.as_ref().map_or("", |placed| placed.landed.said());
    let mut left = 0;
    bridge::with_import_undo(label, || {
        bridge::refuse_locked(label, &touched.into_iter().collect::<Vec<_>>())?;
        let Repaint { before, after } = repaint;
        let mut handles = Vec::new();
        let draw = |handles: &mut Vec<Handle>| {
            if let (Some(new), Some(Placed { layers, place, .. })) = (&new, placed) {
                let mut entities = Vec::new();
                for (spec, drawn) in layers {
                    bridge::ensure_nlcs_layer(&spec);
                    entities.extend(drawn);
                }
                *handles = bridge::add_entities_handles(label, entities.clone())?;
                hold_as_a_group(&entities, handles)?;
                let there: Vec<EntityType> = bridge::entities(handles)?.into_iter().flatten().collect();
                lie_where_it_lay(&there, &going);
                kept.push(Sheet::new((new.shows)(new.told(place, &there)), handles));
            }
            bridge::update_on_imported_layers(label, after)?;
            beside::remember(&kept.iter().chain(former.iter().map(|(sheet, _)| sheet)).cloned().collect::<Vec<_>>())
        };
        draw(&mut handles).map_err(|why: String| {
            let restored = [bridge::take_back_whole(label, &handles), bridge::update_on_imported_layers(label, before), beside::remember(&standing)];
            match restored.into_iter().find_map(Result::err) {
                None => why,
                Some(not_restored) => tr_format!("{why}. De tekening is niet helemaal teruggezet ({not_restored}); gebruik Ongedaan maken", "{why}. The drawing was not put back completely ({not_restored}); use Undo"),
            }
        })?;
        let removal = bridge::remove_drawn(label, &going.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect::<Vec<_>>());
        for (sheet, _) in &former {
            let rest = sheet.parts()?;
            left += rest.len();
            if !rest.is_empty() {
                kept.push(what_is_left_of(sheet, &rest));
            }
        }
        beside::remember(&kept)?;
        removal.map(drop)
    })?;
    let yours = if changed_by_the_user { tr(" Wat er stond hebt u aangepast; dat blijft staan.", " You changed what stood there; that stays.") } else { "" };
    let rest = if left > 0 { tr_format!(" {left} delen van wat er stond konden niet weg; vraag het nog eens.", " {left} parts of what stood there could not be removed; ask again.") } else { String::new() };
    Ok(format!("{landed}{yours}{rest}"))
}

pub(super) fn uncoloured(doc: &CadDocument) -> Result<String, String> {
    let repaint = Repaint::of(doc.model_space_entities().filter(|e| coloured::is_covered(e)), coloured::uncover);
    let n = repaint.after.len();
    let note = replace(doc, tr("Eigen kleuren terug", "Own colours back"), repaint, |shows| matches!(shows, Shows::Legend(_)), None)?;
    Ok(tr_format!("{n} elementen hebben hun eigen kleur terug.", "{n} entities have their own colour back.") + if note.is_empty() { tr(" De legenda is weg.", " The legend is gone.") } else { &note })
}

struct Painted {
    legend: Vec<Swatch>,
    paints: HashMap<Handle, (u8, u8, u8)>,
}

impl Painted {
    fn of(groups: &[Matched]) -> Painted {
        let property = groups[0].property;
        let classes = classes(&groups.iter().flat_map(|group| group.hits.iter().map(|(_, value)| *value)).collect::<Vec<_>>(), property);
        let mut legend: Vec<Swatch> = classes.iter().map(|class| Swatch { name: class.name.clone(), objects: 0, colour: class.colour }).collect();
        let mut paints: HashMap<Handle, (u8, u8, u8)> = HashMap::new();
        for (object, value) in groups.iter().flat_map(|group| &group.hits) {
            let class = &mut legend[class_of(&classes, value, property)];
            class.objects += 1;
            paints.extend(object.parts.iter().map(|part| (*part, class.colour)));
        }
        let unknown: Vec<&Object> = groups.iter().flat_map(|group| group.unknown.iter().copied()).collect();
        if !unknown.is_empty() {
            paints.extend(unknown.iter().flat_map(|object| &object.parts).map(|part| (*part, UNKNOWN)));
            legend.push(Swatch { name: not_known(), objects: unknown.len(), colour: UNKNOWN });
        }
        Painted { legend, paints }
    }

    fn lines(&self) -> Vec<Line> {
        self.legend.iter().map(|class| Line { cells: vec![class.name.clone(), class.objects.to_string()], colour: Some(rgb(class.colour)) }).collect()
    }

    fn is_still_so(&self, doc: &CadDocument) -> bool {
        doc.model_space_entities().filter_map(|e| Some((e, self.paints.get(&e.common().handle)?))).all(|(e, paint)| match coloured::shown(e) {
            Some(colour) => colour == rgb(*paint),
            None => coloured::is_covered(e),
        })
    }
}

pub(super) fn colour(doc: &CadDocument, groups: &[Matched], asking: &Asking) -> Result<(String, Vec<Swatch>), String> {
    let painted = Painted::of(groups);
    let changing = doc.model_space_entities().filter(|e| painted.paints.contains_key(&e.common().handle) || coloured::is_covered(e));
    let repaint = Repaint::of(changing, |e| match painted.paints.get(&e.common().handle) {
        Some(colour) => coloured::cover(e, rgb(*colour)),
        None => coloured::uncover(e),
    });
    let columns = vec![
        Column { narrowest: 70.0, name: groups[0].property.name.clone(), right: false },
        Column { narrowest: 24.0, name: tr("aantal", "count").into(), right: true },
    ];
    let legend = Drawn { columns, lines: painted.lines(), at: None, title: heading(groups, asking), asking, shows: Shows::Legend };
    let note = replace(doc, tr("Kleur per eigenschap", "Colour by property"), repaint, |shows| matches!(shows, Shows::Legend(_)), Some(legend))?;
    Ok((tr("Gekleurd, met een legenda in de tekening.", "Coloured, with a legend in the drawing.").to_owned() + &note, painted.legend))
}

fn table_of(groups: &[Matched]) -> (Vec<Column>, Vec<Line>) {
    let property = groups[0].property;
    let values: Vec<&Value> = groups.iter().flat_map(|group| group.hits.iter().map(|(_, value)| *value)).collect();
    let unknown: usize = groups.iter().map(|group| group.unknown.len()).sum();
    let classes = classes(&values, property);
    let mut counted = vec![(0, 0.0); classes.len()];
    for value in &values {
        let (n, sum) = &mut counted[class_of(&classes, value, property)];
        *n += 1;
        *sum += value.number().unwrap_or(0.0);
    }
    let total: f64 = counted.iter().map(|(_, sum)| sum).sum();
    let row = |name: &str, n: usize, sum: String| Line { cells: [name.to_owned(), n.to_string()].into_iter().chain(property.adds_up.then_some(sum)).collect(), colour: None };
    let mut lines: Vec<Line> = classes.iter().zip(counted).map(|(class, (n, sum))| row(&class.name, n, property.told(sum))).collect();
    lines.push(row(tr("samen", "total"), values.len(), property.told(total)));
    if unknown > 0 {
        lines.push(row(&not_known(), unknown, "?".into()));
    }
    let mut columns = vec![
        Column { narrowest: 70.0, name: property.name.clone(), right: false },
        Column { narrowest: 24.0, name: tr("aantal", "count").into(), right: true },
    ];
    if property.adds_up {
        columns.push(Column { narrowest: 36.0, name: tr("samen", "total").into(), right: true });
    }
    (columns, lines)
}

pub(super) fn table(doc: &CadDocument, groups: &[Matched], asking: &Asking, at: Option<[f64; 2]>) -> Result<String, String> {
    let (columns, lines) = table_of(groups);
    let title = heading(groups, asking);
    let is_former = |shows: &Shows| matches!(shows, Shows::ByProperty(told) if told.question == *asking.question && told.selected == asking.selected);
    if nothing_matches(groups) && !beside::sheets().iter().any(|sheet| is_former(&sheet.shows) && sheet.parts().is_ok_and(|parts| !parts.is_empty())) {
        return Ok(tr("Niets voldoet, dus er is geen tabel getekend.", "Nothing matches, so no table was drawn.").into());
    }
    let new = Drawn { columns, lines, at, title, asking, shows: Shows::ByProperty };
    let note = replace(doc, tr("Tabel per eigenschap", "Table by property"), Repaint::default(), is_former, Some(new))?;
    Ok(tr("De tabel staat in de tekening. Hij telt niet vanzelf opnieuw; vraag hem nog eens en hij wordt vervangen.", "The table is in the drawing. It is not counted again by itself; ask again and it is replaced.").to_owned() + &note)
}

fn lags_behind(sheet: &Sheet, told: &Told, doc: &CadDocument, all: &Objects) -> bool {
    let chosen = told.selected.as_ref().map(|selected| all.only(selected));
    let groups = matched(chosen.as_ref().unwrap_or(all), &told.question);
    if groups.is_empty() || matches!(sheet.shows, Shows::Legend(_)) && nothing_matches(&groups) {
        return true;
    }
    match sheet.shows {
        Shows::Legend(_) => {
            let painted = Painted::of(&groups);
            counted(&painted.lines()) != told.lines || !painted.is_still_so(doc)
        }
        _ => counted(&table_of(&groups).1) != told.lines,
    }
}

pub(crate) fn follow() {
    let mut sheets = beside::sheets();
    let checked: Vec<usize> = sheets.iter().enumerate()
        .filter(|(_, sheet)| sheet.told().is_some_and(|told| !told.said_to_lag_behind) && sheet.parts().is_ok_and(|parts| !parts.is_empty()))
        .map(|(at, _)| at)
        .collect();
    if checked.is_empty() {
        return;
    }
    let Ok(doc) = bridge::snapshot() else { return };
    let kinds = crate::things::copies::kinds_or_shipped();
    let mut in_language: HashMap<String, Objects> = HashMap::new();
    let (mut colours, mut tables) = (false, false);
    for at in checked {
        let sheet = &mut sheets[at];
        let Some(told) = sheet.told() else { continue };
        let lags = crate::lang::speaking(&told.language, || {
            let all = in_language.entry(told.language.clone()).or_insert_with(|| Objects::of(&doc, &kinds, None));
            lags_behind(sheet, told, &doc, all)
        });
        if !lags {
            continue;
        }
        match sheet.shows {
            Shows::Legend(_) => colours = true,
            _ => tables = true,
        }
        if let Some(told) = sheet.told_mut() {
            told.said_to_lag_behind = true;
        }
    }
    if !(colours || tables) || beside::remember(&sheets).is_err() {
        return;
    }
    if colours {
        bridge::push_info(tr("De kleuren per eigenschap en de legenda kloppen niet meer met de tekening van nu. Kleur opnieuw met Op eigenschap.", "The colours by property and the legend no longer match the drawing as it is now. Colour again with By property."));
    }
    if tables {
        bridge::push_info(tr("Een tabel per eigenschap telt nog wat er eerst stond. Vraag hem opnieuw voor de getallen van nu.", "A table by property still counts what was there before. Ask for it again for the numbers of now."));
    }
}

fn spot(object: &Object, drawn: &HashMap<Handle, &EntityType>) -> Option<([f64; 2], f64)> {
    let parts: Vec<&EntityType> = object.parts.iter().filter_map(|part| drawn.get(part).copied()).filter(|part| !crate::civiel::landmeten::is_cross(part)).collect();
    if let [EntityType::Point(point)] = parts.as_slice() {
        return Some(([point.location.x, point.location.y], point.location.z));
    }
    let corners = |mesh: &Mesh| mesh.faces.iter().map(|face| face.vertices.iter().filter_map(|&at| mesh.vertices.get(at)).map(|p| [p.x, p.y]).collect::<Vec<_>>()).collect::<Vec<_>>();
    let rings = parts.iter().flat_map(|part| match part {
        EntityType::Mesh(mesh) => corners(mesh),
        part => bridge::outline(part).into_iter().collect(),
    });
    let wide = |ring: &Vec<[f64; 2]>| if ring.len() > 2 { crate::gis::vector::signed_area(ring).abs() } else { 0.0 };
    let widest = rings.max_by(|a, b| wide(a).total_cmp(&wide(b)))?;
    let at = crate::gis::vector::label_point(&widest).or_else(|| crate::emit::label_spot(&widest).map(|(at, _)| at)).or_else(|| widest.first().copied())?;
    let top = parts.iter().map(|part| part.as_entity().bounding_box().max.z).fold(f64::MIN, f64::max);
    Some((at, if top.is_finite() { top } else { 0.0 }))
}

pub(super) fn labels() -> Vec<ImportRecord> {
    ImportRecord::all().into_iter().filter(|import| import.source.starts_with(LABELS)).collect()
}

fn changed_by_the_user(label: &EntityType) -> bool {
    let as_written = crate::object_data::value(label, LABEL_LAYER).map(|layer| crate::emit::text([0.0; 2], "", 1.0, 0.0, layer, None));
    as_written.is_none_or(|as_written| pen(&as_written) != pen(label))
}

pub(crate) fn labels_of_yours(import: &ImportRecord, removing: &str) -> Result<HashSet<Handle>, String> {
    if !import.source.starts_with(LABELS) {
        return Ok(HashSet::new());
    }
    let there: Vec<EntityType> = bridge::entities(&import.handles())?.into_iter().flatten().collect();
    let (yours, as_written): (Vec<&EntityType>, Vec<&EntityType>) = there.iter().partition(|label| changed_by_the_user(label));
    let layers: BTreeSet<String> = as_written.iter().map(|label| label.common().layer.clone()).collect();
    bridge::refuse_locked(removing, &layers.into_iter().collect::<Vec<_>>())?;
    Ok(yours.iter().map(|label| label.common().handle).collect())
}

fn remove_labels(removing: &str, but: Option<&str>) -> Result<(usize, usize), String> {
    let imports: Vec<ImportRecord> = labels().into_iter().filter(|import| but != Some(import.source.as_str())).collect();
    imports.iter().try_for_each(|import| labels_of_yours(import, removing).map(drop))?;
    imports.iter().try_fold((0, 0), |(removed, yours), import| {
        let removal = bridge::remove_import(import)?;
        Ok((removed + removal.removed, yours + removal.changed.len()))
    })
}

fn left_of_yours(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => tr(" Een eerder label dat u hebt aangepast blijft staan.", " One earlier label that you changed stays.").into(),
        n => tr_format!(" {n} eerdere labels die u hebt aangepast blijven staan.", " {n} earlier labels that you changed stay."),
    }
}

fn nowhere(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => tr(" Een object heeft geen plek voor een label.", " One object has no place for a label.").into(),
        n => tr_format!(" {n} objecten hebben geen plek voor een label.", " {n} objects have no place for a label."),
    }
}

pub(super) fn unlabelled() -> Result<String, String> {
    let label = tr("Labels weg", "Labels gone");
    let (removed, yours) = bridge::with_import_undo(label, || remove_labels(label, None))?;
    Ok(tr_format!("{removed} labels weggehaald.", "{removed} labels removed.") + &left_of_yours(yours))
}

pub(super) fn label(doc: &CadDocument, groups: &[Matched]) -> Result<String, String> {
    const TEXT_MM: f64 = 1.8;
    let property = groups[0].property;
    let drawn: HashMap<Handle, &EntityType> = doc.model_space_entities().map(|e| (e.common().handle, e)).collect();
    let layer = bridge::gis_layer("GIS", &format!("LABEL {}", property.name));
    let known = groups.iter().flat_map(|group| &group.hits).map(|(object, value)| (*object, value.worded(property)));
    let unknown = groups.iter().flat_map(|group| &group.unknown).map(|object| (*object, not_known()));
    let height = TEXT_MM * scale();
    let texts: Vec<EntityType> = known.chain(unknown).filter_map(|(object, told)| {
        let (at, top) = spot(object, &drawn)?;
        let data = bridge::object_data([("bron", "Open Infra".to_owned()), ("label", property.name.clone()), (LABEL_LAYER, layer.clone()), ("lokaal_id", object.id.to_string())]);
        let mut text = crate::emit::text(at, &told, height, 0.0, &layer, Some(&data));
        if let EntityType::Text(text) = &mut text {
            text.insertion_point.z = top;
            text.alignment_point.iter_mut().for_each(|at| at.z = top);
        }
        Some(text)
    }).collect();
    let n = texts.len();
    if n == 0 {
        return Err(tr("deze objecten hebben geen plek voor een label", "these objects have no place for a label").into());
    }
    let without_a_place = groups.iter().map(|group| group.hits.len() + group.unknown.len()).sum::<usize>() - n;
    let scale = (scale() / unit_factor() * 1000.0).round();
    let group = format!("{LABELS}{}", property.name);
    let delivery = bridge::Delivery { asked: vec![bridge::EVERYTHING.into()], ..bridge::Delivery::placed(crate::gis::crs::Position::made_in_the_drawing()) };
    let label = tr("Labels per eigenschap", "Labels by property");
    let (yours, written) = bridge::with_import_undo(label, || {
        bridge::refuse_locked(label, std::slice::from_ref(&layer))?;
        let (_, yours) = remove_labels(label, Some(&group))?;
        bridge::ensure_layer(&layer, Color::Index(7));
        Ok((yours, bridge::refresh_own(&group, &group, texts, &delivery)?))
    })?;
    Ok(tr_format!("{n} labels op laag {layer}, leesbaar op schaal 1:{scale}.", "{n} labels on layer {layer}, readable at scale 1:{scale}.") + &nowhere(without_a_place) + &left_of_yours(yours + written.yours))
}
