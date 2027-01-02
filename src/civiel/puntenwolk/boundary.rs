use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, Triangulation};

use super::terrein::{area_centroid, Plane, Tin, VertexJoin};
use super::{bounds, tr, P3, XY};
use crate::gis::vector::{inside, segment_distance, Rect};

pub(in crate::civiel) struct Boundary {
    pub(in crate::civiel) ring: Vec<XY>,
    bottom: f64,
    step: f64,
    rows: Vec<Vec<usize>>,
    pub(super) margin: f64,
    precision: f64,
    pub area: f64,
}

pub(super) enum Cut {
    Terrain(Tin),
    Excess(usize),
}

struct Corner(P3);

impl HasPosition for Corner {
    type Scalar = f64;

    fn position(&self) -> Point2<f64> {
        Point2::new(self.0[0], self.0[1])
    }
}

fn xy(p: P3) -> XY {
    [p[0], p[1]]
}

fn cross(a: XY, b: XY, p: XY) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

fn invalid() -> String {
    tr("kies een gesloten omtrek met een oppervlakte", "choose a closed outline that encloses an area").into()
}

impl Boundary {
    pub fn new(mut ring: Vec<XY>, units: f64, coordinates: impl Fn(XY) -> XY) -> Result<Self, String> {
        let close = |a: XY, b: XY| (a[0] - b[0]).hypot(a[1] - b[1]) < 0.001 * units;
        ring.dedup_by(|a, b| close(*a, *b));
        while ring.len() > 1 && close(ring[0], ring[ring.len() - 1]) {
            ring.pop();
        }
        let area = area_centroid(&ring).0.abs();
        if !area.is_finite() || ring.len() < 3 {
            return Err(invalid());
        }
        let [_, bottom, _, top] = bounds(&ring);
        let count = ring.len().min(512);
        let step = (top - bottom) / count as f64;
        let mut outline = Self { ring, bottom, step, rows: vec![Vec::new(); count], margin: 0.0, precision: 1e-8 * units, area };
        let n = outline.ring.len();
        for i in 0..n {
            let [a, b] = outline.edge(i);
            let rect = bounds(&[a, b]);
            for (j, [c, d]) in outline.overlapping(rect) {
                if j + 1 == i || (i + 1) % n == j {
                    continue;
                }
                let (s, t) = (cross(a, b, c), cross(a, b, d));
                if s * t <= 0.0 && cross(c, d, a) * cross(c, d, b) <= 0.0 {
                    let at = if s == t {
                        [c, d].into_iter().find(|&p| inside(p, rect)).unwrap_or(a)
                    } else {
                        [0, 1].map(|k| c[k] + s / (s - t) * (d[k] - c[k]))
                    };
                    let [x, y] = coordinates(at);
                    return Err(trf!("de omtrek kruist of raakt zichzelf bij {:.3}, {:.3}", "the outline crosses or touches itself near {:.3}, {:.3}", x, y));
                }
            }
            for row in outline.row(rect[1])..=outline.row(rect[3]) {
                outline.rows[row].push(i);
            }
        }
        if area == 0.0 {
            return Err(invalid());
        }
        Ok(outline)
    }

    fn row(&self, y: f64) -> usize {
        (((y - self.bottom) / self.step) as usize).min(self.rows.len() - 1)
    }

    fn edge(&self, i: usize) -> [XY; 2] {
        [self.ring[i], self.ring[(i + 1) % self.ring.len()]]
    }

