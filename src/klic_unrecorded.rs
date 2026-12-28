use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::Discriminant;

use ocs_plugin_api::host::codec::EntityType;

use crate::bridge::{self, Found, Unrecorded};
use crate::emit;
use crate::gis::klic::{self, Levering};
use crate::gis::vector::Rect;
use crate::lang::{tr, tr_format};
use crate::nlcs::{self, Element};
use crate::object_data::{data, value};

pub(crate) const IN_PLAN: &str = "KLIC";
pub(crate) const IN_MODEL: &str = "KLIC 3D";

const SAME_PLACE_M: f64 = 0.01;
const SAME_TUBE_IN_PLAN_M: f64 = 0.03;
const SAME_TUBE_IN_HEIGHT_M: f64 = 0.25;
const SAME_TURN: f64 = 0.01;

type Form = Discriminant<EntityType>;
type Data = BTreeMap<String, String>;

pub(crate) fn id(entity: &EntityType) -> Option<&str> {
    value(entity, "gmlId").or_else(|| value(entity, "soort").and_then(|_| value(entity, "id")))
}

#[derive(Default)]
pub(crate) struct Standing {
    pub(crate) entities: Vec<EntityType>,
    pub(crate) told: String,
}

pub(crate) fn standing(source: &str, lev: &Levering, arriving: &HashSet<String>) -> Result<Standing, String> {
    let (once, other) = (lev.number_when_drawn_by_the_file_name(), lev.other_delivery_in_the_file_name());
    let numbered = |entity: &EntityType, number: Option<&str>| number.is_some_and(|number| value(entity, "meldnummer").unwrap_or("") == number);
    let found = bridge::elements_of_klic(|entity| {
        value(entity, "bron") == Some(source)
            && (!lev.meldnummer.is_empty() && numbered(entity, Some(&lev.meldnummer))
                || (numbered(entity, once) || numbered(entity, other)) && id(entity).is_some_and(|id| arriving.contains(id)))
    });
    let (others, own): (Vec<_>, Vec<_>) = match found {
        Ok(found) => found.into_iter().partition(|entity| numbered(entity, other)),
        Err(why) => return Ok(Standing {
            told: tr_format!(
                " LET OP: Open Infra kon niet zoeken naar deze levering zoals v2026.49.0 of ouder hem tekende ({why}). Stond hij al in deze tekening, dan staat hij er nu dubbel.",
                " NOTE: Open Infra could not look for this delivery as v2026.49.0 or older drew it ({why}). If it was already in this drawing, it is there twice now.",
            ),
            ..Standing::default()
        }),
    };
    let told = match (other, others.len()) {
        (Some(other), standing) if standing > 0 => tr_format!(
            " LET OP: de bestandsnaam noemt meldnummer {other}, maar in de levering staat {}. Elementen van {other} in deze tekening, van objecten die ook in deze levering zitten: {standing}. Die blijven staan, want ze kunnen van een andere levering zijn. Horen ze bij deze levering, dan kunnen die objecten er nu dubbel staan. Haal ze dan weg met GIS_IMPORT_REMOVE; met LIST erachter ziet u welke imports er zijn.",
            " NOTE: the file name says notification number {other}, but the delivery itself says {}. Elements of {other} in this drawing, of objects that are in this delivery too: {standing}. They stay, because they can be from another delivery. If they belong to this delivery, those objects may be there twice now. Then take them out with GIS_IMPORT_REMOVE; with LIST after it you see which imports there are.",
            lev.meldnummer,
        ),
        _ => String::new(),
    };
    let entities = bridge::without_record(own).map_err(|why| tr_format!(
        "{}: niets getekend. Zo is niet te zien of deze levering hier al staat. {why}",
        "{}: nothing was drawn. It cannot be seen whether this delivery is already here. {why}",
        lev.import_label(),
    ))?;
    Ok(Standing { entities, told })
}

pub(crate) fn ids(lev: &Levering) -> HashSet<String> {
    let features = lev.features.iter().filter_map(|feature| klic::attr(feature, "gmlId"));
    let areas = lev.extras.areas.iter().map(|area| area.id.as_str());
    let left_out = lev.contents.left_out.iter().map(|left| left.id.as_str());
    features.chain(areas).chain(left_out).map(str::to_owned).collect()
}

