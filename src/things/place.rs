use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::{XRecordEntry, XRecordValue};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use super::journal::{self, Cause, Change, Named};
use super::ground::Ground;
use super::kinds::{another_kind, without_revision, Kind, Kinds, Shape};
use super::record::{self, Layer, Origin, Read, Reason, Record, Status, Target, Value};
use super::shape::{self, Geometry, Ring};
use super::views::plan::{self, Placed};
use super::views::spots::{self, Arrived, Standing};
use super::views::{Look, Looks, View};
use super::border::{Border, Borders};
use super::{copies, levels, originals, reconcile};
use crate::bridge;
use crate::datum::Datum;
use crate::gis::crs::{Placement, Transformer, normalize};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::nlcs::LayerSpec;
use crate::sources::fetch::{self, Area, Fault};
use crate::sources::form::{Form, OWN_ID};
use crate::sources::rounded::Rounded;
use crate::sources::series::without_results;
use crate::sources::meaning::{self, Part, Thing};
use crate::sources::{own_file, people};

pub const VIEW_PATH: &[&str] = &["OPENINFRA", "VIEW"];
pub const DELIVERY_PATH: &[&str] = &["OPENINFRA", "DELIVERY"];

pub struct Request {
    pub form: Form,
    pub layers: Vec<String>,
    pub area: Area,
    pub incomplete: bool,
    pub again: bool,
    pub large: bool,
    pub other_revisions: Vec<Form>,
    pub said: Vec<String>,
}

impl Request {
    pub fn of(form: &Form, layers: Vec<String>, area: Area) -> Result<Request, String> {
        let mut drawn = copies::Drawn::read()?;
        let (form, said) = drawn.settle(form)?;
        Ok(Request { other_revisions: drawn.others(&form), form, layers, area, incomplete: false, again: false, large: false, said })
    }
}

pub struct Setting {
    pub site: Site,
    pub unit_factor: f64,
    pub looks: Looks,
    pub datum: Option<Datum>,
    pub plan_view: (Uuid, bool),
}

struct Ready {
    id: Uuid,
    stable: bool,
    kind: String,
    record: Record,
    shapes: Vec<EntityType>,
    views: Vec<EntityType>,
    original: String,
    whole_row: u64,
    place: u64,
    in_other_revisions: Vec<InRevision>,
    reach: Reach,
}

struct Delivered {
    delivery: Uuid,
    header: originals::Header,
    things: Vec<Ready>,
    told_of_people: bool,
    report: Json,
}

pub struct Prepared {
    form: Form,
    other_revisions: Vec<Form>,
    layers: Vec<LayerSpec>,
    deliveries: Vec<Delivered>,
    plan_view: (Uuid, bool),
    looks: Looks,
    again: bool,
    said: Vec<String>,
    timings: BTreeMap<&'static str, u64>,
}

fn path(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

pub fn project_datum(site: &Site) -> Option<Datum> {
    crate::gis::crs::in_netherlands(site.lon, site.lat).then_some(Datum::NAP)
}

pub fn plan_view() -> Result<(Uuid, bool), String> {
    for (name, entries) in bridge::xrecords_list(&path(VIEW_PATH))? {
        if entries.first().and_then(|e| e.value.as_string()) == Some("plan") {
            let frozen = entries.get(1).and_then(|e| e.value.as_bool()).unwrap_or(false);
            if let Ok(id) = Uuid::parse_str(&name) {
                return Ok((id, frozen));
            }
        }
    }
    Ok((Uuid::new_v4(), false))
}

fn view_record(id: Uuid, looks: &Looks) -> Named {
    let standard = serde_json::to_value(looks.standard).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    (
        id.simple().to_string().to_uppercase(),
        vec![
            XRecordEntry::string(1, "plan".to_string()),
            XRecordEntry::new(290, XRecordValue::Bool(false)),
            XRecordEntry::string(1, standard),
            XRecordEntry::string(1, looks.language.to_string()),
            XRecordEntry::new(40, XRecordValue::Double(looks.scale)),
        ],
    )
}

fn geometry(parts: &[Part], to: &dyn Fn(f64, f64) -> Result<[f64; 2], String>, border: Option<&Border>, kind: &Kind) -> Result<(Geometry, Placed, Reach), String> {
    use meaning::Geometry as G;
    let placed = match parts.first().map(|p| &p.geometry) {
        Some(G::Point(v)) => Placed::Point { at: to(v.x, v.y)?, radius: 0.0 },
        Some(G::Line(_)) => {
            let mut lines = Vec::new();
            for part in parts {
                if let G::Line(vs) = &part.geometry {
                    lines.push(vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?);
                }
            }
            Placed::Lines(lines)
        }
        Some(G::Ring(_)) => {
            let mut polygons: Vec<Vec<Vec<[f64; 2]>>> = Vec::new();
            let mut at: HashMap<usize, usize> = HashMap::new();
            for (i, part) in parts.iter().enumerate() {
                let G::Ring(vs) = &part.geometry else { continue };
                let ring = vs.iter().map(|v| to(v.x, v.y)).collect::<Result<Vec<_>, _>>()?;
                match part.hole_of.and_then(|o| at.get(&o)) {
                    Some(&p) => polygons[p].push(ring),
                    None => {
                        at.insert(i, polygons.len());
                        polygons.push(vec![ring]);
                    }
                }
            }
            Placed::Areas(polygons)
        }
        None => return Err(tr("geen geometrie", "no geometry").into()),
    };
    fitted(placed, border, kind)
}

fn geometry_of(placed: &Placed) -> Geometry {
    match placed {
        Placed::Point { at, .. } => Geometry::Point([at[0], at[1], 0.0]),
        Placed::Lines(lines) => Geometry::Lines(lines.iter().map(|l| l.iter().map(|p| [p[0], p[1], 0.0]).collect()).collect()),
        Placed::Areas(polygons) => Geometry::Areas(polygons.clone()),
    }
}

pub(crate) fn fitted(placed: Placed, border: Option<&Border>, kind: &Kind) -> Result<(Geometry, Placed, Reach), String> {
    let Some(border) = border else { return Ok((geometry_of(&placed), placed, Reach::Inside)) };
    let reach = match border.holds(&placed)? {
        true => Reach::Inside,
        false if kind.cut_at_area => Reach::Cut,
        false => Reach::Outside,
    };
    if let (Reach::Cut, true, Placed::Areas(polygons)) = (reach, kind.is_a_boundary(), &placed) {
        return boundary_within(polygons, border);
    }
    let placed = match placed {
        Placed::Lines(lines) if reach == Reach::Cut => Placed::Lines(border.cut_lines(&lines)?),
        Placed::Areas(polygons) if reach == Reach::Cut => Placed::Areas(border.cut_areas(&polygons)?),
        whole => whole,
    };
    let nothing_left = match &placed {
        Placed::Point { .. } => false,
        Placed::Lines(lines) => lines.is_empty(),
        Placed::Areas(polygons) => polygons.is_empty(),
    };
    if nothing_left {
        return Err(outside_the_area());
    }
    Ok((geometry_of(&placed), placed, reach))
}

fn boundary_within(polygons: &[Vec<Vec<[f64; 2]>>], border: &Border) -> Result<(Geometry, Placed, Reach), String> {
    let within = Placed::Areas(border.cut_areas(polygons)?);
    let Some(middle) = plan::anchor(&within) else { return Err(outside_the_area()) };
    let lines = border.outline_within(polygons)?;
    let (placed, reach) = if lines.is_empty() { (Placed::Point { at: middle, radius: 0.0 }, Reach::Around) } else { (Placed::Lines(lines), Reach::Cut) };
    Ok((geometry_of(&placed), placed, reach))
}

fn outside_the_area() -> String {
    tr("ligt buiten het projectgebied", "lies outside the project area").into()
}

fn source_of(thing: &Thing, feature: &Json) -> Option<String> {
    thing.identifier.clone().or_else(|| meaning::id(&feature["id"]))
}

fn without_its_id(mut feature: Json) -> Json {
    feature.as_object_mut().map(|f| f.remove("id"));
    feature["properties"].as_object_mut().map(|p| p.remove(OWN_ID));
    feature
}

pub(crate) fn content(form: &Form, layer: &str, feature: &Json) -> u64 {
    let mut supplied = without_results(feature.clone(), form.meaning(layer));
    supplied.as_object_mut().map(|row| row.remove(people::LEFT_OUT_HERE));
    let text = if form.has_passing_ids(layer) { without_its_id(supplied) } else { supplied }.to_string();
    hash_of(&text)
}

pub(crate) fn hash_of(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn content_both_read(one: &Form, other: &Form, layer: &str, row: &Json) -> u64 {
    let mut row = without_its_id(other.only_what_is_read(layer, one.only_what_is_read(layer, row.clone())));
    if let Some(properties) = row["properties"].as_object_mut() {
        properties.retain(|field, _| ![one, other].iter().filter_map(|form| form.meaning(layer)).any(|m| m.identifier.contains(field)));
    }
    content(one, layer, &row)
}

type KindAndLayer = (String, String);

fn without_heights(geometry: &Json) -> Json {
    match geometry {
        Json::Array(position) if position.first().is_some_and(Json::is_number) => position.iter().take(2).map(Json::as_f64).collect(),
        Json::Array(parts) => parts.iter().map(without_heights).collect(),
        Json::Object(fields) => fields.iter().map(|(name, value)| (name.clone(), without_heights(value))).collect(),
        other => other.clone(),
    }
}

fn place_of(feature: &Json) -> u64 {
    hash_of(&without_heights(&feature["geometry"]).to_string())
}

impl Ready {
    fn kind_and_layer(&self) -> KindAndLayer {
        (without_revision(&self.kind).to_string(), self.record.origin.as_ref().map(|o| o.layer.clone()).unwrap_or_default())
    }

    fn number(&self) -> Option<&str> {
        self.record.origin.as_ref()?.source.as_deref()
    }

    fn has_another_number_than(&self, e: &Earlier) -> bool {
        let differ = |a: Option<&str>, b: Option<&str>| a.zip(b).is_some_and(|(a, b)| a != b);
        differ(self.number().filter(|_| self.stable), e.number_now.as_deref()) || self.in_other_revisions.iter().any(|r| r.form == e.form && differ(r.number.as_deref(), e.number.as_deref()))
    }
}

struct InRevision {
    form: String,
    number: Option<String>,
    content: u64,
}

impl InRevision {
    fn of(other: &Form, now: &Form, layer: &str, delivered: &Json) -> InRevision {
        let stable = other.meaning(layer).is_some_and(|m| m.proven_stable());
        let number = meaning::identifier_of(other, layer, delivered).filter(|_| stable);
        InRevision { form: other.key(), number, content: content_both_read(now, other, layer, delivered) }
    }
}

type Saved = (Uuid, u32);

struct Earlier {
    form: String,
    saved: Saved,
    place: u64,
    number: Option<String>,
    number_now: Option<String>,
    content: Option<u64>,
}

#[derive(Default)]
struct Here {
    kinds: HashMap<Saved, String>,
    ids: HashMap<(String, String, String), Vec<Saved>>,
    numbers: HashMap<(String, String), Vec<Saved>>,
    contents: HashMap<(String, String, u64), Vec<Saved>>,
    of_other_revisions: HashMap<KindAndLayer, Vec<Earlier>>,
}

impl Here {
    fn delivered(&self, coming: &[&Ready]) -> Result<HashMap<Uuid, Saved>, String> {
        let mut found = self.of_this_revision(coming)?;
        let used: HashSet<Saved> = found.values().copied().collect();
        let mut left: HashMap<KindAndLayer, Vec<&Ready>> = HashMap::new();
        for t in coming.iter().filter(|t| !found.contains_key(&t.id)) {
            left.entry(t.kind_and_layer()).or_default().push(t);
        }
        for (key, coming) in left {
            let there = self.of_other_revisions.get(&key).into_iter().flatten().filter(|e| !used.contains(&e.saved)).collect();
            found.extend(one_to_one(coming, there));
        }
        self.delivered_as_another_kind(coming, &mut found)?;
        Ok(found)
    }

    fn delivered_as_another_kind(&self, coming: &[&Ready], found: &mut HashMap<Uuid, Saved>) -> Result<(), String> {
        by_number(coming, &self.numbers, |t, number| (t.kind_and_layer().1, number), found)?;
        let used: HashSet<Saved> = found.values().copied().collect();
        let mut left: HashMap<String, Vec<&Ready>> = HashMap::new();
        for t in coming.iter().filter(|t| !found.contains_key(&t.id)) {
            left.entry(t.kind_and_layer().1).or_default().push(t);
        }
        for (at, coming) in left {
            let there = self.of_other_revisions.iter().filter(|((_, layer), _)| *layer == at).flat_map(|(_, there)| there).filter(|e| !used.contains(&e.saved)).collect();
            found.extend(one_to_one(coming, there));
        }
        Ok(())
    }

    fn of_this_revision(&self, coming: &[&Ready]) -> Result<HashMap<Uuid, Saved>, String> {
        let mut found = HashMap::new();
        let mut used: HashSet<Saved> = HashSet::new();
        for same in Same::FROM_THE_SUREST_ON {
            for t in coming {
                if found.contains_key(&t.id) {
                    continue;
                }
                if let Some(saved) = self.saved_as(same, t).into_iter().flatten().find(|saved| !used.contains(*saved)) {
                    used.insert(*saved);
                    found.insert(t.id, *saved);
                }
            }
        }
        by_number(coming, &self.ids, |t, number| {
            let (kind, layer) = t.kind_and_layer();
            (kind, layer, number)
        }, &mut found)?;
        Ok(found)
    }

    fn saved_as(&self, same: Same, t: &Ready) -> Option<&Vec<Saved>> {
        let (kind, layer) = t.kind_and_layer();
        match same {
            Same::Row => self.contents.get(&(kind, layer, t.whole_row)),
            Same::WhereItIsRead => self.contents.get(&(kind, layer, t.record.origin.as_ref()?.content)),
        }
    }
}

#[derive(Clone, Copy)]
enum Same {
    Row,
    WhereItIsRead,
}

impl Same {
    const FROM_THE_SUREST_ON: [Same; 2] = [Same::Row, Same::WhereItIsRead];
}

#[derive(Clone, Copy)]
enum Evidence {
    NumberNowInPlace,
    NumberNow,
    NumberThenInPlace,
    NumberThen,
    ContentInPlace,
    NumberKeptInPlace,
}

type Clue<'a> = (&'a str, &'a str, u64, u64);

impl Evidence {
    const FROM_THE_SUREST_ON: [Evidence; 6] = [Evidence::NumberNowInPlace, Evidence::NumberNow, Evidence::NumberThenInPlace, Evidence::NumberThen, Evidence::ContentInPlace, Evidence::NumberKeptInPlace];

    fn in_the_drawing(self, e: &Earlier) -> Option<Clue<'_>> {
        Some(match self {
            Evidence::NumberNowInPlace => ("", e.number_now.as_deref()?, e.place, 0),
            Evidence::NumberNow => ("", e.number_now.as_deref()?, 0, 0),
            Evidence::NumberThenInPlace => (&e.form, e.number.as_deref()?, e.place, 0),
            Evidence::NumberThen => (&e.form, e.number.as_deref()?, 0, 0),
            Evidence::ContentInPlace => (&e.form, "", e.place, e.content?),
            Evidence::NumberKeptInPlace => ("", e.number.as_deref()?, e.place, 0),
        })
    }

    fn coming(self, t: &Ready) -> Vec<Clue<'_>> {
        let then = |place: u64| t.in_other_revisions.iter().filter_map(|r| Some((r.form.as_str(), r.number.as_deref()?, place, 0))).collect();
        match self {
            Evidence::NumberNowInPlace => t.number().map(|number| ("", number, t.place, 0)).into_iter().collect(),
            Evidence::NumberNow => t.number().map(|number| ("", number, 0, 0)).into_iter().collect(),
            Evidence::NumberThenInPlace => then(t.place),
            Evidence::NumberThen => then(0),
            Evidence::ContentInPlace => t.in_other_revisions.iter().map(|r| (r.form.as_str(), "", t.place, r.content)).collect(),
            Evidence::NumberKeptInPlace => t.number().filter(|_| t.stable).map(|number| ("", number, t.place, 0)).into_iter().collect(),
        }
    }

    fn holds_between(self, t: &Ready, e: &Earlier) -> bool {
        matches!(self, Evidence::NumberNowInPlace | Evidence::NumberNow | Evidence::NumberThenInPlace | Evidence::NumberThen) || !t.has_another_number_than(e)
    }
}

