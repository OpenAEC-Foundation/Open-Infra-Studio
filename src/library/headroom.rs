use uuid::Uuid;

use super::swept::{outlines, Swept};
use super::Vehicle;
use crate::bridge;
use crate::lang::{tr, tr_format, DecimalMark};
use crate::things::record::{Status, Value};
use crate::things::shape::Geometry;
use crate::things::views::{self, Shown};

type P = [f64; 2];

const TOUCHES: f64 = 1e-3;
const A_WAY_THROUGH: f64 = 0.5;
const NAMED: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Meeting {
    RunsInto,
    Under(f64),
}

pub struct Met {
    pub called: String,
    pub how: Meeting,
    pub height_is_assumed: bool,
}

fn around(points: impl Iterator<Item = P>) -> [f64; 4] {
    points.fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn apart(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] > b[2] || b[0] > a[2] || a[1] > b[3] || b[1] > a[3]
}

struct Footprint {
    corners: [P; 4],
    bounds: [f64; 4],
}

impl Footprint {
    fn of(corners: [P; 4]) -> Footprint {
        let turned: f64 = (0..4).map(|i| (corners[i], corners[(i + 1) % 4])).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum();
        let mut corners = corners;
        if turned < 0.0 {
            corners.reverse();
        }
        Footprint { corners, bounds: around(corners.into_iter()) }
    }

    fn lowest_within(&self, shape: &[[f64; 3]]) -> Option<f64> {
        let mut left = shape.to_vec();
        for i in 0..4 {
            let (a, b) = (self.corners[i], self.corners[(i + 1) % 4]);
            let length = (b[0] - a[0]).hypot(b[1] - a[1]).max(f64::MIN_POSITIVE);
            let inside = |p: [f64; 3]| ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) / length - TOUCHES;
            let mut kept = Vec::with_capacity(left.len() + 1);
            for (k, p) in left.iter().enumerate() {
                let q = left[(k + 1) % left.len()];
                let (dp, dq) = (inside(*p), inside(q));
                if dp >= 0.0 {
                    kept.push(*p);
                }
                if (dp >= 0.0) != (dq >= 0.0) {
                    kept.push([0, 1, 2].map(|c| p[c] + (q[c] - p[c]) * dp / (dp - dq)));
                }
            }
            left = kept;
        }
        left.into_iter().map(|p| p[2]).reduce(f64::min)
    }
}

fn lowest_over(path: &[Footprint], shapes: &[Vec<[f64; 3]>]) -> Option<f64> {
    shapes.iter().filter_map(|shape| {
        let bounds = around(shape.iter().map(|p| [p[0], p[1]]));
        path.iter().filter(|f| !apart(f.bounds, bounds)).filter_map(|f| f.lowest_within(shape)).reduce(f64::min)
    }).reduce(f64::min)
}

fn is_inside(p: P, polygon: &[Vec<P>]) -> bool {
    polygon.iter().flat_map(|ring| (0..ring.len()).map(move |i| (ring[i], ring[(i + 1) % ring.len()])))
        .filter(|(a, b)| (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])).count() % 2 == 1
}

fn crosses(path: &[Footprint], polygons: &[Vec<Vec<P>>]) -> bool {
    let edges: Vec<Vec<[f64; 3]>> = polygons.iter().flatten().flat_map(|ring| (0..ring.len()).map(move |i| [ring[i], ring[(i + 1) % ring.len()]].map(|p| [p[0], p[1], 0.0]).to_vec())).collect();
    lowest_over(path, &edges).is_some() || path.iter().flat_map(|f| f.corners).any(|p| polygons.iter().any(|polygon| is_inside(p, polygon)))
}

fn meeting(path: &[Footprint], building: &Shown, metres: f64) -> Option<Meeting> {
    let Geometry::Areas(polygons) = &building.geometry else { return None };
    let Some(model) = &building.model else { return crosses(path, polygons).then_some(Meeting::RunsInto) };
    let foot = model.triangles.iter().flatten().map(|p| p[2]).reduce(f64::min)?;
    let shapes: Vec<Vec<[f64; 3]>> = model.triangles.iter().map(|t| t.to_vec()).collect();
    let free = (lowest_over(path, &shapes)? - foot) / metres;
    Some(if free < A_WAY_THROUGH { Meeting::RunsInto } else { Meeting::Under(free) })
}

pub fn met_by(v: &Vehicle, s: &Swept, shown: &[Shown], unit_factor: f64) -> Vec<Met> {
    let path: Vec<Footprint> = outlines(v, s).into_iter().map(|quad| Footprint::of(quad.map(|p| p.map(|c| c * unit_factor)))).collect();
    let stands = |s: &&Shown| s.record.kind.split('@').next() == Some("building") && !s.record.status.iter().any(|(_, status)| *status == Status::Removed);
    shown.iter().filter(stands).filter_map(|building| {
        let how = meeting(&path, building, unit_factor)?;
        let called = building.record.origin.as_ref().and_then(|o| o.source.clone()).unwrap_or_else(|| short(building.id));
        let basis = building.record.properties.get("underpass_basis").and_then(|told| told.first()).map(|(_, value)| value);
        let height_is_assumed = matches!(basis, Some(Value::Text(basis)) if basis != "measured");
        Some(Met { called, how, height_is_assumed })
    }).collect()
}