fn object_then(data: &Data) -> Option<&'static nlcs::Object> {
    let read = |key: &str| data.get(key).map_or("", String::as_str);
    match read("soort") {
        "" => klic::object_before_records(read("thema"), read("type")),
        "eis_voorzorgsmaatregel" => nlcs::object_by_name("ZZ", "GRENS"),
        _ => nlcs::object_by_name("ZZ", "DETAIL1"),
    }
}

fn by_object(arriving: &[EntityType]) -> HashMap<(String, Form), Vec<usize>> {
    let mut found: HashMap<(String, Form), Vec<usize>> = HashMap::new();
    for (at, entity) in arriving.iter().enumerate() {
        if let Some(id) = id(entity) {
            found.entry((id.to_owned(), std::mem::discriminant(entity))).or_default().push(at);
        }
    }
    found
}

fn delivered_as<'a>(now: &EntityType, objects: &'a HashMap<(String, Form), Vec<usize>>) -> &'a [usize] {
    id(now).and_then(|id| objects.get(&(id.to_owned(), std::mem::discriminant(now)))).map_or(&[], Vec::as_slice)
}

fn same_points(a: &[[f64; 2]], b: &[[f64; 2]], slack: f64) -> bool {
    let within = |a: &[[f64; 2]], b: &[[f64; 2]]| a.iter().all(|p| b.iter().any(|q| (p[0] - q[0]).hypot(p[1] - q[1]) <= slack));
    !a.is_empty() && !b.is_empty() && within(a, b) && within(b, a)
}

fn is_area(entity: &EntityType) -> bool {
    matches!(entity, EntityType::Hatch(_)) || matches!(entity, EntityType::LwPolyline(line) if line.is_closed)
}

fn at_the_same_place(now: &EntityType, arriving: &[EntityType], candidates: &[usize], project: Rect, slack: f64) -> Vec<usize> {
    let Some(points) = bridge::outline(now) else { return Vec::new() };
    let whole = |at: usize| bridge::outline(&arriving[at]).unwrap_or_default();
    let cut = |at: usize| bridge::cut(&whole(at), is_area(&arriving[at]), project);
    let same_text = |at: &usize| matches!((now, &arriving[*at]), (EntityType::Text(a), EntityType::Text(b)) if a.value == b.value);
    let mut one: Vec<usize> = candidates.iter().copied()
        .filter(|&at| same_points(&points, &whole(at), slack) || points.len() > 1 && cut(at).iter().any(|piece| same_points(&points, piece, slack)))
        .collect();
    one.sort_by_key(|at| !same_text(at));
    one.truncate(1);
    if !one.is_empty() || !matches!(now, EntityType::Hatch(_)) {
        return one;
    }
    let together = |of: &dyn Fn(usize) -> Vec<[f64; 2]>| candidates.iter().flat_map(|&at| of(at)).collect::<Vec<_>>();
    match same_points(&points, &together(&whole), slack) || same_points(&points, &together(&|at| cut(at).concat()), slack) {
        true => candidates.to_vec(),
        false => Vec::new(),
    }
}

fn whole_of_the_cut(now: &EntityType, arriving: &[EntityType], candidates: &[usize], area: Rect, slack: f64) -> Vec<usize> {
    let pieces = bridge::cut(&bridge::outline(now).unwrap_or_default(), is_area(now), area);
    let found: Option<Vec<usize>> = pieces.iter()
        .map(|piece| candidates.iter().copied().find(|&at| bridge::outline(&arriving[at]).is_some_and(|points| same_points(&points, piece, slack))))
        .collect();
    found.unwrap_or_default()
}