fn by_number<K: Eq + std::hash::Hash>(coming: &[&Ready], saved: &HashMap<K, Vec<Saved>>, key: impl Fn(&Ready, String) -> K, found: &mut HashMap<Uuid, Saved>) -> Result<(), String> {
    let used: HashSet<Saved> = found.values().copied().collect();
    let mut sharing: HashMap<K, (String, Vec<&Ready>)> = HashMap::new();
    for t in coming.iter().filter(|t| t.stable && !found.contains_key(&t.id)) {
        if let Some(number) = t.number() {
            sharing.entry(key(t, number.to_owned())).or_insert_with(|| (number.to_owned(), Vec::new())).1.push(t);
        }
    }
    let mut groups: Vec<(String, Vec<&Ready>, Vec<Saved>)> = Vec::new();
    let mut repeated: BTreeMap<Uuid, BTreeSet<u32>> = BTreeMap::new();
    for (key, (number, coming)) in sharing {
        let there: Vec<Saved> = saved.get(&key).into_iter().flatten().filter(|saved| !used.contains(*saved)).copied().collect();
        if coming.len() > 1 || there.iter().any(|saved| *saved != there[0]) {
            for (delivery, row) in &there {
                repeated.entry(*delivery).or_default().insert(*row);
            }
        }
        groups.push((number, coming, there));
    }
    let mut places: HashMap<Saved, u64> = HashMap::new();
    for (delivery, rows) in repeated {
        for (row, feature) in originals::features(&delivery, rows.into_iter().map(|row| (row, row)))? {
            places.insert((delivery, row), place_of(&serde_json::from_str(&feature).unwrap_or_default()));
        }
    }
    for (number, coming, there) in groups {
        let there: Vec<Earlier> = there.into_iter().map(|saved| Earlier { form: String::new(), saved, place: places.get(&saved).copied().unwrap_or_default(), number: None, number_now: Some(number.clone()), content: None }).collect();
        found.extend(one_to_one(coming, there.iter().collect()));
    }
    Ok(())
}

fn one_to_one(mut coming: Vec<&Ready>, there: Vec<&Earlier>) -> Vec<(Uuid, Saved)> {
    let mut joined = Vec::new();
    let mut used: HashSet<Saved> = HashSet::new();
    for evidence in Evidence::FROM_THE_SUREST_ON {
        let mut by_clue: HashMap<Clue, Vec<&Earlier>> = HashMap::new();
        for (clue, e) in there.iter().filter_map(|e| Some((evidence.in_the_drawing(e)?, *e))) {
            by_clue.entry(clue).or_default().push(e);
        }
        coming.retain(|t| {
            let same = evidence.coming(t).iter().filter_map(|clue| by_clue.get(clue)).flatten().find(|e| !used.contains(&e.saved) && evidence.holds_between(t, e)).map(|e| e.saved);
            used.extend(same);
            joined.extend(same.map(|saved| (t.id, saved)));
            same.is_none()
        });
    }
    let mut left_in_place: HashMap<u64, (Vec<&Ready>, Vec<&Earlier>)> = HashMap::new();
    for t in coming {
        left_in_place.entry(t.place).or_default().0.push(t);
    }
    for e in there.into_iter().filter(|e| !used.contains(&e.saved)) {
        left_in_place.entry(e.place).or_default().1.push(e);
    }
    for (coming, mut there) in left_in_place.into_values() {
        if let [t] = coming[..] {
            there.retain(|e| !t.has_another_number_than(e));
            if let [e] = there[..] {
                joined.push((t.id, e.saved));
            }
        }
    }
    joined
}

fn supplier(address: &str) -> String {
    address.trim_end_matches('/').to_ascii_lowercase()
}

pub(crate) fn datum_of(thing: &Thing) -> (Option<Datum>, bool) {
    let mut count: BTreeMap<Datum, usize> = BTreeMap::new();
    let mut missing = false;
    for v in thing.properties.values() {
        if let Value::Elevation(e) = v {
            match e.datum() {
                Some(d) => *count.entry(d).or_default() += 1,
                None => missing = true,
            }
        }
    }
    (count.into_iter().max_by_key(|(_, n)| *n).map(|(d, _)| d), missing)
}

const TELL_BEFORE_DRAWING: usize = 1000;

pub(crate) fn chosen_columns<'a>(form: &'a Form, layer: &str) -> &'a [String] {
    form.meaning(layer).and_then(|meaning| meaning.keep.as_deref()).unwrap_or_default()
}

