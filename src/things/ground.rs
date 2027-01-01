use std::cell::RefCell;
use std::rc::Rc;

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Vector3};

use crate::civiel::heights::HeightReference;
use crate::civiel::levering::{self, Terrains};
use crate::civiel::terrein::{clip_to_triangle, terrain_status, Plane};
use crate::datum::Datum;
use crate::gis::crs::XY;
use crate::lang::tr;
use crate::things::kinds::{Base, Kind};
use crate::things::record::{Record, Value};
use crate::things::shape::Geometry;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    At(f64),
    Unknown,
    Unreferenced,
    Other(Datum),
}

pub fn level_of(r: &Record, kind: &Kind, name: &str, datum: Option<Datum>) -> Level {
    match r.value(kind, name) {
        Value::Elevation(e) => match (e.datum(), datum) {
            (None, _) => Level::Unreferenced,
            (Some(d), Some(s)) if d == s => Level::At(e.metres()),
            (Some(d), _) => Level::Other(d),
        },
        _ => Level::Unknown,
    }
}

pub fn rise(kind: &Kind, r: &Record, bottom: &str, top: &str) -> Option<f64> {
    let known = |n: &str| r.value(kind, n).number();
    if let (Some((b, db)), Some((t, dt))) = (known(bottom), known(top)) {
        if db == dt {
            return Some(t - b);
        }
    }
    let length = |n: &str| match r.value(kind, n) {
        Value::Number(v) => Some(v),
        _ => None,
    };
    kind.sums().find_map(|(sum, a, b)| match (sum == top, a == bottom, b == bottom) {
        (true, true, _) => length(b),
        (true, _, true) => length(a),
        _ => None,
    })
}

type Raise = Rc<dyn Fn(XY) -> Option<f64>>;

const STATUS: char = 'B';

fn is_ground(e: &EntityType) -> bool {
    matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) && terrain_status(e) == Some(STATUS)
}