fn short(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

pub fn buildings_near(v: &Vehicle, s: &Swept, unit_factor: f64) -> Result<Vec<Shown>, String> {
    let bounds = around(outlines(v, s).into_iter().flatten().map(|p| p.map(|c| c * unit_factor)));
    let near = bridge::query(serde_json::json!({"xdata_app": bridge::XDATA_APP, "layout": "Model", "bounds": bounds}))?;
    Ok(views::with_their_models(&bridge::document_of(near, &[])))
}

pub fn as_data(met: &[Met]) -> serde_json::Value {
    met.iter().map(|m| match m.how {
        Meeting::RunsInto => serde_json::json!({"gebouw": m.called, "raakt": true}),
        Meeting::Under(free) => serde_json::json!({"gebouw": m.called, "raakt": false, "vrije_hoogte_m": (free * 100.0).round() / 100.0, "hoogte_aangenomen": m.height_is_assumed}),
    }).collect()
}

fn said_of_a_passage(v: &Vehicle, m: &Met, free: f64) -> String {
    let (called, free_said) = (&m.called, metres(free));
    let vehicle = v.height.map_or_else(|| tr("de hoogte van dit voertuig is niet bekend", "the height of this vehicle is not known").to_owned(), |height| tr_format!("het voertuig is {} m hoog", "the vehicle is {} m high", metres(height)));
    if m.height_is_assumed {
        return tr_format!("Rijdt onder gebouw {called} door. Niet gemeten: de bron neemt een vrije hoogte van {free_said} m aan; {vehicle}. Meet de doorgang op", "Passes under building {called}. Not measured: the source assumes {free_said} m of headroom; {vehicle}. Measure the passage");
    }
    if v.height.is_some_and(|height| height >= free) {
        return tr_format!("PAST NIET onder gebouw {called}: vrije hoogte {free_said} m volgens het 3D-model, {vehicle}", "DOES NOT FIT under building {called}: {free_said} m of headroom by the 3D model, {vehicle}");
    }
    tr_format!("Rijdt onder gebouw {called} door: vrije hoogte {free_said} m volgens het 3D-model, {vehicle}", "Passes under building {called}: {free_said} m of headroom by the 3D model, {vehicle}")
}

fn metres(length: f64) -> String {
    format!("{length:.2}").with_decimal_mark()
}

fn named(met: &[&Met]) -> String {
    let more = met.len().saturating_sub(NAMED);
    let first = met.iter().take(NAMED).map(|m| m.called.as_str()).collect::<Vec<_>>().join(", ");
    if more == 0 { first } else { format!("{first} +{more}") }
}

pub fn said(v: &Vehicle, met: &[Met]) -> Vec<String> {
    let into: Vec<&Met> = met.iter().filter(|m| m.how == Meeting::RunsInto).collect();
    let mut said = Vec::new();
    if !into.is_empty() {
        said.push(tr_format!("RAAKT {} {}: {}", "HITS {} {}: {}", into.len(), if into.len() == 1 { tr("gebouw", "building") } else { tr("gebouwen", "buildings") }, named(&into)));
    }
    said.extend(met.iter().filter_map(|m| match m.how {
        Meeting::Under(free) => Some(said_of_a_passage(v, m, free)),
        Meeting::RunsInto => None,
    }));
    said
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::library::swept::drive;
    use crate::things::body::Model;

    fn faced(z: f64, [x0, y0, x1, y1]: [f64; 4]) -> [[[f64; 3]; 3]; 2] {
        [[[x0, y0, z], [x1, y0, z], [x1, y1, z]], [[x0, y0, z], [x1, y1, z], [x0, y1, z]]]
    }

    fn wall([x0, y0, x1, y1]: [f64; 4], low: f64, high: f64) -> [[[f64; 3]; 3]; 2] {
        [[[x0, y0, low], [x1, y1, low], [x1, y1, high]], [[x0, y0, low], [x1, y1, high], [x0, y0, high]]]
    }

    #[test]
    fn a_path_goes_under_a_passage_and_runs_into_the_walls_beside_it() {
        let v = crate::library::vehicles().iter().find(|v| v.category == "car").unwrap();
        let outline = [[[20.0, -20.0], [30.0, -20.0], [30.0, 20.0], [20.0, 20.0]].to_vec()].to_vec();
        let mut triangles = Vec::new();
        for beside in [[20.0, -20.0, 30.0, -3.0], [20.0, 3.0, 30.0, 20.0]] {
            let [x0, y0, x1, y1] = beside;
            triangles.extend(faced(7.0, beside));
            triangles.extend([[x0, y0, x1, y0], [x1, y0, x1, y1], [x1, y1, x0, y1], [x0, y1, x0, y0]].into_iter().flat_map(|edge| wall(edge, 7.0, 16.0)));
        }
        triangles.extend(faced(11.2, [20.0, -3.0, 30.0, 3.0]));
        triangles.extend(faced(16.0, [20.0, -20.0, 30.0, 20.0]));
        let building = |model| Shown { id: Uuid::nil(), stored: Uuid::nil(), record: crate::things::record::Record::new("building@3"), geometry: Geometry::Areas(vec![outline.clone()]), length: 0.0, area: 0.0, model };
        let model = Some(Arc::new(Model { datum: None, triangles }));
        let met = |y: f64, model: &Option<Arc<Model>>| {
            let s = drive(v, &[[0.0, y], [50.0, y]], 0.1, 0.0).unwrap();
            met_by(v, &s, &[building(model.clone())], 1.0).pop().map(|m| m.how)
        };
        let Some(Meeting::Under(free)) = met(0.0, &model) else { panic!("{:?}", met(0.0, &model)) };
        assert!((free - 4.2).abs() < 1e-9, "{free}");
        assert_eq!(met(3.0, &model), Some(Meeting::RunsInto));
        assert_eq!(met(25.0, &model), None);
        assert_eq!(met(0.0, &None), Some(Meeting::RunsInto));
    }
}
