use std::collections::{BTreeSet, HashMap};

use crate::gis::http::{self, Fetched};
use crate::gis::tilegrid::{Level, TileGrid};
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::form::{Encoding, Rgb24, Scheme};
use crate::sources::heights::{Coverage, Grids, Lattice, Raw, Tile, Tiling, Wanted};

pub struct Reader;

pub const HALF: f64 = 20_037_508.342_789_244;
const TILE: usize = 256;
const MOST_TILES: usize = 256;
const MOST_CELLS: usize = MOST_TILES * TILE * TILE;

type Place = (usize, i64, i64);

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

pub fn url_of(template: &str, z: u8, x: u32, y: u32, scheme: Scheme) -> String {
    let y = match scheme {
        Scheme::Xyz => y,
        Scheme::Tms => (1u32 << z) - 1 - y,
    };
    template.replace("{z}", &z.to_string()).replace("{x}", &x.to_string()).replace("{y}", &y.to_string()).replace("{-y}", &((1u32 << z) - 1 - y).to_string())
}

enum Format {
    Rgb(Rgb24),
    Lerc { band: u32, nodata: Vec<f64> },
}

struct Tiles {
    grid: TileGrid,
    format: Format,
    extent: Option<[f64; 4]>,
    said: String,
    cache: HashMap<Place, Option<Vec<f32>>>,
    failed: Option<(Place, Fault)>,
}

pub(super) fn lerc(mut grid: TileGrid, band: u32, nodata: Vec<f64>, extent: Option<[f64; 4]>, said: String) -> Result<Box<dyn Coverage>, Fault> {
    grid.levels.retain(|l| l.resolution.is_finite() && l.resolution > 0.0 && !l.tile.contains(&0) && l.tile.iter().all(|n| *n <= 4096));
    if grid.levels.is_empty() {
        return Err(tr("Geen bruikbaar LERC-tegelniveau.", "No usable LERC tile level.").into());
    }
    grid.levels.sort_by(|a, b| b.resolution.total_cmp(&a.resolution));
    Ok(Box::new(Tiles { grid, format: Format::Lerc { band, nodata }, extent, said, cache: HashMap::new(), failed: None }))
}

impl Format {
    fn decoded(&self, answer: Result<Fetched, Fault>, tile: [u32; 2]) -> Result<Option<Vec<f32>>, Fault> {
        match answer {
            Ok(f) if f.body.is_empty() => Ok(None),
            Ok(f) => {
                let encoding = match self {
                    Self::Lerc { band, nodata } => return super::geotiff::lerc_tile(&f.body, tile, *band, nodata).map(Some).map_err(Fault::Failed),
                    Self::Rgb(encoding) => encoding,
                };
                let image = image::load_from_memory(&f.body).map_err(|e| Fault::Failed(format!("{} · {e}", tr("geen leesbare hoogtetegel", "no readable height tile"))))?;
                if image.width() as usize != TILE || image.height() as usize != TILE {
                    return Err(Fault::Failed(format!("{}×{} px · {}", image.width(), image.height(), tr("een hoogtetegel moet 256 × 256 px zijn", "a height tile must be 256 × 256 px"))));
                }
                let rgba = image.to_rgba8();
                Ok(Some(decode(rgba.as_raw(), 4, encoding)))
            }
            Err(Fault::Answered { status: 404 | 410, .. }) => Ok(None),
            Err(Fault::Answered { status, .. }) if matches!(self, Self::Rgb(_)) && (400..500).contains(&status) && !matches!(status, 407 | 429) && !http::asks_to_try_again(status) => Ok(None),
            Err(other) => Err(other),
        }
    }
}

impl Tiles {
    fn level(&self, cell: f64) -> usize {
        self.grid.levels.iter().position(|l| l.resolution <= cell * 1.0001).unwrap_or(self.grid.levels.len() - 1)
    }

    fn at(&self, index: usize) -> Tiling {
        let level = self.grid.levels[index].clone();
        let across = matches!(self.format, Format::Rgb(_)).then(|| 1_i64 << level.id.parse::<u8>().unwrap());
        Tiling { level, across }
    }

    fn capacity(&self) -> usize {
        let [width, height] = self.grid.levels[0].tile;
        MOST_TILES.min(MOST_CELLS / (width as usize * height as usize))
    }

    fn fetch(&mut self, server: &Server, places: &BTreeSet<Place>) -> Result<(), Fault> {
        let missing: Vec<Place> = places.iter().copied().filter(|place| !self.cache.contains_key(place)).collect();
        if self.cache.len() + missing.len() > self.capacity() {
            self.cache.retain(|place, _| places.contains(place));
        }
        let grid = &self.grid;
        server.get_each(missing, |&(z, x, y)| (grid.url)(&grid.levels[z], y, x), |place, answer| {
            let tile = self.format.decoded(answer, grid.levels[place.0].tile).inspect_err(|fault| {
                self.failed = Some((place, fault.clone()));
            })?;
            self.cache.insert(place, tile);
            Ok(())
        })
    }

