use std::collections::BTreeMap;
use std::sync::Mutex;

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
    pub matrix: Option<TileWindow>,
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
    pub lacking: bool,
    pub broke: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileRange {
    pub columns: [i64; 2],
    pub rows: [i64; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileWindow {
    pub extent: TileRange,
    pub available: TileRange,
}

impl Level {
    fn span(&self) -> [f64; 2] {
        [self.tile[0] as f64 * self.resolution, self.tile[1] as f64 * self.resolution]
    }

    pub(crate) fn tile_range(&self, b: [f64; 4]) -> TileRange {
        let [tw, th] = self.span();
        let indices = |min: f64, max: f64| {
            let from = min.floor() as i64;
            [from, ((max.ceil() - 1.0) as i64).max(from)]
        };
        TileRange {
            columns: indices((b[0] - self.origin[0]) / tw, (b[2] - self.origin[0]) / tw),
            rows: indices((self.origin[1] - b[3]) / th, (self.origin[1] - b[1]) / th),
        }
    }

    fn range(&self, b: [f64; 4]) -> Option<TileWindow> {
        let request = self.tile_range(b);
        Some(match self.matrix {
            Some(m) => TileWindow { extent: request.intersection(&m.extent)?, available: request.intersection(&m.available)? },
            None => TileWindow { extent: request, available: request },
        })
    }

    fn bbox(&self, r: &TileRange) -> [f64; 4] {
        let [tw, th] = self.span();
        [
            self.origin[0] + r.columns[0] as f64 * tw,
            self.origin[1] - (r.rows[1] + 1) as f64 * th,
            self.origin[0] + (r.columns[1] + 1) as f64 * tw,
            self.origin[1] - r.rows[0] as f64 * th,
        ]
    }
}

impl TileRange {
    pub fn intersection(&self, other: &Self) -> Option<Self> {
        let overlap = |a: [i64; 2], b: [i64; 2]| {
            let (lo, hi) = (a[0].max(b[0]), a[1].min(b[1]));
            (lo <= hi).then_some([lo, hi])
        };
        Some(Self { columns: overlap(self.columns, other.columns)?, rows: overlap(self.rows, other.rows)? })
    }

    fn count(&self) -> u64 {
        ((self.columns[1] - self.columns[0] + 1).max(0) * (self.rows[1] - self.rows[0] + 1).max(0)) as u64
    }
}

impl TileGrid {
    pub fn finest(&self) -> f64 {
        self.levels.iter().map(|l| l.resolution).fold(f64::INFINITY, f64::min)
    }

    fn available(&self, area: [f64; 4]) -> Result<Vec<(&Level, TileWindow)>, String> {
        let mut levels: Vec<_> = self.levels.iter().filter(|l| l.resolution.is_finite() && l.resolution > 0.0 && !l.tile.contains(&0))
            .filter_map(|l| Some((l, l.range(area)?))).collect();
        if levels.is_empty() {
            return Err(tr("De tegeldienst heeft geen tegels voor dit gebied.", "The tile service has no tiles for this area.").into());
        }
        levels.sort_by(|(a, _), (b, _)| b.resolution.total_cmp(&a.resolution));
        Ok(levels)
    }

    pub(crate) fn at_centre(&self, bbox: [f64; 4]) -> Result<(String, &Level), String> {
        let [w, s, e, n] = bbox;
        let (x, y) = ((w + e) / 2.0, (s + n) / 2.0);
        let mut levels = self.available([x, y, x, y]).or_else(|_| self.available(bbox))?;
        let (level, TileWindow { available: range, .. }) = levels.pop().unwrap();
        Ok(((self.url)(level, range.rows[0], range.columns[0]), level))
    }

    pub fn plan(&self, site: &Site, resolution: f64, max_tiles: u32) -> Result<TilePlan, String> {
        let area = envelope(site.bbox(), &crate::gis::crs::Transformer::new(&site.crs, &self.crs)?)?;
        let levels = self.available(area)?;
        let finest = self.finest();
        let pitch = super::raster::drawing_pitch(site, &self.crs, finest)? / finest;
        let (at, limited) = fitting_level(&levels, resolution / pitch, max_tiles);
        let (level, range) = levels[at];
        let tiles = range.available.count();
        Ok(TilePlan { pitch: level.resolution * pitch, canvas_tiles: range.extent.count(), tiles, pixels: tiles * u64::from(level.tile[0]) * u64::from(level.tile[1]), limited })
    }
}

pub fn finest_here(caller: &Caller, grid: &TileGrid, site: &Site) -> Result<f64, String> {
    static KNOWN: Mutex<BTreeMap<String, f64>> = Mutex::new(BTreeMap::new());
    let to_grid = crate::gis::crs::Transformer::new(&site.crs, &grid.crs)?;
    let [e, n] = to_grid.apply([site.origin_e, site.origin_n])?;
    let mut levels = grid.available([e, n, e, n]).or_else(|_| grid.available(envelope(site.bbox(), &to_grid)?))?;
    levels.reverse();
    let address = |(level, TileWindow { available: at, .. }): &(&Level, TileWindow)| (grid.url)(level, at.rows[0], at.columns[0]);
    let first = address(&levels[0]);
    if let Some(known) = KNOWN.lock().unwrap().get(&first) {
        return Ok(*known);
    }
    let missing = |level: &(&Level, TileWindow)| match caller.get_image(&address(level)) {
        Ok(bytes) => grid.blank_is_missing && image::load_from_memory(&bytes).is_ok_and(|tile| tile.to_rgba8().pixels().all(|p| p[3] == 0)),
        Err(e) => e.is_missing(),
    };
    let lacking = if missing(&levels[0]) { levels.partition_point(missing) } else { 0 };
    let here = levels.get(lacking).unwrap_or(&levels[0]).0.resolution;
    KNOWN.lock().unwrap().insert(first, here);
    Ok(here)
}

fn fitting_level(levels: &[(&Level, TileWindow)], resolution: f64, max_tiles: u32) -> (usize, bool) {
    let wanted = levels.iter().position(|(l, _)| l.resolution <= resolution * 1.001).unwrap_or(levels.len() - 1);
    let fits = |i: &usize| levels[*i].1.extent.count() <= u64::from(max_tiles);
    let fitting = (0..=wanted).rev().find(fits).unwrap_or(0);
    (fitting, fitting < wanted)
}

pub struct TilePlan {
    pub pitch: f64,
    pub canvas_tiles: u64,
    pub tiles: u64,
    pub pixels: u64,
    pub limited: bool,
}

const COARSER: f64 = 4.0;

const SPARSE: f64 = 0.25;

enum Stop {
    Cancelled,
    Refused(Error),
}

pub fn fetch(caller: &Caller, placement: &Placement, site: &Site, grid: TileGrid, resolution: f64, max_tiles: u32, progress: &dyn Fn(String)) -> Result<Tiled, Error> {
    let b = envelope(site.bbox(), &placement.transformer(&site.crs, &grid.crs)?)?;
    let levels = grid.available(b)?;
    let finest = grid.finest();
    let resolution = resolution * finest / super::raster::drawing_pitch(site, &grid.crs, finest)?;
    let (fitting, _) = fitting_level(&levels, resolution, max_tiles);
    let mut i = fitting;
    let mut best: Option<(f64, Tiled)> = None;
    let mut first = f64::INFINITY;
    let mut broke = None;
    loop {
        let (level, TileWindow { extent: range, available }) = levels[i];
        let sparse = best.as_ref().is_some_and(|(share, _)| *share < SPARSE);
        if level.resolution > first * COARSER * 1.001 && !sparse {
            break;
        }
        let (nx, ny) = ((range.columns[1] - range.columns[0] + 1) as u32, (range.rows[1] - range.rows[0] + 1) as u32);
        let mut canvas = RgbaImage::new(nx * level.tile[0], ny * level.tile[1]);
        let mut delivered = vec![false; (nx * ny) as usize];
        let total = available.count();
        let mut done = 0;
        let tiles = (available.rows[0]..=available.rows[1]).flat_map(|row| (available.columns[0]..=available.columns[1]).map(move |col| (row, col))).collect();
        let fetched = side_by_side(CONNECTIONS, tiles, |&(row, col)| {
            caller.get_image(&(grid.url)(level, row, col)).map(|bytes| (!bytes.is_empty()).then(|| super::raster::decode(&bytes)))
        }, |(row, col), tile| {
            if crate::things::stopping() {
                return Err(Stop::Cancelled);
            }
            done += 1;
            progress(format!("{} {done}/{total} ({} {})…", tr("Tegels ophalen", "Fetching tiles"), tr("niveau", "level"), level.id));
            match tile {
                Ok(Some(Err(why))) => broke = Some(why),
                Ok(Some(Ok(tile))) => {
                    let (x, y) = (col - range.columns[0], row - range.rows[0]);
                    delivered[(y as u32 * nx + x as u32) as usize] = true;
                    image::imageops::overlay(&mut canvas, &tile, x * level.tile[0] as i64, y * level.tile[1] as i64);
                }
                Err(e) if e.is_refused() => return Err(Stop::Refused(e)),
                Err(e) if !e.is_missing() => broke = Some(e.to_string()),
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
        let in_grid = coverage(canvas.dimensions(), bbox, b, |x, y| match grid.blank_is_missing {
            true => canvas.get_pixel(x, y)[3] > 0,
            false => delivered[(y / level.tile[1] * nx + x / level.tile[0]) as usize],
        });
        let covered = in_grid * grid_share(bbox, b);
        let tiled = Tiled { canvas, crs: grid.crs.clone(), bbox, pixel: level.resolution, covered, lacking: i < fitting, broke: broke.clone() };
        if in_grid >= 1.0 {
            return Ok(tiled);
        }
        let better = match best.as_ref() {
            Some((share, _)) => in_grid > share + 0.01,
            None => in_grid > 0.0,
        };
        if better {
            first = first.min(level.resolution);
            best = Some((in_grid, tiled));
        }
        if i == 0 {
            break;
        }
        progress(format!("{} {} {}…", tr("Niveau", "Level"), level.id, tr("dekt dit gebied niet helemaal, een niveau grover", "does not cover this area fully, one level coarser")));
        i -= 1;
    }
    match best {
        Some((_, result)) => Ok(Tiled { broke, ..result }),
        None => Err(tr("De tegeldienst heeft geen tegels voor dit gebied.", "The tile service has no tiles for this area.").into()),
    }
}

fn grid_share(bbox: [f64; 4], area: [f64; 4]) -> f64 {
    let fraction = |lo: usize, hi: usize| {
        let span = area[hi] - area[lo];
        if span > 0.0 { (area[hi].min(bbox[hi]) - area[lo].max(bbox[lo])).max(0.0) / span } else { 1.0 }
    };
    fraction(0, 2) * fraction(1, 3)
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