pub(crate) fn source_columns(form: &Form, layer: &str, feature: &Json, thing: &Thing) -> serde_json::Map<String, Json> {
    let Some(meaning) = form.meaning(layer).filter(|_| form.personal) else { return Default::default() };
    let not_understood = meaning.properties.iter()
        .filter(|(name, _)| matches!(thing.properties.get(*name), Some(Value::Unknown(Reason::Unmapped | Reason::Unreadable))))
        .filter_map(|(_, source)| source.from.as_ref());
    meaning.keep.iter().flatten().chain(not_understood).map(|field| (field.clone(), feature["properties"][field].clone())).collect()
}

pub(crate) fn origin_details(form: &Form, layer: &str, feature: &Json, thing: &Thing) -> serde_json::Map<String, Json> {
    let columns = source_columns(form, layer, feature, thing);
    let mut more = serde_json::Map::new();
    let dates = columns.iter().filter_map(|(k, v)| Some((k.clone(), Json::String(record::source_date(k, v)?)))).collect::<serde_json::Map<_, _>>();
    if !dates.is_empty() { more.insert("column_dates".into(), Json::Object(dates)); }
    if !columns.is_empty() { more.insert("columns".into(), Json::Object(columns)); }
    more
}

pub(crate) fn record_of(kind: &Kind, thing: &Thing, origin: Origin) -> Record {
    let mut r = Record::new(&kind.id());
    r.status.push((Layer::Supplied, thing.status));
    r.origin = Some(origin);
    for (name, v) in &thing.properties {
        r.set(name, Layer::Supplied, v.clone());
    }
    for (role, target) in &thing.relations {
        r.relations.push((role.clone(), Target::Source(target.trim_start_matches("src:").to_string())));
    }
    r.measured = thing.measured.clone();
    r
}

pub(crate) struct Built {
    pub shapes: Vec<(u32, Option<Ring>, EntityType)>,
    pub placed: Placed,
    pub layer: LayerSpec,
}

pub(crate) fn shape_look(kind: &Kind, r: &Record, looks: &Looks) -> Look {
    looks.look(&kind.kind, View::Shape, status_of(r), &|p| r.effective(p).cloned())
}

pub(crate) fn wear(e: &mut EntityType, look: &Look) {
    let c = e.common_mut();
    c.layer = look.layer.name.clone();
    match &look.linetype {
        Some(linetype) => c.linetype = linetype.clone(),
        None if c.linetype.eq_ignore_ascii_case(super::views::DISUSED) => c.linetype = String::new(),
        None => {}
    }
}

pub(crate) fn layer_of_the_user(kind: &Kind, before: Option<&Record>, looks: &Looks, e: &EntityType) -> Option<String> {
    let layer = &e.common().layer;
    let given = looks.gives(&kind.kind, &|p| before.and_then(|r| r.effective(p)).cloned(), layer);
    (!given).then(|| layer.clone())
}

pub(crate) fn on_the_layer_of_an_older_table(e: &EntityType, kind: &Kind, r: &Record, look: &Look, looks: &Looks) -> bool {
    let layer = &e.common().layer;
    !layer.eq_ignore_ascii_case(&look.layer.name) && !super::views::on_the_dotted_layer(layer) && looks.gives(&kind.kind, &|p| r.effective(p).cloned(), layer)
}

pub(crate) fn wear_again(e: &mut EntityType, kind: &Kind, before: Option<&Record>, look: &Look, looks: &Looks) -> bool {
    if e.common().layer.eq_ignore_ascii_case(&look.layer.name) {
        wear(e, look);
        return false;
    }
    let own = layer_of_the_user(kind, before, looks, e);
    wear(e, look);
    let given = own.is_none();
    if let Some(layer) = own {
        e.common_mut().layer = layer;
    }
    given
}

pub(crate) fn build(kind: &Kind, id: Uuid, r: &mut Record, geometry: Geometry, mut placed: Placed, looks: &Looks, unit_factor: f64) -> Result<Built, String> {
    let look = shape_look(kind, r, looks);
    let radius = match (&kind.bind, &geometry) {
        (Some(bind), Geometry::Point(_)) => Some(match r.value(kind, &bind.radius.half_of) {
            Value::Number(d) if d > 0.0 => d / 2.0 * unit_factor,
            _ => bind.radius.placeholder * unit_factor,
        }),
        (None, Geometry::Point(_)) if !kind.text_only && !kind.has_a_symbol() && kind.shape == Shape::Point => Some(looks.paper(1.0)),
        _ => None,
    };
    if let (Placed::Point { radius: at, .. }, Some(radius)) = (&mut placed, radius) {
        *at = radius;
    }
    let parts = shape::parts(&geometry, &look.layer.name, radius);
    r.fp = shape::fingerprint(parts.iter().map(|p| &p.entity));
    let node = r.node(id, kind)?;
    let ltscale = looks.paper(1.0);
    let shapes = parts
        .into_iter()
        .map(|p| {
            let mut e = p.entity;
            wear(&mut e, &look);
            let c = e.common_mut();
            c.linetype_scale = ltscale;
            c.extended_data.add_record(crate::identity::thing_part(id, p.part, p.ring, p.path));
            node.onto(&mut e)?;
            Ok((p.part, p.ring, e))
        })
        .collect::<Result<_, String>>()?;
    Ok(Built { shapes, placed, layer: look.layer })
}

