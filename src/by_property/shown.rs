use std::collections::{BTreeSet, HashMap};

use ocs_plugin_api::host::codec::entities::Mesh;
use ocs_plugin_api::host::codec::{CadDocument, Color, EntityType, Handle};

use super::{Asked, Matched, Object, Property, Swatch, Value};
use crate::beside::{self, Sheet, Shows, Stood};
use crate::bridge::{self, ImportRecord};
use crate::coloured;
use crate::hoeveelheden::{drawn_table, Column, Line, ROW_MM};
use crate::lang::{tr, tr_format};
use crate::quantity_table::corner;

const CLASSES: usize = 6;
const UNKNOWN: (u8, u8, u8) = (150, 150, 150);
const LOW_TO_HIGH: [(u8, u8, u8); CLASSES] = [(112, 72, 180), (82, 110, 200), (52, 148, 190), (52, 180, 140), (140, 210, 90), (253, 231, 60)];
const APART: [(u8, u8, u8); 8] = [(31, 119, 180), (255, 127, 14), (44, 160, 44), (214, 39, 40), (148, 103, 189), (140, 86, 75), (227, 119, 194), (23, 190, 207)];
const LABELS: &str = "Label · ";

#[derive(Debug, PartialEq)]
struct Class {
    name: String,
    colour: (u8, u8, u8),
    upto: Option<f64>,
    text: Option<String>,
}

