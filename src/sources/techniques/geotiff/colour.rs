use std::io::{Cursor, Read, Seek, SeekFrom};

use image::RgbaImage;
use tiff::decoder::{ChunkType, Decoder, DecodingResult};
use tiff::tags::{ByteOrder, ExtraSamples, PhotometricInterpretation, PlanarConfiguration, Tag};
use tiff::ColorType;

use crate::lang::tr;

fn unsupported(kind: impl std::fmt::Display) -> String {
    crate::lang::tr_format!("deze TIFF heeft een indeling die nog niet gelezen wordt ({kind}); sla een foto of kaart op als RGB- of grijs-TIFF met 8 bits per kleur, en hoogten als Float32-TIFF met één band", "this TIFF has a layout that cannot be read yet ({kind}); save a photo or map as an RGB or grey TIFF with 8 bits per colour, and heights as a Float32 TIFF with one band")
}

pub(crate) fn too_large(w: u32, h: u32) -> String {
    crate::lang::tr_format!("deze TIFF is te groot om in één keer te lezen ({w} bij {h} pixels); knip hem in een GIS-programma in delen of maak de pixels groter", "this TIFF is too large to read at once ({w} by {h} pixels); cut it into parts in a GIS program or make the pixels larger")
}

pub(crate) fn read_fault(e: tiff::TiffError, w: u32, h: u32) -> String {
    match e {
        tiff::TiffError::LimitsExceeded => too_large(w, h),
        other => fault(other),
    }
}

fn fault(e: tiff::TiffError) -> String {
    match e {
        tiff::TiffError::UnsupportedError(kind) => unsupported(kind),
        other => format!("GeoTIFF: {other}"),
    }
}

pub(crate) trait Buffered: Read + Seek {
    fn cached_byte(&mut self, at: u64) -> Option<&mut u8>;
}

impl Buffered for Cursor<Vec<u8>> {
    fn cached_byte(&mut self, at: u64) -> Option<&mut u8> {
        self.get_mut().get_mut(usize::try_from(at).ok()?)
    }
}

fn read_as_indices<R: Buffered>(dec: &mut Decoder<R>, image: usize) -> tiff::TiffResult<()> {
    let invalid = || tiff::TiffError::FormatError(tiff::TiffFormatError::InconsistentSizesEncountered);
    let offset = dec.ifd_pointer().ok_or_else(invalid)?.0;
    dec.inner().seek(SeekFrom::Start(2))?;
    let big = dec.read_short()? == 43;
    dec.inner().seek(SeekFrom::Start(offset))?;
    let count = if big { dec.read_long8()? } else { u64::from(dec.read_short()?) };
    for _ in 0..count {
        let tag = dec.read_short()?;
        if tag == Tag::PhotometricInterpretation.to_u16() {
            let at = dec.inner().stream_position()? + if big { 10 } else { 6 } + u64::from(dec.byte_order() == ByteOrder::BigEndian);
            *dec.inner().cached_byte(at).ok_or_else(invalid)? = PhotometricInterpretation::BlackIsZero.to_u16() as u8;
            return dec.seek_to_image(image);
        }
        dec.inner().seek(SeekFrom::Current(if big { 18 } else { 10 }))?;
    }
    Err(invalid())
}

fn rgb_of([y, cb, cr]: [u8; 3]) -> [u8; 3] {
    let [y, cb, cr] = [f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0];
    [y + 1.402 * cr, y - 0.344_136 * cb - 0.714_136 * cr, y + 1.772 * cb].map(|part| part.round() as u8)
}

pub(crate) struct Colours {
    kind: ColorType,
    palette: Vec<[u8; 3]>,
    alpha: Option<ExtraSamples>,
    nodata: Option<f64>,
    apart: bool,
    white_is_zero: bool,
}