    fn overlapping(&self, [x, y, u, v]: Rect) -> impl Iterator<Item = (usize, [XY; 2])> + '_ {
        let start = self.row(y);
        (start..=self.row(v)).flat_map(move |row| {
            self.rows[row].iter().filter_map(move |&i| {
                let [a, b] = self.edge(i);
                let low = a[1].min(b[1]);
                (a[0].min(b[0]) <= u && a[0].max(b[0]) >= x && low <= v && a[1].max(b[1]) >= y
                    && (row == start || self.row(low) == row)).then_some((i, [a, b]))
            })
        })
    }

    pub fn contains_half_open(&self, p: XY) -> bool {
        let mut inside = false;
        for &i in &self.rows[self.row(p[1])] {
            if crate::gis::vector::crosses_ray(p, self.edge(i)) {
                inside = !inside;
            }
        }
        inside
    }

    pub fn includes(&self, p: P3) -> bool {
        let [x, y] = xy(p);
        let mut inside = false;
        let eps = self.precision;
        for (_, [a, b]) in self.overlapping([x - eps, y - eps, f64::MAX, y + eps]) {
            let side = cross(a, b, [x, y]);
            if x >= a[0].min(b[0]) - eps && side.abs() <= eps * (a[0] - b[0]).hypot(a[1] - b[1]) {
                return true;
            }
            if (a[1] > y) != (b[1] > y) && (side > 0.0) == (b[1] > a[1]) {
                inside = !inside;
            }
        }
        inside
    }

    pub fn near(&self, p: P3) -> bool {
        let [x, y] = xy(p);
        let m = self.margin;
        self.overlapping([x - m, y - m, x + m, y + m]).any(|(_, [a, b])| segment_distance([x, y], a, b) <= m)
    }

    pub(super) fn cut(&self, faces: &[[P3; 3]], limit: usize) -> Result<Cut, String> {
        let mut out = Vec::with_capacity(faces.len());
        for &face in faces {
            let mut pieces = self.overlapping(bounds(&face.map(xy))).filter_map(|(_, edge)| clip(edge, face, self.precision)).peekable();
            if pieces.peek().is_none() {
                if self.includes(centre(face)) {
                    out.push(face);
                }
            } else {
                self.split(face, pieces, &mut out)?;
            }
            if out.len() > limit + limit / 2 {
                break;
            }
        }
        if out.len() > limit {
            return Ok(Cut::Excess(out.len() - limit));
        }
        Tin::joined(&out, VertexJoin::Micrometre).map(Cut::Terrain).ok_or_else(|| tr("geen terrein binnen de omtrek", "no terrain inside the boundary").into())
    }

    fn split(&self, face: [P3; 3], pieces: impl Iterator<Item = [P3; 2]>, out: &mut Vec<[P3; 3]>) -> Result<(), String> {
        let mut mesh = ConstrainedDelaunayTriangulation::<Corner>::new();
        let insert = |mesh: &mut ConstrainedDelaunayTriangulation<Corner>, p| mesh.insert(Corner(p)).map_err(|_| invalid());
        for p in face {
            insert(&mut mesh, p)?;
        }
        for [a, b] in pieces {
            let i = insert(&mut mesh, a)?;
            let j = insert(&mut mesh, b)?;
            if i != j && mesh.try_add_constraint(i, j).is_empty() {
                return Err(invalid());
            }
        }
        for part in mesh.inner_faces() {
            let t = part.vertices().map(|v| v.data().0);
            if self.includes(centre(t)) && !(0..3).any(|i| {
                let (a, b) = (xy(face[i]), xy(face[(i + 1) % 3]));
                let eps = self.precision * (a[0] - b[0]).hypot(a[1] - b[1]);
                t.iter().all(|&p| cross(a, b, xy(p)).abs() <= eps)
            }) {
                out.push(t);
            }
        }
        Ok(())
    }
}

fn centre([a, b, c]: [P3; 3]) -> P3 {
    [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0, 0.0]
}

fn clip([a, b]: [XY; 2], face: [P3; 3], precision: f64) -> Option<[P3; 2]> {
    let plane = Plane::of(face);
    let corners = [[a[0], a[1], plane.z(a)], [b[0], b[1], plane.z(b)]];
    let mut ends = corners;
    let mut range = [0.0, 1.0];
    for i in 0..3 {
        let (p, q, r) = (face[i], face[(i + 1) % 3], face[(i + 2) % 3]);
        let (p, q) = if p < q { (p, q) } else { (q, p) };
        let sign = cross(xy(p), xy(q), xy(r)).signum();
        let length = (p[0] - q[0]).hypot(p[1] - q[1]);
        let eps = precision * length;
        let (u, v) = (sign * cross(xy(p), xy(q), a), sign * cross(xy(p), xy(q), b));
        if u < -eps && v < -eps {
            return None;
        }
        if u <= eps && v <= eps {
            let mut touching = corners.into_iter().filter(|&corner| {
                xy(corner) != xy(p) && xy(corner) != xy(q) && segment_distance(xy(corner), xy(p), xy(q)) <= precision
            });
            let first = touching.next()?;
            return Some([first, touching.next().unwrap_or(first)]);
        }
        if u >= -eps && v >= -eps {
            continue;
        }
        let t = u / (u - v);
        let j = usize::from(v <= 0.0);
        if (j == 0 && t >= range[0]) || (j == 1 && t <= range[1]) {
            range[j] = t;
            let (s, e) = (cross(a, b, xy(p)), cross(a, b, xy(q)));
            let f = (s / (s - e)).clamp(0.0, 1.0);
            ends[j] = if f * length <= precision {
                p
            } else if (1.0 - f) * length <= precision {
                q
            } else {
                [0, 1, 2].map(|k| p[k] + f * (q[k] - p[k]))
            };
        }
    }
    (range[0] < range[1] && xy(ends[0]) != xy(ends[1])).then_some(ends)
}
