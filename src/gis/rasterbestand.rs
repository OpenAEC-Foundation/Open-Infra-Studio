use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::{Rgba, RgbaImage};

use super::terrain::{self, Grid};
use super::crs::{HeightUnit, XY};
use super::files::{prj_beside, Statement};
use super::raster::PlacedImage;
use super::site::Site;
use super::units::{self, Stated};
use crate::bridge;
use crate::emit;
use crate::lang::{tr, DecimalMark};
use crate::nlcs::{self, Element};
use crate::sources::techniques::geotiff;

pub const EXTENSIONS: &[&str] = &["tif", "tiff", "asc", "jpg", "jpeg", "png", "las", "laz", "e57", "ply", "pts", "xyz"];

pub enum Raster {
    Image { img: RgbaImage, bbox: [f64; 4], crs: Option<String> },
    Heights { grid: Grid, crs: Option<String>, height_unit: Option<Stated> },
}

pub fn stated_height_unit(keys: &[u64]) -> Option<Stated> {
    const VERTICAL_SYSTEM: u64 = 4096;
    const VERTICAL_UNITS: u64 = 4099;
    const UNDEFINED: [u64; 2] = [0, 32767];
    let stated = |key: u64| keys.get(4..)?.chunks_exact(4).find(|k| k[0] == key && k[1] == 0).map(|k| k[3]).filter(|code| !UNDEFINED.contains(code)).map(|code| format!("EPSG:{code}"));
    units::known_first(stated(VERTICAL_UNITS).and_then(|unit| units::stated(&unit)), || {
        super::crs::stated_height_unit(&stated(VERTICAL_SYSTEM)?).map(Stated::Metres)
    })
}

fn gdal_band_unit(metadata: &str) -> Option<Stated> {
    let (_, unit) = metadata.split_once("role=\"unittype\">")?;
    units::stated(unit.split('<').next()?)
}

fn turned_or_mirrored() -> String {
    tr("het raster is gedraaid of gespiegeld en kan zo niet geplaatst worden; zet het in een GIS-programma eerst recht (noord boven)", "the raster is rotated or mirrored and cannot be placed like that; straighten it in a GIS program first (north up)").into()
}

fn turn_bits_stored_lowest_first(bytes: &mut [u8]) -> tiff::TiffResult<()> {
    use tiff::decoder::Decoder;
    use tiff::tags::{CompressionMethod, Tag};
    const LOWEST_FIRST: u16 = 2;
    let mut dec = Decoder::new(Cursor::new(&*bytes))?;
    let jpeg = [CompressionMethod::JPEG, CompressionMethod::ModernJPEG].map(|method| Some(method.to_u16()));
    if dec.find_tag_unsigned::<u16>(Tag::FillOrder)? != Some(LOWEST_FIRST) || jpeg.contains(&dec.find_tag_unsigned::<u16>(Tag::Compression)?) {
        return Ok(());
    }
    let mut listed = |tag: Tag| Ok::<_, tiff::TiffError>(dec.find_tag_unsigned_vec::<u64>(tag)?.unwrap_or_default());
    let (offsets, sizes) = ([listed(Tag::StripOffsets)?, listed(Tag::TileOffsets)?].concat(), [listed(Tag::StripByteCounts)?, listed(Tag::TileByteCounts)?].concat());
    let pieces: BTreeSet<(u64, u64)> = offsets.into_iter().zip(sizes).collect();
    for (offset, size) in pieces {
        let start = usize::try_from(offset)?.min(bytes.len());
        let end = start.saturating_add(usize::try_from(size)?).min(bytes.len());
        bytes[start..end].iter_mut().for_each(|byte| *byte = byte.reverse_bits());
    }
    Ok(())
}

#[derive(Default)]
struct EmptyCells {
    replace: bool,
    values: Vec<f64>,
    file_marker: Option<f64>,
    counts: BTreeMap<u64, usize>,
    range: Option<(f64, f64, usize)>,
}

impl EmptyCells {
    fn from_command(option: Option<&str>) -> Result<Self, String> {
        let Some(option) = option else { return Ok(Self::default()) };
        let mut parts = option.split(';').map(str::trim).peekable();
        let replace = parts.next_if(|p| p.eq_ignore_ascii_case("none")).is_some();
        let mut values = Vec::new();
        for part in parts {
            let Some(value) = part.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite()) else {
                return Err(tr("Geef de lege waarde als getal, bijvoorbeeld NODATA=-9999, of gebruik NODATA=none om alle hoogten te behouden.", "Give the empty value as a number, for example NODATA=-9999, or use NODATA=none to keep all heights.").into());
            };
            values.push(value);
        }
        Ok(Self { replace, values, ..Self::default() })
    }

    fn use_file_marker(&mut self, value: Option<f64>) {
        if !self.replace {
            self.file_marker = value;
            self.values.extend(value);
        }
    }

    const LISTED: usize = 5;

    fn count(&mut self, value: f64, cells: usize) {
        let (low, high, total) = self.range.get_or_insert((value, value, 0));
        *low = low.min(value);
        *high = high.max(value);
        *total += cells;
        if self.counts.len() > Self::LISTED {
            return;
        }
        let key = if value == 0.0 { 0 } else if value.is_nan() { f64::NAN.to_bits() } else { value.to_bits() };
        *self.counts.entry(key).or_default() += cells;
    }

    fn mask_and_report(&mut self, z: &mut [f32], path: &Path, chosen: Option<&str>, option: Option<&str>) -> String {
        let mut zeros = 0;
        if !self.replace {
            for (marker, count) in terrain::likely_empty(z) {
                if marker == 0.0 {
                    zeros = count;
                } else {
                    for value in z.iter_mut().filter(|v| **v == marker) {
                        *value = f32::NAN;
                    }
                    self.count(f64::from(marker), count);
                }
            }
        }
        let mut notes = Vec::new();
        let printed = |marker: f64| match marker.abs() >= 1e30 {
            true if f64::from(marker as f32) == marker => format!("{:e}", marker as f32),
            true => format!("{marker:e}"),
            false => marker.to_string(),
        };
        if let Some((low, high, total)) = self.range.filter(|_| self.counts.len() > Self::LISTED) {
            let (lo, hi) = (printed(low), printed(high));
            notes.push(crate::lang::tr_format!("{total} cellen als leeg gelezen. Laagste weggelaten waarde {lo}, hoogste {hi}.", "Treated {total} cells as empty. Lowest excluded value {lo}, highest {hi}."));
        } else {
            for (&bits, count) in &self.counts {
                let value = printed(f64::from_bits(bits));
                notes.push(crate::lang::tr_format!("{count} cellen met waarde {value} als leeg gelezen.", "Treated {count} cells with value {value} as empty."));
            }
        }
        let mut line = format!(">GIS_FILE \"{}\"", path.display());
        if let Some(code) = chosen {
            line.push_str(&format!(" {code}"));
        }
        let excluded: Vec<_> = self.counts.keys().map(|&bits| f64::from_bits(bits)).filter(|v| v.is_finite()).collect();
        if let Some(marker) = self.file_marker.filter(|m| excluded.contains(m) && excluded.len() > 1 && self.counts.len() <= Self::LISTED) {
            let other = excluded.iter().filter(|&&v| v != marker).map(|&v| printed(v)).collect::<Vec<_>>().join(";");
            let value = printed(marker);
            notes.push(crate::lang::tr_format!("Is {value} toch een echte hoogte? Behoud die en laat de andere lege waarden weg met {line} NODATA=none;{other}", "If the file wrongly marks {value} as empty, keep it and exclude the other empty values with {line} NODATA=none;{other}"));
        } else if !excluded.is_empty() {
            notes.push(crate::lang::tr_format!("Zijn dit echte hoogten? Lees alle waarden in met {line} NODATA=none", "Are these real heights? Keep all values with {line} NODATA=none"));
        }
        if zeros > 0 {
            let other = option.map(|v| format!(";{v}")).unwrap_or_default();
            notes.push(crate::lang::tr_format!("{zeros} cellen zijn precies 0 en tellen mee als hoogte. Zijn ze leeg? Gebruik {line} NODATA=0{other}", "Kept {zeros} cells at exactly 0 as heights. If they are empty, use {line} NODATA=0{other}"));
        }
        notes.join("\n")
    }
}

