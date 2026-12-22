use image::RgbaImage;

use super::downloads::{side_by_side, CONNECTIONS};
use super::http::{Caller, Error};
use super::site::{envelope, Site};
use crate::gis::crs::Placement;
use crate::lang::tr;

#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub id: String,
    pub resolution: f64,
    pub origin: [f64; 2],
    pub tile: [u32; 2],
    pub matrix: Option<[i64; 2]>,
}

pub struct TileGrid {
    pub crs: String,
    pub levels: Vec<Level>,
    pub blank_is_missing: bool,
    pub url: Box<dyn Fn(&Level, i64, i64) -> String + Send + Sync>,
}

pub struct Tiled {
    pub canvas: RgbaImage,
    pub crs: String,
    pub bbox: [f64; 4],
    pub pixel: f64,
    pub covered: f64,
    pub limited: bool,
    pub lacking: bool,
}

struct Range {
    columns: [i64; 2],
    rows: [i64; 2],
}

impl Level {
    fn span(&self) -> [f64; 2] {
        [self.tile[0] as f64 * self.resolution, self.tile[1] as f64 * self.resolution]
    }

    fn range(&self, b: [f64; 4]) -> Range {
        let [tw, th] = self.span();
        let mut columns = [((b[0] - self.origin[0]) / tw).floor() as i64, ((b[2] - self.origin[0]) / tw).floor() as i64];
        let mut rows = [((self.origin[1] - b[3]) / th).floor() as i64, ((self.origin[1] - b[1]) / th).floor() as i64];
        if let Some([width, height]) = self.matrix {
            columns = columns.map(|c| c.clamp(0, width - 1));
            rows = rows.map(|r| r.clamp(0, height - 1));
        }
        Range { columns, rows }
    }

    fn bbox(&self, r: &Range) -> [f64; 4] {
        let [tw, th] = self.span();
        [
            self.origin[0] + r.columns[0] as f64 * tw,
            self.origin[1] - (r.rows[1] + 1) as f64 * th,
            self.origin[0] + (r.columns[1] + 1) as f64 * tw,
            self.origin[1] - r.rows[0] as f64 * th,
        ]
    }
}

impl Range {
    fn count(&self) -> u64 {
        ((self.columns[1] - self.columns[0] + 1).max(0) * (self.rows[1] - self.rows[0] + 1).max(0)) as u64
    }
}

impl TileGrid {
    pub fn finest(&self) -> f64 {
        self.levels.iter().map(|l| l.resolution).fold(f64::INFINITY, f64::min)
    }

    fn sorted(mut self) -> Self {
        self.levels.sort_by(|a, b| b.resolution.total_cmp(&a.resolution));
        self
    }
}

const COARSER: f64 = 4.0;

const SPARSE: f64 = 0.25;

enum Stop {
    Cancelled,
    Refused(Error),
}

