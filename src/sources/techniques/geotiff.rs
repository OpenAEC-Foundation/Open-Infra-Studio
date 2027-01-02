use std::collections::BTreeMap;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use tiff::decoder::{ifd::Value as TiffValue, ChunkType, Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use crate::gis::units::{self, Stated};
use crate::gis::files::{self, Unresolved};
use crate::gis::crs;
use crate::gis::http::{self, Caller};
use crate::lang::tr;
use crate::sources::heights::{Lattice, Raw};

pub(crate) mod colour;

pub(crate) const GEO_KEYS: u16 = 34735;
pub(crate) const GEO_TEXTS: u16 = 34737;
const TRANSFORMATION: u16 = 34264;
const GDAL_METADATA: u16 = 42112;
const MODEL: u64 = 1024;
const IN_A_PROJECTION: u64 = 1;
const ON_THE_GLOBE: u64 = 2;
const RASTER_TYPE: u64 = 1025;
const PIXEL_IS_POINT: u64 = 2;
const GEOGRAPHIC: u64 = 2048;
const PROJECTED: u64 = 3072;
const PROJECTED_NAME: u64 = 3073;
const PROJECTED_UNIT: u64 = 3076;
const UNITS: [u64; 4] = [2052, 2054, 2060, PROJECTED_UNIT];
const GEOGRAPHIC_NAME: u64 = 2049;
const NAMES: u64 = 1026;
const UNNUMBERED: u64 = 32767;
const VERTICAL: u64 = 4096;
const BLOCK: u64 = 64 * 1024;
const ONE_REQUEST: u64 = 16 * 1024 * 1024;
const LARGEST_STRIP: u64 = 256 * 1024 * 1024;
const SEPARATE_BANDS: u32 = 2;
const LZW: u32 = 5;
const LERC: u32 = 34887;
const LERC_PARAMETERS: u16 = 50674;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pixels {
    pub bands: u16,
    pub bits: u16,
    pub palette: bool,
    pub vertical: bool,
}

impl Pixels {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = Decoder::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
        let keys = keys_of(&decoder.get_tag_u64_vec(Tag::Unknown(GEO_KEYS)).unwrap_or_default());
        let metadata = decoder.find_tag(Tag::Unknown(GDAL_METADATA)).ok().flatten().and_then(ascii).unwrap_or_default();
        Ok(Self::read(&mut decoder, &keys, &metadata))
    }

    fn read<R: Read + Seek>(decoder: &mut Decoder<R>, keys: &BTreeMap<u64, u64>, metadata: &str) -> Self {
        let bands = decoder.find_tag_unsigned::<u16>(Tag::SamplesPerPixel).ok().flatten().unwrap_or(1);
        let bits = decoder.get_tag_u16_vec(Tag::BitsPerSample).unwrap_or_default().into_iter().max().unwrap_or(1);
        let unit = metadata_item(metadata, "UNITTYPE").unwrap_or_default().to_ascii_lowercase();
        let length = matches!(unit.as_str(), "m" | "metre" | "meter" | "meters" | "metres" | "cm" | "mm" | "ft" | "foot" | "feet" | "us survey foot");
        let palette = decoder.image_ifd().find_entry(Tag::ColorMap).is_some();
        Self { bands, bits, palette, vertical: keys.contains_key(&VERTICAL) || keys.contains_key(&4099) || length }
    }

    pub fn require_picture(&self) -> Result<(), String> {
        if self.colour() || (self.bands == 1 && self.bits == 8) {
            Ok(())
        } else {
            Err(tr("Voor een foto zijn 8-bits grijswaarden, RGB of RGBA nodig.", "A photo needs 8-bit grey, RGB or RGBA.").into())
        }
    }

    pub fn colour(&self) -> bool {
        (matches!(self.bands, 3 | 4) || (self.bands == 1 && self.palette)) && self.bits == 8
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Georef {
    pub pixels: Pixels,
    pub lattice: Lattice,
    pub crs: Option<String>,
    pub vertical: Option<u32>,
    pub nodata: Option<f64>,
    pub scale: f64,
    pub offset: f64,
}

pub(crate) fn keys_of(keys: &[u64]) -> BTreeMap<u64, u64> {
    let count = keys.get(3).copied().unwrap_or(0) as usize;
    (0..count).filter_map(|i| {
        let k = keys.get(4 + i * 4..8 + i * 4)?;
        (k[1] == 0).then_some((k[0], k[3]))
    }).collect()
}

pub(crate) fn stated_system(keys: &[u64], texts: &str) -> Result<Option<String>, Unresolved> {
    let given = keys_of(keys);
    let [model, geographic, projected, unit] = [MODEL, GEOGRAPHIC, PROJECTED, PROJECTED_UNIT].map(|key| given.get(&key).copied().filter(|value| *value > 0));
    let describes = |system: Range<u64>| keys.get(4..).unwrap_or_default().chunks_exact(4).any(|k| system.contains(&k[0]) && !UNITS.contains(&k[0]) && (k[1] != 0 || k[3] > 0));
    let (of_the_globe, of_a_projection) = (describes(GEOGRAPHIC..PROJECTED), describes(PROJECTED..VERTICAL));
    let in_a_projection = projected.is_some() || (of_a_projection && model != Some(ON_THE_GLOBE)) || (of_the_globe && [Some(IN_A_PROJECTION), Some(UNNUMBERED)].contains(&model));
    if !in_a_projection && !of_the_globe {
        return Ok(None);
    }
    let code = if in_a_projection { projected } else { geographic }.unwrap_or(UNNUMBERED);
    if code < UNNUMBERED {
        return Ok(Some(format!("EPSG:{code}")));
    }
    let names = names_of(keys, texts, if in_a_projection { PROJECTED_NAME } else { GEOGRAPHIC_NAME });
    let metres_per_unit = if in_a_projection {
        unit.and_then(|unit| units::stated(&format!("EPSG:{unit}"))).map(|unit| match unit {
            Stated::Metres(metres) => metres,
            Stated::Unknown(_) => f64::NAN,
        })
    } else {
        Some(crs::METRES_PER_DEGREE)
    };
    let counts_as_stated = |code: &String| !in_a_projection || metres_per_unit.is_none_or(|metres| crs::counts_in(code, metres));
    let unresolved = |name| Unresolved::named(name, metres_per_unit);
    let found = names.iter().find_map(|name| if is_wkt(name) { files::crs_from_wkt(name) } else { crs::code_for_name(name) });
    match found.filter(|code| crs::is_geographic(code) != in_a_projection) {
        Some(code) if counts_as_stated(&code) => Ok(Some(code)),
        Some(code) => Err(unresolved(Some(files::in_another_unit(&crs::known(&code).map_or(code, |known| known.name))))),
        None => Err(unresolved(names.first().map(|name| readable(name)))),
    }
}

fn is_wkt(name: &str) -> bool {
    name.contains("CS[\"")
}

fn readable(name: &str) -> String {
    const LONGEST: usize = 60;
    let whole = if is_wkt(name) { files::system_said(name) } else { None }.map_or_else(|| name.to_owned(), |said| said.name);
    whole.lines().next().unwrap_or_default().chars().take(LONGEST).collect()
}

fn names_of(keys: &[u64], texts: &str, own: u64) -> Vec<String> {
    let text = |key: u64| {
        let k = keys.get(4..)?.chunks_exact(4).find(|k| k[0] == key && k[1] == u64::from(GEO_TEXTS))?;
        let first = texts.get(usize::try_from(k[3]).ok()?..usize::try_from(k[3].checked_add(k[2])?).ok()?)?.split('|').next()?;
        let name = ["PCS Name = ", "GCS Name = ", "ESRI PE String = "].iter().find_map(|label| first.strip_prefix(label)).unwrap_or(first);
        let name = name.lines().find_map(|line| line.strip_prefix("Projection Name = ")).unwrap_or(name).trim_matches(|c: char| c == '\0' || c.is_whitespace());
        (!name.is_empty()).then(|| name.to_owned())
    };
    [own, NAMES].into_iter().filter_map(text).collect()
}

pub(crate) fn texts_of<R: Read + Seek>(dec: &mut Decoder<R>) -> String {
    dec.find_tag(Tag::Unknown(GEO_TEXTS)).ok().flatten().and_then(ascii).unwrap_or_default()
}

fn metadata_item<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let at = xml.find(&format!("name=\"{name}\""))?;
    let rest = &xml[at..];
    let value = &rest[rest.find('>')? + 1..];
    Some(value[..value.find('<')?].trim())
}

fn ascii(value: TiffValue) -> Option<String> {
    match value {
        TiffValue::Ascii(s) => Some(s),
        TiffValue::List(items) => {
            let bytes: Vec<u8> = items.into_iter().filter_map(|v| match v {
                TiffValue::Byte(b) => Some(b),
                TiffValue::Ascii(s) => s.bytes().next(),
                _ => None,
            }).collect();
            String::from_utf8(bytes).ok()
        }
        _ => None,
    }
}

pub(crate) struct Placed {
    pub steps: [f64; 4],
    pub corner: [f64; 2],
}

pub(crate) fn own_place<R: Read + Seek>(dec: &mut Decoder<R>, keys: &BTreeMap<u64, u64>) -> Option<Placed> {
    let mut numbers = |tag| dec.get_tag_f64_vec(tag).ok();
    let (scale, tie, transform) = (numbers(Tag::ModelPixelScaleTag), numbers(Tag::ModelTiepointTag), numbers(Tag::Unknown(TRANSFORMATION)));
    let (steps, [x, y]) = match (scale, tie, transform) {
        (Some(s), Some(t), _) if s.len() >= 2 && t.len() >= 6 => ([s[0], 0.0, 0.0, -s[1]], [t[3] - t[0] * s[0], t[4] + t[1] * s[1]]),
        (_, _, Some(m)) if m.len() >= 8 => ([m[0], m[4], m[1], m[5]], [m[3], m[7]]),
        _ => return None,
    };
    let [a, d, b, e] = steps;
    let to_corner = if keys.get(&RASTER_TYPE) == Some(&PIXEL_IS_POINT) { 0.5 } else { 0.0 };
    Some(Placed { steps, corner: [x - to_corner * (a + b), y - to_corner * (d + e)] })
}

fn georef<R: Read + Seek>(dec: &mut Decoder<R>, asked: Option<Lattice>) -> Result<Georef, String> {
    let fault = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    let (w, h) = dec.dimensions().map_err(fault)?;
    let written = dec.get_tag_u64_vec(Tag::Unknown(GEO_KEYS)).unwrap_or_default();
    let keys = keys_of(&written);
    let (x0, y1, dx, dy) = match (asked, own_place(dec, &keys)) {
        (Some(a), _) => (a.x0, a.y1, a.dx, a.dy),
        (None, Some(Placed { steps: [dx, 0.0, 0.0, down], corner: [x0, y1] })) => (x0, y1, dx, -down),
        _ => return Err(tr("GeoTIFF zonder georeferentie: geen tiepoint en geen rechte transformatie", "GeoTIFF without georeference: no tiepoint and no straight transformation").into()),
    };
    let crs = stated_system(&written, &texts_of(dec)).ok().flatten();
    let vertical = keys.get(&VERTICAL).filter(|c| (1..UNNUMBERED).contains(*c)).map(|c| *c as u32);
    let nodata = dec.find_tag(Tag::GdalNodata).ok().flatten().and_then(ascii).and_then(|s| s.trim().trim_end_matches('\0').parse().ok());
    let metadata = dec.find_tag(Tag::Unknown(GDAL_METADATA)).ok().flatten().and_then(ascii).unwrap_or_default();
    let number = |name| metadata_item(&metadata, name).and_then(|v| v.parse().ok());
    Ok(Georef {
        lattice: Lattice { x0, y1, dx, dy, w: w as usize, h: h as usize },
        crs,
        vertical,
        nodata,
        scale: number("SCALE").unwrap_or(1.0),
        offset: number("OFFSET").unwrap_or(0.0),
        pixels: Pixels::read(dec, &keys, &metadata),
    })
}

pub(crate) fn values(result: DecodingResult) -> Result<Vec<f64>, String> {
    Ok(match result {
        DecodingResult::F32(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::F64(v) => v,
        DecodingResult::F16(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::I8(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::I16(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::I32(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::I64(v) => v.into_iter().map(|x| x as f64).collect(),
        DecodingResult::U8(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::U16(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::U32(v) => v.into_iter().map(f64::from).collect(),
        DecodingResult::U64(v) => v.into_iter().map(|x| x as f64).collect(),
    })
}

impl Georef {
    fn height(&self, raw: f64, nodata: &[f64]) -> f32 {
        let missing = nodata.iter().copied().chain(self.nodata).any(|n| raw == n || (n.abs() > 1e30 && (raw - n).abs() <= n.abs() * 1e-6));
        if !raw.is_finite() || missing { f32::NAN } else { (raw * self.scale + self.offset) as f32 }
    }

    fn band(&self, band: u32) -> Result<usize, String> {
        let n = usize::from(self.pixels.bands.max(1));
        let band = band.max(1) as usize;
        if band > n {
            return Err(format!("{} {band}, {} {n}", tr("band", "band"), tr("het bestand heeft er", "the file has")));
        }
        Ok(band)
    }

    fn band_of(&self, samples: Vec<f64>, band: u32, nodata: &[f64]) -> Result<Vec<f32>, String> {
        let band = self.band(band)?;
        Ok(samples.into_iter().skip(band - 1).step_by(usize::from(self.pixels.bands.max(1))).map(|v| self.height(v, nodata)).collect())
    }
}

fn lengths<R: Read + Seek>(dec: &mut Decoder<R>) -> Vec<u64> {
    let tag = if dec.get_chunk_type() == ChunkType::Tile { Tag::TileByteCounts } else { Tag::StripByteCounts };
    dec.get_tag_u64_vec(tag).unwrap_or_default()
}

fn whole<R: Read + Seek>(dec: &mut Decoder<R>) -> Result<Vec<f64>, String> {
    let fault = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    let lengths = lengths(dec);
    if !lengths.contains(&0) {
        return values(dec.read_image().map_err(fault)?);
    }
    let (w, h) = dec.dimensions().map_err(fault)?;
    let (cw, ch) = dec.chunk_dimensions();
    let across = w.div_ceil(cw);
    if lengths.len() != (across * h.div_ceil(ch)) as usize {
        return Err(format!("GeoTIFF · {}", tr("lege tegels in losse banden kunnen niet gelezen worden", "empty tiles in separate bands cannot be read")));
    }
    let samples = dec.find_tag_unsigned::<u16>(Tag::SamplesPerPixel).ok().flatten().unwrap_or(1) as usize;
    let mut out = vec![f64::NAN; w as usize * h as usize * samples];
    for (index, _) in lengths.iter().enumerate().filter(|(_, length)| **length > 0) {
        let index = index as u32;
        let (x, y) = ((index % across * cw) as usize, (index / across * ch) as usize);
        let width = dec.chunk_data_dimensions(index).0 as usize * samples;
        let read = values(dec.read_chunk(index).map_err(fault)?)?;
        for (row, line) in read.chunks_exact(width).enumerate() {
            let at = ((y + row) * w as usize + x) * samples;
            out[at..at + width].copy_from_slice(line);
        }
    }
    Ok(out)
}

fn lerc_samples(blob: &[u8], samples: usize, size: usize) -> Result<Vec<f64>, String> {
    let image = lerc::decode(blob).map_err(|e| format!("LERC · {e}"))?;
    let values: Vec<f64> = match image.data {
        lerc::SampleData::I8(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::U8(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::I16(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::U16(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::I32(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::U32(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::F32(v) => v.into_iter().map(f64::from).collect(),
        lerc::SampleData::F64(v) => v,
    };
    if values.len() != size {
        return Err(format!("LERC · {} {}, {} {size}", values.len(), tr("waarden", "values"), tr("verwacht", "expected")));
    }
    let mut values = values;
    for (band, mask) in image.valid_masks.iter().enumerate().filter(|(_, m)| !m.is_all_valid()) {
        let cells = image.width as usize * image.height as usize;
        for (k, pixel) in values.chunks_mut(samples).skip(band * cells).take(cells).enumerate() {
            if !mask.is_valid(k) {
                pixel.fill(f64::NAN);
            }
        }
    }
    Ok(values)
}

pub(super) fn lerc_tile(blob: &[u8], tile: [u32; 2], band: u32, nodata: &[f64]) -> Result<Vec<f32>, String> {
    let info = lerc::decode_info(blob).map_err(|e| format!("LERC · {e}"))?;
    let dimensions = [info.width, info.height];
    if (dimensions != tile && dimensions != tile.map(|side| side + 1)) || info.depth != 1 || band == 0 || band > info.bands {
        return Err(format!("LERC · {}×{} × {} · {} {}×{}, band {band}", info.width, info.height, info.depth, tr("verwacht", "expected"), tile[0], tile[1]));
    }
    let cells = info.width as usize * info.height as usize;
    let size = cells.checked_mul(info.bands as usize).filter(|n| *n <= 16_777_216)
        .ok_or(tr("LERC · te veel waarden in één tegel", "LERC · too many samples in one tile"))?;
    let values = lerc_samples(blob, 1, size)?;
    let start = (band as usize - 1) * cells;
    Ok(values[start..start + cells].iter().map(|&v| {
        if !v.is_finite() || nodata.contains(&v) { f32::NAN } else { v as f32 }
    }).collect())
}

pub fn decode(bytes: &[u8], band: u32, nodata: &[f64]) -> Result<(Raw, Georef), String> {
    let fault = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    let mut dec = Decoder::new(Cursor::new(bytes)).map_err(fault)?.with_limits(Limits::unlimited());
    let georef = georef(&mut dec, None)?;
    let samples = whole(&mut dec)?;
    let z = georef.band_of(samples, band, nodata)?;
    Ok((Raw { at: georef.lattice, z, names_empty: georef.nodata.is_some() }, georef))
}

pub fn decode_on(bytes: &[u8], band: u32, nodata: &[f64], asked: Lattice) -> Result<Raw, String> {
    let fault = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    let mut dec = Decoder::new(Cursor::new(bytes)).map_err(fault)?.with_limits(Limits::unlimited());
    let georef = georef(&mut dec, Some(asked))?;
    if (georef.lattice.w, georef.lattice.h) != (asked.w, asked.h) {
        return Err(format!("GeoTIFF {}×{} · {} {}×{}", georef.lattice.w, georef.lattice.h, tr("gevraagd was", "asked was"), asked.w, asked.h));
    }
    let samples = whole(&mut dec)?;
    let z = georef.band_of(samples, band, nodata)?;
    Ok(Raw { at: georef.lattice, z, names_empty: georef.nodata.is_some() })
}

pub fn is_tiff(bytes: &[u8]) -> bool {
    bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") || bytes.starts_with(b"II+\0") || bytes.starts_with(b"MM\0+")
}

enum Place {
    Web { caller: Caller, url: String },
    Disk(std::fs::File),
}

struct Bytes {
    place: Place,
    length: u64,
    at: u64,
    blocks: BTreeMap<u64, Vec<u8>>,
}

impl Bytes {
    fn on_the_web(caller: &Caller, url: &str) -> Result<Bytes, http::Error> {
        let head = caller.get_range(url, 0, BLOCK - 1)?;
        let whole_file_sent = head.len() as u64 > BLOCK;
        let length = match caller.content_length(url) {
            _ if whole_file_sent => head.len() as u64,
            Ok(n) => n,
            Err(_) if (head.len() as u64) < BLOCK => head.len() as u64,
            Err(e) => return Err(e),
        };
        let mut bytes = Bytes { place: Place::Web { caller: caller.clone(), url: url.to_owned() }, length, at: 0, blocks: BTreeMap::new() };
        bytes.keep(0, &head);
        Ok(bytes)
    }

    fn on_disk(path: &std::path::Path) -> std::io::Result<Bytes> {
        let file = std::fs::File::open(path)?;
        let length = file.metadata()?.len();
        let mut bytes = Bytes { place: Place::Disk(file), length, at: 0, blocks: BTreeMap::new() };
        if length > 0 {
            bytes.load(0, 0)?;
        }
        Ok(bytes)
    }

    fn keep(&mut self, first: u64, bytes: &[u8]) {
        for (block, chunk) in (first..).zip(bytes.chunks(BLOCK as usize)) {
            self.blocks.entry(block).or_insert_with(|| chunk.to_vec());
        }
    }

    fn load(&mut self, from: u64, to: u64) -> std::io::Result<()> {
        let missing: Vec<u64> = (from / BLOCK..=to / BLOCK).filter(|b| !self.blocks.contains_key(b)).collect();
        for part in missing.chunk_by(|a, b| a + 1 == *b).flat_map(|run| run.chunks((ONE_REQUEST / BLOCK) as usize)) {
            let (first, last) = (part[0], part[part.len() - 1]);
            let end = ((last + 1) * BLOCK).min(self.length) - 1;
            let bytes = match &mut self.place {
                Place::Web { caller, url } => caller.get_range(url, first * BLOCK, end).map_err(std::io::Error::other)?,
                Place::Disk(file) => {
                    let mut bytes = vec![0; (end + 1 - first * BLOCK) as usize];
                    file.seek(SeekFrom::Start(first * BLOCK))?;
                    file.read_exact(&mut bytes)?;
                    bytes
                }
            };
            self.keep(first, &bytes);
        }
        Ok(())
    }

    fn load_all(&mut self, mut places: Vec<(u64, u64)>) -> std::io::Result<()> {
        places.retain(|(offset, length)| *length > 0 && *offset < self.length);
        places.sort_unstable();
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for (offset, length) in places {
            let last = offset.saturating_add(length).min(self.length) - 1;
            match runs.last_mut() {
                Some(run) if offset <= run.1 + BLOCK => run.1 = run.1.max(last),
                _ => runs.push((offset, last)),
            }
        }
        runs.into_iter().try_for_each(|(from, to)| self.load(from, to))
    }
}

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.length || buf.is_empty() {
            return Ok(0);
        }
        let to = (self.at + buf.len() as u64).min(self.length) - 1;
        self.load(self.at, to)?;
        let mut done = 0;
        while self.at <= to {
            let (block, inside) = (self.at / BLOCK, (self.at % BLOCK) as usize);
            let Some(bytes) = self.blocks.get(&block) else { break };
            if inside >= bytes.len() {
                break;
            }
            let n = (bytes.len() - inside).min((to - self.at + 1) as usize);
            buf[done..done + n].copy_from_slice(&bytes[inside..inside + n]);
            done += n;
            self.at += n as u64;
        }
        Ok(done)
    }
}

impl Seek for Bytes {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(n) => self.length as i64 + n,
            SeekFrom::Current(n) => self.at as i64 + n,
        };
        self.at = u64::try_from(at).map_err(|_| std::io::Error::other("seek before start"))?;
        Ok(self.at)
    }
}

impl colour::Buffered for Bytes {
    fn cached_byte(&mut self, at: u64) -> Option<&mut u8> {
        self.blocks.get_mut(&(at / BLOCK))?.get_mut((at % BLOCK) as usize)
    }
}

#[derive(Clone, Copy)]
struct Level {
    image: usize,
    lattice: Lattice,
    tile: (u32, u32),
    across: u32,
    samples: usize,
}

pub struct Cog {
    decoder: Decoder<Bytes>,
    pub georef: Georef,
    levels: Vec<Level>,
    current: usize,
}

fn places<R: Read + Seek>(decoder: &mut Decoder<R>) -> Result<Vec<(u64, u64)>, String> {
    let (offsets, lengths) = match decoder.get_chunk_type() {
        ChunkType::Tile => (Tag::TileOffsets, Tag::TileByteCounts),
        ChunkType::Strip => (Tag::StripOffsets, Tag::StripByteCounts),
    };
    let mut all = |tag| decoder.get_tag_u64_vec(tag).map_err(|e| format!("GeoTIFF: {e}"));
    Ok(all(offsets)?.into_iter().zip(all(lengths)?).collect())
}

fn packed<R: Read + Seek>(decoder: &mut Decoder<R>, (offset, length): (u64, u64)) -> Result<Vec<u8>, String> {
    let mut packed = vec![0; length as usize];
    if length > 0 {
        let inner = decoder.inner();
        inner.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        inner.read_exact(&mut packed).map_err(|e| e.to_string())?;
    }
    Ok(packed)
}

impl Cog {
    pub fn open(caller: &Caller, url: &str) -> Result<Cog, http::Error> {
        Cog::of(Bytes::on_the_web(caller, url)?, url)
    }

    pub fn on_disk(path: &std::path::Path) -> Result<Cog, http::Error> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Cog::of(Bytes::on_disk(path).map_err(|e| format!("{name} · {e}"))?, &name)
    }

    fn of(bytes: Bytes, url: &str) -> Result<Cog, http::Error> {
        let fault = |e: tiff::TiffError| format!("{url} · GeoTIFF: {e}");
        if !bytes.blocks.get(&0).is_some_and(|b| is_tiff(b)) {
            return Err(format!("{url} · {}", tr("geen GeoTIFF", "not a GeoTIFF")).into());
        }
        let mut decoder = Decoder::new(bytes).map_err(fault)?.with_limits(Limits::unlimited());
        let georef = georef(&mut decoder, None)?;
        let full = georef.lattice;
        let mut levels = Vec::new();
        let mut image = 0;
        loop {
            let subfile = decoder.find_tag_unsigned::<u32>(Tag::NewSubfileType).ok().flatten().unwrap_or(0);
            if subfile & 4 == 0 {
                let (w, h) = decoder.dimensions().map_err(fault)?;
                let (across, down) = decoder.chunk_dimensions();
                let tile = match decoder.get_chunk_type() {
                    ChunkType::Tile => (across, down),
                    ChunkType::Strip => (across, down.min(h)),
                };
                let bands_apart = decoder.find_tag_unsigned::<u32>(Tag::PlanarConfiguration).ok().flatten() == Some(SEPARATE_BANDS);
                let samples = if bands_apart { 1 } else { usize::from(georef.pixels.bands.max(1)) };
                let bits = decoder.get_tag_u64_vec(Tag::BitsPerSample).ok().and_then(|b| b.first().copied()).unwrap_or(1);
                let unpacked = u64::from(tile.0) * u64::from(tile.1) * samples as u64 * bits / 8;
                if decoder.get_chunk_type() == ChunkType::Strip && unpacked > LARGEST_STRIP {
                    return Err(format!("{url} · {}: {} MB. {}", tr("één strook van dit bestand is te groot om te lezen", "one strip of this file is too large to read"), unpacked >> 20, tr("Sla het bestand op in tegels.", "Save the file in tiles.")).into());
                }
                let lattice = Lattice { x0: full.x0, y1: full.y1, dx: full.dx * full.w as f64 / w as f64, dy: full.dy * full.h as f64 / h as f64, w: w as usize, h: h as usize };
                levels.push(Level { image, lattice, tile, across: w.div_ceil(tile.0), samples });
            }
            if !decoder.more_images() {
                break;
            }
            decoder.next_image().map_err(fault)?;
            image += 1;
        }
        decoder.seek_to_image(0).map_err(fault)?;
        Ok(Cog { decoder, georef, levels, current: 0 })
    }

    fn unsigned(&mut self, tag: Tag) -> Option<u32> {
        self.decoder.find_tag_unsigned::<u32>(tag).ok().flatten()
    }

    fn own(&mut self, index: u32, place: (u64, u64), samples: usize) -> Option<Result<Vec<f64>, String>> {
        let compression = self.unsigned(Tag::Compression).unwrap_or(1);
        let (across, down) = match self.decoder.get_chunk_type() {
            ChunkType::Tile => self.decoder.chunk_dimensions(),
            ChunkType::Strip => self.decoder.chunk_data_dimensions(index),
        };
        let size = across as usize * down as usize * samples;
        match compression {
            LERC => Some(self.lerc(place, samples, size)),
            LZW => self.without_end_code(place, samples, size).map(Ok),
            _ => None,
        }
    }

    fn lerc(&mut self, place: (u64, u64), samples: usize, size: usize) -> Result<Vec<f64>, String> {
        let parameters = self.decoder.get_tag_u32_vec(Tag::Unknown(LERC_PARAMETERS)).unwrap_or_default();
        let packed = packed(&mut self.decoder, place)?;
        let blob = match parameters.get(1).copied().unwrap_or(0) {
            0 => packed,
            1 => {
                let mut out = Vec::new();
                flate2::read::ZlibDecoder::new(packed.as_slice()).read_to_end(&mut out).map_err(|e| format!("LERC deflate · {e}"))?;
                out
            }
            other => return Err(format!("LERC · {} {other}", tr("onbekende extra compressie", "unknown extra compression"))),
        };
        lerc_samples(&blob, samples, size)
    }

    fn without_end_code(&mut self, place: (u64, u64), samples: usize, size: usize) -> Option<Vec<f64>> {
        let float32 = self.unsigned(Tag::SampleFormat) == Some(3) && self.unsigned(Tag::BitsPerSample) == Some(32);
        let predictor = self.unsigned(Tag::Predictor).unwrap_or(1);
        if !float32 || ![1, 3].contains(&predictor) {
            return None;
        }
        let packed = packed(&mut self.decoder, place).ok()?;
        let width = self.decoder.chunk_dimensions().0 as usize * samples * 4;
        let little = matches!(self.decoder.byte_order(), tiff::tags::ByteOrder::LittleEndian);
        let size = size * 4;
        let mut bytes = lzw(&packed, size);
        bytes.resize(size, 0);
        if predictor == 3 {
            let pixels = width / 4;
            for row in bytes.chunks_mut(width) {
                for i in samples..row.len() {
                    row[i] = row[i].wrapping_add(row[i - samples]);
                }
                let planes = row.to_vec();
                for p in 0..pixels {
                    let be = [planes[p], planes[pixels + p], planes[2 * pixels + p], planes[3 * pixels + p]];
                    row[p * 4..p * 4 + 4].copy_from_slice(&if little { [be[3], be[2], be[1], be[0]] } else { be });
                }
            }
        }
        Some(bytes.chunks_exact(4).map(|b| f64::from(if little { f32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { f32::from_be_bytes([b[0], b[1], b[2], b[3]]) })).collect())
    }

    fn level(&mut self, cell: f64) -> Result<Level, String> {
        let level = *self.levels.iter().filter(|l| l.lattice.dx <= cell * 1.0001).max_by(|a, b| a.lattice.dx.total_cmp(&b.lattice.dx)).unwrap_or(&self.levels[0]);
        if self.current != level.image {
            self.decoder.seek_to_image(level.image).map_err(|e| format!("GeoTIFF: {e}"))?;
            self.current = level.image;
        }
        Ok(level)
    }

    pub fn read(&mut self, bbox: [f64; 4], cell: f64, band: u32, nodata: &[f64]) -> Result<Raw, String> {
        let level = self.level(cell)?;
        let mut geo = self.georef.clone();
        let (first, band) = if usize::from(geo.pixels.bands) > level.samples {
            let plane = geo.band(band)? - 1;
            geo.pixels.bands = 1;
            (plane * level.across as usize * level.lattice.h.div_ceil(level.tile.1 as usize), 1)
        } else {
            (0, band)
        };
        let (at, z) = self.window(bbox, level, first, None, f32::NAN, |cog, index, at| {
            let samples = match cog.unsigned(Tag::Compression) {
                Some(LERC) => cog.own(index, at, level.samples).unwrap_or_else(|| Err("LERC".into()))?,
                _ => match cog.decoder.read_chunk(index) {
                    Ok(chunk) => values(chunk)?,
                    Err(e) => cog.own(index, at, level.samples).ok_or_else(|| format!("GeoTIFF: {e}"))??,
                },
            };
            geo.band_of(samples, band, nodata)
        })?;
        Ok(Raw { at, z, names_empty: self.georef.nodata.is_some() })
    }

    pub fn picture(&mut self, bbox: [f64; 4], cell: f64) -> Result<(Lattice, image::RgbaImage), String> {
        self.georef.pixels.require_picture()?;
        let level = self.level(cell)?;
        let colours = colour::Colours::of(&mut self.decoder, level.image, self.georef.nodata)?;
        let (at, pixels) = self.window(bbox, level, 0, Some(cell), [0; 4], |cog, index, at| {
            colours.tile(&mut cog.decoder, index, at)
        })?;
        let image = image::RgbaImage::from_raw(at.w as u32, at.h as u32, pixels.into_flattened()).ok_or("GeoTIFF")?;
        Ok((at, colours.checked(image)?))
    }

    fn window<T: Copy>(&mut self, bbox: [f64; 4], level: Level, first: usize, picture_cell: Option<f64>, empty: T, unpack: impl Fn(&mut Self, u32, (u64, u64)) -> Result<Vec<T>, String>) -> Result<(Lattice, Vec<T>), String> {
        let l = level.lattice;
        let col = |x: f64| ((x - l.x0) / l.dx).floor();
        let row = |y: f64| ((l.y1 - y) / l.dy).floor();
        let (c0, c1) = (col(bbox[0]).max(0.0) as usize, (col(bbox[2]).min(l.w as f64 - 1.0)).max(-1.0));
        let (r0, r1) = (row(bbox[3]).max(0.0) as usize, (row(bbox[1]).min(l.h as f64 - 1.0)).max(-1.0));
        if c1 < c0 as f64 || r1 < r0 as f64 {
            return Ok((Lattice { w: 0, h: 0, ..l }, Vec::new()));
        }
        let (c1, r1) = (c1 as usize, r1 as usize);
        let (width, height) = (c1 - c0 + 1, r1 - r0 + 1);
        let budget = crate::gis::raster::MAX_TOTAL_PX as usize;
        let large = width.saturating_mul(height) > budget;
        let samples = |n: usize, step: f64| match picture_cell {
            Some(cell) if large && cell > step => ((n as f64 * step / cell).ceil() as usize).clamp(1, n),
            _ => n,
        };
        let (w, h) = (samples(width, l.dx), samples(height, l.dy));
        let at = Lattice { x0: l.x0 + c0 as f64 * l.dx, y1: l.y1 - r0 as f64 * l.dy, dx: l.dx * (width as f64 / w as f64), dy: l.dy * (height as f64 / h as f64), w, h };
        let count = w.checked_mul(h).filter(|n| *n <= budget)
            .ok_or_else(|| tr("Te veel pixels in het bronbestand. Kies een kleiner gebied.", "Too many source pixels. Choose a smaller area."))?;
        let mut values_out = vec![empty; count];
        let (tw, th) = (level.tile.0 as usize, level.tile.1 as usize);
        let across = level.across as usize;
        let places = places(&mut self.decoder)?;
        let place = |index: usize| places.get(index).copied().ok_or_else(|| format!("GeoTIFF · {} {index}", tr("geen plaats voor tegel of strook", "no place for tile or strip")));
        let output = |tile: usize, size: usize, start: usize, span: usize, n: usize| {
            let edge = |i: usize| {
                let offset = (i * size).saturating_sub(start).min(span);
                (2 * n * offset).saturating_sub(span).div_ceil(2 * span)
            };
            edge(tile)..edge(tile + 1)
        };
        let sample = |i: usize, span: usize, n: usize| ((2 * i + 1) * span) / (2 * n);
        let columns = (c0 / tw..=c1 / tw).map(|tx| (tx, output(tx, tw, c0, width, w))).filter(|(_, cols)| !cols.is_empty()).collect::<Vec<_>>();
        let rows = (r0 / th..=r1 / th).map(|ty| (ty, output(ty, th, r0, height, h))).filter(|(_, rows)| !rows.is_empty());
        let needed = |ty: usize| columns.iter().map(move |(tx, _)| place(first + ty * across + tx));
        if !large {
            self.decoder.inner().load_all(rows.clone().flat_map(|(ty, _)| needed(ty)).collect::<Result<_, _>>()?).map_err(|e| e.to_string())?;
        }
        for (ty, rows) in rows {
            if large {
                let bytes = self.decoder.inner();
                if bytes.blocks.len() as u64 * BLOCK > 4 * ONE_REQUEST && bytes.blocks.len() as u64 * BLOCK < bytes.length {
                    bytes.blocks.retain(|&block, _| block == 0);
                }
                bytes.load_all(needed(ty).collect::<Result<_, _>>()?).map_err(|e| e.to_string())?;
            }
            for &(tx, ref cols) in &columns {
                let at = place(first + ty * across + tx)?;
                if at.1 == 0 {
                    continue;
                }
                let index = (first + ty * across + tx) as u32;
                let (cw, ch) = self.decoder.chunk_data_dimensions(index);
                let pixels = unpack(self, index, at)?;
                let stride = if pixels.len() == tw * th { tw } else { pixels.len() / (ch as usize).max(1) };
                if stride < cw as usize {
                    return Err(tr("GeoTIFF: onvolledige tegel", "GeoTIFF: incomplete tile").into());
                }
                for y in rows.clone() {
                    let r = r0 + sample(y, height, h) - ty * th;
                    if width == w {
                        let from = r * stride + c0 + cols.start - tx * tw;
                        values_out[y * w + cols.start..y * w + cols.end].copy_from_slice(&pixels[from..from + cols.len()]);
                    } else {
                        for x in cols.clone() {
                            let c = c0 + sample(x, width, w) - tx * tw;
                            values_out[y * w + x] = pixels[r * stride + c];
                        }
                    }
                }
            }
        }
        Ok((at, values_out))
    }
}

fn lzw(packed: &[u8], size: usize) -> Vec<u8> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    let mut out = Vec::with_capacity(size);
    let mut table: Vec<Vec<u8>> = (0..=255u8).map(|b| vec![b]).chain([Vec::new(), Vec::new()]).collect();
    let (mut width, mut buffer, mut held, mut at) = (9u32, 0u64, 0u32, 0usize);
    let mut previous: Option<usize> = None;
    while out.len() < size {
        while held < width && at < packed.len() {
            buffer = (buffer << 8) | u64::from(packed[at]);
            held += 8;
            at += 1;
        }
        if held < width {
            break;
        }
        let code = ((buffer >> (held - width)) & ((1 << width) - 1)) as usize;
        held -= width;
        if code == CLEAR {
            table.truncate(END + 1);
            width = 9;
            previous = None;
            continue;
        }
        if code == END {
            break;
        }
        let entry = match (table.get(code), previous) {
            (Some(e), _) if code != CLEAR && code != END => e.clone(),
            (None, Some(p)) if code == table.len() => {
                let mut e = table[p].clone();
                e.push(table[p][0]);
                e
            }
            _ => break,
        };
        out.extend_from_slice(&entry);
        if let Some(p) = previous {
            let mut grown = table[p].clone();
            grown.push(entry[0]);
            table.push(grown);
        }
        previous = Some(code);
        if table.len() + 1 >= 1 << width && width < 12 {
            width += 1;
        }
    }
    out
}