fn read_geotiff(mut bytes: Vec<u8>, empty: &mut EmptyCells, placed_beside: impl FnOnce(u32, u32) -> Result<Option<[f64; 4]>, String>, settled: impl FnOnce(Statement) -> Result<Option<String>, String>) -> Result<Raster, String> {
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::{SampleFormat, Tag};
    use geotiff::colour::{Colours, read_fault, too_large};
    use tiff::ColorType;
    let err = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    turn_bits_stored_lowest_first(&mut bytes).map_err(err)?;
    let mut dec = Decoder::new(Cursor::new(bytes)).map_err(err)?;
    let (w, h) = dec.dimensions().map_err(err)?;
    let keys = dec.get_tag_u64_vec(Tag::Unknown(geotiff::GEO_KEYS)).ok();
    let crs = settled(geotiff::stated_system(keys.as_deref().unwrap_or_default(), &geotiff::texts_of(&mut dec)))?;
    let height_unit = units::known_first(keys.as_deref().and_then(stated_height_unit), || gdal_band_unit(&dec.get_tag_ascii_string(Tag::Unknown(42112)).ok()?));
    let nodata: Option<f64> = dec.get_tag_ascii_string(Tag::GdalNodata).ok().and_then(|s| s.trim().trim_end_matches('\0').parse().ok());
    let bbox = match geotiff::own_place(&mut dec, &geotiff::keys_of(keys.as_deref().unwrap_or_default())) {
        Some(own) => north_up(own.steps, own.corner, w, h).ok_or_else(turned_or_mirrored)?,
        None => placed_beside(w, h)?.ok_or(tr("GeoTIFF zonder georeferentie (geen tiepoint of transformatie); een world file (.tfw) helpt", "GeoTIFF without georeference (no tie point or transformation); a world file (.tfw) helps"))?,
    };
    const MOST_PIXELS: u64 = 256 * 1024 * 1024;
    if u64::from(w) * u64::from(h) > MOST_PIXELS {
        return Err(too_large(w, h));
    }
    let heights = match dec.colortype() {
        Ok(ColorType::Gray(16 | 32 | 64)) => true,
        Ok(ColorType::Gray(8)) => dec.image_buffer_layout().map_err(err)?.sample_format == SampleFormat::Int,
        _ => false,
    };
    if !heights {
        let colours = Colours::of(&mut dec, 0, nodata)?;
        let img = colours.whole(&mut dec)?;
        return Ok(Raster::Image { img, bbox, crs });
    }
    let data = dec.read_image().map_err(|e| read_fault(e, w, h))?;
    let kept_as_half = matches!(data, DecodingResult::F16(_));
    let kept_as_single = matches!(data, DecodingResult::F32(_));
    empty.use_file_marker(nodata);
    if kept_as_single {
        empty.file_marker = empty.file_marker.map(|v| f64::from(v as f32));
    }
    let v = geotiff::values(data)?;
    let [x0, y0, x1, y1] = bbox;
    let (cell, tall) = ((x1 - x0) / w as f64, (y1 - y0) / h as f64);
    if (cell - tall).abs() * h as f64 > cell / 2.0 {
        return Err(crate::lang::tr_format!("dit hoogtemodel heeft cellen die niet vierkant zijn ({cell} bij {tall}); maak er in een GIS-programma eerst vierkante cellen van", "this elevation model has cells that are not square ({cell} by {tall}); resample it to square cells in a GIS program first"));
    }
    let z = v.into_iter().map(|v| {
        let marked = empty.values.iter().any(|&n| v == n || (kept_as_single && v == f64::from(n as f32)) || (kept_as_half && (v - n).abs() <= n.abs() / 2048.0));
        if !v.is_finite() || marked || (!empty.replace && v.abs() > 1.0e5) {
            empty.count(v, 1);
            f32::NAN
        } else {
            v as f32
        }
    }).collect();
    Ok(Raster::Heights { grid: Grid { x0, y1, cell, w: w as usize, h: h as usize, z, beside: None }, crs, height_unit })
}

