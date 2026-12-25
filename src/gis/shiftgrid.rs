use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tiff::decoder::{ChunkType, Decoder, DecodingResult};
use tiff::tags::Tag;

use super::triangles::Triangles;

const ARC_SECONDS_PER_DEGREE: f64 = 3600.0;
const PIXEL_IS_AREA: u16 = 1;
const RASTER_TYPE_KEY: u16 = 1025;
const GDAL_METADATA: u16 = 42112;
const PLANAR: u16 = 2;
const MAX_ITERATIONS: usize = 10;
const ITERATION_TOLERANCE_DEGREES: f64 = 1e-12 * 180.0 / std::f64::consts::PI;

pub struct ShiftGrid {
    path: PathBuf,
    shifts: Shifts,
}

enum Shifts {
    Grid(Vec<Subgrid>),
    Triangles(Triangles),
}

struct Subgrid {
    name: String,
    parent: Option<String>,
    west: f64,
    north: f64,
    step_lon: f64,
    step_lat: f64,
    width: usize,
    height: usize,
    layout: Layout,
    biquadratic: bool,
    heights: bool,
    tiles: Mutex<HashMap<usize, Option<Arc<Tile>>>>,
}

struct Metadata {
    name: String,
    parent: Option<String>,
    lat_band: usize,
    lon_band: usize,
    lon_sign: f64,
    biquadratic: bool,
    heights: bool,
    scale: f64,
}

fn metadata_items(xml: &str) -> Vec<(&str, Option<&str>, &str)> {
    xml.split("<Item ").skip(1).filter_map(|item| {
        let (attributes, rest) = item.split_once('>')?;
        let value = rest.split_once("</Item>")?.0.trim();
        let attribute = |key: &str| attributes.split(&format!("{key}=\"")).nth(1).and_then(|s| s.split('"').next());
        Some((attribute("name")?, attribute("sample"), value))
    }).collect()
}

fn holds_only_heights(xml: &str) -> bool {
    metadata_items(xml).iter().any(|(name, _, value)| *name == "TYPE" && *value == "ELLIPSOIDAL_HEIGHT_OFFSET")
}

fn quadratic(at: f64, [first, second, third]: [f64; 3]) -> f64 {
    first + at * (second - first) + 0.5 * at * (at - 1.0) * (third - 2.0 * second + first)
}

fn read_metadata(xml: &str, inherited: Option<&Metadata>) -> Result<Metadata, String> {
    let items = metadata_items(xml);
    let named = |key: &str| items.iter().find(|(n, s, _)| *n == key && s.is_none()).map(|(_, _, v)| v.to_string());
    let band = |role: &str| items.iter().find(|(n, _, v)| *n == "DESCRIPTION" && *v == role).and_then(|(_, s, _)| s.and_then(|s| s.parse().ok()));
    let heights = named("TYPE").map_or(inherited.is_some_and(|m| m.heights), |kind| kind.starts_with("VERTICAL_OFFSET"));
    let measured_in = if heights { "metre" } else { "arc-second" };
    let first = |key: &str, among: &[&str]| items.iter().find(|(n, s, _)| *n == key && s.is_some_and(|s| among.contains(&s))).map(|(_, _, v)| *v);
    if let Some(unit) = first("UNITTYPE", if heights { &["0"] } else { &["0", "1"] }).filter(|unit| *unit != measured_in) {
        return Err(format!("unit {unit}"));
    }
    let west = items.iter().any(|(n, _, v)| *n == "positive_value" && *v == "west");
    Ok(Metadata {
        name: named("grid_name").unwrap_or_default(),
        parent: named("parent_grid_name"),
        lat_band: band("latitude_offset").or(inherited.map(|m| m.lat_band)).unwrap_or(0),
        lon_band: band("longitude_offset").or(inherited.map(|m| m.lon_band)).unwrap_or(usize::from(!heights)),
        lon_sign: if west { -1.0 } else { inherited.map_or(1.0, |m| m.lon_sign) },
        biquadratic: named("interpolation_method").map_or(inherited.is_some_and(|m| m.biquadratic), |method| method == "biquadratic"),
        heights,
        scale: first("SCALE", &["0"]).and_then(|v| v.parse().ok()).or(inherited.map(|m| m.scale)).unwrap_or(1.0),
    })
}