fn ready(kind: &Kind, thing: &Thing, origin: Origin, chosen: &[String], stable: bool, setting: &Setting, transform: &Transformer, border: Option<&Border>, layers: &mut BTreeMap<String, LayerSpec>) -> Result<Ready, String> {
    let to = |x: f64, y: f64| -> Result<[f64; 2], String> { Ok(setting.site.to_drawing(transform.apply([x, y])?, setting.unit_factor)) };
    let (geometry, placed, reach) = geometry(&thing.parts, &to, border, kind)?;
    let id = Uuid::new_v4();
    let mut r = record_of(kind, thing, origin);
    r.leave_out_columns_that_do_not_fit(chosen, id, kind)?;
    let built = build(kind, id, &mut r, geometry, placed, &setting.looks, setting.unit_factor)?;
    layers.entry(built.layer.name.clone()).or_insert(built.layer);
    let body = thing.body.as_ref().map(|body| body.placed(&to, setting.unit_factor)).transpose()?;
    let mut views = if setting.plan_view.1 {
        Vec::new()
    } else {
        plan::views(kind, &setting.looks, id, setting.plan_view.0, status_of(&r), &built.placed, body.as_ref(), &|n| r.value(kind, n))
            .into_iter()
            .map(|d| {
                layers.entry(d.layer.name.clone()).or_insert(d.layer);
                d.entity
            })
            .collect()
    };
    if let (Reach::Outside, Some(border)) = (reach, border) {
        plan::label_inside(&mut views, id, &built.placed, border)?;
    }
    Ok(Ready { id, stable, kind: kind.id(), record: r, shapes: built.shapes.into_iter().map(|(_, _, e)| e).collect(), views, original: String::new(), whole_row: 0, place: 0, in_other_revisions: Vec::new(), reach })
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reach {
    Inside,
    Cut,
    Around,
    Outside,
}

fn unknowns(things: &[Ready]) -> BTreeMap<String, BTreeMap<String, usize>> {
    let mut out: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for t in things {
        for (name, values) in &t.record.properties {
            for (_, v) in values {
                if let Value::Unknown(reason) = v {
                    let reason = serde_json::to_value(reason).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    *out.entry(name.clone()).or_default().entry(reason).or_default() += 1;
                }
            }
        }
    }
    out
}

fn layers_of_new_kinds(used: &BTreeMap<String, Kind>, layers: &BTreeMap<String, LayerSpec>) -> Vec<String> {
    let shipped = Kinds::shipped().unwrap_or_default();
    used.values().filter(|kind| shipped.get(&kind.kind).is_none()).map(|kind| {
        let own = format!("{}-", kind.kind.to_uppercase());
        let names: Vec<&str> = layers.values().map(|spec| spec.name.as_str()).filter(|name| name.starts_with(&own)).collect();
        format!("{} · {} {}", kind.kind, tr("een soort die het programma niet kent; staat op een laag met haar eigen naam:", "a kind the program does not know; it stands on a layer with its own name:"), names.join(", "))
    }).collect()
}

pub fn prepare(request: Request, setting: Setting, cancelled: &dyn Fn() -> bool, progress: &dyn Fn(String)) -> Result<Prepared, Fault> {
    let mut timings = BTreeMap::new();
    let t0 = Instant::now();
    let form_id = request.form.key();
    let mut layers = BTreeMap::new();
    let mut used: BTreeMap<String, Kind> = BTreeMap::new();
    let mut deliveries = Vec::new();
    let language = if crate::lang::current() == crate::lang::Lang::Nl { "nl" } else { "en" };
    let called = request.form.called(language).to_owned();
    let _draft = crate::sources::draft_copy::Draft::placing(&request.form);
    let together = fetch::Together::of(&request.layers);
    for layer in &request.layers {
        progress(format!("{called}: {}", tr("ophalen bij de leverancier…", "fetching from the supplier…")));
        let fetched = Instant::now();
        let fetch_request = || fetch::Request { form: &request.form, layer, together: &together, area: request.area.clone(), key: None, most: None, large: request.large, cancelled, progress };
        let file_modified = own_file::selected(&request.form).as_ref().and_then(own_file::modified);
        let mut delivery = fetch::fetch(fetch_request())?;
        *timings.entry("fetch_ms").or_default() += fetched.elapsed().as_millis() as u64;
        if cancelled() {
            return Err(cancelled_text().into());
        }
        let short: Vec<String> = delivery.short.iter().map(fetch::Short::says).collect();
        let mut report = json!({
            "layer": layer,
            "called": request.form.layer(layer).and_then(|l| l.label.get(language).or_else(|| l.label.get("en"))),
            "delivered": delivery.features.len(),
            "count": delivery.count,
            "all_fetched": delivery.complete,
            "supplier_complete": request.form.meaning(layer).map_or("unknown", |m| if m.proven_complete() { "yes" } else if m.complete == crate::sources::form::Complete::No && !m.unproven().contains("complete") { "no" } else { "unknown" }),
            "short": short,
            "notes": delivery.notes,
            "crs": delivery.crs,
        });
        let left_out: usize = delivery.notes.iter().map(|n| if let fetch::Note::FilteredHere { dropped, .. } = n { *dropped } else { 0 }).sum();
        if let Some(warning) = delivery.scene_warning() {
            report["scene_warning"] = json!(warning);
        }
        if request.form.personal {
            report["rows_left_out"] = json!(delivery.rows_left_out().in_short());
        } else if let Some(nowhere) = delivery.without_position() {
            report["without_position"] = json!(nowhere);
        }
        if let Some(both) = delivery.two_shapes() {
            report["two_shapes"] = json!(both);
        }
        if let Some(twice) = delivery.told_twice() {
            report["told_twice"] = json!(twice);
        }
        if let Some(disagree) = delivery.heights_disagree() {
            report["heights_disagree"] = json!(disagree);
        }
        if let Some(missing) = delivery.not_listed() {
            report["not_listed"] = json!(missing);
        }
        if let Some(filed) = delivery.filed_in_one_square() {
            report["filed_in_one_square"] = json!(filed);
        }
        if let Some(earlier) = delivery.earlier_companion() {
            report["earlier_companion"] = json!(earlier);
        }
        if let Some(order) = delivery.sheet_order() {
            report["sheet_order"] = json!(order);
        }
        if let Some(interiors) = delivery.interiors() {
            report["interiors"] = json!(interiors);
        }
        if let Some(withheld) = delivery.personal_descriptions() {
            report["personal_descriptions"] = json!(withheld);
        }
        if let Some(assumed) = delivery.code_page_assumed() {
            report["code_page_assumed"] = json!(assumed);
        }
        if let Some(why) = delivery.nothing_here() {
            report["nothing_here"] = json!(why);
        }
        if let Some(release) = delivery.notes.iter().find_map(|n| if let fetch::Note::ReadParts { release, .. } = n { release.as_ref() } else { None }) {
            report["release"] = json!(release);
        }
        if left_out > 0 {
            report["left_out"] = json!(left_out);
        }
        if delivery.notes.iter().any(|n| matches!(n, fetch::Note::FilteredThere { .. })) {
            report["left_out_at_supplier"] = json!(true);
        }
        if let Some(only) = delivery.shows_only().filter(|_| delivery.nothing_here().is_none()) {
            report["shows_only"] = json!(only);
        }
        if !delivery.complete && !request.incomplete {
            report["placed"] = json!(0);
            report["held_because"] = json!(tr("De levering is onvolledig.", "The delivery is incomplete."));
            report["held_back"] = json!(tr("De levering is onvolledig en is niet geplaatst. Geef INCOMPLETE=ja om haar toch te plaatsen; ze blijft dan gemarkeerd.", "The delivery is incomplete and was not placed. Give INCOMPLETE=yes to place it anyway; it then stays marked."));
            deliveries.push(Delivered { delivery: Uuid::new_v4(), header: Default::default(), things: Vec::new(), told_of_people: false, report });
            continue;
        }
        let measured = crate::sources::series::gather(&fetch_request(), &mut delivery.features, None)?;
        progress(format!("{called}: {} {}", delivery.features.len(), tr("objecten ontvangen, omzetten naar de tekening…", "objects received, turning them into drawing objects…")));
        let read = Instant::now();
        people::leave_out(&request.form, layer, &mut delivery.features);
        let told_of_people = people::told_of_people(&delivery.features);
        let omitted = people::said_left_out(&request.form, layer, &delivery.features);
        if !omitted.is_empty() { report["omitted_values"] = json!(omitted); }
        let outcome = meaning::objects(&request.form, layer, &request.form.kinds, &delivery.features)?;
        let mut left_out: Vec<String> = Vec::new();
        if request.form.personal {
            left_out.extend(delivery.rows_left_out().in_full().into_iter().chain(outcome.left_out_in_full(&request.form.kinds)));
        }
        report["measured_series"] = json!(measured.lines());
        report["without_area"] = json!(outcome.left_without_area());
        if request.form.personal {
            report["left_unknown"] = json!(outcome.left_unknown(&request.form.kinds));
        }
        *timings.entry("meaning_ms").or_default() += read.elapsed().as_millis() as u64;
        let placement = Placement::start();
        let transform = request.form.placing(layer, &placement, delivery.served(), &setting.site.crs)?;
        let read_from: Vec<&Json> = outcome.things.iter().map(|t| &delivery.features[t.row]).collect();
        let rounded = Rounded::of(&read_from, &delivery.crs, &|i| meaning::shown_name_or_id(&request.form, layer, read_from[i]));
        transform.rounded_to(rounded.metres);
        let border = Border::new(&request.area, &setting.site, setting.unit_factor, &|from, to| placement.transformer(from, to))?;
        let stable = request.form.meaning(layer).is_some_and(|m| m.proven_stable());
        let mut seen = std::collections::BTreeMap::<&str, usize>::new();
        for identifier in outcome.things.iter().filter_map(|t| t.identifier.as_deref()) {
            *seen.entry(identifier).or_default() += 1;
        }
        let repeated: usize = seen.values().filter(|n| **n > 1).sum();
        if repeated > 0 {
            report["repeated_identifiers"] = json!(repeated);
            report["repeated_example"] = json!(seen.iter().filter(|(_, n)| **n > 1).map(|(id, n)| format!("{id} ×{n}")).take(3).collect::<Vec<_>>());
        }
        if outcome.copies > 0 {
            report["copies"] = json!(outcome.copies);
        }
        if outcome.apart_by_number > 0 {
            report["apart_by_number"] = json!(outcome.apart_by_number);
        }
        let id = Uuid::new_v4();
        let mut refused: Vec<Json> = outcome.refused.iter().map(|r| json!({"row": r.row, "source": r.shown_name, "reason": r.reason})).collect();
        let mut causes = causes_of(outcome.refused.iter());
        let asks = delivery.waits_for_a_yes();
        let mut features = delivery.features;
        let mut things = Vec::with_capacity(outcome.things.len());
        let mut datums: BTreeMap<String, usize> = BTreeMap::new();
        let (mut missing, mut differs) = (0usize, 0usize);
        let mut no_start: BTreeMap<meaning::NoStart, usize> = BTreeMap::new();
        let built = Instant::now();
        for thing in &outcome.things {
            if cancelled() {
                return Err(cancelled_text().into());
            }
            let Some(kind) = request.form.kinds.get(&thing.kind) else { continue };
            let delivered = std::mem::take(&mut features[thing.row]);
            let whole_row = content(&request.form, layer, &delivered);
            let in_other_revisions = request.other_revisions.iter().map(|other| InRevision::of(other, &request.form, layer, &delivered)).collect();
            let place = place_of(&delivered);
            let feature = request.form.only_what_is_read(layer, delivered);
            let source = source_of(thing, &feature);
            let content = content(&request.form, layer, &feature);
            let origin = Origin { form: form_id.clone(), layer: layer.clone(), delivery: id, row: things.len() as u32, content, source: source.clone(), version: thing.version.clone(), quality: thing.quality.clone(), more: origin_details(&request.form, layer, &feature, thing) };
            let made = ready(kind, thing, origin, chosen_columns(&request.form, layer), stable && thing.identifier.is_some(), &setting, &transform, Some(&border), &mut layers);
            placement.end_object(made.is_ok());
            match made {
                Ok(mut r) => {
                    let (datum, without) = datum_of(thing);
                    if let Some(d) = datum {
                        *datums.entry(d.to_string()).or_default() += 1;
                        if setting.datum.is_some_and(|p| p != d) {
                            differs += 1;
                        }
                    }
                    if without {
                        missing += 1;
                    }
                    r.original = feature.to_string();
                    r.whole_row = whole_row;
                    r.place = place;
                    r.in_other_revisions = in_other_revisions;
                    used.entry(kind.id()).or_insert_with(|| kind.clone());
                    if let Some(why) = outcome.no_start.get(&thing.row) {
                        *no_start.entry(*why).or_default() += 1;
                    }
                    things.push(r);
                }
                Err(reason) => {
                    let shown_name = meaning::shown_name(&request.form, layer, &feature);
                    causes.entry(reason.clone()).or_default().of(meaning::named_or_row(shown_name.as_deref(), thing.row));
                    refused.push(json!({"row": thing.row, "source": shown_name, "reason": reason}));
                }
            }
        }
        drop(features);
        let mut routes_without_grid = Vec::new();
        if let Some(shortfall) = placement.shortfall(&setting.site.crs) {
            if !request.incomplete {
                report["placed"] = json!(0);
                let because = format!("{} {shortfall}",
                    tr("Niet geplaatst, omdat het correctiegrid voor de juiste plek er niet is; anders staat deze levering straks naast wat later wel met het grid komt.", "Not placed, because the correction grid for the right position is not here; this delivery would otherwise stand beside what later does arrive with the grid."));
                report["held_back"] = json!(format!("{because} {}",
                    tr("Geef INCOMPLETE=ja om toch te plaatsen.", "Give INCOMPLETE=yes to place it anyway.")));
                report["held_because"] = json!(because);
                deliveries.push(Delivered { delivery: Uuid::new_v4(), header: Default::default(), things: Vec::new(), told_of_people: false, report });
                continue;
            }
            report["without_grid"] = json!(shortfall);
            routes_without_grid.extend(placement.routes());
        }
        *timings.entry("build_ms").or_default() += built.elapsed().as_millis() as u64;
        for (why, n) in no_start {
            report[why.field()] = json!(n);
        }
        report["refused"] = json!(refused.len());
        report["refused_because"] = because(causes);
        refused.truncate(50);
        report["refusals"] = Json::Array(refused);
        report["unknown"] = json!(unknowns(&things));
        report["absent_fields"] = json!(outcome.absent_fields);
        if let Some(note) = request.form.reading_note() {
            report["reading"] = json!(note);
        }
        if let Some(said) = crate::sources::own_file::said(&request.form) {
            report["reads_own_file"] = json!(said);
        }
        if let Some(note) = crate::sources::personal::plan_height(&request.form) {
            report["plan_height"] = json!(note);
        }
        if let Some(note) = request.form.terms_note() {
            report["terms"] = json!(note);
        }
        if let Some(quality) = request.form.meaning(layer).and_then(|m| m.quality.as_ref()) {
            let mut words: BTreeMap<String, usize> = BTreeMap::new();
            for t in &things {
                if let Some(word) = t.record.origin.as_ref().and_then(|o| o.quality.clone()) {
                    *words.entry(word).or_default() += 1;
                }
            }
            report["quality"] = json!({"supplier_says": quality.statements(), "field": quality.from, "per_object": words});
        }
        if let Some(answered) = request.form.answered_for() {
            report["use_answered_by"] = json!(answered);
        }
        if things.iter().any(|t| status_of(&t.record) == Status::Unknown) {
            let words = outcome.unmapped.iter().filter(|(claim, _)| *claim == "status" || claim.starts_with("status."))
                .flat_map(|(_, counts)| counts.iter().map(|(word, n)| format!("«{word}» ×{n}"))).take(10).collect::<Vec<_>>();
            report["status_unstated"] = json!(format!("{} {}", tr("Objecten met een onbekende status zijn getekend als bestaand.", "Objects with unknown status are drawn like existing objects."), words.join(", ")).trim_end());
        }
        let accuracy = request.form.accuracy(layer, transform.accuracy());
        if let Some(caution) = request.form.meaning(layer).and_then(|m| m.quality.as_ref()).and_then(|q| q.statements().into_iter().next()).filter(|_| request.form.subject.is_some_and(crate::sources::form::Subject::draws_lines_of_law)) {
            report["caution"] = json!(format!("{} «{caution}»", tr("de leverancier zegt:", "the supplier says:")));
        }
        if let Some(updated) = &delivery.updated {
            report["updated"] = json!(updated);
        }
        if let Some(asks) = asks {
            report["asks"] = json!(asks);
        }
        let position = placement.note(&setting.site.crs).unwrap_or_else(|| if normalize(&delivery.crs) == normalize(&setting.site.crs) {
            tr("Geen omzetting nodig: de posities staan precies zoals de leverancier ze levert; hoe nauwkeurig ze zijn, zegt alleen de leverancier.", "No conversion needed: positions are exactly as the supplier delivers them; how accurate they are is the supplier's to say.").into()
        } else {
            format!("{} {}", tr("omgerekend naar het stelsel van de tekening,", "converted to the drawing's coordinate system,"), transform.accuracy().describe())
        });
        let position = request.form.with_position_doubt(layer, rounded.beside(position, transform.accuracy()));
        let worst = accuracy.metres().max(rounded.worst(transform.accuracy()));
        report["position"] = json!({
            "system_within_metres": worst.is_finite().then_some(worst),
            "says": position,
        });
        report["datum"] = json!({
            "project": setting.datum.map(|d| d.to_string()),
            "things": datums,
            "differs": differs,
            "missing": missing,
        });
        let area = serde_json::to_string(&request.area).unwrap_or_default();
        if request.form.personal {
            left_out.extend(said_of_the_file(&json!({"layers": [&report]})).into_iter().filter(|said| report["without_position"] != json!(said)));
        }
        let header = originals::Header {
            left_out,
            form: form_id.clone(),
            address: request.form.url.clone(),
            area: area.clone(),
            time: delivery.at.clone(),
            count: things.len() as u32,
            licence: request.form.licence_said(),
            attribution: request.form.credit_at(&delivery.at),
            complete: delivery.complete,
            fields: Vec::new(),
            crs: delivery.crs.clone(),
            quality: request.form.meaning(layer).and_then(|m| m.quality.as_ref()).map(|q| q.statements()).unwrap_or_default(),
            position,
            routes_without_grid,
            updated: delivery.updated.clone().unwrap_or_default(),
            said: originals::Said::of(request.form.meaning(layer)),
            layer: layer.to_string(),
            file_modified,
            project_area: if request.area == super::update::project_area(&setting.site) { area.clone() } else { String::new() },
        };
        deliveries.push(Delivered { delivery: id, header, things, told_of_people, report });
    }
    timings.insert("prepare_ms", t0.elapsed().as_millis() as u64);
    let said = request.said.into_iter().chain(layers_of_new_kinds(&used, &layers)).collect();
    Ok(Prepared { said, form: request.form, other_revisions: request.other_revisions, layers: layers.into_values().collect(), deliveries, plan_view: setting.plan_view, looks: setting.looks, again: request.again, timings })
}

impl Prepared {
    pub fn incomplete(&self) -> Vec<String> {
        self.deliveries.iter().filter(|d| !d.things.is_empty()).flat_map(|d| {
            let short = if d.header.complete { Vec::new() } else { d.report["short"].as_array().cloned().unwrap_or_default() };
            short.into_iter().chain([d.report["without_grid"].clone()])
        }).filter_map(|s| s.as_str().map(str::to_owned)).collect()
    }
}

pub(crate) fn placed_in() -> Vec<Area> {
    let mut areas: Vec<Area> = Vec::new();
    for area in earlier_deliveries().unwrap_or_default().values().flat_map(|header| super::update::areas_of(&header.area)) {
        if !areas.contains(&area) {
            areas.push(area);
        }
    }
    areas
}

pub(crate) fn runs_on(geometry: &Geometry, kind: &Kind, areas: &[Area], borders: &Borders) -> bool {
    if !kind.cut_at_area {
        return false;
    }
    let along = |border: &Border, a: [f64; 2], b: [f64; 2]| border.runs_through(a) && border.runs_through(b);
    let cut_by = |border: &Border| match geometry {
        Geometry::Point(_) => kind.is_a_boundary(),
        Geometry::Lines(lines) => lines.iter().filter_map(|line| line.first().zip(line.last())).any(|(a, b)| [a, b].into_iter().any(|p| border.runs_through([p[0], p[1]]))),
        Geometry::Areas(polygons) => polygons.iter().flatten().any(|ring| (0..ring.len()).any(|i| along(border, ring[i], ring[(i + 1) % ring.len()]))),
    };
    areas.iter().filter_map(|area| borders.of(area).ok()).any(|border| cut_by(&border))
}

pub fn cancelled_text() -> String {
    tr("Afgebroken; de tekening is niet veranderd.", "Cancelled; the drawing is unchanged.").into()
}

fn unavailable() -> String {
    tr("de gedeelde weergave van de tekening is niet beschikbaar", "the shared view of the drawing is unavailable").into()
}

fn earlier_deliveries() -> Result<HashMap<Uuid, originals::Header>, String> {
    let mut out = HashMap::new();
    for d in super::present::delivery_list()? {
        if let Some(header) = bridge::xrecords_read(&originals::path(&d), &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e)) {
            out.insert(d, header);
        }
    }
    Ok(out)
}