fn round_step(spread: f64) -> f64 {
    let size = 10f64.powf((spread.max(1e-6) / 20.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|times| times * size).find(|step| *step >= spread / 20.0).unwrap_or(size)
}

fn classes(values: &[&Value], property: &Property) -> Vec<Class> {
    let mut numbers: Vec<f64> = values.iter().filter_map(|value| value.number()).collect();
    numbers.sort_by(f64::total_cmp);
    if numbers.len() == values.len() && !numbers.is_empty() {
        let at = |share: f64| numbers[((numbers.len() - 1) as f64 * share).round() as usize];
        let step = round_step(at(0.95) - at(0.05));
        let mut edges: Vec<f64> = (1..CLASSES).map(|i| (at(i as f64 / CLASSES as f64) / step).round() * step).collect();
        edges.dedup();
        edges.retain(|edge| *edge > numbers[0] && *edge <= numbers[numbers.len() - 1]);
        let last = edges.len();
        return (0..=last).map(|i| Class {
            name: match (i.checked_sub(1).map(|below| property.told(edges[below])), edges.get(i).map(|edge| property.told(*edge))) {
                (None, Some(to)) => tr_format!("minder dan {to}", "less than {to}"),
                (Some(from), Some(to)) => tr_format!("{from} tot {to}", "{from} to {to}"),
                (Some(from), None) => tr_format!("{from} of meer", "{from} or more"),
                (None, None) => property.told(numbers[0]),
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

fn heading(groups: &[Matched], asked: &Asked) -> String {
    let names = groups.iter().map(|group| group.group.to_uppercase()).collect::<Vec<_>>().join(", ");
    let property = groups[0].property;
    [names, property.name.to_uppercase(), asked.told(property)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

pub(super) fn select(groups: &[Matched]) -> Result<String, String> {
    let handles: Vec<Handle> = groups.iter().flat_map(|group| &group.hits).flat_map(|(object, _)| object.parts.iter().copied()).collect();
    bridge::select(&handles)?;
    Ok(tr_format!("{} elementen geselecteerd.", "{} entities selected.", handles.len()))
}

pub(super) fn is_coloured(doc: &CadDocument) -> bool {
    doc.model_space_entities().any(is_covered)
}

fn is_covered(e: &EntityType) -> bool {
    e.common().extended_data.get_record(coloured::APP).is_some()
}

fn refuse_locked(label: &str, changing: &[EntityType]) -> Result<(), String> {
    let layers: BTreeSet<String> = changing.iter().map(|e| e.common().layer.clone()).collect();
    bridge::refuse_locked(label, &layers.into_iter().collect::<Vec<_>>())
}

pub(super) fn uncoloured(doc: &CadDocument) -> Result<String, String> {
    let label = tr("Eigen kleuren terug", "Own colours back");
    let back: Vec<EntityType> = doc.model_space_entities().filter(|e| is_covered(e)).cloned().map(|mut e| {
        coloured::uncover(&mut e);
        e
    }).collect();
    let n = back.len();
    bridge::with_import_undo(label, || {
        refuse_locked(label, &back)?;
        bridge::update_on_imported_layers(label, back)?;
        remove_sheet(label, &Shows::Legend)
    })?;
    Ok(tr_format!("{n} elementen hebben hun eigen kleur terug; de legenda is weg.", "{n} entities have their own colour back; the legend is gone."))
}

pub(super) fn colour(doc: &CadDocument, groups: &[Matched], asked: &Asked) -> Result<(String, Vec<Swatch>), String> {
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
    let changed: Vec<EntityType> = doc.model_space_entities().filter(|e| paints.contains_key(&e.common().handle) || is_covered(e)).cloned().map(|mut e| {
        match paints.get(&e.common().handle) {
            Some(colour) => coloured::cover(&mut e, rgb(*colour)),
            None => coloured::uncover(&mut e),
        }
        e
    }).collect();
    let columns = [
        Column { width: 70.0, name: property.name.clone(), right: false },
        Column { width: 24.0, name: tr("aantal", "count").into(), right: true },
    ];
    let lines: Vec<Line> = legend.iter().map(|class| Line { cells: vec![class.name.clone(), class.objects.to_string()], colour: Some(rgb(class.colour)) }).collect();
    let label = tr("Kleur per eigenschap", "Colour by property");
    bridge::with_import_undo(label, || {
        refuse_locked(label, &changed)?;
        bridge::update_on_imported_layers(label, changed)?;
        put_sheet(doc, label, Shows::Legend, &heading(groups, asked), &columns, &lines, None)
    })?;
    Ok((tr("Gekleurd, met een legenda in de tekening.", "Coloured, with a legend in the drawing.").into(), legend))
}

fn is_the_same(a: &Shows, b: &Shows) -> bool {
    match (a, b) {
        (Shows::Legend, Shows::Legend) => true,
        (Shows::ByProperty(a), Shows::ByProperty(b)) => a == b,
        _ => false,
    }
}

fn remove_sheet(label: &str, shows: &Shows) -> Result<Option<Stood>, String> {
    let (former, kept): (Vec<Sheet>, Vec<Sheet>) = beside::sheets().into_iter().partition(|sheet| is_the_same(&sheet.shows, shows));
    if former.is_empty() {
        return Ok(None);
    }
    let parts: Vec<EntityType> = former.iter().map(Sheet::parts).collect::<Result<Vec<_>, _>>()?.concat();
    bridge::remove_drawn(label, &parts.iter().map(|e| (e.common().handle, e.common().layer.clone())).collect::<Vec<_>>())?;
    beside::remember(&kept)?;
    Ok(corner(&parts).map(|corner| Stood { corner, handles: parts.iter().map(|e| e.common().handle).collect() }))
}

fn put_sheet(doc: &CadDocument, label: &str, shows: Shows, title: &str, columns: &[Column], lines: &[Line], at: Option<[f64; 2]>) -> Result<(), String> {
    const ABOVE_MM: f64 = 8.0;
    const SWATCHES_MM: f64 = 10.0;
    let k = scale();
    let stood = remove_sheet(label, &shows)?;
    let free = || {
        let size = [(columns.iter().map(|column| column.width).sum::<f64>() + SWATCHES_MM) * k, ((lines.len() as f64 + 1.0) * ROW_MM + ABOVE_MM) * k];
        let stood = stood.map(|stood| Stood { corner: [stood.corner[0], stood.corner[1] + ABOVE_MM * k], ..stood });
        beside::free_spot(doc, size, unit_factor(), stood).map(|[x, y]| [x, y - ABOVE_MM * k])
    };
    let at = at.or_else(free).ok_or(tr("geef AT=x,y: de tekening is leeg", "give AT=x,y: the drawing is empty"))?;
    let mut entities = Vec::new();
    for (spec, drawn) in drawn_table(title, columns, lines, at, k, "XX") {
        bridge::ensure_nlcs_layer(&spec);
        entities.extend(drawn);
    }
    let handles = bridge::add_entities_handles(label, entities)?;
    beside::placed(Sheet::new(shows, &handles))
}

pub(super) fn table(doc: &CadDocument, groups: &[Matched], asked: &Asked, at: Option<[f64; 2]>) -> Result<String, String> {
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
    let row = |name: &str, n: usize, sum: String, colour: Option<Color>| Line { cells: [name.to_owned(), n.to_string()].into_iter().chain(property.adds_up.then_some(sum)).collect(), colour };
    let mut lines: Vec<Line> = classes.iter().zip(counted).map(|(class, (n, sum))| row(&class.name, n, property.told(sum), None)).collect();
    if unknown > 0 {
        lines.push(row(&not_known(), unknown, "?".into(), None));
    }
    lines.push(row(tr("samen", "total"), values.len() + unknown, property.told(total), None));
    let mut columns = vec![
        Column { width: 70.0, name: property.name.clone(), right: false },
        Column { width: 24.0, name: tr("aantal", "count").into(), right: true },
    ];
    if property.adds_up {
        columns.push(Column { width: 36.0, name: tr("samen", "total").into(), right: true });
    }
    let title = heading(groups, asked);
    let label = tr("Tabel per eigenschap", "Table by property");
    bridge::with_import_undo(label, || put_sheet(doc, label, Shows::ByProperty(title.clone()), &title, &columns, &lines, at))?;
    Ok(tr("De tabel staat in de tekening. Hij telt niet vanzelf opnieuw; vraag hem nog eens en hij wordt vervangen.", "The table is in the drawing. It is not counted again by itself; ask again and it is replaced.").into())
}

fn spot(object: &Object, drawn: &HashMap<Handle, &EntityType>) -> Option<([f64; 2], f64)> {
    let parts: Vec<&EntityType> = object.parts.iter().filter_map(|part| drawn.get(part).copied()).collect();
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

fn remove_labels(but: Option<&str>) -> Result<(usize, usize), String> {
    let mut told = (0, 0);
    for import in labels().iter().filter(|import| but != Some(import.source.as_str())) {
        let removal = bridge::remove_import(import)?;
        told = (told.0 + removal.removed, told.1 + removal.changed.len());
    }
    Ok(told)
}

fn left_of_yours(n: usize) -> String {
    match n {
        0 => String::new(),
        n => tr_format!(" {n} eerdere labels die u hebt aangepast blijven staan.", " {n} earlier labels that you changed stay."),
    }
}

pub(super) fn unlabelled() -> Result<String, String> {
    let (removed, yours) = bridge::with_import_undo(tr("Labels weg", "Labels gone"), || remove_labels(None))?;
    Ok(tr_format!("{removed} labels weggehaald.", "{removed} labels removed.") + &left_of_yours(yours))
}

pub(super) fn label(doc: &CadDocument, groups: &[Matched]) -> Result<String, String> {
    const TEXT_MM: f64 = 1.8;
    let property = groups[0].property;
    let drawn: HashMap<Handle, &EntityType> = doc.model_space_entities().map(|e| (e.common().handle, e)).collect();
    let layer = bridge::gis_layer("GIS", &format!("LABEL {}", property.name));
    let known = groups.iter().flat_map(|group| &group.hits).map(|(object, value)| (*object, value.worded(property)));
    let unknown = groups.iter().flat_map(|group| &group.unknown).map(|object| (*object, not_known()));
    let texts: Vec<EntityType> = known.chain(unknown).filter_map(|(object, told)| {
        let (at, top) = spot(object, &drawn)?;
        let data = bridge::object_data([("bron", "Open Infra".to_owned()), ("label", property.name.clone()), ("lokaal_id", object.id.to_string())]);
        let mut text = crate::emit::text(at, &told, TEXT_MM * scale(), 0.0, &layer, Some(&data));
        if let EntityType::Text(text) = &mut text {
            text.insertion_point.z = top;
            text.alignment_point.iter_mut().for_each(|at| at.z = top);
        }
        Some(text)
    }).collect();
    let n = texts.len();
    let scale = (scale() / unit_factor() * 1000.0).round();
    let group = format!("{LABELS}{}", property.name);
    let delivery = bridge::Delivery { asked: vec![bridge::EVERYTHING.into()], ..bridge::Delivery::placed(crate::gis::crs::Position::made_in_the_drawing()) };
    let (yours, written) = bridge::with_import_undo(tr("Labels per eigenschap", "Labels by property"), || {
        let (_, yours) = remove_labels(Some(&group))?;
        bridge::ensure_layer(&layer, Color::Index(7));
        Ok((yours, bridge::refresh_own(&group, &group, texts, &delivery)?))
    })?;
    Ok(tr_format!("{n} labels op laag {layer}, leesbaar op schaal 1:{scale}.", "{n} labels on layer {layer}, readable at scale 1:{scale}.") + &left_of_yours(yours + written.yours))
}