fn apart_from_place_and_size(entity: &EntityType) -> u64 {
    use ocs_plugin_api::host::codec::{Vector2, Vector3};

    let mut entity = entity.clone();
    match &mut entity {
        EntityType::LwPolyline(line) => {
            line.vertices.iter_mut().for_each(|vertex| vertex.location = Vector2::new(0.0, 0.0));
            line.vertices.dedup_by_key(|vertex| (vertex.bulge.to_bits(), vertex.start_width.to_bits(), vertex.end_width.to_bits()));
        }
        EntityType::Circle(circle) => {
            (circle.center.x, circle.center.y, circle.radius) = (0.0, 0.0, 0.0);
        }
        EntityType::Text(text) => {
            text.value.clear();
            text.insertion_point = Vector3::new(0.0, 0.0, text.insertion_point.z);
            text.alignment_point = None;
            (text.height, text.rotation) = (0.0, 0.0);
        }
        EntityType::Hatch(hatch) => {
            hatch.paths.clear();
            hatch.pattern.lines.iter_mut().for_each(|line| line.base_point = Vector2::new(0.0, 0.0));
        }
        EntityType::Mesh(mesh) => {
            mesh.vertices.clear();
            mesh.faces.clear();
        }
        _ => {}
    }
    bridge::geometry_print(&entity)
}

fn size(entity: &EntityType) -> f64 {
    match entity {
        EntityType::Circle(circle) => circle.radius,
        EntityType::Text(text) => text.height,
        _ => entity.common().linetype_scale,
    }
}

fn times_the_size(now: &EntityType, new: &EntityType) -> i64 {
    (size(now) / size(new) * 1e4).round() as i64
}

fn status_and_discipline(entity: &EntityType) -> Option<String> {
    nlcs::parse_layer(&entity.common().layer).ok().map(|layer| format!("{}-{}", layer.status.code(), layer.discipline))
}

fn element_then(entity: &EntityType, data: &Data) -> Element {
    match entity {
        EntityType::Text(_) => Element::T,
        EntityType::Hatch(_) => Element::A,
        EntityType::Circle(_) if !data.contains_key("soort") => Element::S,
        _ => Element::G,
    }
}

fn on_the_layer_of(entity: &EntityType, data: &Data, usual: &Option<String>) -> bool {
    nlcs::parse_layer(&entity.common().layer).ok().zip(object_then(data))
        .is_some_and(|(layer, object)| layer.group == object.group && layer.object.eq_ignore_ascii_case(&object.name) && layer.element.eq_ignore_ascii_case(element_then(entity, data).code()))
        && status_and_discipline(entity) == *usual
}

pub(crate) fn on_its_earlier_layer(old: &EntityType, new: &EntityType) -> bool {
    on_the_layer_of(old, &data(old), &status_and_discipline(new))
}

fn most_frequent<T: Eq + std::hash::Hash + Clone>(of: impl Iterator<Item = T>) -> Option<T> {
    let mut counted: HashMap<T, usize> = HashMap::new();
    of.for_each(|one| *counted.entry(one).or_default() += 1);
    counted.into_iter().max_by_key(|(_, n)| *n).map(|(one, _)| one)
}

struct Usual {
    status_and_discipline: Option<String>,
    sizes: HashMap<Form, i64>,
}

impl Usual {
    fn of(pairs: &[(&EntityType, &EntityType)]) -> Self {
        let forms: HashSet<Form> = pairs.iter().map(|(now, _)| std::mem::discriminant(*now)).collect();
        Self {
            status_and_discipline: most_frequent(pairs.iter().filter_map(|(now, _)| status_and_discipline(now))),
            sizes: forms.into_iter().filter_map(|form| {
                let sizes = pairs.iter().filter(|(now, _)| std::mem::discriminant(*now) == form).map(|(now, new)| times_the_size(now, new));
                Some((form, most_frequent(sizes)?))
            }).collect(),
        }
    }

    fn as_drawn_then(&self, now: &EntityType, new: &EntityType) -> bool {
        let data = data(now);
        let on_its_layer = on_the_layer_of(now, &data, &self.status_and_discipline);
        let with_its_text = match (now, new) {
            (EntityType::Text(now), EntityType::Text(new)) => {
                let turned = (now.rotation - new.rotation).rem_euclid(std::f64::consts::TAU);
                (now.value == new.value || now.value == klic::label_before_records(&data)) && turned.min(std::f64::consts::TAU - turned) <= SAME_TURN
            }
            _ => true,
        };
        on_its_layer
            && with_its_text
            && bridge::same_pen(now, new)
            && self.sizes.get(&std::mem::discriminant(now)) == Some(&times_the_size(now, new))
            && apart_from_place_and_size(now) == apart_from_place_and_size(new)
    }
}