pub fn read_asc(text: &str) -> Result<Grid, String> {
    asc_grid(text, &mut EmptyCells::default())
}

fn asc_grid(text: &str, empty: &mut EmptyCells) -> Result<Grid, String> {
    let mut head = std::collections::HashMap::new();
    let mut lines = text.lines().peekable();
    while let Some(l) = lines.peek() {
        let mut parts = l.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some(k), Some(v)) if matches!(k.to_ascii_lowercase().as_str(), "ncols" | "nrows" | "xllcorner" | "yllcorner" | "xllcenter" | "yllcenter" | "cellsize" | "nodata_value") => {
                head.insert(k.to_ascii_lowercase(), v.parse::<f64>().map_err(|_| format!("ASC: kopregel '{l}'"))?);
                lines.next();
            }
            _ => break,
        }
    }
    let get = |k: &str| head.get(k).copied().ok_or_else(|| crate::lang::tr_format!("ASC: '{k}' ontbreekt", "ASC: '{k}' is missing"));
    let dimension = |key: &str| -> Result<usize, String> {
        let value = get(key)?;
        if !value.is_finite() || value <= 0.0 || value.fract() != 0.0 || value >= usize::MAX as f64 {
            return Err(crate::lang::tr_format!("ASC: '{key}' moet een positief geheel getal zijn", "ASC: '{key}' must be a positive whole number"));
        }
        Ok(value as usize)
    };
    let (w, h, cell) = (dimension("ncols")?, dimension("nrows")?, get("cellsize")?);
    let count = w.checked_mul(h).filter(|n| *n <= isize::MAX as usize / std::mem::size_of::<f32>()).ok_or(crate::lang::tr("ASC: rasterafmetingen zijn te groot", "ASC: the grid is too large"))?;
    if !cell.is_finite() || cell <= 0.0 {
        return Err(crate::lang::tr("ASC: cellsize moet positief en eindig zijn", "ASC: cellsize must be positive and finite").into());
    }
    let x0 = head.get("xllcorner").copied().or_else(|| head.get("xllcenter").map(|c| c - cell / 2.0)).ok_or(crate::lang::tr("ASC: xllcorner ontbreekt", "ASC: xllcorner is missing"))?;
    let y0 = head.get("yllcorner").copied().or_else(|| head.get("yllcenter").map(|c| c - cell / 2.0)).ok_or(crate::lang::tr("ASC: yllcorner ontbreekt", "ASC: yllcorner is missing"))?;
    let y1 = y0 + h as f64 * cell;
    if ![x0, y0, x0 + w as f64 * cell, y1].iter().all(|v| v.is_finite()) {
        return Err(crate::lang::tr("ASC: niet-eindige rasterbegrenzing", "ASC: the grid bounds are not finite").into());
    }
    empty.use_file_marker(head.get("nodata_value").copied());
    let mut z = Vec::new();
    for (i, token) in lines.flat_map(|l| l.split_whitespace()).enumerate() {
        if i >= count {
            return Err(crate::lang::tr_format!("ASC: meer dan {count} rasterwaarden", "ASC: more than {count} grid values"));
        }
        let value = token.parse::<f64>().map_err(|_| crate::lang::tr_format!("ASC: ongeldige rasterwaarde {}: '{token}'", "ASC: invalid grid value {}: '{token}'", i + 1))?;
        if empty.values.contains(&value) || (value.abs() >= 1e30 && empty.values.iter().any(|&v| v as f32 == value as f32 && (v as f32).is_finite())) || (value.is_nan() && head.get("nodata_value").is_some_and(|n| n.is_nan())) {
            empty.count(value, 1);
            z.push(f32::NAN);
        } else if !value.is_finite() || !(value as f32).is_finite() {
            return Err(crate::lang::tr_format!("ASC: rasterwaarde {} is niet eindig of te groot", "ASC: grid value {} is not finite or too large", i + 1));
        } else {
            z.push(value as f32);
        }
    }
    if z.len() != count {
        return Err(crate::lang::tr_format!("ASC: {} waarden, {count} verwacht", "ASC: {} values, {count} expected", z.len()));
    }
    Ok(Grid { x0, y1, cell, w, h, z, beside: None })
}

fn north_up([a, d, b, e]: [f64; 4], [x0, y1]: [f64; 2], w: u32, h: u32) -> Option<[f64; 4]> {
    let straight = b.abs() <= 1e-9 && d.abs() <= 1e-9 && a > 0.0 && e < 0.0;
    straight.then_some([x0, y1 + e * h as f64, x0 + a * w as f64, y1])
}

fn world_file(path: &Path, w: u32, h: u32) -> Result<Option<[f64; 4]>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let short: String = ext.chars().take(1).chain(ext.chars().last()).chain(['w']).collect();
    let beside = [&short, "wld", &format!("{ext}w")].into_iter().map(|ending| super::files::beside(path, ending)).find(|p| p.is_file());
    let Some(beside) = beside else { return Ok(None) };
    let name = beside.file_name().unwrap_or_default().to_string_lossy();
    let text = std::fs::read_to_string(&beside).map_err(|e| format!("{name}: {e}"))?;
    let numbers: Result<Vec<f64>, _> = text.split_whitespace().take(6).map(str::parse).collect();
    let Ok([a, d, b, e, x, y]) = <[f64; 6]>::try_from(numbers.unwrap_or_default()) else {
        return Err(crate::lang::tr_format!("{name} is geen leesbare world file: er horen zes getallen in te staan, elk op een eigen regel", "{name} is not a readable world file: it should hold six numbers, each on a line of its own"));
    };
    north_up([a, d, b, e], [x - a / 2.0, y - e / 2.0], w, h).map(Some).ok_or_else(|| format!("{name}: {}", turned_or_mirrored()))
}

fn called(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

pub struct Asked<'a> {
    pub typed: Option<&'a str>,
    pub project: &'a str,
}