fn here(doc: &CadDocument, form: &Form, leaving_people_out: &HashSet<&str>, other_revisions: &[Form], earlier: &HashMap<Uuid, originals::Header>, drawn: &copies::Drawn) -> Result<Here, String> {
    let ours = supplier(&form.url);
    let same_file: HashSet<&str> = earlier.values().map(|h| h.form.as_str()).filter(|_| own_file::is_name(&form.url)).filter(|other| drawn.form(other).is_some_and(|other| own_file::read_the_same(form, other))).collect();
    let same_supplier = |h: &originals::Header| supplier(&h.address) == ours && (!own_file::is_name(&form.url) || same_file.contains(h.form.as_str()));
    let same = |o: &Origin| o.form.split('@').next() == Some(form.id.as_str()) || earlier.get(&o.delivery).is_some_and(same_supplier);
    let mut found = Here::default();
    let mut by_another_revision: BTreeMap<Uuid, BTreeMap<(KindAndLayer, u32), String>> = BTreeMap::new();
    let mut with_people: BTreeMap<Uuid, Vec<(KindAndLayer, u32)>> = BTreeMap::new();
    for e in doc.entities() {
        if let Some(Read::Thing(r)) = record::of(e) {
            let kind = without_revision(&r.kind).to_string();
            if let Some(o) = r.origin.filter(same) {
                let saved = (o.delivery, o.row);
                found.kinds.insert(saved, kind.clone());
                found.contents.entry((kind.clone(), o.layer.clone(), o.content)).or_default().push(saved);
                if leaving_people_out.contains(o.layer.as_str()) {
                    with_people.entry(o.delivery).or_default().push(((kind.clone(), o.layer.clone()), o.row));
                }
                if another_revision(&o.form, form) {
                    by_another_revision.entry(o.delivery).or_default().insert(((kind, o.layer), o.row), o.form);
                } else if let Some(source) = o.source {
                    found.numbers.entry((o.layer.clone(), source.clone())).or_default().push(saved);
                    found.ids.entry((kind, o.layer, source)).or_default().push(saved);
                }
            }
        }
    }
    for (delivery, rows) in with_people {
        for (((kind, layer), row), feature) in originals::features(&delivery, rows.into_iter().map(|(key, row)| ((key, row), row)))? {
            let mut feature: Json = serde_json::from_str(&feature).unwrap_or_default();
            people::leave_out(form, &layer, std::slice::from_mut(&mut feature));
            found.contents.entry((kind, layer.clone(), content(form, &layer, &feature))).or_default().push((delivery, row));
        }
    }
    for (delivery, things) in by_another_revision {
        for ((key, made_with, row), feature) in originals::features(&delivery, things.into_iter().map(|((key, row), made_with)| ((key, made_with, row), row)))? {
            let mut feature: Json = serde_json::from_str(&feature).unwrap_or_default();
            let (_, layer) = &key;
            people::leave_out(form, layer, std::slice::from_mut(&mut feature));
            let other = other_revisions.iter().find(|other| other.key() == made_with);
            let one = Earlier {
                saved: (delivery, row),
                place: place_of(&feature),
                number: other.and_then(|other| meaning::identifier_of(other, layer, &feature)),
                number_now: meaning::identifier_of(form, layer, &feature),
                content: other.map(|other| content_both_read(form, other, layer, &feature)),
                form: made_with,
            };
            found.of_other_revisions.entry(key).or_default().push(one);
        }
    }
    Ok(found)
}

pub(crate) fn another_revision(used: &str, form: &Form) -> bool {
    used.split('@').next() == Some(form.id.as_str()) && used != form.key()
}

fn already_from(found: BTreeMap<Uuid, usize>, earlier: &HashMap<Uuid, originals::Header>) -> Json {
    Json::Array(
        found
            .into_iter()
            .map(|(d, count)| {
                let h = earlier.get(&d);
                json!({"delivery": d, "form": h.map(|h| h.form.clone()), "time": h.map(|h| h.time.clone()), "count": count})
            })
            .collect(),
    )
}

