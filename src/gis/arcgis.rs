use image::RgbaImage;

use super::http;
use super::site::{envelope, Site};
use crate::gis::crs::Placement;

pub fn is_tile_cache(url: &str) -> bool {
    (url.contains("/MapServer") || url.contains("/ImageServer")) && !url.contains("{z}")
}

struct Cache {
    base: String,
    crs: String,
    origin: [f64; 2],
    tile: [u32; 2],
    lods: Vec<(u32, f64)>,
}

fn cache(url: &str) -> Result<Cache, String> {
    let base = url.split('?').next().unwrap_or(url).trim_end_matches('/').to_string();
    let j = http::get_json(&format!("{base}?f=json"))?;
    let t = &j["tileInfo"];
    let wkid = t["spatialReference"]["latestWkid"].as_u64().or_else(|| t["spatialReference"]["wkid"].as_u64()).ok_or("ArcGIS: geen tegelcache (tileInfo ontbreekt)")?;
    let crs = match wkid {
        102100 | 102113 | 900913 => "EPSG:3857".to_string(),
        w => format!("EPSG:{w}"),
    };
    let lods: Vec<(u32, f64)> = t["lods"].as_array().into_iter().flatten().filter_map(|l| Some((l["level"].as_u64()? as u32, l["resolution"].as_f64()?))).collect();
    if lods.is_empty() {
        return Err("ArcGIS: tegelcache zonder niveaus".into());
    }
    Ok(Cache {
        base,
        crs,
        origin: [t["origin"]["x"].as_f64().unwrap_or(0.0), t["origin"]["y"].as_f64().unwrap_or(0.0)],
        tile: [t["cols"].as_u64().unwrap_or(256) as u32, t["rows"].as_u64().unwrap_or(256) as u32],
        lods,
    })
}

impl Cache {
    fn finest(&self) -> f64 {
        self.lods.iter().map(|(_, res)| *res).fold(f64::INFINITY, f64::min)
    }
}

pub fn finest_level(url: &str) -> Result<(String, f64), String> {
    let c = cache(url)?;
    let finest = c.finest();
    Ok((c.crs, finest))
}

const COARSER: f64 = 4.0;

const SPARSE: f64 = 0.25;