fn stated_in_or_beside(path: &Path, inside: Statement, asked: &Asked) -> Result<Option<(String, &'static str)>, String> {
    if let Ok(Some(code)) = inside {
        return Ok(Some((code, "bestand")));
    }
    let beside = prj_beside(path).map_err(|said| said.question(&format!("{} (.prj)", called(path)), asked.typed, asked.project))?;
    match (beside, inside) {
        (Some(code), _) => Ok(Some((code, ".prj"))),
        (None, Ok(_)) => Ok(None),
        (None, Err(said)) => Err(said.question(&called(path), asked.typed, asked.project)),
    }
}

fn read(path: &Path, chosen: Option<&str>, empty: &mut EmptyCells, asked: &Asked) -> Result<Raster, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let crs_of = |inside: Statement| match chosen {
        Some(code) => Ok(Some(super::crs::normalize(code))),
        None => Ok(stated_in_or_beside(path, inside, asked)?.map(|(code, _)| code)),
    };
    match ext.as_str() {
        "tif" | "tiff" => {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            match read_geotiff(bytes, empty, |w, h| world_file(path, w, h), crs_of)? {
                image @ Raster::Image { .. } => Ok(image),
                Raster::Heights { grid, crs, height_unit } => Ok(Raster::Heights { grid, crs, height_unit: units::known_first(height_unit, || super::files::prj_height_unit(path)) }),
            }
        }
        "asc" => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Raster::Heights { grid: asc_grid(&text, empty)?, crs: crs_of(Ok(None))?, height_unit: super::files::prj_height_unit(path) })
        }
        "jpg" | "jpeg" | "png" => {
            let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.to_rgba8();
            let bbox = world_file(path, img.width(), img.height())?.ok_or(crate::lang::tr("geen world file (.jgw/.pgw/.wld) naast de afbeelding: zonder kan het niet geplaatst worden", "no world file (.jgw/.pgw/.wld) next to the image: it cannot be placed without one"))?;
            Ok(Raster::Image { img, bbox, crs: crs_of(Ok(None))? })
        }
        _ => Err(crate::lang::tr_format!("{ext}: geen rasterformaat", "{ext}: not a raster format")),
    }
}

pub fn hillshade(g: &Grid, cell_in_metres: f64) -> RgbaImage {
    let mut img = RgbaImage::new(g.w as u32, g.h as u32);
    let at = |c: i64, r: i64| -> Option<f64> { g.at(c.clamp(0, g.w as i64 - 1) as usize, r.clamp(0, g.h as i64 - 1) as usize) };
    let (az, alt) = (315f64.to_radians(), 45f64.to_radians());
    for r in 0..g.h as i64 {
        for c in 0..g.w as i64 {
            let Some(z) = at(c, r) else { continue };
            let dzdx = (at(c + 1, r).unwrap_or(z) - at(c - 1, r).unwrap_or(z)) / (2.0 * cell_in_metres);
            let dzdy = (at(c, r - 1).unwrap_or(z) - at(c, r + 1).unwrap_or(z)) / (2.0 * cell_in_metres);
            let slope = (dzdx.hypot(dzdy)).atan();
            let aspect = dzdy.atan2(-dzdx);
            let v = (alt.sin() * slope.cos() + alt.cos() * slope.sin() * (az - aspect).cos()).clamp(0.0, 1.0);
            let s = (40.0 + v * 215.0) as u8;
            img.put_pixel(c as u32, r as u32, Rgba([s, s, s, 255]));
        }
    }
    img
}

fn typed(path: &Path) -> String {
    format!("GIS_RASTER_IMPORT \"{}\"", path.display())
}

pub fn import_path(site: &Site, path: &Path, chosen: Option<&str>, nodata: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    let grids_only = tr("NODATA geldt alleen voor een hoogteraster in ASC of GeoTIFF. Laat NODATA weg voor dit bestand.", "NODATA applies only to ASC or GeoTIFF height grids. Remove NODATA for this file.");
    if super::pointcloud::is_point_file(path) {
        if nodata.is_some() {
            return Err(grids_only.into());
        }
        return point_cloud(site, path, chosen, progress);
    }
    let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let f = t.unit_factor;
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster").to_string();
    progress(crate::lang::tr_format!("{} lezen…", "Reading {}…", path.display()));
    let mut empty = EmptyCells::from_command(nodata)?;
    let mut command = typed(path);
    if let Some(value) = nodata {
        command.push_str(&format!(" NODATA={value}"));
    }
    let raster = read(path, chosen, &mut empty, &Asked { typed: Some(&command), project: &site.crs })?;
    let dir = bridge::image_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    match raster {
        Raster::Image { img, bbox, crs } => {
            if nodata.is_some() {
                return Err(grids_only.into());
            }
            let known = crs.is_some();
            let crs = crs.unwrap_or_else(|| site.crs.clone());
            let placement = super::crs::Placement::start();
            let (img, bbox) = to_site(&placement, site, img, bbox, &crs)?;
            let file = super::raster::save_unless_there(&img, &dir, &name, false)?;
            let placed = PlacedImage::of(&img, file.clone(), bbox);
            let group = bridge::file_source(path);
            let layer = bridge::file_layer(&group, &name)?;
            let label = format!("Raster {name}");
            let refreshed = bridge::with_import_undo(&label, || {
                bridge::ensure_layer(&layer, ocs_plugin_api::host::codec::Color::ByLayer);
                bridge::refresh_map(&label, &group, emit::images(site, &[placed], &layer, f, 0), &bridge::Delivery { service: bridge::Service::File, ..bridge::Delivery::placed(placement.position_of_a_file(known, &crs, &site.crs)) })
            })?;
            let n = refreshed.in_drawing();
            let summary = crate::lang::tr_format!("{name}: {}×{} px geplaatst ({crs}) — {n} element op {layer}.", "{name}: {}×{} px placed ({crs}) — {n} entity on {layer}.", img.width(), img.height());
            Ok(refreshed.tell(summary))
        }
        Raster::Heights { mut grid, crs, height_unit } => {
            let known = crs.is_some();
            let crs = crs.unwrap_or_else(|| site.crs.clone());
            let unit = site.height_unit(height_unit, &crs);
            let note = empty.mask_and_report(&mut grid.z, path, chosen, nodata);
            for z in &mut grid.z {
                *z = (f64::from(*z) * unit.metres) as f32;
            }
            let placed = heights(site, &grid, (known, &crs), &name, &bridge::file_source(path), &dir, f, progress);
            let mut result = match placed {
                Ok(summary) => with_assumption(summary, &unit),
                Err(why) if !note.is_empty() => return Err(format!("{why}\n{note}")),
                Err(why) => return Err(why),
            };
            if !note.is_empty() {
                result.push_str(&format!("\n{note}"));
            }
            if nodata.is_some() || !empty.counts.is_empty() {
                replacement_advice(&mut result);
            }
            Ok(result)
        }
    }
}