fn floats(result: DecodingResult) -> Result<Vec<f32>, String> {
    Ok(match result {
        DecodingResult::F32(v) => v,
        DecodingResult::F64(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I16(v) => v.into_iter().map(f32::from).collect(),
        DecodingResult::I32(v) => v.into_iter().map(|x| x as f32).collect(),
        _ => return Err("sample type".into()),
    })
}

struct Layout {
    image: usize,
    chunk_w: usize,
    chunk_h: usize,
    across: usize,
    per_plane: usize,
    planar: bool,
    samples: usize,
    bands: [usize; 2],
    lon_sign: f64,
    scale: f64,
    empty: Option<f32>,
}

struct Tile {
    width: usize,
    lat: Vec<f32>,
    lon: Vec<f32>,
}

fn open(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    Ok(Decoder::new(BufReader::new(file)).map_err(|e| e.to_string())?.with_limits(tiff::decoder::Limits::unlimited()))
}

impl Layout {
    fn read<R: std::io::Read + std::io::Seek>(dec: &mut Decoder<R>, image: usize, meta: &Metadata) -> Result<Layout, String> {
        let err = |e: tiff::TiffError| e.to_string();
        let (width, height) = dec.dimensions().map_err(err)?;
        let samples = dec.find_tag_unsigned::<usize>(Tag::SamplesPerPixel).map_err(err)?.unwrap_or(1);
        let planar = dec.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).map_err(err)? == Some(PLANAR);
        let bands = [meta.lat_band, meta.lon_band];
        if bands.iter().any(|&b| b >= samples) {
            return Err(format!("{samples} bands"));
        }
        let (chunk_w, chunk_h) = dec.chunk_dimensions();
        let (chunk_w, chunk_h) = (chunk_w as usize, chunk_h as usize);
        let across = (width as usize).div_ceil(chunk_w);
        let per_plane = across * (height as usize).div_ceil(chunk_h);
        let empty = dec.get_tag_ascii_string(Tag::GdalNodata).ok().and_then(|text| text.trim_matches(['\0', ' ']).parse().ok());
        Ok(Layout { image, chunk_w, chunk_h, across, per_plane, planar, samples, bands, lon_sign: meta.lon_sign, scale: meta.scale, empty })
    }

    fn tile(&self, path: &Path, chunk: usize) -> Result<Tile, String> {
        let mut dec = open(path)?;
        dec.seek_to_image(self.image).map_err(|e| e.to_string())?;
        let mut read = |index: usize| -> Result<(usize, Vec<f32>), String> {
            let (width, _) = dec.chunk_data_dimensions(index as u32);
            let values = floats(dec.read_chunk(index as u32).map_err(|e| e.to_string())?)?;
            let scaled = |v: f32| if self.empty == Some(v) { f32::NAN } else { (f64::from(v) * self.scale) as f32 };
            Ok((width as usize, values.into_iter().map(scaled).collect()))
        };
        let (width, lat, lon) = if self.planar {
            let (width, lat) = read(self.bands[0] * self.per_plane + chunk)?;
            let (_, lon) = read(self.bands[1] * self.per_plane + chunk)?;
            (width, lat, lon)
        } else {
            let (width, data) = read(chunk)?;
            let band = |b: usize| data.iter().skip(b).step_by(self.samples).copied().collect::<Vec<f32>>();
            (width, band(self.bands[0]), band(self.bands[1]))
        };
        let lon = lon.into_iter().map(|v| v * self.lon_sign as f32).collect();
        Ok(Tile { width, lat, lon })
    }
}

fn subgrids(path: &Path) -> Result<Vec<Subgrid>, String> {
    let err = |e: tiff::TiffError| e.to_string();
    let mut dec = open(path)?;
    let bytes = dec.inner().get_ref().metadata().map_err(|e| e.to_string())?.len();
    let mut subgrids = Vec::new();
    let mut first: Option<Metadata> = None;
    for image in 0.. {
        let (offsets, counts) = match dec.get_chunk_type() {
            ChunkType::Strip => (Tag::StripOffsets, Tag::StripByteCounts),
            ChunkType::Tile => (Tag::TileOffsets, Tag::TileByteCounts),
        };
        let offsets = dec.get_tag_u64_vec(offsets).map_err(err)?;
        let counts = dec.get_tag_u64_vec(counts).map_err(err)?;
        if offsets.len() != counts.len() || offsets.iter().zip(counts).any(|(offset, n)| offset.saturating_add(n) > bytes) {
            return Err(std::io::ErrorKind::UnexpectedEof.to_string());
        }
        let xml = dec.get_tag_ascii_string(Tag::Unknown(GDAL_METADATA)).unwrap_or_default();
        if holds_only_heights(&xml) {
            if !dec.more_images() {
                break;
            }
            dec.next_image().map_err(err)?;
            continue;
        }
        let meta = read_metadata(&xml, first.as_ref())?;
        let (width, height) = dec.dimensions().map_err(err)?;
        let scale = dec.get_tag_f64_vec(Tag::ModelPixelScaleTag).map_err(err)?;
        let tie = dec.get_tag_f64_vec(Tag::ModelTiepointTag).map_err(err)?;
        let keys = dec.find_tag_unsigned_vec::<u16>(Tag::GeoKeyDirectoryTag).map_err(err)?.unwrap_or_default();
        let area = keys.chunks(4).skip(1).any(|k| k.len() == 4 && k[0] == RASTER_TYPE_KEY && k[3] == PIXEL_IS_AREA);
        if scale.len() < 2 || tie.len() < 6 || width < 2 || height < 2 {
            return Err("georeference".into());
        }
        let half = if area { 0.5 } else { 0.0 };
        subgrids.push(Subgrid {
            name: meta.name.clone(),
            parent: meta.parent.clone(),
            west: tie[3] + (half - tie[0]) * scale[0],
            north: tie[4] - (half - tie[1]) * scale[1],
            step_lon: scale[0],
            step_lat: scale[1],
            width: width as usize,
            height: height as usize,
            layout: Layout::read(&mut dec, image, &meta)?,
            biquadratic: meta.biquadratic,
            heights: meta.heights,
            tiles: Mutex::new(HashMap::new()),
        });
        first.get_or_insert(meta);
        if !dec.more_images() {
            break;
        }
        dec.next_image().map_err(err)?;
    }
    Ok(subgrids)
}

