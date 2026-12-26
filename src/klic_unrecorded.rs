use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::Discriminant;

use ocs_plugin_api::host::codec::EntityType;

use crate::bridge::{self, Found, Unrecorded};
use crate::emit;
use crate::gis::klic::{self, Levering};
use crate::gis::vector::Rect;
use crate::lang::{tr, tr_format};
use crate::nlcs;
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

pub(crate) fn standing(source: &str, lev: &Levering, arriving: &HashSet<String>) -> Standing {
    let of_the_file = lev.number_of_the_file();
    let found = bridge::without_record(|entity| {
        let number = value(entity, "meldnummer").unwrap_or("");
        value(entity, "bron") == Some(source)
            && (!number.is_empty() && number == lev.meldnummer || number == of_the_file && id(entity).is_some_and(|id| arriving.contains(id)))
    });
    match found {
        Ok(entities) => Standing { entities, ..Standing::default() },
        Err(why) => Standing {
            told: tr_format!(
                " LET OP: Open Infra kon niet zoeken naar deze levering zoals v2026.49.0 of ouder hem tekende ({why}). Stond hij al in deze tekening, dan staat hij er nu dubbel.",
                " NOTE: Open Infra could not look for this delivery as v2026.49.0 or older drew it ({why}). If it was already in this drawing, it is there twice now.",
            ),
            ..Standing::default()
        },
    }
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

fn on_the_layer_of(entity: &EntityType, data: &Data, usual: &Option<String>) -> bool {
    nlcs::parse_layer(&entity.common().layer).ok().zip(object_then(data))
        .is_some_and(|(layer, object)| layer.group == object.group && layer.object.eq_ignore_ascii_case(&object.name))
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

pub(crate) fn in_plan(standing: Vec<EntityType>, arriving: &[EntityType], project: Rect, clipped: bool, per_metre: f64) -> Vec<Unrecorded> {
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
    standing.into_iter().zip(found).map(|(now, found)| Unrecorded { now, found }).collect()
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

pub(crate) fn in_model<'a>(standing: Vec<EntityType>, drawn_then: &HashMap<String, Vec<EntityType>>, arriving: impl Iterator<Item = &'a EntityType>, per_metre: f64) -> Vec<Unrecorded> {
    let arriving: Vec<&EntityType> = arriving.collect();
    let same_place: Vec<Option<&EntityType>> = standing.iter()
        .map(|now| drawn_then.get(id(now)?)?.iter().find(|then| same_tube(now, then, per_metre))).collect();
    let usual = most_frequent(standing.iter().zip(&same_place).filter(|(_, then)| then.is_some()).filter_map(|(now, _)| status_and_discipline(now)));
    standing.iter().zip(same_place).map(|(now, then)| {
        let Some(then) = then else { return Unrecorded { now: now.clone(), found: Found::Unclear } };
        let places = arriving.iter().enumerate().filter(|(_, new)| id(new) == id(now) && matches!(new, EntityType::Mesh(_))).map(|(at, _)| at).collect();
        let on_its_layer = on_the_layer_of(now, &data(now), &usual);
        let untouched = on_its_layer && bridge::same_pen(now, then) && apart_from_place_and_size(now) == apart_from_place_and_size(then);
        Unrecorded { now: now.clone(), found: if untouched { Found::AsDrawn(places) } else { Found::Changed(places) } }
    }).collect()
}

pub(crate) fn refuse_to_draw_twice<'a>(label: &str, unrecorded: &[Unrecorded], arriving: impl Iterator<Item = &'a EntityType>) -> Result<(), String> {
    const TOO_FEW_TO_REFUSE: usize = 10;
    let drawn: HashSet<&str> = arriving.filter(|entity| !matches!(entity, EntityType::Text(_))).filter_map(id).collect();
    let twice: HashSet<&str> = unrecorded.iter().filter(|old| matches!(old.found, Found::Unclear) && !matches!(old.now, EntityType::Text(_))).filter_map(|old| id(&old.now)).filter(|id| drawn.contains(id)).collect();
    if twice.len() <= TOO_FEW_TO_REFUSE || 2 * twice.len() <= drawn.len() || bridge::is_recorded(label) {
        return Ok(());
    }
    let (standing, twice, removal) = (unrecorded.len(), twice.len(), bridge::ImportRecord::id_without_record(&unrecorded[0].now));
    let cause = match value(&unrecorded[0].now, "bron") == Some(IN_MODEL) {
        true => tr("Dat gebeurt bijvoorbeeld als de projectlocatie, de gemeten maaiveldhoogte of VERGROOT nu anders is.", "This happens for example when the project location, the measured ground height or VERGROOT is different now."),
        false => tr("Dat gebeurt bijvoorbeeld als de projectlocatie nu anders is, of als alles samen is verplaatst.", "This happens for example when the project location is different now, or when everything was moved together."),
    };
    Err(tr_format!(
        "{label}: niets getekend. In deze tekening staan al {standing} elementen van deze levering zonder vastgelegde import. Zo tekende v2026.49.0 of ouder ze. {twice} objecten liggen anders dan ze nu getekend zouden worden, dus Open Infra kan niet zien wat u zelf hebt veranderd, en opnieuw tekenen zou ze dubbel geven. {cause} Haal de oude elementen weg met GIS_IMPORT_REMOVE {removal} en importeer daarna opnieuw. Let op: dat wist ook wat u zelf aan deze elementen hebt veranderd en wat u ervan hebt gekopieerd. Wilt u de oude elementen houden, dan hoeft u niets te doen: er is niets gewijzigd.",
        "{label}: nothing was drawn. This drawing already holds {standing} elements of this delivery without a recorded import. That is how v2026.49.0 or older drew them. {twice} objects lie differently from how they would be drawn now, so Open Infra cannot see what you changed yourself, and drawing again would double them. {cause} Take the old elements out with GIS_IMPORT_REMOVE {removal} and import again. Note: that also erases what you changed on these elements yourself and what you copied from them. To keep the old elements you need not do anything: nothing was changed.",
    ))
}
