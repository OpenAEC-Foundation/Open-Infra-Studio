use std::collections::HashMap;


use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::form::{Encoding, Rgb24, Scheme};
use crate::sources::heights::{Coverage, Grids, Lattice, Raw};

pub struct Reader;

pub const HALF: f64 = 20_037_508.342_789_244;
const KEPT_TILES: usize = 256;
const TILE: usize = 256;
const MOST_TILES: usize = 256;

pub fn decode(rgb: &[u8], channels: usize, encoding: &Rgb24) -> Vec<f32> {
    rgb.chunks(channels).map(|p| {
        let x = (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]);
        let transparent = channels == 4 && p[3] == 0;
        if transparent || encoding.nodata == Some(x) {
            return f32::NAN;
        }
        let x = if encoding.signed && x >= 1 << 23 { f64::from(x) - f64::from(1u32 << 24) } else { f64::from(x) };
        (x * encoding.scale + encoding.offset) as f32
    }).collect()
}

pub fn pixel(z: u8) -> f64 {
    2.0 * HALF / (TILE as f64 * f64::from(1u32 << z))
}

pub fn zoom_for(cell: f64, lowest: u8, highest: u8) -> u8 {
    (lowest..=highest).find(|z| pixel(*z) <= cell * 1.0001).unwrap_or(highest)
}

pub fn url_of(template: &str, z: u8, x: u32, y: u32, scheme: Scheme) -> String {
    let y = match scheme {
        Scheme::Xyz => y,
        Scheme::Tms => (1u32 << z) - 1 - y,
    };
    template.replace("{z}", &z.to_string()).replace("{x}", &x.to_string()).replace("{y}", &y.to_string()).replace("{-y}", &((1u32 << z) - 1 - y).to_string())
}

struct Tiles {
    template: String,
    encoding: Rgb24,
    lowest: u8,
    highest: u8,
    scheme: Scheme,
    cache: HashMap<(u8, u32, u32), Option<Vec<f32>>>,
}

impl Tiles {
    fn tile(&mut self, server: &Server, z: u8, x: u32, y: u32) -> Result<Option<Vec<f32>>, Fault> {
        if let Some(t) = self.cache.get(&(z, x, y)) {
            return Ok(t.clone());
        }
        let tile = match server.get(&url_of(&self.template, z, x, y, self.scheme)) {
            Ok(f) if f.body.is_empty() => None,
            Ok(f) => {
                let image = image::load_from_memory(&f.body).map_err(|e| Fault::Failed(format!("{} · {e}", tr("geen leesbare hoogtetegel", "no readable height tile"))))?;
                if image.width() as usize != TILE || image.height() as usize != TILE {
                    return Err(Fault::Failed(format!("{}×{} px · {}", image.width(), image.height(), tr("een hoogtetegel moet 256 × 256 px zijn", "a height tile must be 256 × 256 px"))));
                }
                let rgba = image.to_rgba8();
                Some(decode(rgba.as_raw(), 4, &self.encoding))
            }
            Err(Fault::Answered { status, .. }) if (400..500).contains(&status) && !matches!(status, 407 | 429) => None,
            Err(other) => return Err(other),
        };
        if self.cache.len() >= KEPT_TILES {
            self.cache.clear();
        }
        self.cache.insert((z, x, y), tile.clone());
        Ok(tile)
    }
}

impl Coverage for Tiles {
    fn crs(&self) -> String {
        "EPSG:3857".into()
    }

    fn cell(&self) -> Option<f64> {
        Some(pixel(self.highest))
    }

    fn most(&self) -> usize {
        MOST_TILES * TILE * TILE
    }

    fn missing(&self) -> usize {
        self.cache.values().filter(|tile| tile.is_none()).count()
    }

    fn extent(&self) -> Option<[f64; 4]> {
        Some([-HALF, -HALF, HALF, HALF])
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let mut z = zoom_for(cell, self.lowest, self.highest);
        let range = |z: u8| {
            let span = pixel(z) * TILE as f64;
            let n = 1i64 << z;
            let col = |x: f64| (((x + HALF) / span).floor() as i64).clamp(0, n - 1);
            let row = |y: f64| (((HALF - y) / span).floor() as i64).clamp(0, n - 1);
            (col(b[0]), col(b[2]), row(b[3]), row(b[1]))
        };
        let mut r = range(z);
        while ((r.1 - r.0 + 1) * (r.3 - r.2 + 1)) as usize > MOST_TILES && z > self.lowest {
            z -= 1;
            r = range(z);
        }
        let (c0, c1, r0, r1) = r;
        let (w, h) = ((c1 - c0 + 1) as usize * TILE, (r1 - r0 + 1) as usize * TILE);
        let px = pixel(z);
        let at = Lattice { x0: -HALF + c0 as f64 * TILE as f64 * px, y1: HALF - r0 as f64 * TILE as f64 * px, dx: px, dy: px, w, h };
        let mut values = vec![f32::NAN; w * h];
        for ty in r0..=r1 {
            for tx in c0..=c1 {
                if server.cancelled() {
                    return Err(Fault::Cancelled);
                }
                let Some(tile) = self.tile(server, z, tx as u32, ty as u32)? else { continue };
                let (ox, oy) = ((tx - c0) as usize * TILE, (ty - r0) as usize * TILE);
                for row in 0..TILE {
                    let start = (oy + row) * w + ox;
                    values[start..start + TILE].copy_from_slice(&tile[row * TILE..(row + 1) * TILE]);
                }
            }
        }
        Ok(vec![Raw { at, z: values }])
    }
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        let form = server.form;
        let Some(Encoding::Rgb24(encoding)) = &form.encoding else {
            return Err(Fault::Failed(format!("encoding · {}", tr("hoogtetegels hebben encoding.rgb24 nodig: hoe de kleur een hoogte is", "height tiles need encoding.rgb24: how the colour is a height"))));
        };
        if !(form.url.contains("{z}") && form.url.contains("{x}") && (form.url.contains("{y}") || form.url.contains("{-y}"))) {
            return Err(Fault::Failed(format!("url · {}", tr("een tegeladres met {z}, {x} en {y}", "a tile address with {z}, {x} and {y}"))));
        }
        let tiles = form.tiles.clone().unwrap_or_default();
        Ok(Box::new(Tiles {
            template: form.url.clone(),
            encoding: encoding.clone(),
            lowest: tiles.min_zoom.unwrap_or(0),
            highest: tiles.max_zoom.unwrap_or(15),
            scheme: tiles.scheme.unwrap_or(Scheme::Xyz),
            cache: HashMap::new(),
        }))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("height_tiles · {}", tr("levert hoogtes, geen objecten; zet delivery op heights", "delivers heights, not objects; set delivery to heights")).into())
    }

    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        let lower = address.to_ascii_lowercase();
        let tiles = address.contains("{z}") && address.contains("{x}") && (address.contains("{y}") || address.contains("{-y}"));
        let heights = ["dem", "terrain", "elevation", "terrarium", "height", "hoogte"].iter().any(|w| lower.contains(w));
        (tiles && heights).then(|| (address.to_owned(), Some("tiles".to_owned())))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        Ok(vec![Offered { name: "tiles".into(), title: server.form.url.clone(), crs: vec!["EPSG:3857".into()], storage: Some("EPSG:3857".into()), ..Offered::default() }])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        Ok(Offered { name: server.layer.name.clone(), title: server.form.url.clone(), crs: vec!["EPSG:3857".into()], storage: Some("EPSG:3857".into()), ..Offered::default() })
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}