pub fn write(mut p: Prepared) -> Result<(Json, Vec<(Uuid, Vec<Handle>)>), String> {
    let t0 = Instant::now();
    let mut drawn = copies::Drawn::read()?;
    let (as_it_is_now, _) = drawn.settle(&p.form)?;
    if as_it_is_now != p.form {
        return Err(tr("De tekening is veranderd terwijl de bron werd opgehaald; plaats de bron opnieuw. Er is niets geplaatst.", "The drawing changed while the source was being fetched; place the source again. Nothing was placed.").into());
    }
    let earlier = earlier_deliveries()?;
    let doc = bridge::view_once_free().ok_or_else(unavailable)?;
    let leaving_people_out = p.deliveries.iter().filter(|d| d.told_of_people).map(|d| d.header.layer.as_str()).collect();
    let here = here(&doc, &p.form, &leaving_people_out, &p.other_revisions, &earlier, &drawn)?;
    let elsewhere = super::update::placed_by_another_conversion(&doc, &earlier)?;
    let layers_here: HashSet<String> = doc.layers.iter().map(|l| l.name.to_ascii_uppercase()).collect();
    let standing: Vec<(Handle, Standing)> = spots::standing_in(&doc).collect();
    drop(doc);
    let again = p.again;
    let delivered = here.delivered(&p.deliveries.iter().flat_map(|d| &d.things).collect::<Vec<_>>())?;
    let mut found: BTreeMap<Uuid, usize> = BTreeMap::new();
    let mut asked_for_the_project: BTreeMap<Uuid, String> = BTreeMap::new();
    let mut as_another_kind: BTreeMap<(String, String), usize> = BTreeMap::new();
    for d in &mut p.deliveries {
        let mut there = 0usize;
        d.things.retain(|t| match delivered.get(&t.id) {
            Some(&(delivery, row)) => {
                if let Some(stands_as) = here.kinds.get(&(delivery, row)).filter(|kind| another_kind(kind, &t.kind)) {
                    *as_another_kind.entry((stands_as.clone(), without_revision(&t.kind).to_owned())).or_default() += 1;
                }
                *found.entry(delivery).or_default() += 1;
                asked_for_the_project.entry(delivery).or_insert_with(|| d.header.project_area.clone());
                there += 1;
                again
            }
            None => true,
        });
        d.report["already"] = json!(there);
        d.report["placed"] = json!(d.things.len());
        d.report["columns_left_out"] = json!(columns_left_out(d.things.iter().map(|t| &t.record)));
        for (what, reach) in [("cut_at_area", Reach::Cut), ("around_area", Reach::Around), ("reach_outside_area", Reach::Outside)] {
            let reached = d.things.iter().filter(|t| t.reach == reach).count();
            if reached > 0 {
                d.report[what] = json!(reached);
            }
        }
        let anonymous = d.things.iter().filter(|t| t.record.origin.as_ref().is_some_and(|o| o.source.is_none())).count();
        if anonymous > 0 {
            d.report["without_identifier"] = json!(anonymous);
        }
        d.header.count = d.things.len() as u32;
        for (row, t) in d.things.iter_mut().enumerate() {
            if let Some(o) = t.record.origin.as_mut() {
                if o.row != row as u32 {
                    o.row = row as u32;
                    let kind = p.form.kinds.iter().find(|k| k.id() == t.record.kind).ok_or_else(|| t.record.kind.clone())?;
                    let node = t.record.node(t.id, kind)?;
                    for e in &mut t.shapes {
                        node.onto(e)?;
                    }
                }
            }
        }
    }
    p.timings.insert("dedup_ms", t0.elapsed().as_millis() as u64);
    let placed: usize = p.deliveries.iter().map(|d| d.things.len()).sum();
    if placed >= TELL_BEFORE_DRAWING {
        bridge::post_info(&format!("{placed} {}", tr("objecten worden nu in de tekening gezet; dat duurt even…", "objects are now being put into the drawing; this takes a moment…")));
    }
    let already: usize = found.values().sum();
    let mut report = json!({
        "form": p.form.key(),
        "placed": placed,
        "already": already,
        "already_from": already_from(found, &earlier),
        "again": again,
        "as_another_kind": as_another_kind.iter().map(|((stands_as, comes_as), count)| json!({"stands_as": stands_as, "comes_as": comes_as, "count": count})).collect::<Vec<_>>(),
        "earlier_revisions": earlier.values().map(|h| h.form.as_str()).filter(|used| another_revision(used, &p.form)).collect::<BTreeSet<_>>(),
        "elsewhere": elsewhere.iter().map(|(layer, metres)| json!({"layer": layer, "metres": metres})).collect::<Vec<_>>(),
        "refused": p.deliveries.iter().map(|d| d.report["refused"].as_u64().unwrap_or(0)).sum::<u64>(),
        "standard": p.looks.standard,
        "kinds_said": p.said,
        "layers": p.deliveries.iter().map(|d| d.report.clone()).collect::<Vec<_>>(),
    });
    if placed == 0 && p.deliveries.iter().any(|d| d.report["held_back"].is_string()) {
        return Err(says(&report));
    }
    let mut burst = bridge::Burst { label: tr("Open Infra: bron plaatsen", "Open Infra: place source").into(), ..Default::default() };
    let mut puts: Vec<bridge::Put> = asked_for_the_project.into_iter().filter_map(|(delivery, project_area)| {
        let header = earlier.get(&delivery).filter(|h| !project_area.is_empty() && h.project_area != project_area)?;
        let (name, entries) = originals::header(&originals::Header { project_area, ..header.clone() });
        Some((originals::path(&delivery), name, entries))
    }).collect();
    if placed == 0 {
        if !puts.is_empty() {
            bridge::burst(bridge::Burst { updates: puts, ..burst })?;
        }
        report["timings"] = json!(p.timings);
        return Ok((report, Vec::new()));
    }
    let built = Instant::now();
    for spec in p.layers.iter().filter(|s| !layers_here.contains(&s.name.to_ascii_uppercase())) {
        let (linetype, config) = bridge::layer_to_add(spec);
        burst.linetypes.extend(linetype);
        burst.layers.push(config);
    }
    let linetypes: BTreeSet<String> = p.deliveries.iter().flat_map(|d| &d.things).flat_map(|t| &t.shapes).map(|e| e.common().linetype.clone()).filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("ByLayer")).collect();
    burst.linetypes.extend(linetypes.iter().filter_map(|l| bridge::linetype_create(l)));
    let mut ids = Vec::with_capacity(placed);
    let mut extent = None;
    let mut arrived = Arrived::default();
    for t in p.deliveries.iter_mut().flat_map(|d| &mut d.things) {
        t.shapes.iter().for_each(|e| arrived.see_point(e));
        t.views.iter_mut().for_each(|e| arrived.add(e, None));
    }
    let mut made_room = Vec::new();
    if !p.plan_view.1 {
        burst.replaced = spots::apart(&p.looks, arrived, &[], standing, |handles| {
            made_room = bridge::entities(handles).unwrap_or_default().into_iter().flatten().collect();
            made_room.clone()
        });
    }
    for d in &mut p.deliveries {
        for t in &mut d.things {
            ids.push(t.id);
            t.shapes.iter().for_each(|e| super::present::grow(&mut extent, e));
            burst.entities.append(&mut t.shapes);
            burst.entities.append(&mut t.views);
        }
    }
    burst.entities.sort_by_key(|e| !super::views::beneath::is_a_fill(e));
    let count = burst.entities.len();
    let mut list: Vec<String> = bridge::xrecords_list(&path(DELIVERY_PATH))?
        .into_iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("LIST"))
        .flat_map(|(_, e)| e.into_iter().filter_map(|e| e.value.as_string().map(str::to_string)))
        .collect();
    let first = list.is_empty();
    for d in &mut p.deliveries {
        if d.things.is_empty() {
            continue;
        }
        let store = originals::path(&d.delivery);
        let (name, entries) = originals::header(&d.header);
        puts.push((store.clone(), name, entries));
        let mut objects = Vec::with_capacity(originals::ROWS);
        let last = d.things.len() - 1;
        for (n, t) in d.things.iter_mut().enumerate() {
            objects.push((t.record.origin.as_ref().and_then(|o| o.source.clone()), std::mem::take(&mut t.original)));
            if objects.len() == originals::ROWS || n == last {
                let (name, entries) = originals::row(originals::row_of(n as u32), &objects)?;
                puts.push((store.clone(), name, entries));
                objects.clear();
            }
        }
        let (name, entries) = originals::things(d.things.iter().map(|t| t.id));
        puts.push((store.clone(), name, entries));
        list.push(d.delivery.to_string());
    }
    puts.push((path(DELIVERY_PATH), "LIST".into(), list.into_iter().map(|d| XRecordEntry::string(1, d)).collect()));
    let kinds = p.form.kinds.iter().map(copies::kind).collect::<Result<Vec<_>, _>>()?;
    let form = copies::form(&p.form)?;
    let reader_needed = copies::reader_needed(kinds.iter().chain([&form]));
    puts.extend(kinds.into_iter().map(|(name, entries)| (path(copies::KIND_PATH), name, entries)));
    puts.push((path(copies::FORM_PATH), form.0, form.1));
    puts.extend(copies::remember_own_file(&p.form, None)?);
    if !p.plan_view.1 {
        let (name, entries) = view_record(p.plan_view.0, &p.looks);
        puts.push((path(VIEW_PATH), name, entries));
    }
    let mut j = journal::read(&bridge::xrecords_list(&path(journal::PATH))?)?;
    for d in &p.deliveries {
        for t in &d.things {
            j.checkpoint.set(t.id, 1, &t.kind);
        }
    }
    puts.extend(super::names_taken_out()?);
    let delivery = p.deliveries.iter().find(|d| !d.things.is_empty()).map(|d| d.delivery).unwrap_or_default();
    let change = Change { seq: j.next, time: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z").to_string(), cause: Cause::Import(delivery), count: placed as u32, things: Vec::new() };
    let mut records = journal::buckets(&j.checkpoint, &ids);
    records.push(journal::kinds(&j.checkpoint));
    records.push(journal::change_record(&change)?);
    records.push(journal::head(change.seq + 1, j.reader_needed.max(reader_needed)));
    puts.extend(records.into_iter().map(|(name, entries)| (path(journal::PATH), name, entries)));
    puts.extend(super::schema::missing()?.map(|(name, entries)| (path(super::schema::PATH), name, entries)));
    let before = bridge::xrecords_present(&puts.iter().map(|(p, n, _)| (p.clone(), n.clone())).collect::<Vec<_>>())?;
    let mut back = bridge::Burst { label: tr("Open Infra: bron teruggenomen", "Open Infra: source taken back").into(), ..Default::default() };
    for ((at, name, entries), old) in puts.into_iter().zip(before) {
        match old {
            Some(old) => {
                back.updates.push((at.clone(), name.clone(), old));
                burst.updates.push((at, name, entries));
            }
            None => {
                back.deletes.push((at.clone(), name.clone()));
                burst.creates.push((at, name, entries));
            }
        }
    }
    p.timings.insert("build_ms", built.elapsed().as_millis() as u64);
    let sent = Instant::now();
    let mut outcome = None;
    bridge::burst_checked(burst, || {
        p.timings.insert("post_ms", sent.elapsed().as_millis() as u64);
        let head = bridge::xrecords_read(&path(journal::PATH), &["HEAD"])?;
        p.timings.insert("burst_ms", sent.elapsed().as_millis() as u64);
        let checked = Instant::now();
        let Some(doc) = bridge::view_once_free() else { return Ok(None) };
        let index = reconcile::index(&doc);
        let touches_chambers = p.form.kinds.iter().any(|k| k.kind == levels::CHAMBER || k.relations.values().any(|to| to == levels::CHAMBER));
        let unit_factor = bridge::target().map_or(1.0, |t| t.unit_factor);
        let marked = if touches_chambers { levels::brought_by(&doc, &copies::kinds()?, unit_factor, &ids.iter().copied().collect()) } else { Vec::new() };
        let ground = if p.form.kinds.iter().any(levels::stands_on_ground) { Ground::read(&doc, unit_factor).ok().flatten() } else { None };
        let part = match ground {
            Some(g) => {
                let placed_ids: HashSet<Uuid> = ids.iter().copied().collect();
                let shown: Vec<_> = super::views::things(&doc).into_iter().filter(|s| placed_ids.contains(&s.id)).collect();
                levels::on_part_ground(&shown, &copies::kinds()?, &g)
            }
            None => BTreeMap::new(),
        };
        let drawn: Vec<(Uuid, Vec<Handle>)> = ids.iter().filter_map(|id| index.get(id).map(|h| (*id, h.clone()))).collect();
        let landed: usize = drawn.iter().map(|(_, h)| h.len()).sum();
        let journaled = head.first().and_then(|(_, e)| e.first()).and_then(|e| e.value.as_i32()) == Some(change.seq as i32 + 1);
        p.timings.insert("check_ms", checked.elapsed().as_millis() as u64);
        let whole = landed == count && journaled;
        if !whole {
            back.replaced = std::mem::take(&mut made_room);
            back.removes = drawn.iter().flat_map(|(_, h)| h.iter().copied()).collect();
        } else {
            super::views::beneath::lay_fills_beneath(&drawn.iter().flat_map(|(_, h)| h.iter().copied()).collect(), &doc);
        }
        drop(doc);
        outcome = Some((drawn, marked, part, landed, journaled));
        Ok((!whole).then_some(back))
    })?;
    report["read_back"] = json!(outcome.is_some());
    let (drawn, marked, part, landed, journaled) = outcome.unwrap_or_else(|| (Vec::new(), Vec::new(), BTreeMap::new(), count, true));
    if landed != count || !journaled {
        return Err(format!(
            "{} ({landed} {} {count} {}{}). {}",
            tr("De bron kwam niet heel in de tekening en is teruggenomen", "The source did not land whole in the drawing and was taken back"),
            tr("van", "of"),
            tr("objecten", "entities"),
            if journaled { String::new() } else { format!("; {}", tr("het journaal is niet bijgewerkt", "the journal was not updated")) },
            tr(
                "Is een laag waarop de bron tekent vergrendeld, of werd er in de tekening gewerkt terwijl de bron werd geschreven, bijvoorbeeld iets ongedaan gemaakt? Los dat op en plaats de bron opnieuw.",
                "Is a layer the source draws on locked, or was the drawing changed while the source was being written, for instance by an undo? Then fix that and place the source again."
            ),
        ));
    }
    p.timings.insert("write_ms", t0.elapsed().as_millis() as u64);
    report["entities"] = json!(count);
    report["extent"] = json!(extent);
    report["first"] = json!(first);
    report["deliveries"] = json!(p.deliveries.iter().filter(|d| !d.things.is_empty()).map(|d| d.delivery).collect::<Vec<_>>());
    report["timings"] = json!(p.timings);
    if !marked.is_empty() {
        report["levels_conflict"] = json!({"count": marked.len(), "things": marked, "says": levels::says(&marked)});
    }
    if !part.is_empty() {
        report["ground_under_part"] = json!({"count": part.len(), "things": part.keys().collect::<Vec<_>>(), "says": levels::says_part_ground(&part)});
    }
    if placed <= 100 {
        report["things"] = json!(ids);
    }
    Ok((report, drawn))
}