pub(crate) fn in_plan(standing: Vec<EntityType>, arriving: &[EntityType], project: Rect, clipped: bool, recorded_before: bool, per_metre: f64) -> Vec<Unrecorded> {
    let slack = SAME_PLACE_M * per_metre;
    let objects = by_object(arriving);
    let places: Vec<Vec<usize>> = crate::parallel::map(&standing, |now| at_the_same_place(now, arriving, delivered_as(now, &objects), project, slack));
    let pairs: Vec<(&EntityType, &EntityType)> = standing.iter().zip(&places).filter_map(|(now, places)| Some((now, &arriving[*places.first()?]))).collect();
    let usual = Usual::of(&pairs);
    let mut found: Vec<Found> = standing.iter().zip(places).map(|(now, places)| match places.first() {
        Some(&first) if usual.as_drawn_then(now, &arriving[first]) => Found::AsDrawn(places),
        Some(_) => Found::Changed(places),
        None if clipped => match whole_of_the_cut(now, arriving, delivered_as(now, &objects), project, slack) {
            pieces if pieces.is_empty() => Found::Unclear,
            pieces => Found::WholeOfTheCut(pieces),
        },
        None => Found::Unclear,
    }).collect();
    let beside_their_line: Vec<(usize, Found)> = {
        let mut lines: HashMap<&str, Vec<&EntityType>> = HashMap::new();
        for (now, found) in standing.iter().zip(&found) {
            if let (EntityType::LwPolyline(_), false, Some(id)) = (now, matches!(found, Found::Unclear), id(now)) {
                lines.entry(id).or_default().push(now);
            }
        }
        let height = arriving.iter().find(|new| matches!(new, EntityType::Text(_))).map(size);
        standing.iter().enumerate().zip(&found).filter(|((_, now), found)| matches!((now, found), (EntityType::Text(_), Found::Unclear)))
            .filter_map(|((at, now), _)| {
                let labels = delivered_as(now, &objects);
                let then = labels_then(now, lines.get(id(now)?)?, height?).find(|then| at_the_same_place(now, std::slice::from_ref(then), &[0], project, slack) == [0])?;
                Some((at, if usual.as_drawn_then(now, &then) { Found::AsDrawn(labels.to_vec()) } else { Found::Changed(labels.to_vec()) }))
            }).collect()
    };
    for (at, settled) in beside_their_line {
        found[at] = settled;
    }
    for (at, label) in moved_labels(&standing, &found, &objects, recorded_before) {
        found[at] = Found::Changed(vec![label]);
    }
    standing.into_iter().zip(found).map(|(now, found)| Unrecorded { now, found }).collect()
}

struct Objects<'a> {
    displaced: HashSet<&'a str>,
    in_place: HashSet<&'a str>,
}

fn by_place<'a>(standing: impl Iterator<Item = (&'a EntityType, &'a Found)>) -> Objects<'a> {
    let (mut displaced, mut in_place) = (HashSet::new(), HashSet::new());
    for (now, found) in standing.filter(|(now, _)| !matches!(now, EntityType::Text(_))) {
        if let Some(id) = id(now) {
            if matches!(found, Found::Unclear) { &mut displaced } else { &mut in_place }.insert(id);
        }
    }
    displaced.retain(|id| !in_place.contains(id));
    Objects { displaced, in_place }
}