fn replacement_advice(result: &mut String) {
    use crate::civiel::terrein::{terrain_status, TerrainGroups};
    use ocs_plugin_api::host::codec::EntityType;
    let Some(entities) = bridge::view_reader().and_then(|view| bridge::view_printed(&view)) else { return };
    let faces: Vec<_> = entities.into_iter().map(|(e, _)| e).filter(|e| matches!(e, EntityType::Mesh(_) | EntityType::Face3D(_)) && terrain_status(e) == Some('B')).collect();
    if faces.is_empty() {
        return;
    }
    let doc = bridge::document_of(faces, &[]);
    let groups = TerrainGroups::new(&doc);
    let mut seen = BTreeSet::new();
    for e in doc.model_space_entities().filter(|e| seen.insert(groups.delivery(e))) {
        let handle = crate::civiel::api::handle_text(e.common().handle);
        let name = crate::object_data::value(e, "terrein").unwrap_or(tr("Terrein", "Terrain"));
        result.push_str(&crate::lang::tr_format!("\nKomt '{name}' ({handle}) uit dit bestand? Selecteer de nieuwe hoogtelijnen en vervang het oude terrein met >CIV_TIN BRON=SELECTIE VERVANGT={handle}", "\nIf '{name}' ({handle}) came from this file, select the new contours and replace the old terrain with >CIV_TIN BRON=SELECTIE VERVANGT={handle}"));
    }
}

fn with_assumption(message: String, unit: &HeightUnit) -> String {
    match unit.assumption() {
        Some(said) => format!("{message} {said}"),
        None => message,
    }
}

fn to_site(placement: &super::crs::Placement, site: &Site, img: RgbaImage, bbox: [f64; 4], crs: &str) -> Result<(RgbaImage, [f64; 4]), String> {
    if crs.eq_ignore_ascii_case(&site.crs) {
        return Ok((img, bbox));
    }
    let dst = super::site::envelope(bbox, &placement.transformer(crs, &site.crs)?)?;
    let (w, h) = (img.width(), img.height());
    let out = super::raster::warp(&img, &placement.transformer(&site.crs, crs)?, bbox, dst, w, h)?;
    Ok((out, dst))
}

fn heights(site: &Site, grid: &Grid, (known, crs): (bool, &str), name: &str, group: &str, dir: &Path, f: f64, progress: &dyn Fn(String)) -> Result<String, String> {
    let (lo, hi) = grid.range().ok_or(crate::lang::tr("het hoogtemodel heeft geen waarden", "the elevation model has no values"))?;
    progress(crate::lang::tr("Reliëf en hoogtelijnen…", "Relief and contours…").into());
    let cell = grid.cell * super::crs::metres_per_unit(crs).unwrap_or(1.0);
    let shade = hillshade(grid, cell);
    let bbox = [grid.x0, grid.y1 - grid.h as f64 * grid.cell, grid.x0 + grid.w as f64 * grid.cell, grid.y1];
    let placement = super::crs::Placement::start();
    let (shade, sbbox) = to_site(&placement, site, shade, bbox, crs)?;
    let file = super::raster::save_unless_there(&shade, dir, &format!("{name}_relief"), false)?;
    let relief_layer = bridge::file_layer(group, &format!("{name} relief"))?;
    let mut ents = emit::images(site, &[PlacedImage::of(&shade, file, sbbox)], &relief_layer, f, 0);
    let interval = crate::civiel::nice_step(((hi - lo) / 20.0).max(0.01));
    let levels = terrain::levels((lo, hi), interval)?;
    let lines = terrain::contours(grid, &levels, 4.0 * grid.cell);
    let to = super::vector::data_to_site_in(&placement, site, crs, &[])?;
    let opt = crate::basisdata::NlcsOptions::default().following(crate::discipline::DESIGN)?;
    let spec = nlcs::layer(nlcs::object_by_name("OG", "HOOGTELIJN").ok_or(crate::lang::tr("NLCS OG-HOOGTELIJN ontbreekt", "NLCS OG-HOOGTELIJN is missing"))?, opt.status, &opt.discipline, Element::G);
    let k = opt.scale / 1000.0 * f;
    let mut count = 0;
    for (level, polys) in &lines {
        let data = crate::civiel::record(&[("hoogte", format!("{level:.3}"))]);
        for (pts, closed) in polys {
            let d: Vec<XY> = pts.iter().filter_map(|p| to(*p)).map(|q| site.to_drawing(q, f)).collect();
            if d.len() < 2 {
                continue;
            }
            for mut e in emit::polylines(&[(d, *closed)], &spec.name, k, Some(&data)) {
                if let ocs_plugin_api::host::codec::EntityType::LwPolyline(l) = &mut e {
                    l.elevation = level * f;
                }
                ents.push(e);
                count += 1;
            }
        }
    }
    let label = crate::lang::tr_format!("Hoogtemodel {name}", "Elevation model {name}");
    let refreshed = bridge::with_import_undo(&label, || {
        bridge::ensure_layer(&relief_layer, ocs_plugin_api::host::codec::Color::ByLayer);
        bridge::ensure_nlcs_layer(&spec);
        bridge::refresh_map(&label, group, ents, &bridge::Delivery { service: bridge::Service::File, ..bridge::Delivery::placed(placement.position_of_a_file(known, crs, &site.crs)) })
    })?;
    let n = refreshed.in_drawing();
    let summary = crate::lang::tr_format!(
        "{name}: hoogtemodel {}×{} cellen van {} m, {} tot {} m — reliëf en {count} hoogtelijnen om de {} m ({n} elementen).", "{name}: elevation model {}×{} cells of {} m, {} to {} m — relief and {count} contours every {} m ({n} entities).",
        grid.w,
        grid.h,
        format!("{}", (cell * 1e6).round() / 1e6).with_decimal_mark(),
        crate::hoogte::nap(lo, 2),
        crate::hoogte::nap(hi, 2),
        format!("{interval}").with_decimal_mark()
    );
    Ok(refreshed.tell(summary))
}

