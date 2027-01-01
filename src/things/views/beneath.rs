use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use ocs_plugin_api::host::codec::entities::{ExtendedEntityData, ImageDisplayFlags, Insert, RasterImage};
use ocs_plugin_api::host::codec::objects::ObjectType;
use ocs_plugin_api::host::codec::types::{Matrix3, Vector2, Vector3};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use ocs_plugin_api::host::DrawOrderPlacement;

use super::View;
use crate::basisdata::is_imported_symbol;
use crate::lang::{tr, tr_format};
use crate::{bridge, identity};

type Rect = [f64; 4];

const EVERYWHERE: Rect = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];

pub fn is_a_fill(e: &EntityType) -> bool {
    is_opaque(e) && identity::view_of(e).is_some_and(|(_, tag)| tag == View::Hatch.code())
}

pub fn is_opaque(e: &EntityType) -> bool {
    matches!(e, EntityType::Hatch(hatch) if hatch.is_solid)
}

fn is_imported(e: &EntityType) -> bool {
    crate::object_data::fields(e).next().is_some() || identity::stored_id(e).is_some()
}

fn is_ground(e: &EntityType) -> bool {
    match e {
        EntityType::RasterImage(_) | EntityType::Mesh(_) | EntityType::PolyfaceMesh(_) => true,
        EntityType::Extended(extended) => matches!(extended.data, ExtendedEntityData::PointCloudEx(_)),
        _ => is_a_fill(e) || is_opaque(e) && is_imported(e),
    }
}

fn covered(e: &EntityType) -> Option<Rect> {
    match e {
        EntityType::Viewport(_) => return None,
        EntityType::Ray(_) | EntityType::XLine(_) => return Some(EVERYWHERE),
        _ => {}
    }
    let bounds = e.as_entity().bounding_box();
    let rect = [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y];
    rect.iter().all(|v| v.is_finite()).then_some(rect)
}