    fn mosaic(&mut self, server: &Server, b: [f64; 4], cell: f64, only: Option<&BTreeSet<Tile>>) -> Result<Vec<Raw>, Fault> {
        let wanted = self.level(cell);
        let mut z = wanted;
        let [c0, c1, r0, r1] = loop {
            let selected = only.filter(|_| z == wanted).and_then(|tiles| {
                tiles.iter().map(|&(x, y)| [x, x, y, y]).reduce(|[l, r, t, b], [x, _, y, _]| [l.min(x), r.max(x), t.min(y), b.max(y)])
            });
            let range @ [c0, c1, r0, r1] = selected.unwrap_or_else(|| self.at(z).range(b));
            let count = c1.abs_diff(c0).saturating_add(1).saturating_mul(r1.abs_diff(r0).saturating_add(1));
            if count <= self.capacity() as u64 { break range; }
            z = z.checked_sub(1).ok_or_else(|| Fault::Failed(tr("Te veel hoogtetegels. Kies een kleiner gebied.", "Too many height tiles. Choose a smaller area.").into()))?;
        };
        let only = only.filter(|_| z == wanted);
        let all = (r0..=r1).flat_map(|row| (c0..=c1).map(move |column| (column, row)));
        let needed: BTreeSet<Place> = all.filter(|tile| only.is_none_or(|only| only.contains(tile))).map(|(column, row)| (z, column, row)).collect();
        if let Some((_, fault)) = self.failed.take_if(|(place, _)| needed.contains(place)) {
            return Err(fault);
        }
        self.fetch(server, &needed).inspect_err(|_| self.failed = None)?;
        let level = &self.grid.levels[z];
        let [tw, th] = level.tile.map(|v| v as usize);
        let mut sizes = needed.iter().filter_map(|place| self.cache.get(place)?.as_ref().map(Vec::len));
        let size = sizes.next().unwrap_or(tw * th);
        if sizes.any(|n| n != size) {
            return Err(tr("De hoogtetegels gebruiken verschillende rasters.", "Height tiles use different grids.").into());
        }
        let edge = usize::from(size != tw * th);
        let (w, h) = ((c1 - c0 + 1) as usize * tw + edge, (r1 - r0 + 1) as usize * th + edge);
        let px = level.resolution;
        let half = edge as f64 * px * 0.5;
        let at = Lattice { x0: level.origin[0] + c0 as f64 * tw as f64 * px - half, y1: level.origin[1] - r0 as f64 * th as f64 * px + half, dx: px, dy: px, w, h };
        let mut values = vec![f32::NAN; w * h];
        for place in &needed {
            let Some(Some(tile)) = self.cache.get(place) else { continue };
            let (ox, oy) = ((place.1 - c0) as usize * tw, (place.2 - r0) as usize * th);
            for (row, line) in tile.chunks_exact(tw + edge).enumerate() {
                let start = (oy + row) * w + ox;
                let target = &mut values[start..start + line.len()];
                if edge == 0 {
                    target.copy_from_slice(line);
                } else {
                    for (to, &z) in target.iter_mut().zip(line) {
                        if z.is_finite() {
                            *to = z;
                        }
                    }
                }
            }
        }
        Ok(vec![Raw { at, z: values, names_empty: true }])
    }
}

impl Coverage for Tiles {
    fn crs(&self) -> String {
        self.grid.crs.clone()
    }

    fn said(&self) -> String {
        self.said.clone()
    }

    fn cell(&self) -> Option<f64> {
        Some(self.grid.finest())
    }

    fn most(&self) -> usize {
        let [w, h] = self.grid.levels[0].tile;
        let across = self.capacity().isqrt().saturating_sub(1).max(1);
        (across * w.min(h) as usize).pow(2).min(MOST_CELLS)
    }

    fn missing(&self) -> usize {
        self.cache.values().filter(|tile| tile.is_none()).count()
    }

    fn extent(&self) -> Option<[f64; 4]> {
        self.extent
    }

    fn tiling(&self, cell: f64) -> Option<Tiling> {
        Some(self.at(self.level(cell)))
    }

    fn fetch_ahead(&mut self, server: &Server, wanted: &[Wanted], cell: f64) {
        let z = self.level(cell);
        let places = wanted.iter().flat_map(|w| &w.tiles).map(|&(column, row)| (z, column, row)).take(self.capacity()).collect();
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
        let (lowest, highest) = (tiles.min_zoom.unwrap_or(0), tiles.max_zoom.unwrap_or(15));
        if lowest > highest || highest >= 32 {
            return Err(tr("Ongeldige zoomniveaus voor hoogtetegels.", "Invalid height tile zoom levels.").into());
        }
        let levels = (lowest..=highest).map(|z| Level {
            id: z.to_string(), resolution: pixel(z), origin: [-HALF, HALF], tile: [TILE as u32; 2], matrix: None,
        }).collect();
        let template = form.url.clone();
        let scheme = tiles.scheme.unwrap_or(Scheme::Xyz);
        let grid = TileGrid {
            crs: "EPSG:3857".into(), levels, blank_is_missing: false,
            url: Box::new(move |level, row, col| url_of(&template, level.id.parse().unwrap(), col as u32, row as u32, scheme)),
        };
        Ok(Box::new(Tiles {
            grid,
            format: Format::Rgb(encoding.clone()),
            extent: Some([-HALF, -HALF, HALF, HALF]),
            said: String::new(),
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