const MAX_SCAN_POINTS: usize = 30_000_000;

pub fn point_file_crs(site: &Site, path: &Path, chosen: Option<&str>, typed: Option<&str>) -> Result<(String, &'static str), String> {
    if let Some(code) = chosen {
        return Ok((super::crs::normalize(code), "opdracht"));
    }
    Ok(declared_point_crs(path, typed, &site.crs)?.unwrap_or_else(|| (site.crs.clone(), "project")))
}

pub fn system_file(path: &Path) -> std::path::PathBuf { super::files::beside(path, "prj") }

pub fn declared_point_crs(path: &Path, typed: Option<&str>, project: &str) -> Result<Option<(String, &'static str)>, String> {
    stated_in_or_beside(path, super::pointcloud::file_crs(path), &Asked { typed, project })
}

fn point_cloud(site: &Site, path: &Path, chosen: Option<&str>, progress: &dyn Fn(String)) -> Result<String, String> {
    let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no active drawing"))?;
    let f = t.unit_factor;
    let (crs, crs_from) = point_file_crs(site, path, chosen, Some(&typed(path)))?;
    let height_unit = super::pointcloud::height_unit(path, Some(site), &crs);
    let placement = super::crs::Placement::start();
    let to = super::vector::data_to_site_in(&placement, site, &crs, &[])?;
    let place = site.placing(f);
    let mut stride = 1u64;
    let mut seen = 0u64;
    let (mut xyz, mut rgb, mut class, mut inten) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut any_rgb, mut any_class) = (false, false);
    progress(format!("{} …", path.display()));
    let pass = super::pointcloud::stream_file(path, None, 0.0, &crs, height_unit.metres, progress, &mut |s| {
        seen += 1;
        if !seen.is_multiple_of(stride) {
            return true;
        }
        let Some(q) = to([s.xyz[0], s.xyz[1]]) else { return true };
        let d = place(q);
        xyz.push([d[0], d[1], s.xyz[2] * f]);
        any_rgb |= s.rgb.is_some_and(|c| c != [0; 3]);
        rgb.push(s.rgb.unwrap_or([180, 180, 180]));
        let c = s.class.unwrap_or(0);
        any_class |= c > 1;
        class.push(c);
        inten.push(s.intensity);
        if xyz.len() >= MAX_SCAN_POINTS {
            halve(&mut xyz);
            halve(&mut rgb);
            halve(&mut class);
            halve(&mut inten);
            stride *= 2;
        }
        true
    })?;
    if xyz.is_empty() {
        return Err(crate::import::followed_by(crate::lang::tr("geen punten in het bestand", "no points in the file").into(), pass.what_was_left_out()));
    }
    let cols: Vec<[u8; 3]> = if any_rgb {
        rgb
    } else if any_class {
        let by_class = |c: u8| super::pointcloud::CLASSES.iter().find(|k| k.0 == c).map(|k| k.2).unwrap_or([160, 160, 160]);
        class.iter().map(|c| by_class(*c)).collect()
    } else {
        intensity_greys(&inten).unwrap_or_else(|| height_colours(&xyz))
    };
    let dir = bridge::image_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("puntenwolk");
    progress(format!("{} ({})…", crate::lang::tr("Puntenwolk schrijven", "Writing the point cloud"), xyz.len()));
    let file: PathBuf = super::pointcloud::write_rcs(&dir, stem, &xyz, &cols, &inten)?;
    crate::civiel::api::note("punten", xyz.len());
    crate::civiel::api::note("punten_bestand", pass.read);
    crate::civiel::api::note("crs", crs.clone());
    crate::civiel::api::note("rcs", file.to_string_lossy().into_owned());
    let p = file.to_string_lossy().into_owned();
    let group = bridge::file_source(path);
    let attached = bridge::attach_imported_cloud(&p, &bridge::file_layer(&group, stem)?, &group, None, placement.position_of_a_file(crs_from != "project", &crs, &site.crs))?;
    let thinned = if stride > 1 { crate::civiel::puntenwolk::trf!(", elke {}e", ", every {}th", stride) } else { String::new() };
    let summary = crate::civiel::puntenwolk::trf!(
        "{}: {} van {} punten ({} uit {}{}) gekoppeld als {}.",
        "{}: {} of {} points ({} from {}{}) attached as {}.",
        stem,
        xyz.len(),
        pass.read,
        crs,
        crate::civiel::puntenwolk::crs_source(crs_from),
        thinned,
        file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    );
    let told = crate::import::followed_by(attached.tell(summary), pass.what_was_left_out());
    Ok(with_assumption(told, &height_unit))
}

fn halve<T>(v: &mut Vec<T>) {
    let mut i = 0;
    v.retain(|_| {
        i += 1;
        i % 2 == 1
    });
}

fn intensity_greys(intensity: &[u16]) -> Option<Vec<[u8; 3]>> {
    let white = bright_intensity(intensity);
    let uses_all_bits = white > u16::MAX / 2;
    let grey = |i: u16| if uses_all_bits { (i >> 8) as u8 } else { (u32::from(i) * 255 / u32::from(white)).min(255) as u8 };
    (white > 0).then(|| intensity.iter().map(|i| [grey(*i); 3]).collect())
}

fn bright_intensity(intensity: &[u16]) -> u16 {
    let mut counts = vec![0usize; usize::from(u16::MAX) + 1];
    for i in intensity {
        counts[usize::from(*i)] += 1;
    }
    let reflectors = intensity.len() / 100;
    let mut brighter = 0;
    let bright = (0..=u16::MAX).rev().find(|i| {
        brighter += counts[usize::from(*i)];
        brighter > reflectors
    });
    bright.unwrap_or(0)
}