impl Colours {
    pub(crate) fn of<R: Buffered>(dec: &mut Decoder<R>, image: usize, nodata: Option<f64>) -> Result<Self, String> {
        let photo = dec.find_tag_unsigned::<u16>(Tag::PhotometricInterpretation).map_err(fault)?;
        if photo == Some(PhotometricInterpretation::RGBPalette.to_u16()) {
            if dec.image_ifd().find_entry(Tag::ColorMap).is_none() {
                return Err(no_palette());
            }
            read_as_indices(dec, image).map_err(fault)?;
        }
        let kind = dec.colortype().map_err(unsupported)?;
        if !matches!(kind, ColorType::Gray(1 | 2 | 4 | 8) | ColorType::RGB(8) | ColorType::RGBA(8) | ColorType::YCbCr(8)) {
            return Err(unsupported(format!("{kind:?}")));
        }
        let white_is_zero = photo == Some(PhotometricInterpretation::WhiteIsZero.to_u16());
        let nodata = match kind {
            ColorType::Gray(bits) if white_is_zero => nodata.map(|raw| f64::from(255u8 >> (8 - bits)) - raw),
            _ => nodata,
        };
        let mut palette = Vec::new();
        if let ColorType::Gray(bits) = kind {
            if let Some(parts) = dec.find_tag_unsigned_vec::<u16>(Tag::ColorMap).map_err(fault)? {
                let count = parts.len() / 3;
                if count == 0 || count * 3 != parts.len() || count > 1 << bits {
                    return Err(no_palette());
                }
                let written_in_8_bits = parts.iter().all(|part| *part <= 255);
                let shade = |part: u16| (if written_in_8_bits { part } else { part / 257 }) as u8;
                palette = (0..count).map(|i| [parts[i], parts[count + i], parts[2 * count + i]].map(shade)).collect();
            }
        }
        let extras = dec.find_tag_unsigned_vec::<u16>(Tag::ExtraSamples).map_err(fault)?.unwrap_or_default();
        let alpha = extras.first().and_then(|v| ExtraSamples::from_u16(*v)).filter(|v| *v != ExtraSamples::Unspecified);
        let apart = dec.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).map_err(fault)? == Some(PlanarConfiguration::Planar.to_u16());
        Ok(Self { kind, palette, alpha, nodata, apart, white_is_zero })
    }

    pub(crate) fn whole<R: Read + Seek>(&self, dec: &mut Decoder<R>) -> Result<RgbaImage, String> {
        let (w, h) = dec.dimensions().map_err(fault)?;
        let (tw, th) = dec.chunk_dimensions();
        let across = w.div_ceil(tw);
        let mut image = RgbaImage::new(w, h);
        let places = super::places(dec)?;
        for index in 0..across * h.div_ceil(th) {
            let at = *places.get(index as usize).ok_or_else(|| unsupported("TIFF"))?;
            if at.1 == 0 {
                continue;
            }
            let (left, top) = (index % across * tw, index / across * th);
            let columns = dec.chunk_data_dimensions(index).0 as usize;
            let pixels = self.tile(dec, index, at)?;
            for (y, row) in pixels.chunks_exact(columns).enumerate() {
                let start = ((top as usize + y) * w as usize + left as usize) * 4;
                image.as_mut()[start..start + columns * 4].copy_from_slice(row.as_flattened());
            }
        }
        self.checked(image)
    }

    fn indices<R: Read + Seek>(&self, dec: &mut Decoder<R>, index: u32, at: (u64, u64)) -> Option<Vec<u8>> {
        if self.palette.is_empty() || self.kind != ColorType::Gray(8) || at.1 > super::LARGEST_STRIP {
            return None;
        }
        if dec.find_tag_unsigned::<u32>(Tag::Compression).ok()?? != super::LZW || dec.find_tag_unsigned::<u32>(Tag::Predictor).ok()?.unwrap_or(1) != 1 {
            return None;
        }
        let (w, h) = dec.chunk_data_dimensions(index);
        let (tw, th) = if dec.get_chunk_type() == ChunkType::Tile { dec.chunk_dimensions() } else { (w, h) };
        let size = usize::try_from(u64::from(tw) * u64::from(th)).ok().filter(|n| *n <= super::LARGEST_STRIP as usize)?;
        let values = super::lzw(&super::packed(dec, at).ok()?, size);
        (values.len() == size).then(|| values.chunks_exact(tw as usize).take(h as usize).flat_map(|row| row[..w as usize].iter().copied()).collect())
    }

    pub(super) fn tile<R: Read + Seek>(&self, dec: &mut Decoder<R>, index: u32, at: (u64, u64)) -> Result<Vec<[u8; 4]>, String> {
        let (w, h) = dec.chunk_data_dimensions(index);
        let bands = usize::from(self.kind.num_samples());
        let bits = usize::from(self.kind.bit_depth());
        let row = (w as usize * bits).div_ceil(8);
        let (width, height) = dec.dimensions().map_err(fault)?;
        let plane = row.checked_mul(h as usize).filter(|n| *n <= super::LARGEST_STRIP as usize / bands).ok_or_else(|| too_large(width, height))?;
        let (tw, th) = dec.chunk_dimensions();
        let per_plane = width.div_ceil(tw).checked_mul(height.div_ceil(th)).ok_or_else(|| unsupported("TIFF"))?;
        let mut values = Vec::new();
        for band in 0..if self.apart { bands } else { 1 } {
            let number = (band as u32).checked_mul(per_plane).and_then(|offset| index.checked_add(offset)).ok_or_else(|| unsupported("TIFF"))?;
            let mut samples = match dec.read_chunk(number) {
                Ok(DecodingResult::U8(data)) => data,
                Ok(_) => return Err(unsupported(format!("{:?}", self.kind))),
                Err(e) => self.indices(dec, index, at).ok_or_else(|| read_fault(e, width, height))?,
            };
            let used = if self.apart { plane } else { plane * bands };
            if samples.len() < used {
                return Err(tr("GeoTIFF: onvolledige tegel", "GeoTIFF: incomplete tile").into());
            }
            samples.truncate(used);
            if band == 0 {
                values = samples;
            } else {
                values.extend(samples);
            }
        }
        let pixel = |i: usize| {
            if matches!(self.kind, ColorType::Gray(_)) {
                let at = i % w as usize * bits;
                let start = i / w as usize * row;
                let most = 255u8 >> (8 - bits);
                let number = values[start + at / 8] >> (8 - bits - at % 8) & most;
                if Some(f64::from(number)) == self.nodata {
                    return Ok([0; 4]);
                }
                if self.palette.is_empty() {
                    let shade = number * (255 / most);
                    return Ok([shade, shade, shade, 255]);
                }
                let &[r, g, b] = self.palette.get(usize::from(number)).ok_or_else(no_palette)?;
                return Ok([r, g, b, 255]);
            }
            let part = |band: usize| values[if self.apart { i + band * plane } else { i * bands + band }];
            let mut rgb = [0, 1, 2].map(part);
            if self.alpha.is_none() && rgb.iter().all(|&v| Some(f64::from(v)) == self.nodata) {
                return Ok([0; 4]);
            }
            if matches!(self.kind, ColorType::YCbCr(_)) {
                rgb = rgb_of(rgb);
            }
            let alpha = if bands == 4 && self.alpha.is_some() { part(3) } else { 255 };
            if self.alpha == Some(ExtraSamples::AssociatedAlpha) && alpha > 0 {
                rgb = rgb.map(|v| (f32::from(v) * 255.0 / f32::from(alpha)).round() as u8);
            }
            Ok([rgb[0], rgb[1], rgb[2], alpha])
        };
        (0..w as usize * h as usize).map(pixel).collect()
    }

    pub(crate) fn checked(&self, image: RgbaImage) -> Result<RgbaImage, String> {
        if self.kind == ColorType::Gray(8) && self.palette.is_empty() {
            let mut visible = image.pixels().filter(|p| p[3] > 0).map(|p| if self.white_is_zero { 255 - p[0] } else { p[0] });
            if visible.next().is_some_and(|first| first <= 15 && visible.clone().all(|v| v <= 15) && visible.any(|v| v != first)) {
                return Err(tr("Dit gebied bevat alleen grijswaarden van 0 tot 15. Kies bij een donkere foto een groter gebied. Vraag voor een klassenkaart om een kleurentabel of een RGB-versie.", "This area contains only grey values from 0 to 15. For a dark photo, choose a larger area. For a map of classes, ask for a colour table or an RGB version.").into());
            }
        }
        Ok(image)
    }
}

fn no_palette() -> String {
    tr("Deze TIFF lijkt klassen te bevatten zonder bruikbare kleurentabel. Vraag om een kaart met kleuren of sla hem op als RGB.", "This TIFF looks like class numbers without a usable colour table. Ask for a coloured map or save it as RGB.").into()
}