impl ShiftGrid {
    pub fn open(file: &str, path: &Path) -> Result<ShiftGrid, String> {
        let shifts = if file.ends_with(".json") { Shifts::Triangles(Triangles::read(path)?) } else { Shifts::Grid(subgrids(path)?) };
        Ok(ShiftGrid { path: path.to_path_buf(), shifts })
    }

    pub(super) fn install(mut self, path: PathBuf) -> Result<Self, String> {
        if let Err(error) = std::fs::rename(&self.path, &path) {
            self.discard();
            return Err(error.to_string());
        }
        self.path = path;
        Ok(self)
    }

    pub(super) fn discard(self) {
        let _ = std::fs::remove_file(self.path);
    }

    pub fn forward(&self, ll: [f64; 2]) -> Option<[f64; 2]> {
        match &self.shifts {
            Shifts::Grid(subgrids) => shifted(subgrids, &self.path, ll),
            Shifts::Triangles(triangles) => triangles.forward(ll),
        }
    }

    pub fn height(&self, ll: [f64; 2]) -> Option<f64> {
        let Shifts::Grid(subgrids) = &self.shifts else { return None };
        let (grid, lon) = subgrid_at(subgrids, ll[0], ll[1])?;
        grid.height(&self.path, lon, ll[1])
    }

    pub fn inverse(&self, ll: [f64; 2]) -> Option<[f64; 2]> {
        match &self.shifts {
            Shifts::Grid(subgrids) => unshifted(subgrids, &self.path, ll),
            Shifts::Triangles(triangles) => triangles.inverse(ll),
        }
    }
}

fn subgrid_at(subgrids: &[Subgrid], lon: f64, lat: f64) -> Option<(&Subgrid, f64)> {
    let fits = |g: &&Subgrid| g.wrapped(lon, lat);
    let mut found = subgrids.iter().filter(|g| g.parent.is_none()).find_map(|g| fits(&g).map(|x| (g, x)))?;
    while let Some(child) = subgrids.iter().filter(|g| g.parent.as_deref() == Some(found.0.name.as_str())).find_map(|g| fits(&g).map(|x| (g, x))) {
        found = child;
    }
    Some(found)
}

fn shifted(subgrids: &[Subgrid], path: &Path, ll: [f64; 2]) -> Option<[f64; 2]> {
    let (grid, lon) = subgrid_at(subgrids, ll[0], ll[1])?;
    let d = grid.offset(path, lon, ll[1])?;
    Some([ll[0] + d[0], ll[1] + d[1]])
}

fn unshifted(subgrids: &[Subgrid], path: &Path, ll: [f64; 2]) -> Option<[f64; 2]> {
    let (mut grid, lon) = subgrid_at(subgrids, ll[0], ll[1])?;
    let d = grid.offset(path, lon, ll[1])?;
    let mut shift = |p: [f64; 2]| -> Option<[f64; 2]> {
        if let Some(lon) = grid.wrapped(p[0], p[1]) {
            return grid.offset(path, lon, p[1]);
        }
        let (better, lon) = subgrid_at(subgrids, p[0], p[1])?;
        grid = better;
        grid.offset(path, lon, p[1])
    };
    let mut guess = [ll[0] - d[0], ll[1] - d[1]];
    for _ in 0..MAX_ITERATIONS {
        let Some(d) = shift(guess) else { break };
        let miss = [guess[0] + d[0] - ll[0], guess[1] + d[1] - ll[1]];
        guess = [guess[0] - miss[0], guess[1] - miss[1]];
        if miss[0].hypot(miss[1]) <= ITERATION_TOLERANCE_DEGREES {
            break;
        }
    }
    Some(guess)
}

