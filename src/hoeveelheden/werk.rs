use std::collections::{BTreeMap, HashSet};
use std::f64::consts::PI;

use ocs_plugin_api::host::codec::{CadDocument, Handle};

use super::Row;
use crate::civiel::corridor;
use crate::civiel::terrein::{area_centroid, clip_to_triangle, minus_triangle, Tin};
use crate::lang::{tr, tr_format};

type XY = [f64; 2];

const SAND_UNDER_PIPE: f64 = 0.10;
const SAND_OVER_PIPE: f64 = 0.15;

#[derive(Clone)]
pub(super) struct Outline {
    pub ring: Vec<XY>,
    pub hole: bool,
}

impl Outline {
    pub(super) fn taken_off(self) -> Outline {
        Outline { hole: !self.hole, ..self }
    }
}

pub(super) struct Pipe {
    path: Vec<XY>,
    laid: Option<Laid>,
}

#[derive(Clone, Copy)]
struct Laid {
    outside: f64,
    underneath: [f64; 2],
    ground: [f64; 2],
}

impl Pipe {
    pub(super) fn new(fields: &BTreeMap<String, String>, path: Vec<XY>) -> Option<Pipe> {
        let is = |key: &str, value: &str| fields.get(key).is_some_and(|v| v == value);
        if !fields.contains_key("riool") || !is("rol", "leiding") || is("bestaand", "ja") || path.len() < 2 {
            return None;
        }
        let number = |key: &str| fields.get(key).and_then(|v| v.parse::<f64>().ok());
        let laid = || {
            let inside = number("binnendiameter").or_else(|| number("diameter"))? / 1000.0;
            let wall = number("wanddikte").unwrap_or(0.0) / 1000.0;
            let inverts = [number("bob_van")?, number("bob_naar")?];
            let covers = [number("dekking_van")?, number("dekking_naar")?];
            Some(Laid { outside: inside + 2.0 * wall, underneath: inverts.map(|z| z - wall), ground: [0, 1].map(|i| inverts[i] + inside + wall + covers[i]) })
        };
        Some(Pipe { laid: laid(), path })
    }

    fn along(&self, f: f64) -> Vec<(XY, f64, f64)> {
        let length: f64 = self.path.windows(2).map(|w| distance(w[0], w[1])).sum();
        let mut before = 0.0;
        let mut out = Vec::new();
        for w in self.path.windows(2) {
            let part = distance(w[0], w[1]);
            let steps = (part / f).ceil().clamp(1.0, 5000.0);
            for i in 0..steps as usize {
                let t = (i as f64 + 0.5) / steps;
                out.push(([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t], (before + part * t) / length, part / steps / f));
            }
            before += part;
        }
        out
    }
}

fn distance(a: XY, b: XY) -> f64 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn trench_width(outside: f64, depth: f64) -> f64 {
    let beside_the_pipe = match outside {
        d if d <= 0.225 => 0.40,
        d if d <= 0.350 => 0.50,
        d if d <= 0.700 => 0.70,
        d if d <= 1.200 => 0.85,
        _ => 1.00,
    };
    let to_stand_in = match depth {
        d if d < 1.0 => 0.0,
        d if d <= 1.75 => 0.80,
        d if d <= 4.0 => 0.90,
        _ => 1.00,
    };
    f64::max(outside + beside_the_pipe, to_stand_in)
}

#[derive(Default)]
struct Trench {
    length: f64,
    dig: f64,
    sand: f64,
    refill: f64,
}

impl Trench {
    fn add(&mut self, pipe: &Pipe, laid: Laid, undersides: &[Tin], f: f64) {
        let between = |ends: [f64; 2], t: f64| ends[0] + (ends[1] - ends[0]) * t;
        let depths: Vec<(f64, f64)> = pipe
            .along(f)
            .into_iter()
            .map(|(at, t, length)| {
                let top = undersides.iter().filter_map(|u| u.height(at)).map(|z| z / f).fold(between(laid.ground, t), f64::min);
                (length, (top - between(laid.underneath, t) + SAND_UNDER_PIPE).max(0.0))
            })
            .collect();
        let width = trench_width(laid.outside, depths.iter().map(|d| d.1).fold(0.0, f64::max));
        let bed = SAND_UNDER_PIPE + laid.outside + SAND_OVER_PIPE;
        for (length, depth) in depths {
            let filled = depth.min(bed);
            self.length += length;
            self.dig += length * width * depth;
            self.sand += length * (width * filled - PI / 4.0 * laid.outside.powi(2)).max(0.0);
            self.refill += length * width * (depth - filled);
        }
    }
}

fn earth(object: &str, material: &str, volume: f64) -> Row {
    Row { quantity_unit: "m3".into(), status: "N".into(), group: "GW".into(), object: object.into(), material: material.into(), volume: Some(volume), ..Default::default() }
}

