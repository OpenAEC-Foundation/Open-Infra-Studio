use std::path::Path;

use serde::Deserialize;

use super::crs::Projection;

type XY = [f64; 2];

const ON_THE_EDGE: f64 = 1e-9;

#[derive(Deserialize)]
struct Published {
    input_crs: String,
    output_crs: String,
    vertices_columns: Vec<String>,
    triangles_columns: Vec<String>,
    vertices: Vec<Vec<f64>>,
    triangles: Vec<Vec<usize>>,
}

pub struct Triangles {
    source: Side,
    target: Side,
    corners: Vec<[usize; 3]>,
}

struct Side {
    projection: Projection,
    points: Vec<XY>,
    cells: Cells,
}

struct Cells {
    west: f64,
    south: f64,
    width: f64,
    height: f64,
    across: usize,
    triangles: Vec<Vec<usize>>,
}

fn pick<T: Copy, const N: usize>(columns: &[String], wanted: [&str; N], rows: &[Vec<T>]) -> Option<Vec<[T; N]>> {
    let mut at = [0; N];
    for (place, name) in at.iter_mut().zip(wanted) {
        *place = columns.iter().position(|c| c == name)?;
    }
    rows.iter().map(|row| at.iter().all(|&i| i < row.len()).then(|| at.map(|i| row[i]))).collect()
}

fn bounds(points: impl Iterator<Item = XY>) -> [f64; 4] {
    points.fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

fn shares([a, b, c]: [XY; 3], p: XY) -> Option<[f64; 3]> {
    let twice_the_area = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    let first = ((b[1] - c[1]) * (p[0] - c[0]) + (c[0] - b[0]) * (p[1] - c[1])) / twice_the_area;
    let second = ((c[1] - a[1]) * (p[0] - c[0]) + (a[0] - c[0]) * (p[1] - c[1])) / twice_the_area;
    let shares = [first, second, 1.0 - first - second];
    shares.iter().all(|s| *s >= -ON_THE_EDGE).then_some(shares)
}

impl Triangles {
    pub fn read(path: &Path) -> Result<Triangles, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let published: Published = serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        let points = pick(&published.vertices_columns, ["source_x", "source_y", "target_x", "target_y"], &published.vertices).ok_or("vertices")?;
        let corners = pick(&published.triangles_columns, ["idx_vertex1", "idx_vertex2", "idx_vertex3"], &published.triangles).ok_or("triangles")?;
        if corners.is_empty() || corners.iter().flatten().any(|&i| i >= points.len()) {
            return Err("triangles".into());
        }
        let source = Side::new(&published.input_crs, points.iter().map(|p| [p[0], p[1]]).collect(), &corners)?;
        let target = Side::new(&published.output_crs, points.iter().map(|p| [p[2], p[3]]).collect(), &corners)?;
        Ok(Triangles { source, target, corners })
    }

    pub fn forward(&self, ll: XY) -> Option<XY> {
        self.carry(&self.source, &self.target, ll)
    }

    pub fn inverse(&self, ll: XY) -> Option<XY> {
        self.carry(&self.target, &self.source, ll)
    }

    fn carry(&self, from: &Side, to: &Side, ll: XY) -> Option<XY> {
        let p = from.projection.forward(ll).ok()?;
        let (corners, shares) = from.cells.around(p).iter().find_map(|&i| {
            let corners = self.corners[i];
            shares(corners.map(|c| from.points[c]), p).map(|shares| (corners, shares))
        })?;
        let there = [0, 1].map(|axis| corners.iter().zip(shares).map(|(&c, share)| to.points[c][axis] * share).sum());
        to.projection.inverse(there).ok()
    }
}

impl Side {
    fn new(crs: &str, points: Vec<XY>, corners: &[[usize; 3]]) -> Result<Side, String> {
        Ok(Side { projection: Projection::of(crs)?, cells: Cells::new(&points, corners), points })
    }
}

impl Cells {
    fn new(points: &[XY], corners: &[[usize; 3]]) -> Cells {
        let [west, south, east, north] = bounds(points.iter().copied());
        let across = (corners.len() as f64).sqrt().ceil() as usize;
        let mut cells = Cells { west, south, width: (east - west) / across as f64, height: (north - south) / across as f64, across, triangles: vec![Vec::new(); across * across] };
        for (i, triangle) in corners.iter().enumerate() {
            let [w, s, e, n] = bounds(triangle.iter().map(|&c| points[c]));
            let ((first_column, first_row), (last_column, last_row)) = (cells.cell([w, s]), cells.cell([e, n]));
            for row in first_row..=last_row {
                for column in first_column..=last_column {
                    cells.triangles[row * across + column].push(i);
                }
            }
        }
        cells
    }

    fn cell(&self, p: XY) -> (usize, usize) {
        let column = ((p[0] - self.west) / self.width) as usize;
        let row = ((p[1] - self.south) / self.height) as usize;
        (column.min(self.across - 1), row.min(self.across - 1))
    }

    fn around(&self, p: XY) -> &[usize] {
        let (column, row) = self.cell(p);
        &self.triangles[row * self.across + column]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_near_tampere_lies_where_proj_puts_it_and_comes_back() {
        let two_triangles_of_the_finnish_net = serde_json::json!({
            "input_crs": "EPSG:2393",
            "output_crs": "EPSG:3067",
            "vertices_columns": ["source_x", "source_y", "target_x", "target_y"],
            "triangles_columns": ["idx_vertex1", "idx_vertex2", "idx_vertex3"],
            "vertices": [
                [3315866.648, 6845311.982, 315770.877, 6842440.798],
                [3328751.317, 6858956.972, 328650.305, 6856080.344],
                [3331508.062, 6815679.557, 331406.187, 6812820.366],
                [3350128.987, 6828787.033, 350019.57, 6825922.741],
            ],
            "triangles": [[3, 0, 2], [3, 1, 0]],
        });
        let file = std::env::temp_dir().join(format!("ois-triangles-{}.json", std::process::id()));
        std::fs::write(&file, two_triangles_of_the_finnish_net.to_string()).unwrap();
        let read = super::super::shiftgrid::ShiftGrid::open("fi.json", &file);
        let _ = std::fs::remove_file(&file);
        let net = read.unwrap();
        let (old, new) = (Projection::of("EPSG:2393").unwrap(), Projection::of("EPSG:3067").unwrap());
        let near = |a: XY, b: XY| (a[0] - b[0]).hypot(a[1] - b[1]) < 0.001;
        for (kkj, by_proj_9_8_1) in [([3328000.0, 6825000.0], [327899.4788, 6822137.0481]), ([3331582.0, 6844352.0], [331479.9335, 6841481.2987])] {
            let there = new.forward(net.forward(old.inverse(kkj).unwrap()).unwrap()).unwrap();
            assert!(near(there, by_proj_9_8_1), "{kkj:?} → {there:?}");
            let back = old.forward(net.inverse(new.inverse(by_proj_9_8_1).unwrap()).unwrap()).unwrap();
            assert!(near(back, kkj), "{by_proj_9_8_1:?} → {back:?}");
        }
        assert!(net.forward(old.inverse([3500000.0, 7000000.0]).unwrap()).is_none());
    }
}