fn height_colours(xyz: &[[f64; 3]]) -> Vec<[u8; 3]> {
    let mut z: Vec<f64> = xyz.iter().map(|p| p[2]).collect();
    z.sort_by(f64::total_cmp);
    let lo = z[z.len() * 2 / 100];
    let hi = z[(z.len() * 98 / 100).min(z.len() - 1)].max(lo + 1e-3);
    let stops = [[40.0, 70.0, 200.0], [40.0, 190.0, 220.0], [70.0, 190.0, 80.0], [240.0, 220.0, 60.0], [220.0, 60.0, 50.0]];
    xyz.iter()
        .map(|p| {
            let t = ((p[2] - lo) / (hi - lo)).clamp(0.0, 1.0) * (stops.len() - 1) as f64;
            let i = (t.floor() as usize).min(stops.len() - 2);
            let u = t - i as f64;
            let mix = |k: usize| (stops[i][k] + (stops[i + 1][k] - stops[i][k]) * u).round() as u8;
            [mix(0), mix(1), mix(2)]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASC: &str = include_str!("../../tests/fixtures/asc/terrain.asc");

    fn asc_error(text: &str) {
        match read_asc(text) {
            Err(error) => assert!(error.starts_with("ASC:"), "{error}"),
            Ok(_) => panic!("ongeldige ASC-invoer geaccepteerd: {text}"),
        }
    }

    #[test]
    fn asc_fixture_preserves_heights_nodata_and_cell_centres() {
        let grid = read_asc(ASC).unwrap();
        assert_eq!((grid.w, grid.h, grid.x0, grid.y1, grid.cell), (3, 2, 100.0, 210.0, 5.0));
        assert_eq!(grid.z.len(), 6);
        assert_eq!(grid.at(0, 0), Some(1.0));
        assert_eq!(grid.at(1, 1), None);
        let centres = ASC.replace("xllcorner 100", "xllcenter 102.5").replace("yllcorner 200", "yllcenter 202.5");
        let centred = read_asc(&centres).unwrap();
        assert_eq!((centred.x0, centred.y1), (grid.x0, grid.y1));
    }

    #[test]
    fn asc_rejects_invalid_dimensions_without_panicking() {
        for key in ["ncols 3", "nrows 2"] {
            for value in ["0", "-1", "0.5", "NaN", "inf", "1e300", "18446744073709551616"] {
                asc_error(&ASC.replace(key, &format!("{} {value}", key.split_whitespace().next().unwrap())));
            }
        }
    }

    #[test]
    fn asc_rejects_dimension_product_overflow_before_reading_cells() {
        let side = 1u64 << (usize::BITS / 2);
        let text = ASC.replace("ncols 3", &format!("ncols {side}")).replace("nrows 2", &format!("nrows {side}"));
        let error = read_asc(&text).unwrap_err();
        assert!(error.contains(crate::lang::tr("rasterafmetingen zijn te groot", "the grid is too large")), "{error}");
    }

    #[test]
    fn asc_rejects_dimensions_above_vector_capacity_before_reading_cells() {
        let cells = isize::MAX as u64 / std::mem::size_of::<f32>() as u64 + 1;
        let text = ASC.replace("ncols 3", &format!("ncols {cells}")).replace("nrows 2", "nrows 1");
        let error = read_asc(&text).unwrap_err();
        assert!(error.contains(crate::lang::tr("rasterafmetingen zijn te groot", "the grid is too large")), "{error}");
    }

    #[test]
    fn asc_nan_first_cell_is_data_when_nan_is_the_nodata_value() {
        let text = include_str!("../../tests/fixtures/asc/nan-first-cell.asc");
        let grid = read_asc(text).unwrap();
        assert_eq!((grid.w, grid.h, grid.x0, grid.y1), (2, 2, 100.0, 202.0));
        assert_eq!(grid.z.len(), 4);
        assert_eq!(grid.at(0, 0), None);
        assert_eq!(grid.at(1, 0), Some(1.0));
        assert_eq!(grid.at(0, 1), Some(2.0));
        assert_eq!(grid.at(1, 1), Some(3.0));
    }

    #[test]
    fn asc_rejects_invalid_georeference_and_overflow() {
        for cell in ["0", "-1", "NaN", "inf", "1e308"] {
            asc_error(&ASC.replace("cellsize 5", &format!("cellsize {cell}")));
        }
        for key in ["xllcorner 100", "yllcorner 200"] {
            for value in ["NaN", "inf"] {
                asc_error(&ASC.replace(key, &format!("{} {value}", key.split_whitespace().next().unwrap())));
            }
        }
    }

    #[test]
    fn asc_rejects_bad_or_extra_samples_and_float32_overflow() {
        for row in ["4 bad 6", "4 NaN 6", "4 inf 6", "4 1e100 6", "4 -9999 6 7"] {
            asc_error(&ASC.replace("4 -9999 6", row));
        }
        let large_finite = ASC.replace("4 -9999 6", "4 1e30 6");
        assert!(read_asc(&large_finite).unwrap().at(1, 1).unwrap().is_finite());
    }

    #[test]
    fn asc_rejects_empty_missing_and_truncated_input() {
        asc_error("");
        for ending in ["\n", "\r\n"] {
            let source = ASC.lines().collect::<Vec<_>>().join(ending) + ending;
            assert!(read_asc(&source).is_ok(), "geldige fixture met {ending:?}");
            for line in ["ncols 3", "nrows 2", "cellsize 5", "xllcorner 100", "yllcorner 200", "4 -9999 6"] {
                let incomplete = source.replace(&format!("{line}{ending}"), "");
                assert_ne!(incomplete, source, "de test moet {line:?} met {ending:?} werkelijk verwijderen");
                asc_error(&incomplete);
            }
        }
    }

    #[test]
    fn ascii_grids_and_world_files() {
        let g = read_asc("ncols 3\nnrows 2\nxllcorner 100\nyllcorner 200\ncellsize 5\nNODATA_value -9999\n1 2 3\n4 -9999 6\n").unwrap();
        assert_eq!((g.w, g.h, g.cell, g.x0, g.y1), (3, 2, 5.0, 100.0, 210.0));
        assert_eq!(g.at(0, 0), Some(1.0));
        assert_eq!(g.at(1, 1), None);
        let dir = std::env::temp_dir().join(format!("oi-wld-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("foto.png");
        std::fs::write(dir.join("foto.pgw"), "0.5\n0\n0\n-0.5\n100000.25\n400099.75\n").unwrap();
        assert_eq!(world_file(&img, 200, 100), Ok(Some([100000.0, 400050.0, 100100.0, 400100.0])));
        std::fs::write(dir.join("foto.prj"), "PROJCS[\"Amersfoort / RD New\",AUTHORITY[\"EPSG\",\"28992\"]]").unwrap();
        assert_eq!(prj_beside(&img), Ok(Some("EPSG:28992".into())));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(geotiff::stated_system(&[1, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 28992], ""), Ok(Some("EPSG:28992".into())));
        assert_eq!(geotiff::stated_system(&[1, 1, 0, 4, 1024, 0, 1, 1, 2048, 0, 1, 4289, 3072, 0, 1, 32767, 3073, 34737, 17, 0], "Bouwplaats Noord|"), Err(super::super::files::Unresolved::named(Some("Bouwplaats Noord".into()), None)));
        const IN_FEET: &str = r#"PROJCS["NAD_1983_UTM_Zone_17N",GEOGCS["GCS_North_American_1983",DATUM["D_North_American_1983",SPHEROID["GRS_1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",1640416.666666667],PARAMETER["False_Northing",0],PARAMETER["Central_Meridian",-81],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0],UNIT["Foot_US",0.3048006096012192]]"#;
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("foto.prj"), IN_FEET).unwrap();
        let in_feet = prj_beside(&img).unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(super::super::crs::counts_in(&in_feet, 0.304_800_609_601_219_2), "{in_feet} has the name of a system in metres");
        let mut z = Vec::new();
        for r in 0..5 {
            for c in 0..5 {
                z.push((c + r) as f32);
            }
        }
        let shade = hillshade(&Grid { x0: 0.0, y1: 5.0, cell: 1.0, w: 5, h: 5, z, beside: None }, 1.0);
        assert_eq!(shade.get_pixel(2, 2)[3], 255);
    }

    #[test]
    fn a_tif_without_a_place_of_its_own_takes_the_one_of_its_world_file() {
        use tiff::encoder::{colortype, TiffEncoder};
        let dir = std::env::temp_dir().join(format!("oi-tfw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (photo, ground) = (dir.join("photo.tif"), dir.join("ground.tif"));
        TiffEncoder::new(std::fs::File::create(&photo).unwrap()).unwrap().write_image::<colortype::RGB8>(2, 1, &[200, 100, 50, 1, 2, 3]).unwrap();
        TiffEncoder::new(std::fs::File::create(&ground).unwrap()).unwrap().write_image::<colortype::Gray32Float>(2, 1, &[3.5, 4.5]).unwrap();
        for name in ["photo.tfw", "ground.tfw"] {
            std::fs::write(dir.join(name), "0.5\n0\n0\n-0.5\n100000.25\n400099.75\n").unwrap();
        }
        let Ok(Raster::Image { img, bbox, .. }) = read(&photo, None, &mut EmptyCells::default(), &Asked { typed: None, project: "EPSG:28992" }) else { panic!("the photo is not placed") };
        assert_eq!((img.get_pixel(0, 0).0, bbox), ([200, 100, 50, 255], [100000.0, 400099.5, 100001.0, 400100.0]));
        let Ok(Raster::Heights { grid, .. }) = read(&ground, None, &mut EmptyCells::default(), &Asked { typed: None, project: "EPSG:28992" }) else { panic!("the heights are not placed") };
        assert_eq!((grid.x0, grid.y1, grid.cell, grid.at(1, 0)), (100000.0, 400100.0, 0.5, Some(4.5)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tif_with_numbered_colours_or_a_few_bits_per_pixel_shows_its_own_colours() {
        use tiff::{encoder::TiffEncoder, tags::Tag};
        const COLOURS: [u16; 12] = [0, 65535, 0, 257, 0, 0, 32896, 514, 0, 0, 0, 65535];
        let shown = |photometric: u16, bits: u16, wide: u32, row: u8| {
            let mut file = Cursor::new(Vec::new());
            let mut encoder = TiffEncoder::new(&mut file).unwrap();
            let mut picture = encoder.image_directory().unwrap();
            let at = picture.write_data(&[row][..]).unwrap() as u32;
            let sizes = [(Tag::ImageWidth, wide), (Tag::ImageLength, 1), (Tag::RowsPerStrip, 1), (Tag::StripOffsets, at), (Tag::StripByteCounts, 1)];
            sizes.into_iter().for_each(|(tag, size)| picture.write_tag(tag, size).unwrap());
            let kinds = [(Tag::PhotometricInterpretation, photometric), (Tag::BitsPerSample, bits), (Tag::SamplesPerPixel, 1), (Tag::Compression, 1)];
            kinds.into_iter().for_each(|(tag, kind)| picture.write_tag(tag, kind).unwrap());
            if photometric == 3 {
                picture.write_tag(Tag::ColorMap, &COLOURS[..]).unwrap();
            }
            picture.finish().unwrap();
            let Ok(Raster::Image { img, .. }) = read_geotiff(file.into_inner(), &mut EmptyCells::default(), |w, h| Ok(Some([0.0, 0.0, f64::from(w), f64::from(h)])), |_| Ok(None)) else { panic!("not read as a picture") };
            img.pixels().map(|pixel| pixel.0).collect::<Vec<_>>()
        };
        let (black, white) = ([0, 0, 0, 255], [255, 255, 255, 255]);
        assert_eq!(shown(3, 2, 4, 0b11_01_10_00), [[1, 2, 255, 255], [255, 0, 0, 255], [0, 128, 0, 255], black]);
        assert_eq!(shown(1, 1, 3, 0b0110_0000), [black, white, white]);
        assert_eq!(shown(0, 1, 3, 0b0110_0000), [white, black, black]);
    }
}
