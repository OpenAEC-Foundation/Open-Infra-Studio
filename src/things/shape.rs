use ocs_plugin_api::host::codec::{EntityType, Vector3};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase", tag = "ring", content = "of")]
pub enum Ring {
    Outer,
    Hole(u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Geometry {
    Point([f64; 3]),
    Lines(Vec<Vec<[f64; 3]>>),
    Areas(Vec<Vec<Vec<[f64; 2]>>>),
}

impl Geometry {
    pub fn runs_past(&self, [x0, y0, x1, y1]: [f64; 4]) -> bool {
        let outside = |x: f64, y: f64| x < x0 || y < y0 || x > x1 || y > y1;
        match self {
            Self::Point([x, y, _]) => outside(*x, *y),
            Self::Lines(lines) => lines.iter().flatten().any(|p| outside(p[0], p[1])),
            Self::Areas(areas) => areas.iter().flatten().flatten().any(|p| outside(p[0], p[1])),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bind {
    None,
    RadiusHalfOf,
}

pub struct Part {
    pub entity: EntityType,
    pub part: u32,
    pub ring: Option<Ring>,
    pub path: bool,
}

pub fn parts(g: &Geometry, layer: &str, radius: Option<f64>) -> Vec<Part> {
    match g {
        Geometry::Point(p) => {
            let entity = match radius {
                Some(r) => crate::emit::marker([p[0], p[1]], layer, r, None),
                None => {
                    let mut e = EntityType::Point(ocs_plugin_api::host::codec::Point::from_coords(p[0], p[1], p[2]));
                    e.common_mut().layer = layer.into();
                    e
                }
            };
            vec![Part { entity, part: 0, ring: None, path: false }]
        }
        Geometry::Lines(lines) => lines
            .iter()
            .enumerate()
            .map(|(n, pts)| {
                let (entity, path) = if pts.len() == 2 {
                    let mut e = EntityType::Line(ocs_plugin_api::host::codec::Line::from_points(v3(pts[0]), v3(pts[1])));
                    e.common_mut().layer = layer.into();
                    (e, false)
                } else {
                    let xy: Vec<[f64; 2]> = pts.iter().map(|p| [p[0], p[1]]).collect();
                    (crate::emit::polyline(&xy, false, true, layer, 1.0, None), true)
                };
                Part { entity, part: n as u32, ring: None, path }
            })
            .collect(),
        Geometry::Areas(polygons) => {
            let mut out = Vec::new();
            for rings in polygons {
                let outer = out.len() as u32;
                for (i, ring) in rings.iter().enumerate() {
                    let mut pts = ring.clone();
                    if pts.len() > 1 && pts.first() == pts.last() {
                        pts.pop();
                    }
                    let part = out.len() as u32;
                    let ring = if i == 0 { Ring::Outer } else { Ring::Hole(outer) };
                    out.push(Part { entity: crate::emit::polyline(&pts, true, false, layer, 1.0, None), part, ring: Some(ring), path: false });
                }
            }
            out
        }
    }
}

fn v3(p: [f64; 3]) -> Vector3 {
    Vector3::new(p[0], p[1], p[2])
}

pub fn anchor(g: &Geometry) -> [f64; 2] {
    match g {
        Geometry::Point(p) => [p[0], p[1]],
        Geometry::Lines(lines) => {
            let l = &lines[0];
            let (a, b) = (l[l.len() / 2 - usize::from(l.len() % 2 == 0)], l[l.len() / 2]);
            [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
        }
        Geometry::Areas(polygons) => {
            let ring = &polygons[0][0];
            let n = ring.len().max(1) as f64;
            let s = ring.iter().fold([0.0, 0.0], |s, p| [s[0] + p[0], s[1] + p[1]]);
            [s[0] / n, s[1] / n]
        }
    }
}

pub fn fingerprint<'a>(entities: impl IntoIterator<Item = &'a EntityType>) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for e in entities {
        let print = entity_print(e);
        for b in print.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

fn micro(x: f64) -> i64 {
    (x * 1e6).round() as i64
}

pub fn entity_print(e: &EntityType) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |n: i64| {
        for b in n.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    match e {
        EntityType::Circle(c) => {
            mix(1);
            for x in [c.center.x, c.center.y, c.center.z, c.radius] {
                mix(micro(x));
            }
        }
        EntityType::Point(p) => {
            mix(2);
            for x in [p.location.x, p.location.y, p.location.z] {
                mix(micro(x));
            }
        }
        EntityType::Line(l) => {
            mix(3);
            for x in [l.start.x, l.start.y, l.start.z, l.end.x, l.end.y, l.end.z] {
                mix(micro(x));
            }
        }
        EntityType::LwPolyline(p) => {
            mix(4);
            mix(i64::from(p.is_closed));
            mix(micro(p.elevation));
            for v in &p.vertices {
                for x in [v.location.x, v.location.y, v.bulge] {
                    mix(micro(x));
                }
            }
        }
        other => mix(crate::bridge::geometry_print(other) as i64),
    }
    h
}

pub fn radius(e: &EntityType) -> Option<f64> {
    match e {
        EntityType::Circle(c) => Some(c.radius),
        _ => None,
    }
}

pub fn is_polyline(e: &EntityType) -> bool {
    matches!(e, EntityType::LwPolyline(_) | EntityType::Polyline(_) | EntityType::Polyline2D(_) | EntityType::Polyline3D(_))
}

pub fn is_fragment(e: &EntityType) -> bool {
    matches!(e, EntityType::Line(_) | EntityType::Arc(_))
}