fn around(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn within(a: Rect, b: Rect) -> Rect {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn shared(a: Rect, b: Rect) -> f64 {
    let [x0, y0, x1, y1] = within(a, b);
    (x1 - x0).max(0.0) * (y1 - y0).max(0.0)
}

fn touch(a: Rect, b: Rect) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

#[derive(Default)]
struct Contents {
    covers: Option<Rect>,
    ground: Vec<Rect>,
}

struct Blocks<'a> {
    drawing: Option<&'a CadDocument>,
    known: HashMap<String, Rc<Contents>>,
}

impl<'a> Blocks<'a> {
    fn of(drawing: Option<&'a CadDocument>) -> Self {
        Blocks { drawing, known: HashMap::new() }
    }

    fn parts(&self, name: &str) -> Option<Vec<&'a EntityType>> {
        let drawing = self.drawing?;
        let record = drawing.block_records.get(name)?;
        let is_drawn = |e: &&EntityType| !matches!(e, EntityType::Block(_) | EntityType::BlockEnd(_) | EntityType::AttributeDefinition(_));
        let parts: Vec<_> = record.entity_handles.iter().filter_map(|handle| drawing.get_entity(*handle)).filter(is_drawn).collect();
        (!self.is_a_reference(name) || !parts.is_empty()).then_some(parts)
    }

    fn base(&self, name: &str) -> Vector3 {
        let Some((drawing, record)) = self.drawing.and_then(|drawing| Some((drawing, drawing.block_records.get(name)?))) else { return Vector3::ZERO };
        match drawing.get_entity(record.block_entity_handle) {
            Some(EntityType::Block(block)) => block.base_point,
            _ => record.base_point,
        }
    }

    fn is_a_reference(&self, name: &str) -> bool {
        self.drawing.and_then(|drawing| drawing.block_records.get(name)).is_some_and(|record| record.flags.is_xref || record.flags.is_xref_overlay)
    }

    fn contents(&mut self, name: &str) -> Rc<Contents> {
        if let Some(known) = self.known.get(name) {
            return known.clone();
        }
        self.known.insert(name.to_owned(), Rc::default());
        let contents = Rc::new(match self.parts(name) {
            Some(parts) => Contents {
                covers: parts.iter().filter_map(|part| self.covered(part)).reduce(around),
                ground: parts.iter().flat_map(|part| self.ground(part)).collect(),
            },
            None => Contents { covers: Some(EVERYWHERE), ground: Vec::new() },
        });
        self.known.insert(name.to_owned(), contents.clone());
        contents
    }

    fn covered(&mut self, e: &EntityType) -> Option<Rect> {
        match e {
            EntityType::Insert(insert) if self.drawing.is_some() || !is_imported_symbol(&insert.block_name) => match self.contents(&insert.block_name).covers {
                Some(drawn) => Some(placed(insert, drawn, self.base(&insert.block_name))),
                None => covered(e),
            },
            _ => covered(e),
        }
    }

    fn ground(&mut self, e: &EntityType) -> Vec<Rect> {
        let is_on = |layer: &str| self.drawing.is_some_and(|drawing| drawing.layers.get(layer).is_none_or(|layer| layer.is_visible()));
        if e.common().invisible || !is_on(&e.common().layer) {
            return Vec::new();
        }
        match e {
            EntityType::Insert(insert) => self.contents(&insert.block_name).ground.iter().map(|drawn| placed(insert, *drawn, self.base(&insert.block_name))).collect(),
            EntityType::RasterImage(photo) if !photo.flags.contains(ImageDisplayFlags::SHOW_IMAGE) => Vec::new(),
            EntityType::RasterImage(_) => covered(e).into_iter().collect(),
            _ if is_opaque(e) => covered(e).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn named(&self, e: &EntityType) -> Option<Covering> {
        let name = match e {
            EntityType::Insert(insert) if self.is_a_reference(&insert.block_name) => Some(tr_format!("de gekoppelde tekening \"{}\"", "the attached drawing \"{}\"", insert.block_name)),
            EntityType::Insert(insert) => Some(tr_format!("het blok \"{}\"", "the block \"{}\"", insert.block_name)),
            EntityType::RasterImage(photo) => Some(tr_format!("de foto \"{}\"", "the photo \"{}\"", photo.file_path.rsplit(['/', '\\']).next().unwrap_or_default())),
            _ => None,
        }?;
        Some(Covering { name, is_a_photo: matches!(e, EntityType::RasterImage(_)) })
    }

    fn is_ground(&self, e: &EntityType) -> bool {
        match e {
            EntityType::Insert(insert) => self.parts(&insert.block_name).is_some_and(|parts| !parts.is_empty() && parts.into_iter().all(is_ground)),
            _ => is_ground(e),
        }
    }
}

fn placed(insert: &Insert, [x0, y0, x1, y1]: Rect, base: Vector3) -> Rect {
    let to_the_drawing = Matrix3::arbitrary_axis(insert.normal);
    let (sin, cos) = insert.rotation.sin_cos();
    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| [(x - base.x) * insert.x_scale(), (y - base.y) * insert.y_scale()]);
    let drawn = insert.array_points().into_iter().flat_map(|at| corners.map(|[x, y]| to_the_drawing * (at + Vector3::new(x * cos - y * sin, x * sin + y * cos, 0.0))));
    let covers = drawn.map(|p| [p.x, p.y, p.x, p.y]).reduce(around).unwrap_or(EVERYWHERE);
    if [x0, y0, x1, y1].iter().chain(&covers).all(|v| v.is_finite()) { covers } else { EVERYWHERE }
}

fn hides_what_lies_beneath(photo: &RasterImage, drawing: &CadDocument) -> bool {
    let stands_upright = photo.u_vector.y.abs() < 1e-9 * photo.u_vector.x.abs() && photo.v_vector.x.abs() < 1e-9 * photo.v_vector.y.abs();
    let is_whole = !photo.clipping_enabled || {
        let corners = &photo.clip_boundary.vertices;
        let reaches = |of: fn(&Vector2) -> f64, size: f64| corners.iter().any(|p| of(p) <= 0.0) && corners.iter().any(|p| of(p) >= size - 1.0);
        corners.len() == 2 && reaches(|p| p.x, photo.size.x) && reaches(|p| p.y, photo.size.y)
    };
    let is_shown = photo.flags.contains(ImageDisplayFlags::SHOW_IMAGE) && !photo.flags.contains(ImageDisplayFlags::TRANSPARENCY_ON) && !photo.common.invisible;
    stands_upright && is_whole && is_shown && drawing.layers.get(&photo.common.layer).is_some_and(|layer| layer.is_visible())
}

struct Order(HashMap<Handle, Handle>);

impl Order {
    fn of(drawing: &CadDocument, space: Handle) -> Order {
        let tables = drawing.objects.values().filter_map(|object| if let ObjectType::SortEntitiesTable(table) = object { Some(table) } else { None });
        Order(tables.filter(|table| table.block_owner_handle == space).flat_map(|table| table.entries().map(|entry| (entry.entity_handle, entry.sort_handle))).collect())
    }

    fn place(&self, e: &EntityType) -> (u64, u64) {
        let handle = e.common().handle;
        (self.0.get(&handle).unwrap_or(&handle).value(), handle.value())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Covering {
    name: String,
    is_a_photo: bool,
}

fn told_to_lie_over(all: &BTreeSet<Covering>) -> String {
    const NAMED: usize = 3;
    let more = if all.len() > NAMED { format!(" (+{})", all.len() - NAMED) } else { String::new() };
    let names = all.iter().take(NAMED).map(|one| one.name.as_str()).collect::<Vec<_>>().join(", ") + &more;
    let click = match all.first() {
        Some(_) if all.len() > 1 => tr("doe dit voor elk: klik op een lijn of tekst daarin, of op de rand van een foto,", "do this for each: click a line or text in it, or the edge of a photo,"),
        Some(Covering { is_a_photo: true, .. }) => tr("klik op de rand van de foto,", "click the edge of the photo,"),
        _ => tr("klik op een lijn of tekst daarin,", "click a line or text in it,"),
    };
    let separator = if all.len() > 1 { "," } else { ":" };
    tr_format!("De nieuwe vlakken liggen geheel of voor een deel onder {names}. Zo zie je ze wel{separator} {click} typ DRAWORDER en druk twee keer op Enter.", "The new fills lie wholly or partly beneath {names}. To see them, {click} type DRAWORDER and press Enter twice.")
}

fn told_not_to_be_checked() -> String {
    tr("Niet nagekeken in deze grote tekening: of de nieuwe vlakken onder een gekoppelde tekening of een foto liggen.", "Not checked in this large drawing: whether the new fills lie beneath an attached drawing or a photo.").to_owned()
}

struct Beneath {
    fills: Vec<Handle>,
    work: Vec<Handle>,
    told: Option<String>,
}

fn covers_a_part(ground: &[Rect], fills: &[Rect]) -> bool {
    const TO_NOTICE: f64 = 0.01;
    let filled: f64 = fills.iter().map(|fill| shared(*fill, *fill)).sum();
    let hidden: f64 = ground.iter().flat_map(|there| fills.iter().map(|fill| shared(*there, *fill))).sum();
    hidden > TO_NOTICE * filled
}

fn beneath_the_work(new: &HashSet<Handle>, drawn: &CadDocument) -> Option<Beneath> {
    let fills: Vec<&EntityType> = drawn.entities().filter(|e| new.contains(&e.common().handle) && (is_a_fill(e) || is_opaque(e))).collect();
    let space = fills.first()?.common().owner_handle;
    let filled: Vec<Rect> = fills.iter().filter_map(|e| covered(e)).collect();
    let area = filled.iter().copied().reduce(around)?;
    let others: Vec<&EntityType> = drawn.entities().filter(|e| !new.contains(&e.common().handle) && e.common().owner_handle == space).collect();
    let needs_the_whole_drawing = |e: &&EntityType| matches!(e, EntityType::RasterImage(_)) || matches!(e, EntityType::Insert(insert) if !is_imported_symbol(&insert.block_name));
    let whole = if others.iter().any(needs_the_whole_drawing) { bridge::small_drawing() } else { None };
    let mut blocks = Blocks::of(whole.as_ref());
    let standing: Vec<(&EntityType, Rect)> = others.into_iter().filter_map(|e| Some((e, blocks.covered(e)?))).filter(|(_, there)| touch(*there, area)).collect();
    let order = whole.as_ref().map(|drawing| Order::of(drawing, space));
    let photos: Vec<((u64, u64), Rect)> = whole.iter().zip(&order).flat_map(|(drawing, order)| {
        standing.iter().filter(|(e, _)| matches!(e, EntityType::RasterImage(photo) if hides_what_lies_beneath(photo, drawing))).map(|(e, there)| (order.place(e), *there))
    }).collect();
    let is_hidden = |e: &EntityType, there: Rect| {
        let seen = within(there, area);
        order.as_ref().is_some_and(|order| photos.iter().any(|(place, photo)| order.place(e) < *place && within(seen, *photo) == seen))
    };
    let work: Vec<&EntityType> = standing.iter().filter(|(e, there)| !blocks.is_ground(e) && !is_hidden(e, *there)).map(|(e, _)| *e).collect();
    if work.is_empty() {
        return None;
    }
    let told = match &order {
        Some(order) => {
            let lowest = work.iter().map(|e| order.place(e)).min();
            let covering: Vec<&EntityType> = standing.iter().map(|(e, _)| *e).filter(|e| Some(order.place(e)) >= lowest && covers_a_part(&blocks.ground(e), &filled)).collect();
            let covering: BTreeSet<Covering> = covering.into_iter().filter_map(|e| blocks.named(e)).collect();
            (!covering.is_empty()).then(|| told_to_lie_over(&covering))
        }
        None => standing.iter().any(|(e, _)| needs_the_whole_drawing(e)).then(told_not_to_be_checked),
    };
    let handles = |all: &[&EntityType]| all.iter().map(|e| e.common().handle).collect();
    Some(Beneath { fills: handles(&fills), work: handles(&work), told })
}

fn lay(new: &HashSet<Handle>, drawn: &CadDocument) -> Option<String> {
    let Beneath { fills, work, told } = beneath_the_work(new, drawn)?;
    if let Err(why) = bridge::set_draw_order(fills, DrawOrderPlacement::Under(work)) {
        bridge::push_info(&tr_format!("Getekend, maar de vlakken liggen nog boven je eigen werk: {why}. Kies je eigen werk en typ DRAWORDER, Front.", "Drawn, but the fills still lie above your own work: {why}. Select your own work and type DRAWORDER, Front."));
        crate::civiel::api::note("tekenvolgorde_overgeslagen", why);
        return None;
    }
    told
}

pub fn lay_fills_beneath(new: &HashSet<Handle>, drawn: &CadDocument) {
    if let Some(told) = lay(new, drawn) {
        bridge::push_info(&told);
        crate::civiel::api::note("vlakken_liggen_onder", told);
    }
}

pub fn lay_written_fills_beneath<'a>(written: impl Iterator<Item = (&'a EntityType, Handle)>) {
    let fills: HashSet<Handle> = written.filter(|(e, _)| is_a_fill(e)).map(|(_, handle)| handle).collect();
    if fills.is_empty() {
        return;
    }
    if let Some(drawn) = bridge::view_once_free() {
        lay(&fills, &drawn);
    }
}