fn area_within(outline: &Outline, footprints: &[Tin]) -> f64 {
    let extent = outline.ring.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
    let near = |tin: &Tin| -> Vec<[XY; 3]> { tin.triangles_near([extent[0], extent[1]], [extent[2], extent[3]]).into_iter().map(|t| tin.corners(t).map(|p| [p[0], p[1]])).collect() };
    let eps = 1e-9 * (extent[2] - extent[0]).max(extent[3] - extent[1]);
    let mut area = 0.0;
    for (i, tin) in footprints.iter().enumerate() {
        let earlier: Vec<[XY; 3]> = footprints[..i].iter().flat_map(near).collect();
        for triangle in near(tin) {
            let mut left = vec![clip_to_triangle(&outline.ring, triangle, eps)];
            for taken in &earlier {
                left = left.iter().flat_map(|part| minus_triangle(part, *taken, eps, eps)).collect();
            }
            area += left.iter().map(|part| area_centroid(part).0).sum::<f64>();
        }
    }
    area.abs()
}

pub(super) struct Drawn {
    pub undersides: Vec<(Handle, Tin)>,
    pub existing: Vec<(Row, Vec<Outline>)>,
    pub pipes: Vec<Pipe>,
}

pub(super) fn rows(doc: &CadDocument, drawn: Drawn, f: f64, counted: &dyn Fn(Handle) -> bool) -> (Vec<Row>, Vec<String>) {
    let (mut rows, mut notes) = (Vec::new(), Vec::new());
    let (with_build_up, undersides): (HashSet<Handle>, Vec<Tin>) = drawn.undersides.into_iter().unzip();
    match corridor::earthworks(doc) {
        Ok(corridors) => {
            let mut digging: BTreeMap<bool, [f64; 2]> = BTreeMap::new();
            for c in corridors {
                let built_up = c.drawn.iter().any(|h| with_build_up.contains(h));
                if !built_up && (c.has_build_up || !c.drawn.iter().any(|h| counted(*h))) {
                    continue;
                }
                match c.to_underside {
                    Some([cut, fill]) => {
                        let sum = digging.entry(!built_up).or_default();
                        sum[0] += cut;
                        sum[1] += fill;
                    }
                    None => notes.push(tr_format!(
                        "het grondwerk van {} ontbreekt: een eerdere versie tekende hem; teken de corridor opnieuw",
                        "the earthwork of {} is missing: an earlier version drew it; draw the corridor again",
                        c.corridor
                    )),
                }
            }
            for (surface_only, [cut, fill]) in digging {
                let to = if surface_only { tr("tot ontwerpoppervlak", "to design surface") } else { tr("tot onderkant opbouw", "to underside of build-up") };
                rows.extend([("ONTGRAVINGSVAK", cut), ("OPHOGING", fill)].into_iter().filter(|(_, v)| *v > 0.0).map(|(object, v)| earth(object, to, v)));
            }
        }
        Err(e) => notes.push(tr_format!("het grondwerk ontbreekt: {}", "the earthwork is missing: {}", e)),
    }
    let mut trench = Trench::default();
    let mut without_levels = 0;
    for pipe in &drawn.pipes {
        match pipe.laid {
            Some(laid) => trench.add(pipe, laid, &undersides, f),
            None => without_levels += 1,
        }
    }
    if trench.dig > 0.0 {
        let dug = earth("SLEUF", tr("ontgraven", "dig"), trench.dig);
        rows.push(Row { length: trench.length, ..dug });
        rows.push(earth("SLEUF", tr("zand rond de buis", "sand around the pipe"), trench.sand));
        rows.push(earth("SLEUF", tr("aanvullen boven het zand", "refill above the sand"), trench.refill));
        notes.push(
            tr(
                "de rioolsleuf is gerekend met rechte wanden, de kleinste breedte volgens NEN-EN 1610, 0,10 m zand onder en 0,15 m boven de buis, vanaf het maaiveld of de onderkant van de wegopbouw; putten zijn niet meegerekend",
                "the sewer trench is calculated with vertical sides, the least width of EN 1610, 0.10 m of sand under and 0.15 m over the pipe, from the ground or the underside of the road build-up; manhole pits are not included",
            )
            .into(),
        );
    }
    if without_levels > 0 {
        notes.push(tr_format!("{} rioolleidingen zonder BOB of dekking hebben geen sleuf in de lijst", "{} sewer pipes without inverts or cover have no trench in the list", without_levels));
    }
    let mut removed: BTreeMap<[String; 3], Row> = BTreeMap::new();
    for (row, outlines) in drawn.existing {
        let area: f64 = outlines.iter().map(|o| area_within(o, &undersides) * if o.hole { -1.0 } else { 1.0 }).sum::<f64>() / (f * f);
        if area < 0.005 {
            continue;
        }
        let known = removed.entry([row.layer.clone(), row.object.clone(), row.unstated.clone()]).or_insert_with(|| Row {
            quantity_unit: "m2".into(),
            layer: row.layer,
            status: "V".into(),
            discipline: row.discipline,
            group: row.group,
            object: row.object,
            unstated: row.unstated,
            material: tr("onder de nieuwe weg", "under the new road").into(),
            ..Default::default()
        });
        known.area += area;
    }
    rows.extend(removed.into_values());
    (rows, notes)
}
