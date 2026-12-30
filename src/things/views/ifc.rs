use std::collections::BTreeMap;

use ocs_plugin_api::host::codec::{EntityType, Handle};
use uuid::Uuid;

use crate::datum::Datum;
use crate::identity::Identities;
use crate::lang::tr;
use crate::things::body::{Model, Models};
use crate::things::ground::{self, Foot, Ground, Lacking, Level, Piece, Under};
use crate::things::kinds::{Base, Footprint, Kind, Kinds, Quantity, Section, Shape, ValueType};
use crate::things::originals;
use crate::things::place::status_of;
use crate::things::record::{self, Cell, Layer, Read, Reason, Record, Status, Value};
use crate::things::shape::Ring;
use super::quantity::Rule;
use crate::things::copies;
use crate::things::store::{self, Store};

pub struct Thing<'a> {
    pub id: Uuid,
    pub record: Record,
    pub shapes: Vec<&'a EntityType>,
    pub model: Option<Model>,
}

pub fn gather<'a>(entities: impl Iterator<Item = &'a EntityType>, models: &Models, ids: &Identities) -> (Vec<Thing<'a>>, usize) {
    let mut by_id: BTreeMap<Uuid, (Option<Record>, Vec<(u32, &'a EntityType)>)> = BTreeMap::new();
    for e in entities {
        if !record::carried_by(e) {
            continue;
        }
        let id = ids.get(e.common().handle);
        let entry = by_id.entry(id.object).or_default();
        if entry.0.is_none() {
            if let Some(Read::Thing(r)) = record::of(e) {
                entry.0 = Some(r);
            }
        }
        entry.1.push((id.part, e));
    }
    let mut unread = 0;
    let mut things = Vec::new();
    for (id, (record, mut shapes)) in by_id {
        let Some(record) = record else {
            unread += 1;
            continue;
        };
        shapes.sort_by_key(|(part, e)| (*part, e.common().handle.value()));
        let stored = shapes.first().and_then(|(_, e)| crate::identity::stored_id(e)).unwrap_or(id);
        let outline: Vec<_> = shapes.iter().map(|(part, e)| (*part, crate::identity::ring_of(e), *e)).collect();
        let model = models.standing_on(&id, &stored, super::plan::placed_of(&outline).as_ref());
        things.push(Thing { id, record, shapes: shapes.into_iter().map(|(_, e)| e).collect(), model });
    }
    (things, unread)
}

pub fn is_thing(e: &EntityType) -> bool {
    record::carried_by(e) || crate::identity::view_of(e).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Measure {
    Length(f64),
    Area(f64),
    Volume(f64),
    Angle(f64),
    Number(f64),
    Text(String),
    Label(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Property {
    pub name: String,
    pub value: Option<Measure>,
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Solid {
    Extrusion { outer: Vec<[f64; 2]>, holes: Vec<Vec<[f64; 2]>>, bottom: f64, depth: f64 },
    Disk { path: Vec<[f64; 3]>, radius: f64 },
    Swept { points: Vec<[f64; 3]>, triangles: Vec<[usize; 3]> },
    Cylinder { at: [f64; 3], height: f64, radius: f64 },
    Crown { at: [f64; 3], shape: super::Crown },
    Surface { points: Vec<[f64; 3]>, triangles: Vec<[usize; 3]> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    Point([f64; 2]),
    Circle { at: [f64; 2], radius: f64 },
    Shapes,
}

pub struct Element {
    pub id: Uuid,
    pub kind: String,
    pub class: String,
    pub predefined: Option<String>,
    pub object_type: String,
    pub name: String,
    pub handles: Vec<Handle>,
    pub plan: Plan,
    pub body: Result<Vec<Solid>, String>,
    pub standing: Option<Vec<Solid>>,
    pub foot: Option<Foot>,
    pub symbol: Option<SymbolLevel>,
    pub pset: String,
    pub values: Vec<Property>,
    pub source: Vec<Property>,
    pub quantities: Vec<Property>,
    pub in_datum: bool,
}

impl Element {
    pub fn unsized_stem(&self) -> Option<[[f64; 3]; 2]> {
        let [Solid::Crown { at: [x, y, z], shape }] = self.body.as_deref().ok()? else { return None };
        Some([[*x, *y, self.foot?.level()], [*x, *y, z - shape.half_height]])
    }
}

pub struct Context<'a> {
    pub kinds: &'a Kinds,
    pub to_map: &'a dyn Fn(f64, f64) -> [f64; 2],
    pub datum: Option<Datum>,
    pub language: &'a str,
    pub unit_factor: f64,
    pub deliveries: &'a BTreeMap<Uuid, Delivery>,
    pub ground: Option<&'a Ground>,
    pub said: &'a BTreeMap<Uuid, BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default)]
pub struct Delivery {
    pub form: String,
    pub time: String,
    pub licence: String,
    pub attribution: String,
    pub terms: String,
    pub quality: Vec<String>,
}

pub fn kinds_in(store: &dyn Store) -> Result<Kinds, String> {
    copies::kinds_of(store.records(copies::KIND_PATH)?)
}

pub fn deliveries_in(store: &dyn Store, kinds: &Kinds) -> Result<BTreeMap<Uuid, Delivery>, String> {
    let forms = copies::forms_of(store.records(copies::FORM_PATH)?, kinds);
    let mut out = BTreeMap::new();
    for id in store::deliveries(store)? {
        let path = originals::path(&id);
        let parts: Vec<&str> = path.iter().map(String::as_str).collect();
        let Some(header) = store.read(&parts, &["HEADER"])?.into_iter().next().and_then(|(_, e)| originals::read_header(&e)) else { continue };
        let terms = forms.iter().find(|f| f.key() == header.form).and_then(|f| f.terms.as_ref()).map(|t| t.said()).unwrap_or_default();
        let attribution = header.credit();
        out.insert(id, Delivery { form: header.form, time: header.time, licence: header.licence, attribution, terms, quality: header.quality });
    }
    Ok(out)
}

pub fn pset_name(kind: &Kind) -> String {
    kind.ifc.as_ref().and_then(|i| i.pset.clone()).unwrap_or_else(|| {
        let pascal: String = kind.kind.split(['_', '-']).filter(|w| !w.is_empty()).map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        }).collect();
        format!("OpenInfra_{pascal}")
    })
}

pub fn datum(things: &[Thing], kinds: &Kinds, project: Option<Datum>, ground: Option<&Ground>) -> Option<Datum> {
    let ground = ground.and_then(|g| g.datum);
    let mut count: BTreeMap<Datum, usize> = BTreeMap::new();
    for t in things {
        let Some(kind) = kinds.get(&t.record.kind) else { continue };
        for name in kind.properties.keys() {
            if let Value::Elevation(e) = t.record.value(kind, name) {
                if let Some(d) = e.datum() {
                    *count.entry(d).or_default() += 1;
                }
            }
        }
    }
    let used = project.filter(|p| count.contains_key(p) || ground == Some(*p));
    used.or_else(|| count.into_iter().max_by_key(|(d, n)| (*n, std::cmp::Reverse(*d))).map(|(d, _)| d)).or(ground).or(project)
}

fn reason_word(reason: Reason) -> String {
    serde_json::to_value(reason).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

pub(crate) fn status_word(s: Status) -> String {
    serde_json::to_value(s).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

pub(crate) fn table_text(rows: &[Vec<Cell>]) -> String {
    rows.iter()
        .map(|row| row.iter().map(|c| match c {
            Cell::Number(n) => format!("{n}"),
            Cell::Text(t) => t.clone(),
        }).collect::<Vec<_>>().join(", "))
        .collect::<Vec<_>>()
        .join("; ")
}

fn origin_note(kind: &Kind, r: &Record, name: &str) -> String {
    match r.number_replaced_in(kind, name).or_else(|| r.layer_of(name)) {
        Some(Layer::Supplied) if r.measured(name).is_some() => match r.measured(name).flatten() {
            Some(metres) => format!("the supplier's value, what it means was measured, not stated by the supplier; agrees with the measurement within ±{metres} m"),
            None => "the supplier's value, what it means was measured, not stated by the supplier".into(),
        },
        Some(layer) => layer.word().to_string(),
        None => match kind.sums().find(|(sum, ..)| *sum == name) {
            Some((_, a, b)) => format!("computed: {a} + {b}"),
            None => match kind.sums().find(|(_, a, b)| *a == name || *b == name) {
                Some((sum, a, b)) => format!("computed: {sum} - {}", if a == name { b } else { a }),
                None => "computed".into(),
            },
        },
    }
}

fn property(kind: &Kind, newest: &Kind, r: &Record, name: &str, datum: Option<Datum>, said: Option<&String>) -> Property {
    let origin = origin_note(kind, r, name);
    let told_by = if newest.counts_like(kind, name) { newest } else { kind };
    let told = told_by.property(name);
    let quantity = told.and_then(|p| p.quantity);
    let (value, note) = match told_by.told_from(Some(kind), name, &r.value(kind, name)) {
        Value::Unknown(reason) => (None, match said {
            Some(said) => format!("unknown: {}; the source says {said}", reason_word(reason)),
            None if r.number_replaced_in(kind, name).is_some() => format!("unknown: the number it belongs to is {origin}"),
            None => format!("unknown: {}", reason_word(reason)),
        }),
        Value::Elevation(e) => match (e.datum(), datum) {
            (Some(d), Some(file)) if d == file => (Some(Measure::Length(e.metres())), format!("{origin}; {d}")),
            (Some(d), _) => (Some(Measure::Label(format!("{} m {d}", e.metres()))), format!("{origin}; datum {d}, not the file's{}", datum.map(|f| format!(" {f}")).unwrap_or_default())),
            (None, _) => (Some(Measure::Label(format!("{} m", e.metres()))), format!("{origin}; datum unknown")),
        },
        Value::Number(n) if quantity == Some(Quantity::Flow) => (Some(Measure::Number(n)), format!("{origin}; m³/s")),
        Value::Number(n) if quantity == Some(Quantity::Number) && told.is_some_and(|p| !p.unit_for_people().is_empty()) => (Some(Measure::Number(n)), format!("{origin}; {}", told.map_or("", |p| p.unit_for_people()))),
        Value::Number(n) => (Some(match quantity {
            Some(Quantity::Length) | Some(Quantity::Elevation) => Measure::Length(n),
            Some(Quantity::Area) => Measure::Area(n),
            Some(Quantity::Volume) => Measure::Volume(n),
            Some(Quantity::Angle) => Measure::Angle(n),
            _ => Measure::Number(n),
        }), origin),
        Value::Text(t) if kind.property(name).is_some_and(|p| p.value_type() == ValueType::Term) => (Some(Measure::Label(t)), origin),
        Value::Text(t) => (Some(Measure::Text(t)), origin),
        Value::Table(rows) => (Some(Measure::Text(table_text(&rows))), origin),
    };
    Property { name: name.to_string(), value, note }
}

fn known_length(kind: &Kind, r: &Record, name: &str) -> Result<f64, String> {
    match r.value(kind, name) {
        Value::Number(n) if n.is_finite() => Ok(n),
        Value::Unknown(reason) => Err(format!("{name} {} ({})", tr("onbekend", "unknown"), reason_word(reason))),
        _ => Err(format!("{name} {}", tr("onbekend", "unknown"))),
    }
}

fn known_level(kind: &Kind, r: &Record, name: &str, datum: Option<Datum>) -> Result<f64, String> {
    match r.value(kind, name) {
        Value::Elevation(e) => match (e.datum(), datum) {
            (Some(d), Some(file)) if d == file => Ok(e.metres()),
            (Some(d), _) => Err(format!("{name} {} {d}", tr("in een ander peil:", "in another datum:"))),
            (None, _) => Err(format!("{name} {}", tr("zonder peil", "without datum"))),
        },
        Value::Unknown(reason) => Err(format!("{name} {} ({})", tr("onbekend", "unknown"), reason_word(reason))),
        _ => Err(format!("{name} {}", tr("onbekend", "unknown"))),
    }
}

fn top_level(kind: &Kind, r: &Record, name: &str, base: f64, datum: Option<Datum>) -> Result<f64, String> {
    match kind.property(name).and_then(|p| p.quantity) {
        Some(Quantity::Elevation) => known_level(kind, r, name, datum),
        _ => known_length(kind, r, name).map(|h| base + h),
    }
}

fn rings(shapes: &[&EntityType], to_map: &dyn Fn(f64, f64) -> [f64; 2]) -> Vec<(Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)> {
    let mut outers: Vec<(u32, Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>)> = Vec::new();
    let mut holes: Vec<(u32, Vec<[f64; 2]>)> = Vec::new();
    for e in shapes {
        let EntityType::LwPolyline(l) = e else { continue };
        let mut pts: Vec<[f64; 2]> = l.vertices.iter().map(|v| to_map(v.location.x, v.location.y)).collect();
        if pts.len() > 1 && pts.first() == pts.last() {
            pts.pop();
        }
        if pts.len() < 3 {
            continue;
        }
        let part = crate::identity::part_of(e).map_or(0, |p| p.1);
        match crate::identity::ring_of(e) {
            Some(Ring::Hole(of)) => holes.push((of, pts)),
            _ => outers.push((part, pts, Vec::new())),
        }
    }
    for (of, ring) in holes {
        if let Some(o) = outers.iter_mut().find(|o| o.0 == of) {
            o.2.push(ring);
        }
    }
    outers.into_iter().map(|(_, o, h)| (o, h)).collect()
}

fn paths(shapes: &[&EntityType], to_map: &dyn Fn(f64, f64) -> [f64; 2]) -> Vec<Vec<[f64; 2]>> {
    let near = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) <= 1e-9;
    let mut out: Vec<Vec<[f64; 2]>> = Vec::new();
    for e in shapes {
        let pts: Vec<[f64; 2]> = match e {
            EntityType::Line(l) => vec![to_map(l.start.x, l.start.y), to_map(l.end.x, l.end.y)],
            EntityType::LwPolyline(l) => l.vertices.iter().map(|v| to_map(v.location.x, v.location.y)).collect(),
            _ => continue,
        };
        let Some(&first) = pts.first() else { continue };
        if !out.last().and_then(|part| part.last()).is_some_and(|&q| near(q, first)) {
            out.push(Vec::new());
        }
        let part = out.last_mut().expect("a part was just opened");
        for p in pts {
            if part.last().is_none_or(|&q| !near(q, p)) {
                part.push(p);
            }
        }
    }
    out.retain(|part| part.len() > 1);
    out
}

fn centre(shapes: &[&EntityType], to_map: &dyn Fn(f64, f64) -> [f64; 2]) -> Option<[f64; 2]> {
    shapes.iter().find_map(|e| match e {
        EntityType::Circle(c) => Some(to_map(c.center.x, c.center.y)),
        EntityType::Point(p) => Some(to_map(p.location.x, p.location.y)),
        _ => None,
    })
}

pub fn spot(thing: &Thing) -> Option<[f64; 2]> {
    let here = |x: f64, y: f64| [x, y];
    centre(&thing.shapes, &here).or_else(|| paths(&thing.shapes, &here).into_iter().flatten().next())
}

fn quantities(kind: &Kind, shapes: &[&EntityType], unit_factor: f64) -> Vec<Property> {
    let parts: Vec<_> = shapes.iter().map(|e| (crate::identity::part_of(e).map_or(0, |p| p.1), crate::identity::ring_of(e), *e)).collect();
    let (length, area) = super::amounts(&parts);
    let encloses = parts.iter().any(|(_, ring, _)| ring.is_some());
    super::quantity::rules(kind)
        .into_iter()
        .filter(|rule| *rule != Rule::Area || encloses)
        .filter_map(|rule| {
            let (name, value) = match rule {
                Rule::Length => ("Length", Measure::Length(length / unit_factor)),
                Rule::Area => ("NetArea", Measure::Area(area / unit_factor / unit_factor)),
                Rule::Count => return None,
            };
            Some(Property { name: name.into(), value: Some(value), note: String::new() })
        })
        .collect()
}

pub struct Missing {
    what: String,
    needed: String,
}

fn missing(what: String, needed: String) -> Missing {
    Missing { what, needed }
}

fn lacking_words(kind: &Kind, lacking: &Lacking, language: &str) -> String {
    let level = |what: String, level: &Level| match level {
        Level::Other(d) => format!("{what} {} {d}", tr("in een ander peil:", "in another datum:")),
        Level::Unreferenced => format!("{what} {}", tr("zonder peil", "without datum")),
        _ => format!("{what} {}", tr("onbekend", "unknown")),
    };
    match lacking {
        Lacking::Property(name, l) => level(kind.property_name(name, language), l),
        Lacking::Ground(l) => level(tr("maaiveldhoogte", "ground level").to_string(), l),
    }
}

fn plan_pieces(shapes: &[&EntityType]) -> Vec<Piece> {
    let mut out = Vec::new();
    for e in shapes {
        match e {
            EntityType::Circle(c) => out.push(Piece::Point([c.center.x, c.center.y])),
            EntityType::Point(p) => out.push(Piece::Point([p.location.x, p.location.y])),
            EntityType::LwPolyline(l) if !matches!(crate::identity::ring_of(e), Some(Ring::Hole(_))) => {
                let ring = l.vertices.iter().map(|v| [v.location.x, v.location.y]);
                if l.is_closed {
                    out.push(Piece::Area(ring.collect()));
                } else {
                    out.extend(ring.map(Piece::Point));
                }
            }
            _ => {}
        }
    }
    out
}

fn foot(kind: &Kind, r: &Record, bottom: Option<&String>, top: Option<&str>, base: Option<crate::things::kinds::Base>, shapes: &[&EntityType], cx: &Context) -> Result<Foot, Missing> {
    ground::foot(kind, r, bottom.map(String::as_str), top, base, cx.datum, cx.ground, &plan_pieces(shapes))
        .map_err(|l| missing(lacking_words(kind, &l, cx.language), ground::needed(kind, bottom.map(String::as_str), base, cx.language)))
}

fn known(kind: &Kind, name: &str, language: &str, read: Result<f64, String>) -> Result<f64, Missing> {
    read.map_err(|what| {
        let shown = kind.property_name(name, language);
        missing(what.replacen(name, &shown, 1), shown)
    })
}

fn vertical(kind: &Kind, r: &Record, at: [f64; 3], high: f64, crown: Option<&String>) -> Option<Vec<Solid>> {
    let low = at[2];
    let crown = crown.and_then(|c| known_length(kind, r, c).ok()).filter(|c| *c > 0.0)
        .map(|diameter| super::Crown::new(diameter, high - low));
    let mut out = Vec::new();
    let shaft_top = crown.map_or(high, |c| high - 2.0 * c.half_height);
    if let Some(footprint) = kind.footprint(&|n| r.value(kind, n)).filter(|_| shaft_top > low) {
        out.push(match footprint {
            Footprint::Round { diameter } => Solid::Cylinder { at, height: shaft_top - low, radius: diameter / 2.0 },
            rectangle @ Footprint::Rectangle { .. } => Solid::Extrusion { outer: rectangle.corners([at[0], at[1]], 1.0).unwrap_or_default(), holes: Vec::new(), bottom: low, depth: shaft_top - low },
        });
    }
    if let Some(shape) = crown {
        out.push(Solid::Crown { at: [at[0], at[1], high - shape.half_height], shape });
    }
    (!out.is_empty()).then_some(out)
}

fn standing(kind: &Kind, r: &Record, section: &Section) -> Option<Vec<Solid>> {
    let Section::PointVertical { top, crown, .. } = section else { return None };
    if kind.property(top).and_then(|p| p.quantity) == Some(Quantity::Elevation) {
        return None;
    }
    let high = known_length(kind, r, top).ok().filter(|h| *h > 0.0)?;
    vertical(kind, r, [0.0, 0.0, 0.0], high, crown.as_ref())
}

fn body(kind: &Kind, r: &Record, shapes: &[&EntityType], cx: &Context) -> (Result<Vec<Solid>, Missing>, Option<Foot>) {
    match (solid(kind, r, shapes, cx), kind.section.as_ref()) {
        ((Err(why), _), Some(Section::AreaExtrusion { base: base @ Some(Base::UnderExistingGround), .. })) if kind.shape == Shape::Area => (lying(kind, r, None, *base, shapes, cx).map_err(|_| why), None),
        (made, _) => made,
    }
}

fn solid(kind: &Kind, r: &Record, shapes: &[&EntityType], cx: &Context) -> (Result<Vec<Solid>, Missing>, Option<Foot>) {
    let Some(section) = kind.section.as_ref() else {
        return (Err(missing(tr("de soort heeft geen doorsnede", "the kind has no section").into(), tr("een doorsnede in de soort", "a section in the kind").into())), None);
    };
    let language = cx.language;
    match section {
        Section::AreaExtrusion { bottom, top, base } => {
            let foot = match foot(kind, r, Some(bottom), Some(top), *base, shapes, cx) {
                Ok(f) => f,
                Err(m) => return (Err(m), None),
            };
            let low = foot.level();
            let roof = match (known_level(kind, r, top, cx.datum), foot) {
                (Ok(z), _) => Ok(z),
                (Err(why), Foot::Ground(z, _)) => ground::rise(kind, r, bottom, top).map(|h| z + h).ok_or(why),
                (Err(why), _) => Err(why),
            };
            let solids = (|| {
                let roof = known(kind, top, language, roof)?;
                if roof <= low {
                    return Err(missing(format!("{} {} {}", kind.property_name(top, language), tr("niet boven", "not above"), kind.property_name(bottom, language)), kind.property_name(top, language)));
                }
                let polygons = rings(shapes, cx.to_map);
                if polygons.is_empty() {
                    return Err(missing(tr("geen gesloten omtrek", "no closed outline").into(), tr("een gesloten omtrek", "a closed outline").into()));
                }
                Ok(polygons.into_iter().map(|(outer, holes)| Solid::Extrusion { outer, holes, bottom: low, depth: roof - low }).collect())
            })();
            (solids, Some(foot))
        }
        Section::LineCircle { invert, cover, base, .. } => {
            let solids = (|| {
                let bore = kind.bore(&|n| r.value(kind, n)).map_err(|name| {
                    let shown = kind.property_name(&name, language);
                    missing(format!("{shown} {}", tr("onbekend", "unknown")), shown)
                })?;
                let drawn = paths(shapes, &|x, y| [x, y]);
                if drawn.is_empty() {
                    return Err(missing(tr("geen lijn", "no line").into(), tr("een lijn", "a line").into()));
                }
                let bottoms: Vec<Vec<f64>> = match (invert, cover) {
                    (Some([first, last]), _) => {
                        let start = known(kind, first, language, known_level(kind, r, first, cx.datum))?;
                        let end = known(kind, last, language, known_level(kind, r, last, cx.datum))?;
                        super::fractions(&drawn).into_iter().map(|part| part.into_iter().map(|t| start + (end - start) * t).collect()).collect()
                    }
                    (None, Some(cover)) => {
                        let c = known(kind, cover, language, known_length(kind, r, cover))?;
                        let ground = |p: &[f64; 2]| ground::at_ground(*base, cx.ground, cx.datum, *p).map(|g| g - c - bore.height).map_err(|l| missing(lacking_words(kind, &l, language), ground::needed(kind, None, *base, language)));
                        drawn.iter().map(|part| part.iter().map(ground).collect::<Result<Vec<f64>, Missing>>()).collect::<Result<_, _>>()?
                    }
                    (None, None) => return Err(missing(tr("geen hoogte", "no level").into(), tr("een hoogte", "a level").into())),
                };
                let lift = if bore.is_round() { bore.height / 2.0 } else { 0.0 };
                Ok(drawn.iter().zip(bottoms).filter_map(|(part, levels)| {
                    let path: Vec<[f64; 3]> = part.iter().zip(levels).map(|(p, z)| {
                        let m = (cx.to_map)(p[0], p[1]);
                        [m[0], m[1], z + lift]
                    }).collect();
                    if bore.is_round() { Some(Solid::Disk { path, radius: bore.width / 2.0 }) } else { swept(&path, &bore.outline()) }
                }).collect())
            })();
            (solids, None)
        }
        Section::LineBox { bottom, top, height, width, base } => {
            let solids = (|| {
                let drawn = paths(shapes, &|x, y| [x, y]);
                if drawn.is_empty() {
                    return Err(missing(tr("geen lijn", "no line").into(), tr("een lijn", "a line").into()));
                }
                let w = match width {
                    Some(w) => known(kind, w, language, known_length(kind, r, w))?,
                    None => return Err(missing(tr("de soort geeft geen breedte", "the kind gives no width").into(), tr("een breedte in de soort", "a width in the kind").into())),
                };
                let fractions: Vec<f64> = super::fractions(&drawn).concat();
                let segment_ends: Vec<usize> = drawn.iter().scan(0, |start, part| {
                    let first = *start;
                    *start += part.len();
                    Some(first + 1..*start)
                }).flatten().collect();
                let drawn: Vec<[f64; 2]> = drawn.concat();
                let levels = |names: &[String]| -> Option<Vec<f64>> {
                    let at = |n: &String| known_level(kind, r, n, cx.datum).ok();
                    match names {
                        [] => None,
                        [one] => at(one).map(|z| vec![z; drawn.len()]),
                        [first, last, ..] => {
                            let (a, b) = (at(first)?, at(last)?);
                            Some(fractions.iter().map(|t| a + (b - a) * t).collect())
                        }
                    }
                };
                let rise = height.as_ref().and_then(|h| known_length(kind, r, h).ok());
                let grounds = || drawn.iter().map(|p| ground::at_ground(*base, cx.ground, cx.datum, *p).ok()).collect::<Option<Vec<f64>>>();
                let lows = levels(bottom)
                    .or_else(|| base.and_then(|_| grounds()))
                    .or_else(|| levels(top).zip(rise).map(|(highs, h)| highs.iter().map(|z| z - h).collect()));
                let Some(lows) = lows else {
                    let named = bottom.first().or(top.first()).map_or_else(|| tr("onderkant", "bottom level").to_string(), |n| kind.property_name(n, language));
                    return Err(missing(format!("{named} {}", tr("onbekend", "unknown")), named));
                };
                let Some(highs) = levels(top).or_else(|| rise.map(|h| lows.iter().map(|z| z + h).collect())) else {
                    let named = height.as_ref().or(top.first()).map_or_else(|| tr("hoogte", "height").to_string(), |n| kind.property_name(n, language));
                    return Err(missing(format!("{named} {}", tr("onbekend", "unknown")), named));
                };
                if w <= 0.0 {
                    return Ok(Vec::new());
                }
                let mut out = Vec::new();
                for i in segment_ends {
                    let (a, b) = (drawn[i - 1], drawn[i]);
                    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
                    if length <= 0.0 {
                        continue;
                    }
                    let side = [-(b[1] - a[1]) / length * w / 2.0, (b[0] - a[0]) / length * w / 2.0];
                    let corner = |p: [f64; 2], s: f64| (cx.to_map)(p[0] + side[0] * s, p[1] + side[1] * s);
                    let low = lows[i - 1].min(lows[i]);
                    let high = highs[i - 1].max(highs[i]);
                    if high > low {
                        out.push(Solid::Extrusion { outer: vec![corner(a, 1.0), corner(b, 1.0), corner(b, -1.0), corner(a, -1.0)], holes: Vec::new(), bottom: low, depth: high - low });
                    }
                }
                Ok(out)
            })();
            (solids, None)
        }
        Section::Mark { level, base } => match kind.shape {
            Shape::Area if rings(shapes, &|x, y| [x, y]).is_empty() && kind.is_a_boundary() => (Ok(Vec::new()), None),
            Shape::Area => (lying(kind, r, level.as_ref(), *base, shapes, cx), None),
            Shape::Line if level.is_none() => (Ok(Vec::new()), None),
            shape => match foot(kind, r, level.as_ref(), None, base.filter(|_| shape == Shape::Point), shapes, cx) {
                Ok(at) => (Ok(Vec::new()), Some(at)),
                Err(why) => (Err(why), None),
            },
        },
        Section::PointVertical { top, bottom, crown, base, .. } => {
            let foot = match foot(kind, r, bottom.as_ref(), Some(top), *base, shapes, cx) {
                Ok(f) => f,
                Err(m) => return (Err(m), None),
            };
            let low = foot.level();
            let solids = (|| {
                let at = centre(shapes, cx.to_map).ok_or_else(|| missing(tr("geen punt", "no point").into(), tr("een punt", "a point").into()))?;
                let high = match (top_level(kind, r, top, low, cx.datum), foot) {
                    (Err(why), Foot::Ground(z, _)) => bottom.as_ref().and_then(|b| ground::rise(kind, r, b, top)).map(|h| z + h).ok_or(why),
                    (read, _) => read,
                };
                let high = known(kind, top, language, high)?;
                if high <= low {
                    let name = kind.property_name(top, language);
                    return Err(missing(format!("{name} {} {} m", tr("is", "is"), crate::things::views::number(high - low, language)), format!("{} {name} {}", tr("een", "a"), tr("boven 0 m", "above 0 m"))));
                }
                vertical(kind, r, [at[0], at[1], low], high, crown.as_ref())
                    .ok_or_else(|| missing(tr("geen maat voor stam of kroon", "no size for shaft or crown").into(), tr("een stam- of kroonmaat", "a shaft or crown size").into()))
            })();
            (solids, Some(foot))
        }
    }
}

fn modelled(model: &Model, cx: &Context) -> Solid {
    let (points, triangles) = model.corners(cx.unit_factor);
    let mut open: std::collections::HashMap<[usize; 2], i32> = std::collections::HashMap::new();
    for t in &triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *open.entry([a.min(b), a.max(b)]).or_default() += if a < b { 1 } else { -1 };
        }
    }
    let points = points.into_iter().map(|[x, y, z]| {
        let [x, y] = (cx.to_map)(x, y);
        [x, y, z]
    }).collect();
    match open.values().all(|n| *n == 0) {
        true => Solid::Swept { points, triangles },
        false => Solid::Surface { points, triangles },
    }
}

fn swept(path: &[[f64; 3]], outline: &[[f64; 2]]) -> Option<Solid> {
    const LONGEST_MITRE: f64 = 4.0;
    let mut path = path.to_vec();
    path.dedup_by(|p, q| (p[0] - q[0]).hypot(p[1] - q[1]) < 1e-6);
    let ways: Vec<[f64; 2]> = path.windows(2).map(|w| {
        let length = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        [(w[1][0] - w[0][0]) / length, (w[1][1] - w[0][1]) / length]
    }).collect();
    let across = |i: usize| {
        let (before, after) = (ways[i.saturating_sub(1)], ways[i.min(ways.len() - 1)]);
        let along = [before[0] + after[0], before[1] + after[1]];
        let length = along[0].hypot(along[1]);
        if length < 1e-9 {
            return [after[1], -after[0]];
        }
        let mitre = (2.0 / length).min(LONGEST_MITRE);
        [along[1] / length * mitre, -along[0] / length * mitre]
    };
    if ways.is_empty() {
        return None;
    }
    let n = outline.len();
    let points = path.iter().enumerate().flat_map(|(i, p)| {
        let side = across(i);
        outline.iter().map(move |[x, z]| [p[0] + side[0] * x, p[1] + side[1] * x, p[2] + z])
    }).collect();
    let mut triangles: Vec<[usize; 3]> = Vec::new();
    for i in 0..path.len() - 1 {
        for a in 0..n {
            let b = (a + 1) % n;
            let [near_a, near_b, far_a, far_b] = [i * n + a, i * n + b, (i + 1) * n + a, (i + 1) * n + b];
            triangles.extend([[near_a, far_b, near_b], [near_a, far_a, far_b]]);
        }
    }
    let last = (path.len() - 1) * n;
    for a in 1..n - 1 {
        triangles.extend([[0, a, a + 1], [last, last + a + 1, last + a]]);
    }
    Some(Solid::Swept { points, triangles })
}

fn lying(kind: &Kind, r: &Record, level: Option<&String>, base: Option<Base>, shapes: &[&EntityType], cx: &Context) -> Result<Vec<Solid>, Missing> {
    let language = cx.language;
    let polygons = rings(shapes, &|x, y| [x, y]);
    if polygons.is_empty() {
        return Err(missing(tr("geen gesloten omtrek", "no closed outline").into(), tr("een gesloten omtrek", "a closed outline").into()));
    }
    let flat = level.and_then(|l| known_level(kind, r, l, cx.datum).ok());
    let mut out = Vec::new();
    for (outer, holes) in polygons {
        let origin = outer[0];
        let corners: Vec<[f64; 2]> = std::iter::once(&outer).chain(holes.iter()).flatten().copied().collect();
        let mut starts = Vec::new();
        holes.iter().fold(outer.len(), |at, hole| {
            starts.push(at);
            at + hole.len()
        });
        let plane: Vec<f64> = corners.iter().flat_map(|p| [p[0] - origin[0], p[1] - origin[1]]).collect();
        let ears = earcutr::earcut(&plane, &starts, 2).unwrap_or_default();
        if ears.is_empty() {
            return Err(missing(tr("een omtrek die zichzelf snijdt", "an outline that crosses itself").into(), tr("een enkelvoudige omtrek", "a simple outline").into()));
        }
        let (mut points, mut triangles, mut seen) = (Vec::new(), Vec::new(), std::collections::HashMap::new());
        for ear in ears.chunks_exact(3) {
            let t = [corners[ear[0]], corners[ear[1]], corners[ear[2]]];
            let pieces = match flat {
                Some(z) => vec![t.map(|p| [p[0], p[1], z])],
                None => ground::laid(base, cx.ground, cx.datum, t).map_err(|l| missing(lacking_words(kind, &l, language), ground::needed(kind, None, base, language)))?,
            };
            for piece in pieces {
                triangles.push(piece.map(|p| {
                    let key = [(p[0] * 1e6).round() as i64, (p[1] * 1e6).round() as i64];
                    *seen.entry(key).or_insert_with(|| {
                        let at = (cx.to_map)(p[0], p[1]);
                        points.push([at[0], at[1], p[2]]);
                        points.len() - 1
                    })
                }));
            }
        }
        out.push(Solid::Surface { points, triangles });
    }
    Ok(out)
}

fn plan(kind: &Kind, r: &Record, shapes: &[&EntityType], cx: &Context) -> Plan {
    if kind.shape != Shape::Point {
        return Plan::Shapes;
    }
    let Some(at) = centre(shapes, cx.to_map) else { return Plan::Shapes };
    match kind.bind.as_ref().map(|b| r.value(kind, &b.radius.half_of)) {
        Some(Value::Number(d)) if d > 0.0 => Plan::Circle { at, radius: d / 2.0 },
        _ => Plan::Point(at),
    }
}

pub struct SymbolLevel {
    pub level: f64,
    of: String,
}

fn symbol_level(kind: &Kind, r: &Record, foot: Option<Foot>, shapes: &[&EntityType], cx: &Context) -> Option<SymbolLevel> {
    let own = |name: &String| {
        let replaced = r.layer_of(name).filter(|layer| *layer != Layer::Supplied).map(|layer| format!(", {}", layer.word())).unwrap_or_default();
        Some(SymbolLevel { level: known_level(kind, r, name, cx.datum).ok()?, of: kind.property_name(name, "en") + &replaced })
    };
    let ground = |level: f64| SymbolLevel { level, of: "existing ground".into() };
    match kind.section.as_ref()? {
        Section::Mark { level, .. } => match foot? {
            Foot::Own(_) => own(level.as_ref()?),
            Foot::Ground(z, _) => Some(ground(z)),
        },
        Section::PointVertical { top, bottom, base, .. } => own(top)
            .or_else(|| self::foot(kind, r, None, None, *base, shapes, cx).ok().map(|f| ground(f.level())))
            .or_else(|| own(bottom.as_ref()?)),
        _ => None,
    }
}

fn source(r: &Record, kind: &Kind, cx: &Context, foot: Option<Foot>, symbol: Option<&SymbolLevel>, standing: bool) -> Vec<Property> {
    let say = |name: &str, value: String| Property { name: name.into(), value: Some(Measure::Label(value)), note: String::new() };
    let mut out = vec![say("Kind", kind.id()), say("Revision", r.rev.to_string())];
    if standing {
        out.push(Property { name: "BaseLevel".into(), value: None, note: "not known: no ground surface and no base level; the body in the type stands on z = 0 of the type's own frame".into() });
    }
    if let (Some(Foot::Ground(z, under)), Some(g)) = (foot, cx.ground) {
        let part = if under == Under::Part { ", known under part of the footprint" } else { "" };
        out.push(Property {
            name: "BaseLevel".into(),
            value: Some(Measure::Length(z)),
            note: format!("existing ground{part}: {}; {}", g.names, g.datum.map_or_else(|| "?".into(), |d| d.to_string())),
        });
    }
    if let Some(at) = symbol {
        out.push(Property {
            name: "SymbolLevel".into(),
            value: Some(Measure::Length(at.level)),
            note: format!("{}; {}", at.of, cx.datum.map_or_else(|| "?".into(), |d| d.to_string())),
        });
    }
    let said_by = r.status.iter().map(|(layer, _)| *layer).max().map_or("not stated", Layer::word);
    out.push(Property { name: "Status".into(), value: Some(Measure::Label(status_word(status_of(r)))), note: said_by.into() });
    match &r.origin {
        Some(o) => {
            out.push(say("Form", o.form.clone()));
            out.extend(o.source.clone().map(|id| say("SourceId", id)));
            if let Some(v) = &o.version {
                out.push(say("SourceVersion", v.clone()));
            }
            let d = cx.deliveries.get(&o.delivery).cloned().unwrap_or_default();
            if !d.time.is_empty() {
                out.push(say("Delivered", d.time));
            }
            out.push(say("Licence", if d.licence.trim().is_empty() { "not stated".into() } else { d.licence }));
            if !d.terms.is_empty() {
                out.push(say("Terms", d.terms));
            }
            if !d.attribution.trim().is_empty() {
                out.push(say("Attribution", d.attribution));
            }
            if let Some(word) = &o.quality {
                out.push(say("Quality", word.clone()));
            }
            if !d.quality.is_empty() {
                out.push(say("QualityStatement", d.quality.join(" | ")));
            }
        }
        None => out.push(say("Source", "designed".into())),
    }
    out
}

pub enum Skipped {
    UnknownKind(String),
    NoIfc(String),
}

impl Skipped {
    pub fn says(&self) -> String {
        match self {
            Skipped::UnknownKind(k) => format!("{k}: {}", tr("soort niet in de tekening", "kind not in the drawing")),
            Skipped::NoIfc(k) => format!("{k}: {}", tr("soort zonder IFC", "kind without IFC")),
        }
    }
}

pub fn element(thing: &Thing, converted: Option<&Record>, cx: &Context) -> Result<Element, Skipped> {
    let r = &thing.record;
    let kind = cx.kinds.get(&r.kind).ok_or_else(|| Skipped::UnknownKind(r.kind.clone()))?;
    let ifc = kind.ifc.as_ref().ok_or_else(|| Skipped::NoIfc(kind.id()))?;
    let shown = kind.name.get(cx.language).or_else(|| kind.name.get("en")).cloned().unwrap_or_else(|| kind.kind.clone());
    let name = match &r.origin {
        Some(crate::things::record::Origin { source: Some(id), .. }) => format!("{shown} {id}"),
        _ => shown.clone(),
    };
    let levels = converted.unwrap_or(r);
    let (body, foot) = match thing.model.as_ref().filter(|m| m.datum.is_some() && m.datum == cx.datum) {
        Some(model) => (Ok(vec![modelled(model, cx)]), None),
        None => body(kind, levels, &thing.shapes, cx),
    };
    let lies = body.as_ref().is_ok_and(|solids| solids.iter().any(|s| matches!(s, Solid::Surface { .. })));
    let gain = if matches!(kind.section, Some(Section::Mark { .. })) && kind.shape != Shape::Area {
        tr("zou het op zijn hoogte zetten", "would put it at its level")
    } else {
        tr("zou een 3D-lichaam geven", "would give it a 3D body")
    };
    let body = body.map_err(|m| {
        format!(
            "{}: {}, {} {}; {} {}",
            shown,
            tr("alleen de vorm in plan", "only its plan shape"),
            tr("want", "because"),
            m.what,
            m.needed,
            gain
        )
    });
    let foot = foot.filter(|_| body.is_ok());
    let symbol = if body.as_ref().map_or(true, Vec::is_empty) { symbol_level(kind, levels, foot, &thing.shapes, cx) } else { None };
    let standing = kind.section.as_ref().filter(|_| body.is_err()).and_then(|s| standing(kind, r, s));
    let said = cx.said.get(&thing.id);
    let mut values: Vec<_> = kind.properties.keys().map(|name| property(kind, cx.kinds.newest_telling(kind, name), r, name, cx.datum, said.and_then(|s| s.get(name)))).collect();
    for (column, raw) in r.source_columns() {
        let mut name = column.clone();
        while values.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) { name = format!("source_{name}"); }
        let value = Cell::from_source(raw).map(|cell| match cell {
            Cell::Text(text) => Measure::Text(text),
            Cell::Number(n) => Measure::Number(n),
        });
        values.push(Property { name, value, note: format!("Source column: {column}") });
    }
    Ok(Element {
        id: thing.id,
        kind: kind.id(),
        class: ifc.class.clone(),
        predefined: ifc.predefined.clone(),
        object_type: kind.name.get("en").cloned().unwrap_or_else(|| kind.kind.clone()),
        name,
        handles: thing.shapes.iter().map(|e| e.common().handle).collect(),
        plan: plan(kind, r, &thing.shapes, cx),
        body,
        pset: pset_name(kind),
        values,
        quantities: quantities(kind, &thing.shapes, cx.unit_factor),
        source: source(r, kind, cx, foot, symbol.as_ref(), standing.is_some()),
        standing,
        in_datum: lies || symbol.is_some() || matches!(foot, Some(Foot::Ground(..))) || cx.datum.is_some_and(|d| kind.properties.keys().any(|n| matches!(levels.value(kind, n), Value::Elevation(e) if e.datum() == Some(d)))),
        foot,
        symbol,
    })
}