pub fn print<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> u64 {
    let mix = |print: u64, with: u64| (print ^ with).wrapping_mul(0x0100_0000_01b3).rotate_left(23);
    let corner = |print: u64, p: &Vector3| [p.x, p.y, p.z].iter().fold(print, |print, v| mix(print, (v * 1e3).round() as i64 as u64));
    entities.into_iter().filter(|e| is_ground(e)).fold(0, |all, e| {
        let told = crate::object_data::fields(e).fold(1, |print, (key, value)| mix(mix(print, crate::identity::hash(key)), crate::identity::hash(value)));
        all.wrapping_add(match e {
            EntityType::Mesh(m) => m.faces.iter().flat_map(|f| &f.vertices).fold(m.vertices.iter().fold(told, corner), |print, v| mix(print, *v as u64)),
            EntityType::Face3D(f) => [&f.first_corner, &f.second_corner, &f.third_corner, &f.fourth_corner].into_iter().fold(told, corner),
            _ => 0,
        })
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroundLine {
    pub measured: Vec<Vec<XY>>,
    pub guessed: Vec<Vec<XY>>,
}

impl GroundLine {
    pub fn through(stations: impl IntoIterator<Item = (f64, Option<f64>)>) -> Self {
        let mut line = Self::default();
        let mut last: Option<XY> = None;
        let mut open = false;
        for (at, height) in stations {
            let Some(z) = height else {
                open = false;
                continue;
            };
            if open {
                line.measured.last_mut().unwrap().push([at, z]);
            } else {
                line.guessed.extend(last.map(|before| vec![before, [at, z]]));
                line.measured.push(vec![[at, z]]);
            }
            (last, open) = (Some([at, z]), true);
        }
        line.measured.retain(|run| run.len() > 1);
        line
    }

    pub fn dashed_says() -> &'static str {
        tr("gestreept: geen grond gemeten", "dashed: no ground measured")
    }
}

pub struct Ground {
    surface: Rc<RefCell<levering::Ground>>,
    unit: f64,
    raise: Option<Raise>,
    pub datum: Option<Datum>,
    pub names: String,
    pub print: u64,
}

impl Ground {
    pub fn read(doc: &CadDocument, unit: f64) -> Result<Option<Ground>, String> {
        Ground::of(&Terrains::of(doc), unit)
    }

    pub fn of(terrains: &Terrains, unit: f64) -> Result<Option<Ground>, String> {
        let surface = terrains.ground(&[STATUS])?;
        if surface.is_empty() {
            return Ok(None);
        }
        let datum = surface.reference().ok().as_ref().and_then(datum_of);
        let names = surface.names();
        Ok(Some(Ground { surface: Rc::new(RefCell::new(surface)), unit, raise: None, datum, names, print: print(terrains.doc.entities()) }))
    }

    pub fn raised(&self, datum: Datum, raise: Raise) -> Ground {
        Ground { surface: self.surface.clone(), unit: self.unit, raise: Some(raise), datum: Some(datum), names: self.names.clone(), print: self.print }
    }

    fn metres(&self, p: XY, z: f64) -> Option<f64> {
        Some(z / self.unit + self.raise.as_ref().map_or(Some(0.0), |raise| raise(p))?)
    }

    pub fn at(&self, p: XY) -> Option<f64> {
        let (_, z) = self.surface.borrow_mut().sample(p)?;
        self.metres(p, z)
    }

    pub fn lay(&self, t: [XY; 3]) -> Option<Vec<[[f64; 3]; 3]>> {
        let pieces = self.surface.borrow_mut().lay(t)?;
        let whole = |piece: [[f64; 3]; 3]| {
            let [a, b, c] = piece.map(|p| self.metres([p[0], p[1]], p[2]).map(|z| [p[0], p[1], z]));
            Some([a?, b?, c?])
        };
        pieces.into_iter().map(whole).collect()
    }

    pub fn level(&self, datum: Option<Datum>) -> Level {
        match (self.datum, datum) {
            (None, _) => Level::Unreferenced,
            (Some(g), Some(d)) if g == d => Level::At(0.0),
            (Some(g), _) => Level::Other(g),
        }
    }

    fn lowest(&self, plan: &[Piece]) -> Option<(f64, Under)> {
        let mut low = f64::INFINITY;
        let mut bare = false;
        for p in plan.iter().flat_map(Piece::corners) {
            match self.at(*p) {
                Some(z) => low = low.min(z),
                None => bare = true,
            }
        }
        let rings: Vec<&[XY]> = plan.iter().filter_map(|p| match p {
            Piece::Area(ring) => Some(ring.as_slice()),
            Piece::Point(_) => None,
        }).collect();
        if let Some((lo, hi)) = extent(rings.iter().flat_map(|r| r.iter())) {
            let faces = self.surface.borrow().faces_near(lo, hi);
            for face in faces {
                let Some(raise) = self.metres([face[0][0], face[0][1]], 0.0) else { continue };
                if lowest_corner(&face, self.unit) + raise >= low {
                    continue;
                }
                let plane = Plane::of(face);
                for ring in &rings {
                    for q in clip_to_triangle(ring, face.map(|c| [c[0], c[1]]), 0.0) {
                        low = low.min(self.at(q).unwrap_or_else(|| plane.z(q) / self.unit + raise));
                    }
                }
            }
        }
        low.is_finite().then_some((low, if bare { Under::Part } else { Under::Whole }))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Point(XY),
    Area(Vec<XY>),
}

impl Piece {
    fn corners(&self) -> std::slice::Iter<'_, XY> {
        match self {
            Piece::Point(p) => std::slice::from_ref(p).iter(),
            Piece::Area(ring) => ring.iter(),
        }
    }
}

pub fn plan_of(geometry: &Geometry) -> Vec<Piece> {
    match geometry {
        Geometry::Point(p) => vec![Piece::Point([p[0], p[1]])],
        Geometry::Areas(polygons) => polygons.iter().filter_map(|rings| rings.first()).map(|outer| Piece::Area(outer.clone())).collect(),
        Geometry::Lines(lines) => lines.iter().flatten().map(|p| Piece::Point([p[0], p[1]])).collect(),
    }
}

fn lowest_corner(face: &[[f64; 3]; 3], unit: f64) -> f64 {
    face.iter().map(|c| c[2] / unit).fold(f64::INFINITY, f64::min)
}

fn extent<'a>(points: impl Iterator<Item = &'a XY>) -> Option<(XY, XY)> {
    points.fold(None, |b, p| match b {
        None => Some((*p, *p)),
        Some((lo, hi)) => Some(([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])),
    })
}

pub(crate) fn datum_of(r: &HeightReference) -> Option<Datum> {
    let written = [r.datum.trim(), r.system.trim()];
    written.iter().find_map(|t| Datum::coded(t)).or_else(|| written.iter().find_map(|t| Datum::written(t)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Foot {
    Own(f64),
    Ground(f64, Under),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Under {
    Whole,
    Part,
}

impl Foot {
    pub fn level(self) -> f64 {
        match self {
            Foot::Own(z) | Foot::Ground(z, _) => z,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lacking {
    Property(String, Level),
    Ground(Level),
}

pub fn foot(kind: &Kind, r: &Record, bottom: Option<&str>, top: Option<&str>, base: Option<Base>, datum: Option<Datum>, ground: Option<&Ground>, plan: &[Piece]) -> Result<Foot, Lacking> {
    let own = bottom.map(|b| (b, level_of(r, kind, b, datum)));
    match own {
        Some((_, Level::At(z))) => return Ok(Foot::Own(z)),
        Some((b, level @ (Level::Other(_) | Level::Unreferenced))) => return Err(Lacking::Property(b.to_string(), level)),
        _ => {}
    }
    match (base, ground) {
        (Some(base), Some(g)) => match g.level(datum) {
            Level::At(_) => {
                let (z, under) = g.lowest(plan).ok_or(Lacking::Ground(Level::Unknown))?;
                let depth = match (base, bottom, top) {
                    (Base::UnderExistingGround, Some(b), Some(t)) => rise(kind, r, b, t).unwrap_or(0.0),
                    _ => 0.0,
                };
                Ok(Foot::Ground(z - depth, under))
            }
            other => Err(Lacking::Ground(other)),
        },
        (Some(_), None) | (None, _) => Err(match own {
            Some((b, level)) if base.is_none() => Lacking::Property(b.to_string(), level),
            _ => Lacking::Ground(Level::Unknown),
        }),
    }
}

pub fn laid(base: Option<Base>, ground: Option<&Ground>, datum: Option<Datum>, t: [XY; 3]) -> Result<Vec<[[f64; 3]; 3]>, Lacking> {
    match (base, ground) {
        (Some(_), Some(g)) => match g.level(datum) {
            Level::At(_) => g.lay(t).ok_or(Lacking::Ground(Level::Unknown)),
            other => Err(Lacking::Ground(other)),
        },
        _ => Err(Lacking::Ground(Level::Unknown)),
    }
}

pub fn at_ground(base: Option<Base>, ground: Option<&Ground>, datum: Option<Datum>, p: XY) -> Result<f64, Lacking> {
    match (base, ground) {
        (Some(_), Some(g)) => match g.level(datum) {
            Level::At(_) => g.at(p).ok_or(Lacking::Ground(Level::Unknown)),
            other => Err(Lacking::Ground(other)),
        },
        _ => Err(Lacking::Ground(Level::Unknown)),
    }
}

pub fn needed(kind: &Kind, bottom: Option<&str>, base: Option<Base>, language: &str) -> String {
    let property = bottom.map(|b| kind.property_name(b, language));
    let surface = base.map(|_| tr("een bestaand maaiveld in de tekening", "an existing ground surface in the drawing").to_string());
    match (property, surface) {
        (Some(p), Some(s)) => format!("{p} {} {s}", tr("of", "or")),
        (Some(p), None) => p,
        (None, Some(s)) => s,
        (None, None) => tr("een voethoogte in de soort", "a base level in the kind").into(),
    }
}