pub fn fetch(placement: &Placement, site: &Site, url: &str, resolution: f64, max_tiles: u32, progress: &dyn Fn(String)) -> Result<(RgbaImage, String, [f64; 4], f64), String> {
    let c = cache(url)?;
    let b = envelope(site.bbox(), &placement.transformer(&site.crs, &c.crs)?)?;
    let finest = c.finest();
    let resolution = resolution * finest / super::raster::drawing_pitch(site, &c.crs, finest)?;
    let mut i = c.lods.iter().position(|(_, r)| *r <= resolution).unwrap_or(c.lods.len() - 1);
    let range = |res: f64| {
        let (tw, th) = (c.tile[0] as f64 * res, c.tile[1] as f64 * res);
        let c0 = ((b[0] - c.origin[0]) / tw).floor() as i64;
        let c1 = ((b[2] - c.origin[0]) / tw).floor() as i64;
        let r0 = ((c.origin[1] - b[3]) / th).floor() as i64;
        let r1 = ((c.origin[1] - b[1]) / th).floor() as i64;
        (tw, th, c0, c1, r0, r1)
    };
    let count = |(_, _, c0, c1, r0, r1): (f64, f64, i64, i64, i64, i64)| ((c1 - c0 + 1) * (r1 - r0 + 1)) as u32;
    while i > 0 && count(range(c.lods[i].1)) > max_tiles {
        i -= 1;
    }
    let mut best: Option<(f64, (RgbaImage, String, [f64; 4], f64))> = None;
    let mut first = f64::INFINITY;
    loop {
        let (level, pixel) = c.lods[i];
        let sparse = best.as_ref().is_some_and(|(share, _)| *share < SPARSE);
        if pixel > first * COARSER * 1.001 && !sparse {
            break;
        }
        let (tw, th, c0, c1, r0, r1) = range(pixel);
        let (nx, ny) = ((c1 - c0 + 1) as u32, (r1 - r0 + 1) as u32);
        let mut canvas = RgbaImage::new(nx * c.tile[0], ny * c.tile[1]);
        let total = nx * ny;
        let mut done = 0;
        for row in r0..=r1 {
            for col in c0..=c1 {
                done += 1;
                progress(format!("Tegels ophalen {done}/{total} (niveau {level})…"));
                let bytes = match http::get_image(&format!("{}/tile/{level}/{row}/{col}", c.base)) {
                    Ok(bytes) => bytes,
                    Err(e) if http::is_refused(&e) => return best.map(|(_, result)| result).ok_or(e),
                    Err(_) => continue,
                };
                if let Ok(t) = image::load_from_memory(&bytes) {
                    image::imageops::overlay(&mut canvas, &t.to_rgba8(), (col - c0) * c.tile[0] as i64, (row - r0) * c.tile[1] as i64);
                }
            }
        }
        let bbox = [c.origin[0] + c0 as f64 * tw, c.origin[1] - (r1 + 1) as f64 * th, c.origin[0] + (c1 + 1) as f64 * tw, c.origin[1] - r0 as f64 * th];
        let covered = coverage(&canvas, bbox, b);
        if covered >= 1.0 {
            return Ok((canvas, c.crs, bbox, pixel));
        }
        let better = match best.as_ref() {
            Some((share, _)) => covered > share + 0.01,
            None => covered > 0.0,
        };
        if better {
            first = first.min(pixel);
            best = Some((covered, (canvas, c.crs.clone(), bbox, pixel)));
        }
        if i == 0 {
            break;
        }
        progress(format!("Niveau {level} {}…", crate::lang::tr("dekt dit gebied niet helemaal, een niveau grover", "does not cover this area fully, one level coarser")));
        i -= 1;
    }
    match best {
        Some((_, result)) => Ok(result),
        None => Err(crate::lang::tr("De tegelcache heeft geen tegels voor dit gebied.", "The tile cache has no tiles for this area.").into()),
    }
}

fn coverage(canvas: &RgbaImage, bbox: [f64; 4], area: [f64; 4]) -> f64 {
    let (w, h) = canvas.dimensions();
    let (sx, sy) = ((bbox[2] - bbox[0]) / f64::from(w), (bbox[3] - bbox[1]) / f64::from(h));
    let x0 = (((area[0] - bbox[0]) / sx).floor().max(0.0) as u32).min(w);
    let x1 = (((area[2] - bbox[0]) / sx).ceil().max(0.0) as u32).min(w);
    let y0 = (((bbox[3] - area[3]) / sy).floor().max(0.0) as u32).min(h);
    let y1 = (((bbox[3] - area[1]) / sy).ceil().max(0.0) as u32).min(h);
    let total = u64::from(x1.saturating_sub(x0)) * u64::from(y1.saturating_sub(y0));
    if total == 0 {
        return 0.0;
    }
    let opaque = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| canvas.get_pixel(x, y)[3] > 0).count();
    opaque as f64 / total as f64
}

#[cfg(test)]
mod tests {
    #[test]
    fn tile_cache_urls() {
        assert!(super::is_tile_cache("https://tiles.arcgis.com/tiles/nSZVuSZjHpEZZbRo/arcgis/rest/services/Historische_tijdreis_1900/MapServer"));
        assert!(!super::is_tile_cache("https://tile.openstreetmap.org/{z}/{x}/{y}.png"));
    }

    #[test]
    fn coverage_counts_only_the_area() {
        let mut canvas = image::RgbaImage::new(4, 2);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            canvas.put_pixel(x, y, image::Rgba([1, 2, 3, 255]));
        }
        assert_eq!(super::coverage(&canvas, [0.0, 0.0, 4.0, 2.0], [1.0, 0.0, 3.0, 2.0]), 0.5);
        assert_eq!(super::coverage(&canvas, [0.0, 0.0, 4.0, 2.0], [0.0, 0.0, 2.0, 2.0]), 1.0);
        assert_eq!(super::coverage(&canvas, [0.0, 0.0, 4.0, 2.0], [2.5, 0.5, 4.0, 2.0]), 0.0);
    }
}
