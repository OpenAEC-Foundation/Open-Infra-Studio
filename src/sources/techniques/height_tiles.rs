use std::collections::{BTreeSet, HashMap};

use crate::gis::http::{self, Fetched};
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::form::{Encoding, Rgb24, Scheme};
use crate::sources::heights::{Coverage, Grids, Lattice, Raw, Tile, Tiling, Wanted};

pub struct Reader;

pub const HALF: f64 = 20_037_508.342_789_244;
const KEPT_TILES: usize = 256;
const TILE: usize = 256;
const MOST_TILES: usize = 256;

type Place = (u8, u32, u32);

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
    cache: HashMap<Place, Option<Vec<f32>>>,
    failed: Option<(Place, Fault)>,
}

fn tiling_at(z: u8) -> Tiling {
    Tiling { west: -HALF, north: HALF, side: pixel(z) * TILE as f64, pixel: pixel(z), across: 1 << z }
}

impl Tiles {
    fn decoded(&self, answer: Result<Fetched, Fault>) -> Result<Option<Vec<f32>>, Fault> {
        match answer {
            Ok(f) if f.body.is_empty() => Ok(None),
            Ok(f) => {
                let image = image::load_from_memory(&f.body).map_err(|e| Fault::Failed(format!("{} · {e}", tr("geen leesbare hoogtetegel", "no readable height tile"))))?;
                if image.width() as usize != TILE || image.height() as usize != TILE {
                    return Err(Fault::Failed(format!("{}×{} px · {}", image.width(), image.height(), tr("een hoogtetegel moet 256 × 256 px zijn", "a height tile must be 256 × 256 px"))));
                }
                let rgba = image.to_rgba8();
                Ok(Some(decode(rgba.as_raw(), 4, &self.encoding)))
            }
            Err(Fault::Answered { status, .. }) if (400..500).contains(&status) && !matches!(status, 407 | 429) && !http::asks_to_try_again(status) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn fetch(&mut self, server: &Server, places: &BTreeSet<Place>) -> Result<(), Fault> {
        let missing: Vec<Place> = places.iter().copied().filter(|place| !self.cache.contains_key(place)).collect();
        if self.cache.len() + missing.len() > KEPT_TILES {
            self.cache.retain(|place, _| places.contains(place));
        }
        let (template, scheme) = (self.template.clone(), self.scheme);
        server.get_each(missing, |&(z, x, y)| url_of(&template, z, x, y, scheme), |place, answer| {
            let tile = self.decoded(answer).inspect_err(|fault| {
                self.failed = Some((place, fault.clone()));
            })?;
            self.cache.insert(place, tile);
            Ok(())
        })
    }

    fn zoom_and_tiles(&self, b: [f64; 4], cell: f64) -> (u8, [i64; 4]) {
        let mut z = zoom_for(cell, self.lowest, self.highest);
        let mut range = tiling_at(z).range(b);
        while ((range[1] - range[0] + 1) * (range[3] - range[2] + 1)) as usize > MOST_TILES && z > self.lowest {
            z -= 1;
            range = tiling_at(z).range(b);
        }
        (z, range)
    }

    fn mosaic(&mut self, server: &Server, b: [f64; 4], cell: f64, only: Option<&BTreeSet<Tile>>) -> Result<Vec<Raw>, Fault> {
        let (z, [c0, c1, r0, r1]) = self.zoom_and_tiles(b, cell);
        let only = only.filter(|_| z == zoom_for(cell, self.lowest, self.highest));
        let all = (r0..=r1).flat_map(|row| (c0..=c1).map(move |column| (column, row)));
        let needed: BTreeSet<Place> = all.filter(|tile| only.is_none_or(|only| only.contains(tile))).map(|(column, row)| (z, column as u32, row as u32)).collect();
        if let Some((_, fault)) = self.failed.take_if(|(place, _)| needed.contains(place)) {
            return Err(fault);
        }
        self.fetch(server, &needed).inspect_err(|_| self.failed = None)?;
        let (w, h) = ((c1 - c0 + 1) as usize * TILE, (r1 - r0 + 1) as usize * TILE);
        let px = pixel(z);
        let at = Lattice { x0: -HALF + c0 as f64 * TILE as f64 * px, y1: HALF - r0 as f64 * TILE as f64 * px, dx: px, dy: px, w, h };
        let mut values = vec![f32::NAN; w * h];
        for place in &needed {
            let Some(Some(tile)) = self.cache.get(place) else { continue };
            let (ox, oy) = ((i64::from(place.1) - c0) as usize * TILE, (i64::from(place.2) - r0) as usize * TILE);
            for row in 0..TILE {
                let start = (oy + row) * w + ox;
                values[start..start + TILE].copy_from_slice(&tile[row * TILE..(row + 1) * TILE]);
            }
        }
        Ok(vec![Raw { at, z: values, names_empty: true }])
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

    fn tiling(&self, cell: f64) -> Option<Tiling> {
        Some(tiling_at(zoom_for(cell, self.lowest, self.highest)))
    }

    fn fetch_ahead(&mut self, server: &Server, wanted: &[Wanted], cell: f64) {
        let z = zoom_for(cell, self.lowest, self.highest);
        let places = wanted.iter().flat_map(|w| &w.tiles).map(|&(column, row)| (z, column as u32, row as u32)).take(KEPT_TILES).collect();
        self.failed = None;
        let _ = self.fetch(server, &places);
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        self.mosaic(server, b, cell, None)
    }

    fn read_tiles(&mut self, server: &Server, b: [f64; 4], cell: f64, tiles: &BTreeSet<Tile>) -> Result<Vec<Raw>, Fault> {
        self.mosaic(server, b, cell, Some(tiles))
    }
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        let form = server.form;
        let Some(Encoding::Rgb24(encoding)) = &form.encoding else {
            return Err(Fault::Failed(format!("encoding · {}", tr("Vul voor hoogtetegels signed, scale en offset in onder encoding.rgb24 in het formulier volgens de leverancier. Is dit een gewone kaart? Herhaal GIS_FORM_DRAFT met KIND=map.", "For height tiles, enter the supplier’s signed, scale and offset values under encoding.rgb24 in the form. For an ordinary map, repeat GIS_FORM_DRAFT with KIND=map."))));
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
            failed: None,
        }))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("height_tiles · {}", tr("levert hoogtes, geen objecten; zet delivery op heights", "delivers heights, not objects; set delivery to heights")).into())
    }

    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        let lower = address.to_ascii_lowercase();
        let heights = lower.split(|c: char| !c.is_alphabetic()).any(|word| {
            let name = word.strip_suffix("tiles").unwrap_or(word);
            let name = name.strip_suffix("rgb").unwrap_or(name);
            matches!(name, "dem" | "terrain" | "elevation" | "terrarium" | "height" | "hoogte")
        });
        (super::xyz::is_template(address) && heights).then(|| (address.to_owned(), Some(super::xyz::TILES.to_owned())))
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