fn moved_labels(standing: &[EntityType], found: &[Found], objects: &HashMap<(String, Form), Vec<usize>>, recorded_before: bool) -> Vec<(usize, usize)> {
    let taken: HashSet<usize> = found.iter().flat_map(|found| match found {
        Found::AsDrawn(new) | Found::WholeOfTheCut(new) | Found::Changed(new) => new.as_slice(),
        Found::Unclear => &[],
    }).copied().collect();
    let Objects { displaced, in_place } = by_place(standing.iter().zip(found));
    let mut astray: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (at, (now, found)) in standing.iter().zip(found).enumerate() {
        if let (EntityType::Text(_), Found::Unclear, Some(id)) = (now, found, id(now)) {
            astray.entry(id).or_default().push(at);
        }
    }
    astray.into_iter().filter(|(id, _)| in_place.contains(id) || recorded_before && !displaced.contains(id)).flat_map(|(_, labels)| {
        let free: Vec<usize> = delivered_as(&standing[labels[0]], objects).iter().copied().filter(|new| !taken.contains(new)).collect();
        if labels.len() <= free.len() { labels.into_iter().zip(free).collect() } else { Vec::new() }
    }).collect()
}

pub(crate) fn told_of_the_kept_labels(unrecorded: &[Unrecorded], arriving: &[EntityType]) -> String {
    let differing: Vec<(&str, &str)> = unrecorded.iter().filter_map(|old| match (&old.now, &old.found) {
        (EntityType::Text(now), Found::Changed(new)) => match arriving.get(*new.first()?) {
            Some(EntityType::Text(new)) if new.value != now.value => Some((now.value.as_str(), new.value.as_str())),
            _ => None,
        },
        _ => None,
    }).collect();
    let Some((now, new)) = differing.first() else { return String::new() };
    tr_format!(
        " LET OP: labels die u had verplaatst of veranderd en die blijven staan met een andere tekst dan de levering nu geeft: {}. Bijvoorbeeld \"{now}\"; nu zou er \"{new}\" staan.",
        " NOTE: labels you had moved or changed, that stay with a different text from what the delivery gives now: {}. For example \"{now}\"; it would say \"{new}\" now.",
        differing.len(),
    )
}

fn labels_then<'a>(now: &'a EntityType, lines: &'a [&EntityType], height: f64) -> impl Iterator<Item = EntityType> + 'a {
    let data = data(now);
    let detail = data.get("bijlage").map(|file| format!("Detail: {}", file.rsplit('/').next().unwrap_or(file)));
    lines.iter().filter_map(move |line| {
        let points = bridge::outline(line)?;
        let (at, angle, text) = match &detail {
            Some(detail) => {
                let middle = |axis: usize| points.iter().map(|p| p[axis]).sum::<f64>() / points.len() as f64;
                ([middle(0), middle(1)], 0.0, detail.clone())
            }
            None => {
                let (middle, angle) = emit::label_spot(&points)?;
                let beside = size(now) * 0.9;
                ([middle[0] - angle.sin() * beside, middle[1] + angle.cos() * beside], emit::readable(angle), klic::label_before_records(&data))
            }
        };
        Some(emit::text(at, &text, height, angle, "", None))
    })
}

fn same_tube(now: &EntityType, then: &EntityType, per_metre: f64) -> bool {
    let (EntityType::Mesh(now), EntityType::Mesh(then)) = (now, then) else { return false };
    if now.vertices.is_empty() || now.vertices.len() != then.vertices.len() || now.faces.len() != then.faces.len() {
        return false;
    }
    let shifts: Vec<[f64; 3]> = now.vertices.iter().zip(&then.vertices)
        .map(|(a, b)| [a.x - b.x, a.y - b.y, a.z - b.z].map(|by| (by / per_metre).abs())).collect();
    let middle = |axis: usize| {
        let mut along: Vec<f64> = shifts.iter().map(|shift| shift[axis]).collect();
        along.sort_by(f64::total_cmp);
        along[along.len() / 2]
    };
    (0..3).all(|axis| middle(axis) <= SAME_PLACE_M)
        && shifts.iter().all(|[x, y, z]| x.hypot(*y) <= SAME_TUBE_IN_PLAN_M && *z <= SAME_TUBE_IN_HEIGHT_M)
}