impl Subgrid {
    fn margin(&self) -> f64 {
        (self.step_lon + self.step_lat) * 1e-10
    }

    fn wrapped(&self, lon: f64, lat: f64) -> Option<f64> {
        [lon, lon - 360.0, lon + 360.0].into_iter().find(|&x| self.contains(x, lat))
    }

    fn contains(&self, lon: f64, lat: f64) -> bool {
        let east = self.west + (self.width - 1) as f64 * self.step_lon;
        let south = self.north - (self.height - 1) as f64 * self.step_lat;
        let m = self.margin();
        lon >= self.west - m && lon <= east + m && lat >= south - m && lat <= self.north + m
    }

    fn value(&self, path: &Path, row: usize, col: usize) -> Option<[f64; 2]> {
        let l = &self.layout;
        let chunk = (row / l.chunk_h) * l.across + col / l.chunk_w;
        let tile = {
            let mut tiles = self.tiles.lock().unwrap();
            tiles.entry(chunk).or_insert_with(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.tile(path, chunk))).ok().and_then(Result::ok).map(Arc::new)
            }).clone()?
        };
        let i = (row % l.chunk_h) * tile.width + col % l.chunk_w;
        Some([f64::from(*tile.lon.get(i)?), f64::from(*tile.lat.get(i)?)])
    }

    fn biquadratic_offset(&self, path: &Path, x: f64, y: f64) -> Option<[f64; 2]> {
        let start = |at: f64, count: usize| ((at.round() as usize).saturating_sub(1)).min(count - 3);
        let (c, r) = (start(x, self.width), start(y, self.height));
        let mut rows = [[0.0; 3]; 2];
        for i in 0..3 {
            let nodes = [self.value(path, r + i, c)?, self.value(path, r + i, c + 1)?, self.value(path, r + i, c + 2)?];
            for (k, row) in rows.iter_mut().enumerate() {
                row[i] = quadratic(x - c as f64, nodes.map(|node| node[k]));
            }
        }
        Some(rows.map(|row| quadratic(y - r as f64, row) / ARC_SECONDS_PER_DEGREE))
    }

    fn within(&self, lon: f64, lat: f64) -> (f64, f64) {
        let x = ((lon - self.west) / self.step_lon).clamp(0.0, (self.width - 1) as f64);
        let y = ((self.north - lat) / self.step_lat).clamp(0.0, (self.height - 1) as f64);
        (x, y)
    }

    fn corners(&self, path: &Path, x: f64, y: f64) -> ([Option<[f64; 2]>; 4], f64, f64) {
        let (c, r) = ((x.floor() as usize).min(self.width - 2), (y.floor() as usize).min(self.height - 2));
        ([(r, c), (r, c + 1), (r + 1, c), (r + 1, c + 1)].map(|(r, c)| self.value(path, r, c)), x - c as f64, y - r as f64)
    }

    fn height(&self, path: &Path, lon: f64, lat: f64) -> Option<f64> {
        let (x, y) = self.within(lon, lat);
        let (corners, fx, fy) = self.corners(path, x, y);
        let weights = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
        let known = corners.iter().zip(weights).filter_map(|(corner, weight)| Some((corner.filter(|_| self.heights)?[1], weight))).filter(|(height, _)| height.is_finite());
        let (sum, share) = known.fold((0.0, 0.0), |(sum, share), (height, weight)| (sum + weight * height, share + weight));
        (share > 0.0).then(|| sum / share)
    }

    fn offset(&self, path: &Path, lon: f64, lat: f64) -> Option<[f64; 2]> {
        let (x, y) = self.within(lon, lat);
        if self.biquadratic && self.width > 2 && self.height > 2 {
            return self.biquadratic_offset(path, x, y);
        }
        let ([nw, ne, sw, se], fx, fy) = self.corners(path, x, y);
        let (nw, ne, sw, se) = (nw?, ne?, sw?, se?);
        let mix = |k: usize| (1.0 - fy) * ((1.0 - fx) * nw[k] + fx * ne[k]) + fy * ((1.0 - fx) * sw[k] + fx * se[k]);
        Some([mix(0) / ARC_SECONDS_PER_DEGREE, mix(1) / ARC_SECONDS_PER_DEGREE])
    }
}