pub fn fetch(caller: &Caller, placement: &Placement, site: &Site, grid: TileGrid, resolution: f64, max_tiles: u32, progress: &dyn Fn(String)) -> Result<Tiled, Error> {
    let grid = grid.sorted();
    let levels = &grid.levels;
    if levels.is_empty() {
        return Err(tr("De tegeldienst noemt geen niveaus.", "The tile service names no levels.").into());
    }
    let b = envelope(site.bbox(), &placement.transformer(&site.crs, &grid.crs)?)?;
    let finest = grid.finest();
    let resolution = resolution * finest / super::raster::drawing_pitch(site, &grid.crs, finest)?;
    let mut i = levels.iter().position(|l| l.resolution <= resolution * 1.001).unwrap_or(levels.len() - 1);
    let wanted = i;
    while i > 0 && levels[i].range(b).count() > u64::from(max_tiles) {
        i -= 1;
    }
    let fitting = i;
    let mut best: Option<(f64, Tiled)> = None;
    let mut first = f64::INFINITY;
    loop {
        let level = &levels[i];
        let sparse = best.as_ref().is_some_and(|(share, _)| *share < SPARSE);
        if level.resolution > first * COARSER * 1.001 && !sparse {
            break;
        }
        let range = level.range(b);
        let (nx, ny) = ((range.columns[1] - range.columns[0] + 1) as u32, (range.rows[1] - range.rows[0] + 1) as u32);
        let mut canvas = RgbaImage::new(nx * level.tile[0], ny * level.tile[1]);
        let mut delivered = vec![false; (nx * ny) as usize];
        let total = nx * ny;
        let mut done = 0;
        let tiles = (range.rows[0]..=range.rows[1]).flat_map(|row| (range.columns[0]..=range.columns[1]).map(move |col| (row, col))).collect();
        let fetched = side_by_side(CONNECTIONS, tiles, |&(row, col)| {
            caller.get_image(&(grid.url)(level, row, col)).map(|bytes| image::load_from_memory(&bytes).ok().map(|t| t.to_rgba8()))
        }, |(row, col), tile| {
            if crate::things::stopping() {
                return Err(Stop::Cancelled);
            }
            done += 1;
            progress(format!("{} {done}/{total} ({} {})…", tr("Tegels ophalen", "Fetching tiles"), tr("niveau", "level"), level.id));
            match tile {
                Ok(Some(tile)) => {
                    let (x, y) = (col - range.columns[0], row - range.rows[0]);
                    delivered[(y as u32 * nx + x as u32) as usize] = true;
                    image::imageops::overlay(&mut canvas, &tile, x * level.tile[0] as i64, y * level.tile[1] as i64);
                }
                Err(e) if e.is_refused() => return Err(Stop::Refused(e)),
                _ => {}
            }
            Ok(Vec::new())
        });
        match fetched {
            Ok(()) => {}
            Err(Stop::Cancelled) => return Err(tr("Afgebroken.", "Cancelled.").into()),
            Err(Stop::Refused(e)) => return best.map(|(_, result)| result).ok_or(e),
        }
        let bbox = level.bbox(&range);
        let covered = coverage(canvas.dimensions(), bbox, b, |x, y| match grid.blank_is_missing {
            true => canvas.get_pixel(x, y)[3] > 0,
            false => delivered[(y / level.tile[1] * nx + x / level.tile[0]) as usize],
        });
        let tiled = Tiled { canvas, crs: grid.crs.clone(), bbox, pixel: level.resolution, covered, limited: fitting < wanted, lacking: i < fitting };
        if covered >= 1.0 {
            return Ok(tiled);
        }
        let better = match best.as_ref() {
            Some((share, _)) => covered > share + 0.01,
            None => covered > 0.0,
        };
        if better {
            first = first.min(level.resolution);
            best = Some((covered, tiled));
        }
        if i == 0 {
            break;
        }
        progress(format!("{} {} {}…", tr("Niveau", "Level"), level.id, tr("dekt dit gebied niet helemaal, een niveau grover", "does not cover this area fully, one level coarser")));
        i -= 1;
    }
    match best {
        Some((_, result)) => Ok(result),
        None => Err(tr("De tegeldienst heeft geen tegels voor dit gebied.", "The tile service has no tiles for this area.").into()),
    }
}

fn coverage((w, h): (u32, u32), bbox: [f64; 4], area: [f64; 4], filled: impl Fn(u32, u32) -> bool) -> f64 {
    let (sx, sy) = ((bbox[2] - bbox[0]) / f64::from(w), (bbox[3] - bbox[1]) / f64::from(h));
    let x0 = (((area[0] - bbox[0]) / sx).floor().max(0.0) as u32).min(w);
    let x1 = (((area[2] - bbox[0]) / sx).ceil().max(0.0) as u32).min(w);
    let y0 = (((bbox[3] - area[3]) / sy).floor().max(0.0) as u32).min(h);
    let y1 = (((bbox[3] - area[1]) / sy).ceil().max(0.0) as u32).min(h);
    let total = u64::from(x1.saturating_sub(x0)) * u64::from(y1.saturating_sub(y0));
    if total == 0 {
        return 0.0;
    }
    let inside = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| filled(x, y)).count();
    inside as f64 / total as f64
}

#[cfg(test)]
mod tests {
    #[test]
    fn coverage_counts_only_the_area() {
        let filled = |x: u32, _: u32| x < 2;
        assert_eq!(super::coverage((4, 2), [0.0, 0.0, 4.0, 2.0], [1.0, 0.0, 3.0, 2.0], filled), 0.5);
        assert_eq!(super::coverage((4, 2), [0.0, 0.0, 4.0, 2.0], [0.0, 0.0, 2.0, 2.0], filled), 1.0);
        assert_eq!(super::coverage((4, 2), [0.0, 0.0, 4.0, 2.0], [2.5, 0.5, 4.0, 2.0], filled), 0.0);
    }
}