pub(crate) fn in_model<'a>(standing: Vec<EntityType>, drawn_then: &HashMap<String, Vec<(usize, EntityType)>>, arriving: impl Iterator<Item = &'a EntityType>, per_metre: f64) -> Vec<Unrecorded> {
    let mut parts_now: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, new) in arriving.enumerate() {
        if let (EntityType::Mesh(_), Some(id)) = (new, id(new)) {
            parts_now.entry(id).or_default().push(at);
        }
    }
    let same_place: Vec<Option<(usize, &EntityType)>> = standing.iter()
        .map(|now| drawn_then.get(id(now)?)?.iter().find(|(_, then)| same_tube(now, then, per_metre)).map(|(part, then)| (*part, then))).collect();
    let usual = most_frequent(standing.iter().zip(&same_place).filter(|(_, then)| then.is_some()).filter_map(|(now, _)| status_and_discipline(now)));
    let found: Vec<Found> = standing.iter().zip(same_place).map(|(now, then)| {
        let Some((part, then)) = then else { return Found::Unclear };
        let object = id(now).unwrap_or_default();
        let parts = parts_now.get(object).map_or(&[][..], Vec::as_slice);
        let as_many_then = drawn_then[object].iter().map(|(part, _)| part + 1).max() == Some(parts.len());
        let on_its_layer = on_the_layer_of(now, &data(now), &usual);
        let untouched = on_its_layer && bridge::same_pen(now, then) && apart_from_place_and_size(now) == apart_from_place_and_size(then);
        match (untouched, as_many_then) {
            (true, true) => Found::AsDrawn(vec![parts[part]]),
            (true, false) => Found::AsDrawn(parts.to_vec()),
            (false, true) => Found::Changed(vec![parts[part]]),
            (false, false) => Found::Unclear,
        }
    }).collect();
    standing.into_iter().zip(found).map(|(now, found)| Unrecorded { now, found }).collect()
}

pub(crate) fn refuse_to_draw_twice<'a>(label: &str, unrecorded: &[Unrecorded], arriving: impl Iterator<Item = &'a EntityType>) -> Result<(), String> {
    let drawn: HashSet<&str> = arriving.filter(|entity| !matches!(entity, EntityType::Text(_))).filter_map(id).collect();
    let objects = by_place(unrecorded.iter().map(|old| (&old.now, &old.found)));
    let (twice, in_place) = (objects.displaced.intersection(&drawn).count(), objects.in_place.intersection(&drawn).count());
    if twice <= in_place || bridge::is_recorded(label) {
        return Ok(());
    }
    let (standing, both, removal) = (unrecorded.len(), twice + in_place, bridge::ImportRecord::id_without_record(&unrecorded[0].now));
    let cause = match value(&unrecorded[0].now, "bron") == Some(IN_MODEL) {
        true => tr("Dat gebeurt bijvoorbeeld als de projectlocatie, de gemeten maaiveldhoogte of VERGROOT nu anders is.", "This happens for example when the project location, the measured ground height or VERGROOT is different now."),
        false => tr("Dat gebeurt bijvoorbeeld als de projectlocatie nu anders is, of als alles samen is verplaatst.", "This happens for example when the project location is different now, or when everything was moved together."),
    };
    Err(tr_format!(
        "{label}: niets getekend. Elementen van deze levering die al in deze tekening staan zonder vastgelegde import: {standing}. Zo tekende v2026.49.0 of ouder ze. Objecten die anders liggen dan ze nu getekend zouden worden: {twice} van de {both}. Open Infra kan dus niet zien wat u zelf hebt veranderd, en opnieuw tekenen zou ze dubbel geven. {cause} Haal de oude elementen weg met GIS_IMPORT_REMOVE {removal} en importeer daarna opnieuw. Let op: dat wist ook wat u zelf aan deze elementen hebt veranderd en wat u ervan hebt gekopieerd. Wilt u de oude elementen houden, dan hoeft u niets te doen: er is niets gewijzigd.",
        "{label}: nothing was drawn. Elements of this delivery that are already in this drawing without a recorded import: {standing}. That is how v2026.49.0 or older drew them. Objects that lie differently from how they would be drawn now: {twice} of {both}. So Open Infra cannot see what you changed yourself, and drawing again would double them. {cause} Take the old elements out with GIS_IMPORT_REMOVE {removal} and import again. Note: that also erases what you changed on these elements yourself and what you copied from them. To keep the old elements you need not do anything: nothing was changed.",
    ))
}