pub fn unfinished(report: &Json) -> Vec<String> {
    let mut said = Vec::new();
    if report["read_back"] == false {
        said.push(tr("De tekening was bezet: of alles heel is aangekomen, is niet nagekeken.", "The drawing was busy: whether everything arrived whole was not looked at.").to_string());
    }
    said
}

fn called(layer: &Json) -> &str {
    layer["called"].as_str().or(layer["layer"].as_str()).unwrap_or_default()
}

fn distinct<'a>(said: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut told = HashSet::new();
    said.filter(|text| told.insert(*text)).map(str::to_owned).collect()
}

fn by_layer(report: &Json, key: &str) -> Vec<String> {
    const LAYERS_NAMED: usize = 3;
    let layers: Vec<&Json> = report["layers"].as_array().into_iter().flatten().collect();
    distinct(layers.iter().filter_map(|l| l[key].as_str())).into_iter().map(|said| {
        let names: Vec<&str> = layers.iter().filter(|l| l[key] == *said).map(|l| called(l)).collect();
        match names.len() {
            _ if layers.len() == 1 => said,
            n if n > LAYERS_NAMED => format!("{n} {} {} {}: {said}", tr("van de", "of the"), layers.len(), tr("lagen van deze bron", "layers of this source")),
            _ => format!("{}: {said}", names.join(", ")),
        }
    }).collect()
}

pub fn nothing_here(report: &Json) -> Vec<String> {
    by_layer(report, "nothing_here")
}

pub fn shows_only(report: &Json) -> Vec<String> {
    by_layer(report, "shows_only")
}

pub fn left_out_for_being_empty(report: &Json) -> Vec<String> {
    let mut fields: BTreeMap<&str, Option<u64>> = BTreeMap::new();
    for note in report["layers"].as_array().into_iter().flatten().flat_map(|l| l["notes"].as_array().into_iter().flatten()).filter(|n| n["note"] == "empty-filtered") {
        let so_far = fields.entry(note["field"].as_str().unwrap_or_default()).or_insert(Some(0));
        *so_far = so_far.zip(note["count"].as_u64()).map(|(a, b)| a + b);
    }
    fields.into_iter().map(|(field, count)| match count {
        Some(1) => format!("{} «{field}» {}", tr("1 object heeft geen waarde in", "1 object has no value in"), tr("en is daarom weggelaten door het filter van het formulier.", "and was therefore left out by the form's filter.")),
        Some(count) => format!("{count} {} «{field}» {}", tr("objecten hebben geen waarde in", "objects have no value in"), tr("en zijn daarom weggelaten door het filter van het formulier.", "and were therefore left out by the form's filter.")),
        None => format!("{} «{field}» {}", tr("Objecten zonder waarde in", "Objects without a value in"), tr("laat het filter van het formulier ook weg; of ze er zijn en hoeveel, zegt de leverancier niet.", "are left out by the form's filter too; whether there are any, and how many, the supplier does not say.")),
    }).collect()
}

pub fn said_of_the_kinds(report: &Json) -> Vec<String> {
    distinct(report["kinds_said"].as_array().into_iter().flatten().filter_map(Json::as_str))
}

pub(crate) fn columns_left_out<'a>(records: impl Iterator<Item = &'a Record>) -> Option<String> {
    let mut objects: BTreeMap<&String, usize> = BTreeMap::new();
    for name in records.flat_map(Record::columns_left_out) {
        *objects.entry(name).or_default() += 1;
    }
    let named: Vec<String> = objects.iter().map(|(name, count)| format!("«{name}» ({count})")).collect();
    (!named.is_empty()).then(|| format!("{}: {}.",
        tr("Te veel tekst om bij het object te bewaren, dus deze kolommen zijn leeg gelaten (tussen haakjes bij hoeveel objecten)", "Too much text to keep with the object, so these columns were left empty (in brackets for how many objects)"),
        meaning::some_of(&named, named.len())))
}

pub fn said_of_the_file(report: &Json) -> Vec<String> {
    let layers = || report["layers"].as_array().into_iter().flatten();
    let notes = |key: &'static str| layers().flat_map(move |l| l[key].as_array().into_iter().flatten()).filter_map(Json::as_str);
    distinct(["scene_warning", "sheet_order", "earlier_companion", "code_page_assumed", "personal_descriptions", "interiors", "without_position", "two_shapes", "told_twice", "heights_disagree", "not_listed", "filed_in_one_square", "columns_left_out"].into_iter().flat_map(|key| layers().filter_map(move |l| l[key].as_str())).chain(notes("without_area")).chain(notes("omitted_values")))
}

pub fn left_unknown(report: &Json) -> Vec<String> {
    distinct(report["layers"].as_array().into_iter().flatten().flat_map(|l| l["left_unknown"].as_array().into_iter().flatten()).filter_map(Json::as_str))
}

pub fn held_because(report: &Json) -> Option<String> {
    let why = distinct(report["layers"].as_array().into_iter().flatten().filter_map(|l| l["held_because"].as_str()));
    (!why.is_empty()).then(|| why.join(" "))
}

pub fn missing_from_the_drawing(report: &Json) -> Vec<String> {
    by_layer(report, "rows_left_out").into_iter().chain(refused(report)).chain(left_unknown(report)).collect()
}

pub fn measured_series(report: &Json) -> Vec<String> {
    distinct(report["layers"].as_array().into_iter().flatten().flat_map(|l| l["measured_series"].as_array().into_iter().flatten()).filter_map(Json::as_str))
}

const WORDS_NAMED: usize = 3;

#[derive(Default)]
struct Unplaced {
    objects: usize,
    words: HashMap<String, usize>,
    called: Vec<String>,
}

type Causes = BTreeMap<String, Unplaced>;

impl Unplaced {
    fn of(&mut self, called: String) {
        self.objects += 1;
        if self.called.len() < meaning::NAMED_AT_MOST {
            self.called.push(called);
        }
    }
}

fn causes_of<'a>(refused: impl Iterator<Item = &'a meaning::Refused>) -> Causes {
    let mut causes = Causes::new();
    for r in refused {
        let cause = causes.entry(r.cause.clone()).or_default();
        cause.of(r.called());
        if let Some(word) = &r.word {
            *cause.words.entry(word.clone()).or_default() += 1;
        }
    }
    causes
}

