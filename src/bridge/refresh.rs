use super::*;
use crate::gis::vector::{clip_area, clip_line};
use crate::object_data::{BUILDING_APP, PART_APP};
use crate::things::views::beneath;
use ocs_plugin_api::host::codec::entities::RasterImage;
use std::mem::Discriminant;

#[derive(Clone, Debug, Default)]
pub(crate) enum Service {
    #[default]
    Only,
    Named(String),
    File,
    OneOfFiles(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Delivery {
    pub(crate) service: Service,
    pub(crate) once_named: Option<String>,
    pub(crate) asked: Vec<String>,
    pub(crate) only_labelled: Option<String>,
    pub(crate) complete: bool,
    pub(crate) labels: bool,
    pub(crate) area: Option<Rect>,
    pub(crate) clipped: bool,
    pub(crate) one_object_around: Option<Rect>,
    pub(crate) each_object_is_one_body: bool,
    pub(crate) drawn_as_a_whole: Option<Rect>,
    pub(crate) apart: fn(&EntityType) -> bool,
    pub(crate) unrecorded: Vec<Unrecorded>,
    pub(crate) on_its_earlier_layer: fn(&EntityType, &EntityType) -> bool,
    pub(crate) left_out: HashMap<ObjectKey, LeftOut>,
    pub(crate) lies_at_no_height: fn(&EntityType) -> bool,
    pub(crate) position: Position,
}

#[derive(Clone, Debug)]
pub(crate) struct Unrecorded {
    pub(crate) now: EntityType,
    pub(crate) found: Found,
}

#[derive(Clone, Debug)]
pub(crate) enum Found {
    AsDrawn(Vec<usize>),
    WholeOfTheCut(Vec<usize>),
    Changed(Vec<usize>),
    Unclear,
}

pub(crate) type ObjectKey = (Option<String>, String);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LeftOut {
    NoGroundKnown,
    HeightsNotFetched,
}

impl Delivery {
    pub(crate) fn placed(position: Position) -> Self {
        Self { service: Service::Only, once_named: None, asked: Vec::new(), only_labelled: None, complete: true, labels: true, area: None, clipped: false, one_object_around: None, each_object_is_one_body: false, drawn_as_a_whole: None, apart: |_| false, left_out: HashMap::new(), lies_at_no_height: |_| false, unrecorded: Vec::new(), on_its_earlier_layer: |_, _| false, position }
    }

    fn left_out_as_object(&self, entity: &EntityType) -> Option<LeftOut> {
        let key = object_key(entity.common().extended_data.get_record(XDATA_APP)?)?;
        self.left_out.get(&key).copied()
    }
}

pub(crate) const EVERYTHING: &str = "*";
const ASKED_SEPARATOR: &str = "|";

#[derive(Clone, Debug, Default)]
pub(super) struct Origin {
    pub(super) service: Option<String>,
    pub(super) asked: Option<String>,
}

const TOPICS: [&str; 4] = ["objecttype", "imro_type", "thema", "bron"];
const KINDS: [&str; 2] = ["objecttype", "imro_type"];
const IDS: [&str; 7] = ["lokaal_id", "identificatieLokaalID", "identificatie", "wvkId", "imro_id", "gmlId", "bro_id"];

pub(crate) fn object_key(record: &ExtendedDataRecord) -> Option<ObjectKey> {
    Some((value_in(record, &KINDS), value_in(record, &IDS)?))
}

pub(crate) fn object_ids(record: &ExtendedDataRecord) -> Vec<(&'static str, String)> {
    IDS.iter().filter_map(|key| Some((*key, value_in(record, &[key])?))).collect()
}

fn value_of(entity: &EntityType, wanted: &[&str]) -> Option<String> {
    value_in(entity.common().extended_data.get_record(XDATA_APP)?, wanted)
}

fn value_in(record: &ExtendedDataRecord, wanted: &[&str]) -> Option<String> {
    let values = &record.values;
    wanted.iter().find_map(|wanted| values.iter().find_map(|value| match value {
        XDataValue::String(pair) => pair.split_once('=').filter(|(key, value)| key == wanted && !value.is_empty()).map(|(_, value)| value.to_owned()),
        _ => None,
    }))
}

fn is_a_klic_area(entity: &EntityType) -> bool {
    value_of(entity, &["bron"]).as_deref() == Some("KLIC") && value_of(entity, &["soort"]).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Look {
    pen: String,
    scale: f64,
}

impl Look {
    pub(super) fn of(entity: &EntityType) -> Self {
        let common = entity.common();
        let linetype = match common.linetype.trim() {
            "" => "BYLAYER".to_owned(),
            name => name.to_uppercase(),
        };
        Self { pen: format!("{:?} {:?} {linetype}", crate::coloured::own(entity), common.line_weight), scale: common.linetype_scale }
    }

    pub(super) fn written(&self) -> String {
        format!("{} @{}", self.pen, self.scale)
    }

    fn read(written: &str) -> Option<Self> {
        let (pen, scale) = written.rsplit_once(" @")?;
        Some(Self { pen: pen.to_owned(), scale: scale.parse().ok()? })
    }

    fn same_scale(&self, other: &Look) -> bool {
        (self.scale - other.scale).abs() <= 1e-9 * self.scale.abs().max(other.scale.abs())
    }

    fn matches(&self, other: &Look) -> bool {
        self.pen == other.pen && self.same_scale(other)
    }

    fn put_on(entity: &mut EntityType, from: &EntityType) {
        crate::coloured::give(entity, crate::coloured::own(from));
        let (from, common) = (from.common(), entity.common_mut());
        common.line_weight = from.line_weight;
        common.linetype.clone_from(&from.linetype);
        common.linetype_handle = from.linetype_handle;
        common.linetype_scale = from.linetype_scale;
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Form {
    Marker,
    Entity(Discriminant<EntityType>),
}

fn marker(entity: &EntityType) -> Option<[f64; 2]> {
    match entity {
        EntityType::Circle(c) => Some([c.center.x, c.center.y]),
        EntityType::Insert(i) if crate::basisdata::is_imported_symbol(&i.block_name) => Some([i.insert_point.x, i.insert_point.y]),
        _ => None,
    }
}

struct Piece {
    print: u64,
    shape: u64,
    print_on_its_point: Option<u64>,
    shape_on_its_point: Option<u64>,
    form: Form,
    kind: Option<String>,
    of_a_map: bool,
    id: Option<String>,
    text: Option<String>,
    layer: String,
    look: Look,
}

impl Piece {
    fn of(entity: &EntityType) -> Self {
        let print = geometry_print(entity);
        let on_its_point = drawn_on_its_point(entity);
        let map = crate::sources::detail::Placed::read(entity);
        Self {
            print,
            print_on_its_point: on_its_point.as_ref().map(geometry_print),
            shape: shape(entity).unwrap_or(print),
            shape_on_its_point: on_its_point.as_ref().and_then(shape),
            form: if marker(entity).is_some() { Form::Marker } else { Form::Entity(std::mem::discriminant(entity)) },
            of_a_map: map.is_some(),
            kind: value_of(entity, &KINDS).or_else(|| map.map(|map| map.variant())),
            id: value_of(entity, &IDS)
                .or_else(|| matches!(entity, EntityType::Point(_)).then(|| value_of(entity, &["puntnummer"]))?)
                .or_else(|| is_a_klic_area(entity).then(|| value_of(entity, &["id"]))?),
            text: match entity {
                EntityType::Text(text) => Some(text.value.clone()),
                EntityType::MText(text) => Some(text.value.clone()),
                _ => None,
            },
            layer: normalize_name(&entity.common().layer),
            look: Look::of(entity),
        }
    }

    fn prints(&self) -> impl Iterator<Item = u64> {
        std::iter::once(self.print).chain(self.print_on_its_point)
    }

    fn shapes(&self) -> impl Iterator<Item = u64> {
        std::iter::once(self.shape).chain(self.shape_on_its_point)
    }

    fn may_be(&self, other: &Piece) -> bool {
        fn agree(a: &Option<String>, b: &Option<String>) -> bool {
            a.is_none() || b.is_none() || a == b
        }
        agree(&self.kind, &other.kind) && agree(&self.id, &other.id)
    }

    fn key(&self) -> Option<ObjectKey> {
        Some((self.kind.clone(), self.id.clone()?))
    }

    fn same_object(&self, other: &Piece) -> bool {
        self.id.is_some() && self.id == other.id && self.may_be(other)
    }
}

fn drawn_on_its_point(entity: &EntityType) -> Option<EntityType> {
    let EntityType::Text(text) = entity else { return None };
    crate::emit::text_on_its_point(text).map(|t| EntityType::Text(t.into()))
}

fn shape(entity: &EntityType) -> Option<u64> {
    use std::hash::{Hash, Hasher};

    let mm = |at: f64| (at * 1e3).round() as i64;
    let mut hash = std::hash::DefaultHasher::new();
    match entity {
        EntityType::Circle(_) | EntityType::Insert(_) => {
            let [x, y] = marker(entity)?;
            ("marker", mm(x), mm(y)).hash(&mut hash);
        }
        EntityType::Text(text) => {
            let at = crate::emit::text_anchor(text);
            ("text", &text.value, mm(at.x), mm(at.y)).hash(&mut hash);
        }
        EntityType::MText(text) => ("text", &text.value, mm(text.insertion_point.x), mm(text.insertion_point.y)).hash(&mut hash),
        EntityType::RasterImage(image) => ("image", outline(entity)?.iter().map(|p| [mm(p[0]), mm(p[1])]).collect::<Vec<_>>(), image.insertion_point.z.to_bits()).hash(&mut hash),
        EntityType::Hatch(_) => {
            let rounded: Vec<[i64; 2]> = outline(entity)?.iter().map(|p| [mm(p[0]), mm(p[1])]).collect();
            ("hatch", rounded).hash(&mut hash);
        }
        _ => return None,
    }
    Some(hash.finish())
}

pub(crate) fn same_pen(a: &EntityType, b: &EntityType) -> bool {
    Look::of(a).pen == Look::of(b).pen
}

pub(crate) fn outline(entity: &EntityType) -> Option<Vec<[f64; 2]>> {
    use ocs_plugin_api::host::codec::entities::BoundaryEdge;

    let points = match entity {
        EntityType::Line(line) => vec![[line.start.x, line.start.y], [line.end.x, line.end.y]],
        EntityType::LwPolyline(line) => line.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(),
        EntityType::Polyline3D(line) => line.vertices.iter().map(|v| [v.position.x, v.position.y]).collect(),
        EntityType::Circle(_) | EntityType::Insert(_) => vec![marker(entity)?],
        EntityType::Text(text) => {
            let at = crate::emit::point_beside_text(text).unwrap_or_else(|| crate::emit::text_anchor(text));
            vec![[at.x, at.y]]
        }
        EntityType::MText(text) => vec![[text.insertion_point.x, text.insertion_point.y]],
        EntityType::RasterImage(image) => {
            let (at, across, up) = (image.insertion_point, image.u_vector * image.size.x, image.v_vector * image.size.y);
            vec![[at.x, at.y], [at.x + across.x, at.y + across.y], [at.x + across.x + up.x, at.y + across.y + up.y], [at.x + up.x, at.y + up.y]]
        }
        EntityType::Mesh(mesh) => {
            let [x0, y0, x1, y1] = mesh.vertices.iter().map(|v| [v.x, v.y, v.x, v.y]).reduce(union)?;
            vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
        }
        EntityType::Hatch(hatch) => {
            let mut points = Vec::new();
            for edge in hatch.paths.iter().flat_map(|path| &path.edges) {
                match edge {
                    BoundaryEdge::Polyline(line) => points.extend(line.vertices.iter().map(|v| [v.x, v.y])),
                    BoundaryEdge::Line(line) => points.extend([[line.start.x, line.start.y], [line.end.x, line.end.y]]),
                    _ => return None,
                }
            }
            points
        }
        _ => return None,
    };
    (!points.is_empty()).then_some(points)
}

pub(crate) fn extent(entity: &EntityType) -> Option<Rect> {
    outline(entity)?.iter().map(|p| [p[0], p[1], p[0], p[1]]).reduce(union)
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

#[derive(Clone, Copy, PartialEq)]
enum Reach {
    Inside,
    Across,
    Outside,
}

fn span(area: Rect) -> f64 {
    (area[2] - area[0]).max(area[3] - area[1])
}

fn grown(area: Rect, by: f64) -> Rect {
    [area[0] - by, area[1] - by, area[2] + by, area[3] + by]
}

fn near(area: Rect) -> f64 {
    1e-6 * span(area)
}

pub(crate) fn reaches(entity: &EntityType, area: Rect) -> bool {
    reach(entity, area) != Reach::Outside
}

fn reach(entity: &EntityType, area: Rect) -> Reach {
    let Some(points) = outline(entity) else { return Reach::Across };
    let image = matches!(entity, EntityType::RasterImage(_));
    let around = grown(area, if image { 0.01 * span(area) } else { near(area) });
    if points.iter().all(|p| inside(*p, around)) {
        return Reach::Inside;
    }
    let closed = image || matches!(entity, EntityType::Hatch(_) | EntityType::Mesh(_)) || matches!(entity, EntityType::LwPolyline(line) if line.is_closed);
    match points.len() == 1 || cut(&points, closed, area).is_empty() {
        true => Reach::Outside,
        false => Reach::Across,
    }
}

pub(crate) fn cut(points: &[[f64; 2]], closed: bool, area: Rect) -> Vec<Vec<[f64; 2]>> {
    let mut pieces = match closed {
        true => clip_area(std::slice::from_ref(&points.to_vec()), area),
        false => clip_line(points, area),
    };
    pieces.retain(|piece| {
        let around = piece.iter().map(|p| [p[0], p[1], p[0], p[1]]).reduce(union).unwrap_or_default();
        let (wide, high) = (around[2] - around[0] > near(area), around[3] - around[1] > near(area));
        if closed { wide && high } else { wide || high }
    });
    pieces
}

fn same_points(a: &[[f64; 2]], b: &[[f64; 2]], slack: f64) -> bool {
    let within = |a: &[[f64; 2]], b: &[[f64; 2]]| a.iter().all(|p| b.iter().any(|q| (p[0] - q[0]).abs() <= slack && (p[1] - q[1]).abs() <= slack));
    a.len() == b.len() && within(a, b) && within(b, a)
}

struct Earlier {
    record: usize,
    print: u64,
    drawn_on: Option<String>,
    drawn_as: Option<Look>,
    asked: Option<Vec<String>>,
    now: EntityType,
    piece: Piece,
    mine: bool,
}

impl Earlier {
    fn all(imports: &[ImportRecord]) -> Result<Vec<Self>, String> {
        let mut recorded = Vec::new();
        for (record, import) in imports.iter().enumerate() {
            let (layers, looks, asked) = (by_handle(&import.layers), by_handle(&import.looks), by_handle(&import.asked));
            recorded.extend(import.elements().into_iter().filter_map(|(handle, print)| {
                let (print, size) = print?;
                let layer = layers.get(&handle).map(|layer| normalize_name(layer));
                let look = looks.get(&handle).and_then(|look| Look::read(look));
                let asked = asked.get(&handle).map(|asked| asked.split(ASKED_SEPARATOR).map(str::to_owned).collect());
                Some((record, handle, print, size, layer, look, asked))
            }));
        }
        let sized: Vec<(Handle, usize)> = recorded.iter().map(|recorded| (recorded.1, recorded.3)).collect();
        let now = entities_bounded(&sized)?;
        let pieces = crate::parallel::map(&now, |now| now.as_ref().map(Piece::of));
        Ok(recorded.into_iter().zip(now.into_iter().zip(pieces)).filter_map(|((record, _, print, _, drawn_on, drawn_as, asked), (now, piece))| {
            let (now, piece) = (now?, piece?);
            let mut old = Self { record, print, drawn_on, drawn_as, asked, now, piece, mine: false };
            old.mine = old.reshaped() || old.relayered();
            Some(old)
        }).collect())
    }

    fn is_a_picture_where_it_was_placed(&self) -> bool {
        self.drawn_on.is_some() && matches!(self.now, EntityType::RasterImage(_)) && print_as_placed(&self.now) == self.print
    }

    fn reshaped(&self) -> bool {
        self.piece.print != self.print || self.drawn_as.as_ref().is_some_and(|look| !look.matches(&self.piece.look))
    }

    fn relayered(&self) -> bool {
        self.drawn_on.as_ref().is_some_and(|layer| *layer != self.piece.layer)
    }

    fn handle(&self) -> Handle {
        self.now.common().handle
    }

    fn was_asked(&self, now: &[String]) -> Option<bool> {
        if now.is_empty() {
            return Some(true);
        }
        let before = self.asked.as_ref()?;
        asked_again(&self.now, before, now)
    }
}

fn asked_again(entity: &EntityType, before: &[String], now: &[String]) -> Option<bool> {
    let everything = |asked: &[String]| asked.iter().any(|topic| topic == EVERYTHING);
    if everything(now) {
        return Some(true);
    }
    let own = TOPICS.iter().filter_map(|key| value_of(entity, &[key])).find(|topic| everything(before) || before.contains(topic));
    if let Some(topic) = own {
        return Some(now.contains(&topic));
    }
    let again = before.iter().filter(|topic| now.contains(topic)).count();
    match again {
        0 if !everything(before) => Some(false),
        n if n == before.len() => Some(true),
        _ => None,
    }
}

pub(crate) struct AsImported {
    pub(crate) print: u64,
    pub(crate) reshaped: bool,
    pub(crate) relayered: bool,
}

pub(crate) struct Imported {
    listed: HashSet<Handle>,
    as_drawn: HashMap<Handle, AsImported>,
}

impl Imported {
    pub(crate) fn of(group: &str) -> Result<Self, String> {
        let imports: Vec<ImportRecord> = ImportRecord::all().into_iter().filter(|import| import.source == group).collect();
        Ok(Self {
            listed: imports.iter().flat_map(ImportRecord::handles).collect(),
            as_drawn: Earlier::all(&imports)?.into_iter()
                .map(|old| (old.handle(), AsImported { print: old.print, reshaped: old.reshaped(), relayered: old.relayered() })).collect(),
        })
    }

    pub(crate) fn as_drawn(&self, handle: Handle) -> Option<&AsImported> {
        self.as_drawn.get(&handle)
    }

    pub(crate) fn left_as_drawn(&self, handle: Handle) -> bool {
        self.as_drawn(handle).is_some_and(|now| !now.reshaped && !now.relayered)
    }

    pub(crate) fn made_by_hand(&self, handle: Handle) -> bool {
        let made_after_an_import = self.listed.iter().map(Handle::value).min().is_some_and(|first| handle.value() > first);
        made_after_an_import && !self.listed.contains(&handle)
    }
}

fn by_handle(listed: &BTreeMap<String, String>) -> HashMap<Handle, &str> {
    listed.iter().flat_map(|(what, handles)| handles_of(handles).into_iter().map(move |handle| (handle, what.as_str()))).collect()
}

fn claim_older_looks(earlier: &mut [Earlier], arriving: &[Piece], delivery: &Delivery) {
    const UNSCALED: f64 = 1.0;
    let mixes_scales = delivery.one_object_around.is_some();
    let pens: HashSet<(Form, &str)> = arriving.iter().map(|piece| (piece.form, piece.look.pen.as_str())).collect();
    let mut scales: HashMap<(usize, Form), HashMap<u64, usize>> = HashMap::new();
    for old in earlier.iter().filter(|old| old.drawn_as.is_none()) {
        *scales.entry((old.record, old.piece.form)).or_default().entry(old.piece.look.scale.to_bits()).or_default() += 1;
    }
    let usual: HashMap<(usize, Form), u64> = scales.into_iter()
        .filter_map(|(key, counted)| Some((key, counted.into_iter().max_by_key(|(scale, n)| (*n, *scale))?.0)))
        .collect();
    let forms: HashSet<Form> = arriving.iter().map(|piece| piece.form).collect();
    for old in earlier.iter_mut().filter(|old| old.drawn_as.is_none()) {
        let own_pen = forms.contains(&old.piece.form) && !pens.contains(&(old.piece.form, old.piece.look.pen.as_str()));
        let own_scale = usual.get(&(old.record, old.piece.form)).is_some_and(|scale| *scale != old.piece.look.scale.to_bits())
            && !(mixes_scales && old.piece.look.scale == UNSCALED);
        old.mine |= own_pen || own_scale;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Relation {
    Same,
    SamePerObject,
    Unknown,
    Other,
}

struct Relations {
    of_record: Vec<Relation>,
    whole: Vec<bool>,
    service: Option<String>,
}

pub(crate) fn corners(rect: Rect) -> String {
    rect.map(|at| format!("{at:.3}")).join(" ")
}

pub(crate) fn corners_read(written: &str) -> Option<Rect> {
    written.split(' ').map(|at| at.parse().ok()).collect::<Option<Vec<f64>>>()?.try_into().ok()
}

fn centre(rect: Rect) -> [f64; 2] {
    [(rect[0] + rect[2]) / 2.0, (rect[1] + rect[3]) / 2.0]
}

pub(crate) fn are_around_each_other(one: Rect, other: Rect) -> bool {
    inside(centre(one), other) && inside(centre(other), one)
}

fn object_relations(imports: &[ImportRecord], earlier: &[Earlier], around: Rect) -> Relations {
    let mut of_record = vec![Relation::Same; imports.len()];
    let mut whole = vec![false; imports.len()];
    for (at, import) in imports.iter().enumerate() {
        match import.service.as_deref().and_then(corners_read) {
            Some(before) => {
                whole[at] = are_around_each_other(before, around);
                of_record[at] = if whole[at] { Relation::Same } else { Relation::Other };
            }
            None => {
                let [x, y] = centre(around);
                whole[at] = earlier.iter().filter(|old| old.record == at).filter_map(|old| extent(&old.now)).any(|rect| {
                    let middle = centre(rect);
                    rect[0] < rect[2] && rect[1] < rect[3] && (middle[0] - x).abs() <= near(rect) && (middle[1] - y).abs() <= near(rect)
                });
            }
        }
    }
    Relations { of_record, whole, service: Some(corners(around)) }
}

fn one_cell(entity: &EntityType) -> Option<f64> {
    let EntityType::Mesh(mesh) = entity else { return None };
    let corners = mesh.faces.first()?.vertices.iter().filter_map(|&at| mesh.vertices.get(at));
    corners.map(|p| [p.x, p.y, p.x, p.y]).reduce(union).map(span)
}

fn lies_under<'a>(run: impl Iterator<Item = &'a Earlier>, drawn: Rect) -> bool {
    let left_alone: Vec<&EntityType> = run.filter(|old| !old.mine).map(|old| &old.now).collect();
    let cell = left_alone.iter().filter_map(|mesh| one_cell(mesh)).fold(0.0, f64::max);
    let around = grown(drawn, cell);
    left_alone.into_iter().filter_map(extent).reduce(union).is_some_and(|old| inside([old[0], old[1]], around) && inside([old[2], old[3]], around))
}

fn relations(imports: &[ImportRecord], earlier: &[Earlier], arriving: &[Piece], delivery: &Delivery) -> Relations {
    if let Some(around) = delivery.one_object_around {
        return object_relations(imports, earlier, around);
    }
    let whole = match delivery.drawn_as_a_whole {
        Some(drawn) => (0..imports.len()).map(|record| lies_under(earlier.iter().filter(|old| old.record == record), drawn)).collect(),
        None => vec![false; imports.len()],
    };
    let service = match &delivery.service {
        Service::Only => return Relations {
            of_record: imports.iter().map(|import| if import.service().is_none() { Relation::Same } else { Relation::Other }).collect(),
            whole,
            service: None,
        },
        Service::Named(service) => service,
        Service::File | Service::OneOfFiles(_) => return file_relations(imports, earlier, arriving, delivery),
    };
    let of_record = imports.iter().map(|import| match import.service() {
        Some(known) if known == service => Relation::Same,
        known if known.is_some() && known == delivery.once_named.as_ref() => Relation::SamePerObject,
        Some(_) => Relation::Other,
        None => Relation::Unknown,
    }).collect();
    Relations { of_record, whole, service: Some(service.clone()) }
}

fn file_relations(imports: &[ImportRecord], earlier: &[Earlier], arriving: &[Piece], delivery: &Delivery) -> Relations {
    let known = |import: &ImportRecord| import.service.clone().unwrap_or_else(|| import.id.clone());
    let prints: HashSet<u64> = arriving.iter().flat_map(Piece::prints).collect();
    let shapes: HashSet<u64> = arriving.iter().flat_map(Piece::shapes).collect();
    let objects: HashSet<(&Option<String>, &str)> = arriving.iter().filter_map(|piece| Some((&piece.kind, piece.id.as_deref()?))).collect();
    let file = match &delivery.service {
        Service::OneOfFiles(name) => Some(name.as_str()),
        _ => None,
    };
    let among_files = file.is_some();
    let of_this_file: Vec<bool> = imports.iter().map(|import| file.is_none_or(|name| import.label.split_once(' ').is_some_and(|(_, of)| of == name))).collect();
    let numbered: HashSet<usize> = earlier.iter().filter(|old| among_files && old.piece.id.is_some()).map(|old| old.record).collect();
    let mut found: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for old in earlier {
        if !of_this_file[old.record] || numbered.contains(&old.record) && old.piece.id.is_none() {
            continue;
        }
        if delivery.area.filter(|_| delivery.clipped).is_some_and(|area| reach(&old.now, area) != Reach::Inside) {
            continue;
        }
        let again = prints.contains(&old.print)
            || shapes.contains(&old.piece.shape)
            || !among_files && old.piece.id.as_deref().is_some_and(|id| objects.contains(&(&old.piece.kind, id)))
            || !among_files && old.piece.key().is_some_and(|key| delivery.left_out.contains_key(&key));
        let count = found.entry(known(&imports[old.record])).or_default();
        let whole = again && matches!(old.now, EntityType::RasterImage(_));
        count.0 += if whole { earlier.len() } else { usize::from(again) };
        count.1 += 1;
    }
    found.retain(|_, (again, all)| 2 * *again >= *all);
    Relations {
        of_record: imports.iter().zip(&of_this_file).map(|(import, own)| match *own && found.contains_key(&known(import)) {
            true => Relation::Same,
            false if among_files => Relation::Other,
            false => Relation::Unknown,
        }).collect(),
        whole: vec![false; imports.len()],
        service: found.into_iter().max_by_key(|(_, (again, _))| *again).map(|(service, _)| service),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Old {
    Open,
    Left,
    Updated(usize),
    Yours,
    Replaced,
    Gone,
    WithoutGround,
    WithoutNewHeight,
    Uncertain,
    Aside,
    HandedOver,
}

#[derive(Clone, Copy, PartialEq)]
enum New {
    Open,
    Drawn,
    Stands,
}

impl Old {
    fn leaves(&self) -> bool {
        matches!(self, Old::Replaced | Old::Gone | Old::WithoutGround)
    }
}

struct Decision {
    old: Vec<Old>,
    of_this_delivery: Vec<bool>,
    unrecorded: Vec<Old>,
    new: Vec<New>,
    stands: Vec<Option<Handle>>,
    kept_for_incomplete: bool,
    changed_beside_yours: Vec<String>,
}

struct Rule<'a> {
    earlier: &'a mut [Earlier],
    relation: Vec<Relation>,
    whole: Vec<bool>,
    source: &'a str,
    entities: &'a [EntityType],
    arriving: &'a [Piece],
    delivery: &'a Delivery,
    varieties: HashSet<(Form, Option<&'a str>, &'a str)>,
    linked: &'a HashSet<Handle>,
    old: Vec<Old>,
    new: Vec<New>,
    stands: Vec<Option<Handle>>,
}

impl<'a> Rule<'a> {
    fn decide(earlier: &'a mut [Earlier], relations: &Relations, source: &'a str, entities: &'a [EntityType], arriving: &'a [Piece], delivery: &'a Delivery, linked: &'a HashSet<Handle>) -> Decision {
        let delivered: HashSet<&str> = arriving.iter().filter_map(|piece| piece.id.as_deref()).collect();
        let relation = |old: &Earlier| match relations.of_record[old.record] {
            Relation::SamePerObject if old.piece.id.as_deref().is_some_and(|id| delivered.contains(id)) => Relation::Same,
            Relation::SamePerObject => Relation::Other,
            settled => settled,
        };
        let mut rule = Rule {
            relation: earlier.iter().map(relation).collect(),
            whole: earlier.iter().map(|old| relations.whole[old.record]).collect(),
            old: vec![Old::Open; earlier.len()],
            new: vec![New::Open; arriving.len()],
            stands: vec![None; arriving.len()],
            varieties: arriving.iter().map(|piece| (piece.form, piece.kind.as_deref(), piece.layer.as_str())).collect(),
            earlier, source, entities, arriving, delivery, linked,
        };
        rule.identical();
        rule.left_out();
        rule.beyond_the_area();
        rule.same_shape();
        rule.same_object();
        let changed_beside_yours = rule.changed_beside_yours();
        let kept_for_incomplete = rule.not_delivered();
        let unrecorded = rule.unrecorded();
        let of_this_delivery = rule.relation.iter().map(|relation| *relation == Relation::Same).collect();
        Decision { old: rule.old, of_this_delivery, unrecorded, new: rule.new, stands: rule.stands, kept_for_incomplete, changed_beside_yours }
    }

    fn unrecorded(&mut self) -> Vec<Old> {
        let drawn_again: HashSet<usize> = self.delivery.unrecorded.iter()
            .filter(|old| !self.linked.contains(&old.now.common().handle))
            .filter_map(|old| match &old.found {
                Found::AsDrawn(new) => Some(new),
                _ => None,
            }).flatten().copied().collect();
        self.delivery.unrecorded.iter().map(|old| {
            let handle = old.now.common().handle;
            let area = self.delivery.area.filter(|_| self.delivery.clipped);
            if area.is_some_and(|area| reach(&old.now, area) == Reach::Outside) || self.is_a_silent_label(&old.now) {
                return Old::Aside;
            }
            if self.delivery.left_out_as_object(&old.now) == Some(LeftOut::HeightsNotFetched) {
                return Old::WithoutNewHeight;
            }
            let (fate, stands_for) = match &old.found {
                Found::Unclear => return Old::Uncertain,
                Found::AsDrawn(new) if !self.linked.contains(&handle) => {
                    for &new in new {
                        self.stands[new].get_or_insert(handle);
                    }
                    return Old::Replaced;
                }
                Found::WholeOfTheCut(new) => (Old::Left, new),
                Found::AsDrawn(new) | Found::Changed(new) => (Old::Yours, new),
            };
            for &new in stands_for {
                if self.new[new] == New::Open && !drawn_again.contains(&new) {
                    self.new[new] = New::Stands;
                    self.stands[new] = Some(handle);
                }
            }
            fate
        }).collect()
    }

    fn is_a_silent_label(&self, entity: &EntityType) -> bool {
        !self.delivery.labels && matches!(entity, EntityType::Text(_) | EntityType::MText(_))
    }

    fn open(&self, relation: Relation) -> Vec<usize> {
        (0..self.old.len()).filter(|&at| self.old[at] == Old::Open && self.relation[at] == relation).collect()
    }

    fn identical(&mut self) {
        let mut by_print: HashMap<u64, Vec<usize>> = HashMap::new();
        for (at, piece) in self.arriving.iter().enumerate() {
            for print in piece.prints() {
                by_print.entry(print).or_default().push(at);
            }
        }
        for relation in [Relation::Same, Relation::Unknown, Relation::Other] {
            for closeness in 0..3 {
                let mut open = self.open(relation);
                open.sort_by_key(|&at| self.earlier[at].mine);
                for at in open {
                    let old = &self.earlier[at];
                    let layer = old.drawn_on.as_ref().unwrap_or(&old.piece.layer);
                    let found = by_print.get(&old.print).into_iter().flatten().copied().find(|&new| {
                        let piece = &self.arriving[new];
                        let exact = old.piece.id == piece.id && old.piece.kind == piece.kind;
                        self.new[new] == New::Open && match closeness {
                            0 => exact && *layer == piece.layer,
                            1 => exact,
                            _ => old.piece.may_be(piece),
                        } && self.same_question(at, new)
                    });
                    if let Some(new) = found {
                        self.pair_identical(at, new);
                    }
                }
            }
        }
    }

    fn left_out(&mut self) {
        let delivered: HashSet<ObjectKey> = self.arriving.iter().filter_map(Piece::key).collect();
        let mut objects: HashMap<ObjectKey, Vec<usize>> = HashMap::new();
        let area = self.delivery.area.filter(|_| self.delivery.clipped);
        for at in self.open(Relation::Same) {
            if area.is_some_and(|area| reach(&self.earlier[at].now, area) == Reach::Outside) {
                continue;
            }
            if let Some(key) = self.earlier[at].piece.key().filter(|key| self.delivery.left_out.contains_key(key) && !delivered.contains(key)) {
                objects.entry(key).or_default().push(at);
            }
        }
        for (key, olds) in objects {
            let at_no_height = self.delivery.left_out[&key] == LeftOut::NoGroundKnown && olds.iter().any(|&at| (self.delivery.lies_at_no_height)(&self.earlier[at].now));
            for at in olds {
                self.old[at] = match at_no_height {
                    _ if self.earlier[at].mine => Old::Yours,
                    true => Old::WithoutGround,
                    false => Old::WithoutNewHeight,
                };
            }
        }
    }

    fn same_question(&self, at: usize, new: usize) -> bool {
        let (old, piece) = (&self.earlier[at], &self.arriving[new]);
        old.piece.same_object(piece) || match &old.drawn_on {
            Some(layer) => *layer == piece.layer || old.was_asked(&self.delivery.asked) == Some(true),
            None => old.piece.layer == piece.layer || !old.piece.layer.starts_with(&format!("{}-", normalize_name(self.source))),
        }
    }

    fn may_be(&self, at: usize, new: usize) -> bool {
        let old = &self.earlier[at].piece;
        old.form == self.arriving[new].form && old.may_be(&self.arriving[new]) && self.same_question(at, new)
    }

    fn same_older_map(&self, at: usize, new: usize) -> bool {
        fn picture(entity: &EntityType) -> Option<&str> {
            let EntityType::RasterImage(image) = entity else { return None };
            let name = image.file_path.rsplit(['/', '\\']).next()?;
            Some(name.rsplit_once('_')?.0)
        }
        let old = &self.earlier[at];
        matches!(self.delivery.service, Service::Named(_))
            && old.piece.layer == self.arriving[new].layer
            && picture(&old.now).is_some_and(|name| picture(&self.entities[new]) == Some(name))
    }

    fn pair_identical(&mut self, at: usize, new: usize) {
        let (old, piece) = (&mut self.earlier[at], &self.arriving[new]);
        old.mine |= old.drawn_on.is_none() && old.piece.layer != piece.layer && !(self.delivery.on_its_earlier_layer)(&old.now, &self.entities[new]);
        let moved_by_source = old.piece.layer != piece.layer || old.print != piece.print;
        (self.old[at], self.new[new]) = if old.mine {
            (Old::Yours, New::Stands)
        } else if self.relation[at] != Relation::Same {
            (Old::Left, New::Stands)
        } else if moved_by_source {
            (Old::Replaced, New::Drawn)
        } else {
            (self.left_or_updated(at, new), New::Stands)
        };
        self.stands[new] = Some(self.earlier[at].handle());
    }

    fn left_or_updated(&self, at: usize, new: usize) -> Old {
        match brought_up_to_date(&self.earlier[at].now, &self.entities[new]) {
            Some(_) => Old::Updated(new),
            None => Old::Left,
        }
    }

    fn beyond_the_area(&mut self) {
        let Some(area) = self.delivery.area.filter(|_| self.delivery.clipped) else { return };
        for at in self.open(Relation::Same) {
            let mine = self.earlier[at].mine;
            self.old[at] = match reach(&self.earlier[at].now, area) {
                Reach::Inside => continue,
                Reach::Outside => Old::Aside,
                Reach::Across => match self.stands_for_its_cut(at, area) {
                    Some(_) if mine => Old::Yours,
                    Some(new) => self.left_or_updated(at, new),
                    None if self.reaches_as_far_as_delivered(at, area) => continue,
                    None if self.compares(at) => Old::Uncertain,
                    None => Old::Aside,
                },
            };
        }
    }

    fn reaches_as_far_as_delivered(&self, at: usize, area: Rect) -> bool {
        const ROUNDING: f64 = 1e-4;
        let old = &self.earlier[at];
        let Some([west, south, east, north]) = extent(&old.now) else { return false };
        self.arriving.iter().zip(self.entities)
            .filter(|(piece, _)| piece.form == old.piece.form && old.piece.same_object(piece))
            .filter_map(|(_, new)| extent(new))
            .any(|new| {
                let around = grown(union(area, new), ROUNDING * span(area));
                inside([west, south], around) && inside([east, north], around)
            })
    }

    fn stands_for_its_cut(&mut self, at: usize, area: Rect) -> Option<usize> {
        let old = &self.earlier[at];
        let handle = old.handle();
        let EntityType::LwPolyline(line) = &old.now else { return None };
        let points = outline(&old.now).unwrap_or_default();
        let pieces = cut(&points, line.is_closed, area);
        let mut found = Vec::new();
        for piece in &pieces {
            let same = (0..self.new.len()).find(|&new| {
                self.new[new] == New::Open && !found.contains(&new) && self.may_be(at, new)
                    && outline(&self.entities[new]).is_some_and(|points| same_points(&points, piece, near(area)))
            });
            match same {
                Some(new) => found.push(new),
                None => return None,
            }
        }
        for new in &found {
            self.new[*new] = New::Stands;
            self.stands[*new] = Some(handle);
        }
        found.first().copied()
    }

    fn settle(&mut self, at: usize, new: usize) {
        let old = &self.earlier[at];
        (self.old[at], self.new[new]) = match old.mine && !old.is_a_picture_where_it_was_placed() {
            true => (Old::Yours, New::Stands),
            false => (Old::Replaced, New::Drawn),
        };
        self.stands[new] = Some(self.earlier[at].handle());
    }

    fn same_shape(&mut self) {
        let mut by_shape: HashMap<u64, Vec<usize>> = HashMap::new();
        for (at, piece) in self.arriving.iter().enumerate() {
            for shape in piece.shapes() {
                by_shape.entry(shape).or_default().push(at);
            }
        }
        for at in self.open(Relation::Same).into_iter().chain(self.open(Relation::Unknown)) {
            let old = &self.earlier[at];
            let same = self.relation[at] == Relation::Same;
            if !self.delivery.complete && matches!(old.now, EntityType::RasterImage(_)) {
                continue;
            }
            let found = old.piece.shapes().filter_map(|shape| by_shape.get(&shape)).flatten().copied()
                .find(|&new| self.new[new] == New::Open && self.may_be(at, new) && (same || self.same_older_map(at, new)));
            if let Some(new) = found {
                self.settle(at, new);
            }
        }
    }

    fn same_object(&mut self) {
        let mut arriving: HashMap<&str, Vec<usize>> = HashMap::new();
        for (at, piece) in self.arriving.iter().enumerate() {
            if let Some(id) = &piece.id {
                arriving.entry(id).or_default().push(at);
            }
        }
        let mut objects: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for at in self.open(Relation::Same) {
            if let Some(id) = self.earlier[at].piece.id.as_ref().filter(|id| arriving.contains_key(id.as_str())) {
                objects.entry(id.clone()).or_default().push(at);
            }
        }
        let mut standing: HashMap<&str, Vec<usize>> = HashMap::new();
        let left: Vec<(usize, String)> = (0..self.old.len())
            .filter(|&at| matches!(self.old[at], Old::Left | Old::Updated(_)) && self.relation[at] == Relation::Same)
            .filter_map(|at| Some((at, self.earlier[at].piece.id.clone()?)))
            .collect();
        for (at, id) in &left {
            standing.entry(id).or_default().push(*at);
        }
        for (id, olds) in &objects {
            let news = &arriving[id.as_str()];
            for &at in olds {
                if self.earlier[at].piece.text.is_none() {
                    continue;
                }
                let found = news.iter().copied().find(|&new| self.fits(at, new) && self.arriving[new].text == self.earlier[at].piece.text);
                if let Some(new) = found {
                    self.settle(at, new);
                }
            }
            for &at in olds {
                if !self.earlier[at].mine || self.old[at] != Old::Open {
                    continue;
                }
                let fitting: Vec<usize> = news.iter().copied().filter(|&new| self.fits(at, new)).collect();
                let rival = olds.iter().any(|&other| self.old[other] == Old::Open && !self.earlier[other].mine && self.earlier[other].piece.form == self.earlier[at].piece.form);
                match fitting.as_slice() {
                    [new] if !rival => self.settle(at, *new),
                    _ => self.old[at] = Old::Uncertain,
                }
            }
            for &at in olds {
                if self.old[at] != Old::Open {
                    continue;
                }
                let piece = &self.earlier[at].piece;
                let takes_over = self.delivery.each_object_is_one_body
                    || news.iter().any(|&new| self.new[new] != New::Stands && self.arriving[new].form == piece.form && piece.same_object(&self.arriving[new]))
                    || standing.get(id.as_str()).into_iter().flatten().any(|&other| self.earlier[other].piece.form == piece.form && piece.same_object(&self.earlier[other].piece));
                if takes_over {
                    self.old[at] = Old::Replaced;
                } else if news.iter().any(|&new| piece.same_object(&self.arriving[new])) {
                    self.old[at] = match piece.text {
                        Some(_) if self.silent_label(at) => Old::Aside,
                        Some(_) => Old::Replaced,
                        None => Old::Uncertain,
                    };
                }
            }
        }
    }

    fn changed_beside_yours(&mut self) -> Vec<String> {
        if !self.delivery.each_object_is_one_body {
            return Vec::new();
        }
        let mut objects: BTreeMap<ObjectKey, Vec<usize>> = BTreeMap::new();
        for (at, old) in self.earlier.iter().enumerate().filter(|(at, old)| self.relation[*at] == Relation::Same && old.piece.text.is_none()) {
            if let Some(key) = old.piece.key() {
                objects.entry(key).or_default().push(at);
            }
        }
        objects.retain(|_, olds| olds.iter().any(|&at| self.earlier[at].mine));
        let mut changed = BTreeSet::new();
        for (new, piece) in self.arriving.iter().enumerate().filter(|(_, piece)| piece.text.is_none()) {
            let Some(key) = piece.key().filter(|key| self.new[new] == New::Open && objects.contains_key(key)) else { continue };
            self.new[new] = New::Stands;
            self.stands[new] = Some(self.earlier[objects[&key][0]].handle());
            changed.insert(key);
        }
        for &at in changed.iter().flat_map(|key| &objects[key]) {
            self.old[at] = Old::Yours;
        }
        changed.into_iter().map(|(_, id)| id).collect()
    }

    fn fits(&self, at: usize, new: usize) -> bool {
        let piece = &self.earlier[at].piece;
        self.old[at] == Old::Open && self.new[new] == New::Open && self.arriving[new].form == piece.form && piece.same_object(&self.arriving[new])
    }

    fn silent_label(&self, at: usize) -> bool {
        !self.delivery.labels && self.earlier[at].piece.text.is_some()
    }

    fn compares(&self, at: usize) -> bool {
        let old = &self.earlier[at];
        let asked = old.was_asked(&self.delivery.asked);
        let answered = self.relation[at] == Relation::Same && match (asked, &self.delivery.service) {
            (Some(true), Service::Only) => !self.delivery.asked.is_empty(),
            (Some(true), _) | (None, Service::File | Service::OneOfFiles(_)) => true,
            _ => false,
        };
        asked != Some(false) && !self.silent_label(at) && (answered || self.varieties.iter().any(|(form, kind, layer)| {
            *form == old.piece.form && (kind.is_none() || old.piece.kind.is_none() || *kind == old.piece.kind.as_deref())
                && (asked.is_some() && self.relation[at] == Relation::Same || *layer == old.piece.layer)
        }))
    }

    fn not_delivered(&mut self) -> bool {
        let kinds: HashSet<(&Option<String>, Form)> = self.arriving.iter().map(|piece| (&piece.kind, piece.form)).collect();
        let maps: HashSet<Form> = self.arriving.iter().filter(|piece| piece.of_a_map).map(|piece| piece.form).collect();
        let mut kept_for_incomplete = false;
        let reached: Vec<Reach> = self.earlier.iter().map(|old| self.delivery.area.map_or(Reach::Inside, |area| reach(&old.now, area))).collect();
        let at_the_edge: HashSet<ObjectKey> = self.earlier.iter().zip(&reached).filter(|(old, reached)| **reached != Reach::Inside && old.piece.text.is_none() && outline(&old.now).is_some()).filter_map(|(old, _)| old.piece.key()).collect();
        for at in 0..self.old.len() {
            if self.old[at] != Old::Open {
                continue;
            }
            let old = &self.earlier[at];
            if self.whole[at] {
                self.old[at] = if old.mine { Old::Yours } else { Old::Replaced };
                continue;
            }
            let reached = match reached[at] {
                Reach::Inside if old.piece.key().is_some_and(|key| at_the_edge.contains(&key)) => Reach::Across,
                reached => reached,
            };
            self.old[at] = if self.relation[at] == Relation::Other || reached == Reach::Outside || !self.compares(at) {
                Old::Aside
            } else if self.relation[at] == Relation::Unknown {
                Old::Uncertain
            } else if old.mine {
                Old::Yours
            } else if reached == Reach::Inside && old.was_asked(&self.delivery.asked) == Some(true) && (kinds.contains(&(&old.piece.kind, old.piece.form)) || old.piece.kind.is_none() && maps.contains(&old.piece.form)) {
                if self.delivery.complete {
                    if maps.contains(&old.piece.form) { Old::Replaced } else { Old::Gone }
                } else {
                    kept_for_incomplete = true;
                    Old::Uncertain
                }
            } else {
                Old::Uncertain
            };
        }
        kept_for_incomplete
    }
}

pub(super) fn print_as_placed(entity: &EntityType) -> u64 {
    let EntityType::RasterImage(picture) = entity else { return geometry_print(entity) };
    let mut picture = picture.clone();
    as_bright_as(&RasterImage::default(), &mut picture);
    geometry_print(&EntityType::RasterImage(picture))
}

fn as_bright_as(former: &RasterImage, picture: &mut RasterImage) {
    (picture.brightness, picture.contrast) = (former.brightness, former.contrast);
}

fn brought_up_to_date(now: &EntityType, arriving: &EntityType) -> Option<EntityType> {
    let mut arriving = arriving.clone();
    crate::civiel::heights::keep_declared(now, &mut arriving);
    let differs = |app: &str| {
        let values = arriving.common().extended_data.get_record(app)?;
        let present = now.common().extended_data.get_record(app);
        present.is_none_or(|present| present.values != values.values).then(|| values.clone())
    };
    let new_values: Vec<_> = [XDATA_APP, PART_APP, BUILDING_APP].into_iter().filter_map(differs).collect();
    let new_look = !Look::of(now).matches(&Look::of(&arriving));
    if new_values.is_empty() && !new_look {
        return None;
    }
    let mut updated = now.clone();
    for values in new_values {
        updated.common_mut().extended_data.upsert_record(values);
    }
    if new_look {
        Look::put_on(&mut updated, &arriving);
    }
    Some(updated)
}

#[derive(Debug, Default)]
pub(crate) struct Refreshed {
    pub(crate) drawn: Vec<Handle>,
    pub(crate) placed: Vec<Handle>,
    pub(crate) unchanged: usize,
    pub(crate) updated: usize,
    pub(crate) replaced: usize,
    pub(crate) gone: usize,
    pub(crate) without_ground: usize,
    pub(crate) without_new_height: usize,
    pub(crate) yours: usize,
    pub(crate) uncertain: BTreeMap<String, usize>,
    pub(crate) incomplete: bool,
    pub(crate) older_maps: usize,
    pub(crate) pictures_moved_to: BTreeSet<String>,
    pub(crate) unrecorded: BTreeMap<String, usize>,
    pub(crate) beside: Option<f64>,
    pub(crate) changed_beside_yours: Vec<String>,
    pub(crate) handed_over: usize,
    pub(crate) has_its_own_record: bool,
    pub(crate) without_contact_details: usize,
    pub(crate) position: Position,
}

fn told_of_adding_nothing() -> &'static str {
    crate::lang::tr(
        "Deze import voegde niets toe: alles hoort bij een eerdere import, en GIS_IMPORT_REMOVE LIST krijgt er geen regel bij.",
        "This import added nothing: everything belongs to an earlier import, and GIS_IMPORT_REMOVE LIST gets no line for it.",
    )
}

impl Refreshed {
    pub(crate) fn in_drawing(&self) -> usize {
        self.drawn.len() + self.unchanged + self.updated
    }

    pub(crate) fn found_any(&self) -> bool {
        !self.tell_what_stood_here(String::new()).is_empty()
    }

    pub(crate) fn include(&mut self, other: Refreshed) {
        self.drawn.extend(other.drawn);
        self.placed.extend(other.placed);
        self.unchanged += other.unchanged;
        self.updated += other.updated;
        self.replaced += other.replaced;
        self.gone += other.gone;
        self.without_ground += other.without_ground;
        self.without_new_height += other.without_new_height;
        self.yours += other.yours;
        self.handed_over += other.handed_over;
        self.has_its_own_record |= other.has_its_own_record;
        self.without_contact_details += other.without_contact_details;
        self.incomplete |= other.incomplete;
        self.older_maps += other.older_maps;
        self.pictures_moved_to.extend(other.pictures_moved_to);
        for (removal, count) in other.unrecorded {
            *self.unrecorded.entry(removal).or_default() += count;
        }
        self.beside = self.beside.or(other.beside);
        self.changed_beside_yours.extend(other.changed_beside_yours);
        self.position.include(other.position);
        for (layer, count) in other.uncertain {
            *self.uncertain.entry(layer).or_default() += count;
        }
    }

    fn shift_notice(&self) -> Option<String> {
        let apart = crate::things::update::metres(self.beside?);
        Some(crate::lang::tr_format!(
            "De vergeleken oude en nieuwe vormen liggen ongeveer {apart} uit elkaar. Controleer de omzetting voordat u een oude import weghaalt met GIS_IMPORT_REMOVE.",
            "The old and new shapes compared are about {apart} apart. Check the coordinate conversion before removing an earlier import with GIS_IMPORT_REMOVE."
        ))
    }

    pub(crate) fn tell(&self, message: String) -> String {
        let told = self.tell_what_stood_here(message);
        if self.in_drawing() == 0 { told } else { self.position.follow(told) }
    }

    fn tell_what_stood_here(&self, message: String) -> String {
        use crate::lang::{tr, tr_format};

        let uncertain: usize = self.uncertain.values().sum();
        let counted = [
            (self.replaced, tr("vervangen", "replaced")),
            (self.gone, tr("weggehaald omdat de bron ze niet meer levert", "removed because the source no longer has them")),
            (self.without_ground, tr("weggehaald omdat ze op 0 m stonden en er geen maaiveldhoogte voor bekend is", "removed because they stood at 0 m and no ground height is known for them")),
            (self.without_new_height, tr("blijven staan op hun oude hoogte", "left at their old height")),
            (self.updated, tr("bijgewerkt", "brought up to date")),
            (self.unchanged, tr("ongewijzigd", "unchanged")),
            (self.yours, tr("van u behouden", "of yours kept")),
            (uncertain, tr("onzeker en blijven staan", "uncertain and left in place")),
            (self.handed_over, tr("blijven staan omdat een andere import ze ook levert", "left because another import has them too")),
        ];
        let parts: Vec<String> = counted.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
        if parts.is_empty() {
            return message;
        }
        let mut told = format!("{message} {} {}.", tr("Stond hier al:", "Already here:"), parts.join(", "));
        const NAMED: usize = 3;
        if !self.changed_beside_yours.is_empty() {
            let ids = &self.changed_beside_yours;
            let names = ids.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
            let more = match ids.len().saturating_sub(NAMED) {
                0 => String::new(),
                more => tr_format!(" en nog {more}", " and {more} more"),
            };
            told.push(' ');
            let which = match ids.len() {
                1 => tr("een object", "an object").to_owned(),
                n => tr_format!("{n} objecten", "{n} objects"),
            };
            told.push_str(&tr_format!(
                "U hebt {which} verplaatst of aangepast waarvan de bron nu andere onderdelen geeft: {names}{more}. Die onderdelen zijn niet getekend, want ze komen los van het uwe te staan. Wis wat er staat en haal het opnieuw op als u de nieuwe versie wilt.",
                "You moved or changed {which} for which the source now gives other parts: {names}{more}. Those parts are not drawn, as they would lie apart from yours. Erase what is there and get it again if you want the new version."
            ));
        }
        told.push_str(&told_of_missing_contact_details(self.without_contact_details));
        if self.drawn.is_empty() && !self.has_its_own_record {
            told.push(' ');
            told.push_str(told_of_adding_nothing());
        }
        if uncertain > 0 {
            let mut layers: Vec<(&String, &usize)> = self.uncertain.iter().collect();
            layers.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
            let names = layers.iter().take(NAMED).map(|(layer, _)| layer.as_str()).collect::<Vec<_>>().join(", ");
            told.push(' ');
            told.push_str(&match layers.len().saturating_sub(NAMED) {
                0 => tr_format!("De onzekere staan op {names}.", "The uncertain ones are on {names}."),
                more => tr_format!("De onzekere staan op {names} en nog {more} lagen.", "The uncertain ones are on {names} and {more} more layers."),
            });
            told.push(' ');
            told.push_str(tr("Staat zo'n laag op slot, ontgrendel hem dan voordat u er iets wist.", "If such a layer is locked, unlock it before you erase anything on it."));
        }
        for (removal, unrecorded) in &self.unrecorded {
            told.push(' ');
            told.push_str(&tr_format!(
                "Van {unrecorded} van de onzekere is niet vastgelegd welke import ze tekende: ze komen uit v2026.49.0 of ouder, of u hebt ze gekopieerd of geknipt. Of ze zijn verplaatst, of toen anders zijn getekend, is niet te zien. Ga niet af op hun plaats: vergelijk ze met wat nu is getekend en wis zelf wat weg kan. GIS_IMPORT_REMOVE {removal} haalt alles van deze levering zonder vastgelegde import in één keer weg, ook wat u eraan hebt veranderd; wat nu is getekend blijft staan.",
                "For {unrecorded} of the uncertain ones there is no record of the import that drew them: they come from v2026.49.0 or older, or you copied or cut them. Whether they were moved, or drawn differently then, cannot be seen. Do not rely on their place: compare them with what is drawn now and erase what can go. GIS_IMPORT_REMOVE {removal} takes out everything of this delivery without a recorded import at once, also what you changed on it; what is drawn now stays."
            ));
        }
        if let Some(notice) = self.shift_notice() {
            told.push(' ');
            told.push_str(&notice);
        }
        if !self.pictures_moved_to.is_empty() {
            let layers = self.pictures_moved_to.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
            told.push(' ');
            told.push_str(&tr_format!("Het beeld ligt weer op uw laag {layers}.", "The image is on your layer {layers} again."));
        }
        if self.older_maps > 0 {
            told.push(' ');
            told.push_str(tr(
                "Er ligt nog een oudere kaart onder de nieuwe; haal die zelf weg als u hem niet meer nodig hebt.",
                "An older map still lies under the new one; remove it yourself if you no longer need it.",
            ));
        }
        if self.incomplete {
            told.push(' ');
            told.push_str(tr(
                "De bron gaf niet alles; daarom is niets gewist dat ontbrak.",
                "The source did not give everything, so nothing was erased for being absent.",
            ));
        }
        told
    }
}

struct Judged<'a> {
    imports: Vec<ImportRecord>,
    unrecorded: &'a [Unrecorded],
    earlier: Vec<Earlier>,
    relations: Relations,
    decision: Decision,
    beside: Option<f64>,
    position: Position,
}

fn shifted_from(old: &Earlier, entity: &EntityType, piece: &Piece, per_metre: f64) -> Option<[f64; 2]> {
    const SAME_SHAPE_METRES: f64 = 0.02;
    if old.piece.form != piece.form || old.piece.layer != piece.layer || old.piece.text != piece.text || !old.piece.may_be(piece) {
        return None;
    }
    let (before, now) = (outline(&old.now)?, outline(entity)?);
    let shifts: Vec<[f64; 2]> = before.iter().zip(&now).map(|(p, q)| [(q[0] - p[0]) / per_metre, (q[1] - p[1]) / per_metre]).collect();
    let first = *shifts.first()?;
    (before.len() == now.len() && shifts.iter().all(|s| (s[0] - first[0]).hypot(s[1] - first[1]) <= SAME_SHAPE_METRES)).then_some(first)
}

fn beside_the_new(earlier: &[Earlier], fates: &[Old], entities: &[EntityType], arriving: &[Piece]) -> Option<f64> {
    const SAMPLES: usize = 9;
    const FEWEST: usize = 2;
    const MIN_SHIFT_METRES: f64 = 0.01;
    const ALIKE: f64 = 0.05;
    let per_metre = target().map_or(1.0, |t| t.unit_factor);
    let uncertain: Vec<&Earlier> = earlier.iter().zip(fates).filter(|(_, fate)| **fate == Old::Uncertain).map(|(old, _)| old).collect();
    let nearest = |old: &&Earlier| entities.iter().zip(arriving).filter_map(|(entity, piece)| shifted_from(old, entity, piece, per_metre)).min_by(|a, b| a[0].hypot(a[1]).total_cmp(&b[0].hypot(b[1])));
    let shifts: Vec<[f64; 2]> = uncertain.iter().step_by(uncertain.len().div_ceil(SAMPLES).max(1)).map(nearest).collect::<Option<_>>()?;
    let [first, ..] = shifts.as_slice() else { return None };
    let metres = first[0].hypot(first[1]);
    let together = shifts.iter().all(|s| (s[0] - first[0]).hypot(s[1] - first[1]) <= ALIKE);
    (shifts.len() >= FEWEST && together && metres >= MIN_SHIFT_METRES).then_some(metres)
}

impl<'a> Judged<'a> {
    fn of(source: &str, entities: &[EntityType], delivery: &'a Delivery) -> Result<Self, String> {
        let source = source.trim();
        let imports: Vec<ImportRecord> = ImportRecord::those_readable().map_err(|why| crate::lang::tr_format!(
            "Er is niets getekend, want zo is niet te zien wat hier al staat. {why}",
            "Nothing was drawn, because it cannot be seen what is already here. {why}",
        ))?.into_iter().filter(|import| import.source == source).collect();
        let mut earlier = Earlier::all(&imports)?;
        earlier.retain(|old| !(delivery.apart)(&old.now));
        if let Some(label) = &delivery.only_labelled {
            earlier.retain(|old| value_of(&old.now, &["bron", "source"]).as_ref() == Some(label));
        }
        let arriving = crate::parallel::map(entities, Piece::of);
        claim_older_looks(&mut earlier, &arriving, delivery);
        let relations = relations(&imports, &earlier, &arriving, delivery);
        let of_another_too: HashSet<Handle> = imports.iter().zip(&relations.of_record)
            .filter(|(_, relation)| is_of_another(**relation))
            .flat_map(|(import, _)| import.shared_handles()).collect();
        let decide = |earlier: &mut [Earlier], linked: &HashSet<Handle>| {
            let mut decision = Rule::decide(earlier, &relations, source, entities, &arriving, delivery, linked);
            for (old, fate) in earlier.iter().zip(&mut decision.old) {
                if fate.leaves() && of_another_too.contains(&old.handle()) {
                    *fate = Old::HandedOver;
                }
            }
            decision
        };
        let mut decision = decide(&mut earlier, &HashSet::new());
        let leaving: Vec<_> = earlier.iter().zip(&decision.old).map(|(old, fate)| (&old.now, fate))
            .chain(delivery.unrecorded.iter().zip(&decision.unrecorded).map(|(old, fate)| (&old.now, fate)))
            .filter(|(_, fate)| fate.leaves()).map(|(now, _)| ((now.common().handle, (0, 0)), Links::of(now))).collect();
        let linked = linked_elements(&leaving)?;
        if !linked.is_empty() {
            earlier.iter_mut().filter(|old| linked.contains(&old.handle())).for_each(|old| old.mine = true);
            decision = decide(&mut earlier, &linked);
        }
        let beside = beside_the_new(&earlier, &decision.old, entities, &arriving);
        Ok(Self { imports, unrecorded: &delivery.unrecorded, earlier, relations, decision, beside, position: delivery.position.clone() })
    }

    fn standing(&self) -> impl Iterator<Item = (&EntityType, &Old)> {
        self.earlier.iter().map(|old| &old.now).zip(&self.decision.old)
            .chain(self.unrecorded.iter().map(|old| &old.now).zip(&self.decision.unrecorded))
    }

    fn counted(&self) -> (Refreshed, Vec<(&EntityType, usize)>) {
        let mut refreshed = Refreshed { incomplete: self.decision.kept_for_incomplete, beside: self.beside, changed_beside_yours: self.decision.changed_beside_yours.clone(), position: self.position.clone(), ..Refreshed::default() };
        let mut updates = Vec::new();
        for (old, fate) in self.standing() {
            match fate {
                Old::Left => refreshed.unchanged += 1,
                Old::Updated(new) => updates.push((old, *new)),
                Old::Yours => refreshed.yours += 1,
                Old::Replaced => refreshed.replaced += 1,
                Old::Gone => refreshed.gone += 1,
                Old::WithoutGround => refreshed.without_ground += 1,
                Old::WithoutNewHeight => refreshed.without_new_height += 1,
                Old::Uncertain => {
                    *refreshed.uncertain.entry(old.common().layer.clone()).or_default() += 1;
                    refreshed.older_maps += usize::from(matches!(old, EntityType::RasterImage(_)));
                }
                Old::HandedOver => refreshed.handed_over += 1,
                Old::Open | Old::Aside => {}
            }
        }
        for (old, _) in self.unrecorded.iter().zip(&self.decision.unrecorded).filter(|(_, fate)| **fate == Old::Uncertain) {
            *refreshed.unrecorded.entry(ImportRecord::id_without_record(&old.now)).or_default() += 1;
        }
        (refreshed, updates)
    }

    fn reaches_beyond(&self, area: Option<Rect>) -> Vec<bool> {
        let Some(area) = area else { return vec![false; self.imports.len()] };
        let beyond: HashSet<Handle> = self.earlier.iter().zip(&self.decision.old)
            .filter(|(old, fate)| **fate == Old::Aside && !old.mine && old.piece.text.is_none() && reach(&old.now, area) == Reach::Outside)
            .map(|(old, _)| old.handle()).collect();
        self.imports.iter().map(|import| import.handles().into_iter().chain(import.shared_handles()).any(|handle| beyond.contains(&handle))).collect()
    }

    fn shares(&self, entities: &[EntityType], delivery: &Delivery) -> Shares {
        let asked = (!delivery.asked.is_empty()).then(|| delivery.asked.join(ASKED_SEPARATOR));
        let recorded: HashMap<Handle, usize> = self.earlier.iter().enumerate().map(|(at, old)| (old.handle(), at)).collect();
        let mut standing: BTreeMap<Handle, (bool, Vec<String>)> = BTreeMap::new();
        for ((entity, new), stands) in entities.iter().zip(&self.decision.new).zip(&self.decision.stands) {
            let Some((handle, at)) = stands.filter(|_| *new == New::Stands).and_then(|handle| Some((handle, *recorded.get(&handle)?))) else { continue };
            standing.entry(handle).or_insert_with(|| {
                let own = self.decision.of_this_delivery[at];
                (own, if own { Vec::new() } else { values_of_its_own(&self.earlier[at].now, entity) })
            });
        }
        let no_longer = |import: &ImportRecord| -> HashSet<Handle> {
            import.shared.iter().flat_map(SharedElements::elements).filter(|(handle, before, _)| {
                let Some(&at) = recorded.get(handle).filter(|_| delivery.complete && !standing.contains_key(handle)) else { return false };
                let now = &self.earlier[at].now;
                let before: Vec<String> = before.iter().flat_map(|asked| asked.split(ASKED_SEPARATOR)).map(str::to_owned).collect();
                asked_again(now, &before, &delivery.asked) == Some(true) && delivery.area.is_none_or(|area| reach(now, area) == Reach::Inside)
            }).map(|(handle, ..)| handle).collect()
        };
        let the_object_goes = delivery.one_object_around.is_some() && entities.is_empty();
        let given_up = self.imports.iter().zip(&self.relations.of_record).map(|(import, relation)| match relation {
            Relation::Same if the_object_goes => import.shared_handles().collect(),
            Relation::Same => no_longer(import),
            _ => HashSet::new(),
        }).collect();
        let (own, of_another): (Vec<_>, Vec<_>) = standing.into_iter().partition(|(_, (own, _))| *own);
        let noted = |elements: Vec<(Handle, (bool, Vec<String>))>| elements.into_iter().map(|(handle, (_, own_values))| (handle, asked.clone(), own_values)).collect();
        Shares { own: noted(own), of_another: noted(of_another), given_up }
    }
}

struct Shares {
    own: Vec<(Handle, Option<String>, Vec<String>)>,
    of_another: Vec<(Handle, Option<String>, Vec<String>)>,
    given_up: Vec<HashSet<Handle>>,
}

fn is_of_another(relation: Relation) -> bool {
    matches!(relation, Relation::Other | Relation::Unknown)
}

pub(crate) fn refresh_import(label: &str, group: &str, entities: Vec<EntityType>, delivery: &Delivery) -> Result<Refreshed, String> {
    if entities.is_empty() && delivery.left_out.is_empty() {
        return Ok(Judged::of(group, &entities, delivery)?.counted().0);
    }
    let covers = entities.iter().any(beneath::is_opaque);
    with_import_layers(label, Some(group), |layers| {
        let refreshed = layers.refresh_entities(entities, delivery, None)?;
        if let Some(drawn) = (covers && !refreshed.drawn.is_empty()).then(view_once_free).flatten() {
            beneath::lay_fills_beneath(&refreshed.drawn.iter().copied().collect(), &drawn);
        }
        Ok(refreshed)
    })
}

pub(crate) fn refresh_own(label: &str, group: &str, entities: Vec<EntityType>, delivery: &Delivery) -> Result<Refreshed, String> {
    with_layer_writes(label, false, Locks::Open, Some(group), |layers| layers.refresh_entities(entities, delivery, Some(label)))
}

pub(crate) fn refresh_map(label: &str, group: &str, entities: Vec<EntityType>, delivery: &Delivery) -> Result<Refreshed, String> {
    with_import_layers(label, Some(group), |layers| {
        let refreshed = layers.refresh_map_entities(entities, delivery)?;
        let every_picture: HashSet<Handle> = query(serde_json::json!({"type": "RASTERIMAGE"}))?.iter().map(|picture| picture.common().handle).collect();
        let pictures: Vec<Handle> = refreshed.drawn.iter().copied().filter(|drawn| every_picture.contains(drawn)).collect();
        image_to_back(&pictures);
        Ok(refreshed)
    })
}

impl ImportLayers {
    pub(crate) fn asks(&mut self, asked: &[String]) {
        self.origin.asked = (!asked.is_empty()).then(|| asked.join(ASKED_SEPARATOR));
    }

    pub(crate) fn refresh_map_entities(&mut self, entities: Vec<EntityType>, delivery: &Delivery) -> Result<Refreshed, String> {
        let area = if matches!(delivery.service, Service::File) { None } else { entities.iter().filter_map(extent).reduce(union) };
        register_pictures(&entities)?;
        self.refresh_entities(entities, &Delivery { area, ..delivery.clone() }, None)
    }

    fn move_to(&mut self, own_layers: &HashMap<Handle, String>) -> Result<(), String> {
        self.unlock(own_layers.values().cloned())?;
        let pictures = entities(&own_layers.keys().copied().collect::<Vec<_>>())?.into_iter().flatten().map(|mut picture| {
            let common = picture.common_mut();
            common.layer.clone_from(&own_layers[&common.handle]);
            picture
        });
        update_entities(&self.label, pictures.collect()).map(drop)
    }

    fn refresh_entities(&mut self, mut entities: Vec<EntityType>, delivery: &Delivery, rollback_label: Option<&str>) -> Result<Refreshed, String> {
        let source = self.group.as_deref().unwrap_or_default().trim().to_owned();
        let judged = Judged::of(&source, &entities, delivery)?;
        let (mut refreshed, updates) = judged.counted();
        if let Some(notice) = refreshed.shift_notice() {
            push_info(&notice);
        }
        let updates: Vec<EntityType> = updates.into_iter().filter_map(|(old, new)| brought_up_to_date(old, &entities[new])).collect();
        let originals: Vec<(Handle, String)> = judged.standing().filter(|(_, fate)| fate.leaves())
            .map(|(old, _)| (old.common().handle, old.common().layer.clone())).collect();
        let now: HashMap<Handle, &EntityType> = judged.standing().map(|(now, _)| (now.common().handle, now)).collect();
        for (entity, stands) in entities.iter_mut().zip(&judged.decision.stands) {
            if let Some(now) = stands.and_then(|handle| now.get(&handle)) {
                crate::civiel::heights::keep_declared(now, entity);
            }
        }
        let mut own_layers = Vec::new();
        for ((entity, _), stands) in entities.iter_mut().zip(&judged.decision.new).zip(&judged.decision.stands).filter(|((_, new), _)| **new != New::Stands) {
            let mut own_layer = None;
            if let EntityType::RasterImage(picture) = entity {
                let former = stands.and_then(|handle| judged.earlier.iter().find(|old| old.handle() == handle));
                own_layer = former.filter(|old| old.is_a_picture_where_it_was_placed() && old.relayered()).map(|old| old.now.common().layer.clone());
                if let Some(EntityType::RasterImage(former)) = former.map(|old| &old.now) {
                    as_bright_as(former, picture);
                }
            }
            own_layers.push(own_layer);
        }
        let standing: Vec<Option<&EntityType>> = judged.decision.new.iter().zip(&judged.decision.stands).map(|(new, stands)| now.get(&(*stands).filter(|_| *new == New::Stands)?).copied()).collect();
        crate::identity::join_standing(&mut entities, &standing, now.values().copied());
        let shared: HashSet<Handle> = judged.imports.iter().flat_map(ImportRecord::shared_handles).collect();
        let renewed: Vec<NewValues> = updates.iter().filter(|after| shared.contains(&after.common().handle))
            .map(|after| NewValues { before: now[&after.common().handle].clone(), after: after.clone() }).collect();
        let Shares { own, of_another, given_up } = judged.shares(&entities, delivery);
        let reaches_beyond = judged.reaches_beyond(delivery.area);
        let handed: HashSet<Handle> = judged.standing().filter(|(_, fate)| **fate == Old::HandedOver).map(|(old, _)| old.common().handle).collect();
        let Judged { mut imports, relations, decision, .. } = judged;
        self.asks(&delivery.asked);
        self.origin.service.clone_from(&relations.service);
        let new: Vec<EntityType> = entities.into_iter().zip(&decision.new).filter(|(_, new)| **new != New::Stands).map(|(entity, _)| entity).collect();
        if !new.is_empty() || !originals.is_empty() {
            refreshed.drawn = self.replace_originals(&originals, |layers| layers.write_entities_inner(new, rollback_label))?;
        }
        let own_layers: HashMap<Handle, String> = refreshed.drawn.iter().copied().zip(own_layers).filter_map(|(drawn, layer)| Some((drawn, layer?))).collect();
        if !own_layers.is_empty() {
            self.move_to(&own_layers)?;
            refreshed.pictures_moved_to = own_layers.into_values().collect();
        }
        let mut drawn = refreshed.drawn.iter().copied();
        refreshed.placed = decision.new.iter().zip(&decision.stands).filter_map(|(new, stands)| if *new == New::Stands { *stands } else { drawn.next() }).collect();
        crate::read_back::stands(&refreshed.placed);
        refreshed.updated = updates.len();
        let looks: HashMap<Handle, String> = updates.iter().map(|entity| (entity.common().handle, Look::of(entity).written())).collect();
        if !updates.is_empty() {
            self.unlock(updates.iter().map(|entity| entity.common().layer.clone()))?;
            let label = self.label.clone();
            entity_batches(updates, |chunk| update_entities(&label, chunk).map(|_| ()))?;
        }
        let gone: HashSet<Handle> = originals.into_iter().map(|(handle, _)| handle).collect();
        let before = imports.clone();
        keep_their_own_values(imports.iter_mut().zip(&relations.of_record).filter(|(_, relation)| is_of_another(**relation)).map(|(import, _)| import), &renewed);
        let handed = hand_over(&mut imports, &handed, |at| is_of_another(relations.of_record[at]));
        refreshed.without_contact_details = handed.without_contact_details();
        let label = self.label.clone();
        give_their_new_values(self, &label, &handed, &mut imports)?;
        for (import, given_up) in imports.iter_mut().zip(&given_up) {
            import.drawn_as(&looks, &gone);
            if !given_up.is_empty() {
                import.no_longer_share(given_up);
            }
        }
        let of_this_source: Vec<usize> = (0..imports.len()).filter(|&at| relations.of_record[at] == Relation::Same).collect();
        let has: Vec<HashSet<Handle>> = imports.iter().map(|import| import.handles().into_iter().chain(import.shared_handles()).collect()).collect();
        let has_all = |at: usize| own.iter().chain(&of_another).all(|(handle, ..)| has[at].contains(handle));
        let may_be_this_delivery = |at: usize| !reaches_beyond[at] && (!imports[at].notes_what_it_shares || own.iter().all(|(handle, ..)| has[at].contains(handle)));
        let latest_of_this_delivery = of_this_source.iter().copied().filter(|&at| may_be_this_delivery(at)).max_by_key(|&at| (has_all(at), imports[at].at));
        match latest_of_this_delivery.filter(|_| refreshed.drawn.is_empty()) {
            Some(at) => {
                let drawn_by_it: HashSet<Handle> = imports[at].handles().into_iter().collect();
                let delivered: Vec<_> = own.into_iter().filter(|(handle, ..)| !drawn_by_it.contains(handle)).chain(of_another).collect();
                if !imports[at].shares_all(&delivered) {
                    imports[at].share(delivered);
                }
            }
            None if refreshed.drawn.is_empty() && of_another.is_empty() && (own.is_empty() || of_this_source.is_empty()) => {}
            None => {
                refreshed.has_its_own_record = true;
                step_imports(|step| step.shares(&source, &self.origin, &self.label, own.into_iter().chain(of_another).collect()));
            }
        }
        store_all(imports.iter().zip(&before).filter(|(now, before)| now != before).map(|(now, _)| now));
        self.origin = Origin::default();
        Ok(refreshed)
    }
}