fn because(causes: Causes) -> Json {
    causes.into_iter().map(|(cause, Unplaced { objects, words, called })| {
        let others = words.len().saturating_sub(WORDS_NAMED);
        let words: Vec<Json> = fetch::most_frequent(words, WORDS_NAMED).into_iter().map(|(word, objects)| json!({"word": word, "count": objects})).collect();
        json!({"cause": cause, "count": objects, "words": words, "other_words": others, "called": called})
    }).collect()
}

pub(crate) fn why_refused<'a>(objects: impl Iterator<Item = &'a meaning::Refused>) -> Option<String> {
    let causes = causes_of(objects);
    let count: usize = causes.values().map(|c| c.objects).sum();
    refused(&json!({"refused": count, "layers": [{"refused_because": because(causes)}]}))
}

pub fn refused(report: &Json) -> Option<String> {
    const CAUSES_NAMED: usize = 3;
    let mut causes: BTreeMap<&str, (u64, HashMap<String, usize>, bool, Vec<String>)> = BTreeMap::new();
    for because in report["layers"].as_array().into_iter().flatten().flat_map(|l| l["refused_because"].as_array().into_iter().flatten()) {
        let (objects, words, others, called) = causes.entry(because["cause"].as_str().unwrap_or_default()).or_default();
        called.extend(because["called"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_owned));
        *objects += because["count"].as_u64().unwrap_or(0);
        *others |= because["other_words"].as_u64().is_some_and(|n| n > 0);
        for named in because["words"].as_array().into_iter().flatten() {
            *words.entry(named["word"].as_str().unwrap_or_default().to_owned()).or_default() += named["count"].as_u64().unwrap_or(0) as usize;
        }
    }
    let mut causes: Vec<_> = causes.into_iter().collect();
    causes.sort_by_key(|(_, (objects, ..))| std::cmp::Reverse(*objects));
    let several = causes.len() > 1;
    let further = causes.len() > CAUSES_NAMED;
    let mut said: Vec<String> = causes.into_iter().take(CAUSES_NAMED).map(|(cause, (objects, words, others, called))| {
        let more = others || words.len() > WORDS_NAMED;
        let some: Vec<String> = fetch::most_frequent(words, WORDS_NAMED).into_iter().map(|(word, _)| if word.is_empty() { tr("leeg", "empty").to_owned() } else { word }).collect();
        let words = match some.len() {
            0 if called.is_empty() => String::new(),
            0 => format!(" [{}]", meaning::some_of(&called, objects as usize)),
            _ => format!(" = {}{}", some.join(", "), if more { ", …" } else { "" }),
        };
        let times = if several { format!(" ({objects})") } else { String::new() };
        format!("{cause}{words}{times}")
    }).collect();
    said.extend(further.then(|| "…".to_owned()));
    report["refused"].as_u64().filter(|n| *n > 0).map(|n| format!("{n} {}: {}", tr("niet geplaatst", "not placed"), said.join("; ")))
}

pub fn beyond_the_area(report: &Json) -> Vec<String> {
    let total = |key: &str| report["layers"].as_array().into_iter().flatten().filter_map(|l| l[key].as_u64()).sum::<u64>();
    let said = [
        ("cut_at_area", tr("afgesneden op de rand van het gebied; alleen het deel erbinnen is getekend", "cut at the edge of the area; only the part inside is drawn")),
        ("around_area", tr("om het hele gebied heen: er loopt hier geen grens, alleen de naam is getekend", "around the whole area: no boundary runs here, only the name is drawn")),
    ];
    said.into_iter().filter(|(key, _)| total(key) > 0).map(|(key, what)| format!("{} {what}", total(key))).collect()
}

pub fn updated(report: &Json) -> Vec<String> {
    distinct(report["layers"].as_array().into_iter().flatten().filter_map(|l| l["updated"].as_str())).into_iter()
        .map(|day| format!("{} {day}", tr("bijgewerkt door de leverancier op", "last updated by the supplier on"))).collect()
}

pub fn says(report: &Json) -> String {
    let n = |k: &str| report[k].as_u64().unwrap_or(0);
    let mut parts = vec![format!("{}: {} {}", report["form"].as_str().unwrap_or(""), n("placed"), tr("geplaatst", "placed"))];
    if n("already") > 0 {
        let from: Vec<String> = report["already_from"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| format!("{} {} {} {}: {}", tr("levering", "delivery"), d["form"].as_str().unwrap_or("?"), tr("van", "of"), d["time"].as_str().unwrap_or("?"), d["count"]))
            .collect();
        let what = if report["again"] == true {
            tr("stonden er al en zijn op verzoek nog eens geplaatst; elk staat nu twee keer in de tekening. GIS_UPDATE kan die twee niet uit elkaar houden en werkt geen van beide bij tot je er een verwijdert", "were already there and were placed again as asked; each now stands in the drawing twice. GIS_UPDATE cannot tell the two apart and updates neither until you delete one")
        } else {
            tr("stonden er al en zijn niet nog eens geplaatst; AGAIN=ja plaatst ze toch", "were already there and were not placed again; AGAIN=yes places them anyway")
        };
        parts.push(format!("{} {what} ({})", n("already"), from.join(", ")));
    }
    if report["again"] != true {
        parts.extend(report["as_another_kind"].as_array().into_iter().flatten().map(|d| format!("{} {} → {} ({}); {}", tr("staat hier als een andere soort:", "stands here as another kind:"), d["stands_as"].as_str().unwrap_or_default(), d["comes_as"].as_str().unwrap_or_default(), d["count"], tr("GIS_UPDATE biedt die verandering aan", "GIS_UPDATE offers that change"))));
    }
    let earlier: Vec<&str> = report["earlier_revisions"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
    if !earlier.is_empty() {
        parts.push(format!("{} {}", tr("in deze tekening staan ook objecten uit een andere uitgave van dit formulier:", "this drawing also holds objects from another revision of this form:"), earlier.join(", ")));
    }
    if let Some(late) = report["views_follow"].as_str() {
        parts.push(late.to_string());
    }
    parts.extend(said_of_the_kinds(report));
    parts.extend(nothing_here(report));
    parts.extend(shows_only(report));
    parts.extend(missing_from_the_drawing(report));
    parts.extend(left_out_for_being_empty(report));
    parts.extend(said_of_the_file(report));
    parts.extend(measured_series(report));
    parts.extend(beyond_the_area(report));
    let layers: Vec<&Json> = report["layers"].as_array().into_iter().flatten().collect();
    let total = |key: &str| layers.iter().filter_map(|l| l[key].as_u64()).sum::<u64>();
    let once = |key: &str| distinct(layers.iter().filter_map(|l| l[key].as_str()));
    parts.extend(["reading", "caution"].into_iter().flat_map(once));
    parts.extend(updated(report));
    for layer in &layers {
        if let Some(held) = layer["held_back"].as_str() {
            parts.push(format!("{}: {held}", layer["layer"].as_str().unwrap_or("")));
        }
    }
    for old in report["elsewhere"].as_array().into_iter().flatten() {
        parts.push(format!("{} {}: {} {} {}; {}", tr("let op,", "note,"), old["layer"].as_str().unwrap_or(""),
            tr("eerder geplaatst en staat ongeveer", "placed earlier and stands about"), super::update::metres(old["metres"].as_f64().unwrap_or(0.0)),
            tr("naast de plek volgens de omzetting van nu", "from its position by the conversion of now"),
            tr("GIS_UPDATE zet het recht", "GIS_UPDATE puts it right")));
    }
    let counted = |key: &str, what: &str| Some(total(key)).filter(|n| *n > 0).map(|n| format!("{n} {what}"));
    let untold: u64 = layers.iter().filter(|l| l["nothing_here"].is_null()).filter_map(|l| l["left_out"].as_u64()).sum();
    parts.extend((untold > 0).then(|| format!("{untold} {}", tr("weggelaten door het filter van het formulier", "left out by the form's filter"))));
    parts.extend(counted("copies", tr("keer stuurde de leverancier een object dat er al was, gelijk in alles; één keer geplaatst", "times the supplier sent an object that was already there, equal in everything; placed once")));
    parts.extend(counted("apart_by_number", tr("objecten zijn op het eigen nummer van de leverancier na gelijk aan een ander; allemaal geplaatst", "objects are equal to another one except for the supplier's own number; all placed")));
    parts.extend(meaning::NoStart::ALL.into_iter().filter(|why| total(why.field()) > 0).map(|why| why.says(total(why.field()) as usize)));
    parts.extend(counted("repeated_identifiers", tr("objecten delen hun kenmerk met een ander; allemaal geplaatst, een update volgt ze niet op dat kenmerk", "objects share their identifier with another; all placed, an update does not follow them by it")));
    parts.extend(counted("without_identifier", tr("zonder kenmerk van de leverancier: een latere update kan ze niet volgen", "without an identifier from the supplier: a later update cannot follow them")));
    parts.extend(once("release").into_iter().map(|release| format!("{} {release}", tr("gelezen uit uitgave", "read from release"))));
    parts.extend(["reads_own_file", "use_answered_by", "terms", "plan_height", "status_unstated", "asks"].into_iter().flat_map(once));
    for layer in &layers {
        let named = if layers.len() > 1 { format!("{}: ", called(layer)) } else { String::new() };
        parts.extend(layer["short"].as_array().into_iter().flatten().filter_map(Json::as_str).map(|short| format!("{named}{short}")));
    }
    parts.extend(distinct(layers.iter().filter(|l| l["position"]["system_within_metres"] != 0.0).filter_map(|l| l["position"]["says"].as_str())));
    let elevations = |key: &str| layers.iter().filter_map(|l| l["datum"][key].as_u64()).sum::<u64>();
    let (differs, missing) = (elevations("differs"), elevations("missing"));
    if differs + missing > 0 {
        parts.push(format!("{} {differs} {}, {missing} {}", tr("hoogtes:", "elevations:"), tr("in een ander peil dan het project", "in another datum than the project's"), tr("zonder peil", "without datum")));
    }
    parts.extend(unfinished(report));
    parts.extend(report["levels_conflict"]["says"].as_str().map(str::to_string));
    parts.extend(report["ground_under_part"]["says"].as_str().map(str::to_string));
    parts.join("; ")
}

pub fn status_of(r: &Record) -> Status {
    r.status.iter().max_by_key(|(layer, _)| *layer).map_or(Status::Unknown, |(_, status)| *status)
}
