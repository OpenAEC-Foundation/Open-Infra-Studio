//! Raster import — WMS GetMap and XYZ tiles, written as georeferenced image
//! files for IMAGE entities in the project CRS.
//!
//! When a server cannot deliver the project CRS (e.g. OSM tiles in Web
//! Mercator) the image is reprojected here with a control-point grid, so it
//! lines up with the vector data.

use std::path::{Path, PathBuf};

use image::{ImageFormat, Rgba, RgbaImage};

use crate::lang::tr;

use super::caps::{WmsCaps, WmsLayer};
use super::crs::{is_geographic, Transformer};
use super::http;
use super::servers::MapServer;
use super::site::{envelope, Site};

/// An image file covering `bbox` ([min_e, min_n, max_e, max_n], project CRS).
#[derive(Clone, Debug)]
pub struct PlacedImage {
    pub path: PathBuf,
    pub bbox: [f64; 4],
    pub px: [u32; 2],
}

pub struct Options {
    /// Ground resolution, metres per pixel.
    pub resolution: f64,
    pub format: String,
    /// The user confirmed an image above [`MAX_TOTAL_PX`] (manual import only).
    pub confirmed_large: bool,
}

const MAX_TILE_PX: u32 = 2048;
/// Above this a manual import asks the user to confirm first.
pub const MAX_TOTAL_PX: f64 = 64e6;
// 50 Mpx costs at most 191 MiB of RGBA pixels in the host's renderer.
const MAX_AERIAL_PX: u64 = 50_000_000;

fn is_photo(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["ortho", "luchtfoto", "lufo", "s2cloud", "sentinel", "satell", "imagery", "bluemarble"].iter().any(|k| n.contains(k))
}

pub fn default_format(caps: &WmsCaps, layer: &str) -> String {
    let has = |f: &str| caps.formats.iter().any(|x| x == f);
    if is_photo(layer) && has("image/jpeg") {
        "image/jpeg".into()
    } else if has("image/png") || caps.formats.is_empty() {
        "image/png".into()
    } else {
        caps.formats[0].clone()
    }
}

pub(crate) fn wms_transform(code: &str) -> String {
    if super::crs::is_web_mercator(code) { "EPSG:3857".into() } else { super::crs::normalize(code) }
}

/// Keep the advertised identifier and its axis order on the request.
/// Only the grid uses the canonical transformation code.
pub(crate) fn wms_crs<'a>(offered: &'a [String], site_crs: &'a str) -> (&'a str, String) {
    let site = wms_transform(site_crs);
    if offered.is_empty() || offered.iter().any(|c| c == site_crs) {
        return (site_crs, site);
    }
    offered.iter().map(|c| (c.as_str(), wms_transform(c)))
        .min_by_key(|(_, transform)| match transform.as_str() {
            c if c == site => 0,
            "EPSG:3857" => 1,
            "EPSG:4326" => 2,
            c if super::crs::support(c) == super::crs::Support::Builtin => 3,
            _ => 4,
        })
        .unwrap_or((site_crs, site))
}

/// The transformation CRS of a WMS request.
pub fn request_crs(layer: &WmsLayer, site_crs: &str) -> String {
    wms_crs(&layer.crs, site_crs).1
}

fn get_map_url(caps: &WmsCaps, layer: &str, crs: &str, b: [f64; 4], w: u32, h: u32, format: &str) -> String {
    let v13 = caps.version.starts_with("1.3");
    // WMS 1.3.0 uses the EPSG axis order: lat/lon for geographic systems.
    let bb = if v13 && !crs.eq_ignore_ascii_case("CRS:84") && is_geographic(crs) { [b[1], b[0], b[3], b[2]] } else { b };
    http::with_params(
        &caps.get_map_url,
        &[
            ("SERVICE", "WMS".into()),
            ("VERSION", if v13 { "1.3.0" } else { "1.1.1" }.into()),
            ("REQUEST", "GetMap".into()),
            ("LAYERS", layer.into()),
            ("STYLES", String::new()),
            (if v13 { "CRS" } else { "SRS" }, crs.into()),
            ("BBOX", format!("{},{},{},{}", bb[0], bb[1], bb[2], bb[3])),
            ("WIDTH", w.to_string()),
            ("HEIGHT", h.to_string()),
            ("FORMAT", format.into()),
            ("EXCEPTIONS", if v13 { "XML" } else { "application/vnd.ogc.se_xml" }.into()),
            ("TRANSPARENT", if format == "image/jpeg" { "FALSE" } else { "TRUE" }.into()),
        ],
    )
}

/// Reproject `src` (covering `src_bbox` in `src_crs`) onto a w×h raster that
/// covers `dst_bbox` in `dst_crs`: 33×33 control grid, bilinear interpolation
/// of source positions, nearest-neighbour sampling.
pub(crate) fn warp(src: &RgbaImage, src_crs: &str, src_bbox: [f64; 4], dst_crs: &str, dst_bbox: [f64; 4], w: u32, h: u32) -> Result<RgbaImage, String> {
    let inv = Transformer::new(dst_crs, src_crs)?;
    const G: usize = 32;
    let (sw, sh) = (src.width() as f64, src.height() as f64);
    let mut gu = vec![f64::NAN; (G + 1) * (G + 1)];
    let mut gv = vec![f64::NAN; (G + 1) * (G + 1)];
    for j in 0..=G {
        for i in 0..=G {
            let x = dst_bbox[0] + (dst_bbox[2] - dst_bbox[0]) * (i as f64 / G as f64);
            let y = dst_bbox[3] - (dst_bbox[3] - dst_bbox[1]) * (j as f64 / G as f64);
            if let Ok(p) = inv.apply([x, y]) {
                gu[j * (G + 1) + i] = (p[0] - src_bbox[0]) / (src_bbox[2] - src_bbox[0]) * sw;
                gv[j * (G + 1) + i] = (src_bbox[3] - p[1]) / (src_bbox[3] - src_bbox[1]) * sh;
            }
        }
    }
    let mut out = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    for y in 0..h {
        let fy = (y as f64 + 0.5) / h as f64 * G as f64;
        let j = (fy.floor() as usize).min(G - 1);
        let ty = fy - j as f64;
        for x in 0..w {
            let fx = (x as f64 + 0.5) / w as f64 * G as f64;
            let i = (fx.floor() as usize).min(G - 1);
            let tx = fx - i as f64;
            let k = j * (G + 1) + i;
            let lerp = |g: &[f64]| (g[k] * (1.0 - tx) + g[k + 1] * tx) * (1.0 - ty) + (g[k + G + 1] * (1.0 - tx) + g[k + G + 2] * tx) * ty;
            let (u, v) = (lerp(&gu), lerp(&gv));
            if !(u.is_finite() && v.is_finite()) || u < 0.0 || v < 0.0 || u >= sw || v >= sh {
                continue;
            }
            out.put_pixel(x, y, *src.get_pixel(u as u32, v as u32));
        }
    }
    Ok(out)
}

fn decode(bytes: &[u8]) -> Result<RgbaImage, String> {
    image::load_from_memory(bytes).map(|i| i.to_rgba8()).map_err(|e| format!("afbeelding onleesbaar: {e}"))
}

/// An image as PNG or JPEG, written through `output` (beside the drawing).
/// The path the file got (see `output`).
pub(crate) fn save(img: &RgbaImage, path: &Path, jpeg: bool) -> Result<PathBuf, String> {
    let mut out = crate::output::create(path)?;
    if jpeg {
        image::DynamicImage::ImageRgba8(img.clone()).to_rgb8().write_to(&mut out, ImageFormat::Jpeg)
    } else {
        img.write_to(&mut out, ImageFormat::Png)
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    out.finish()
}

fn slug(s: &str) -> String {
    let mut out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
    out.truncate(40);
    out
}

fn stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{:x}", t.as_millis())
}

/// The file covers the full extent. Missing parts are transparent in it.
#[derive(Debug)]
pub struct WmsImport {
    pub image: PlacedImage,
    pub parts: u32,
    pub missing: Vec<u32>,
}

fn raster_size(span: [f64; 2], resolution: f64) -> [u32; 2] {
    span.map(|length| ((length / resolution) as u32).max(1))
}

fn pixel_count([width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height)
}

/// The most pixels an import may have. Automatic imports stay at the aerial
/// limit; a manual one may exceed the soft limit once the user confirmed it.
fn pixel_budget(automatic: bool, confirmed_large: bool) -> u64 {
    match (automatic, confirmed_large) {
        (true, _) => MAX_AERIAL_PX,
        (false, false) => MAX_TOTAL_PX as u64,
        (false, true) => u64::MAX,
    }
}

fn finest_size(span: [f64; 2], finest: f64, fits: impl Fn([u32; 2]) -> bool) -> [u32; 2] {
    // Finding the limit on the integer grid also handles long, thin areas.
    let native = raster_size(span, finest);
    if fits(native) {
        return native;
    }
    let mut lo = finest;
    let mut hi = span[0].max(span[1]); // a 1 × 1 grid always fits
    for _ in 0..64 {
        let mid = lo + (hi - lo) / 2.0;
        if fits(raster_size(span, mid)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    raster_size(span, hi)
}

fn wms_extent(site: &Site) -> Result<([f64; 4], [f64; 2]), String> {
    let bbox = site.bbox();
    let span = [bbox[2] - bbox[0], bbox[3] - bbox[1]];
    if span.iter().any(|&n| !n.is_finite() || n <= 0.0) {
        return Err(tr("Ongeldig gebied voor WMS.", "Invalid WMS extent.").into());
    }
    Ok((bbox, span))
}

/// The pixel grids of one WMS import: the image in the project CRS and the
/// source image it is reprojected from (the same grid when the layer offers
/// the project CRS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WmsSize {
    pub image: [u32; 2],
    pub source: [u32; 2],
}

impl WmsSize {
    /// What the pixel budget is checked against: the larger grid.
    pub fn pixels(&self) -> u64 {
        pixel_count(self.image).max(pixel_count(self.source))
    }

    fn fits(&self, budget: u64) -> bool {
        self.pixels() <= budget
    }

    /// Within [`MAX_TOTAL_PX`] a manual import starts without asking.
    pub fn within_limit(&self) -> bool {
        self.fits(MAX_TOTAL_PX as u64)
    }
}

/// How a WMS import of a site from a layer is laid out: the request CRS,
/// the source envelope, and how the source grid follows the image grid.
/// Offline: the request CRS must already be loaded ([`super::crs::ensure`]).
struct WmsGrid {
    bbox: [f64; 4],
    span: [f64; 2],
    crs: String,
    source_bbox: [f64; 4],
    /// `None` when the layer delivers the project CRS itself.
    displacement: Option<[[f64; 2]; 2]>,
}

impl WmsGrid {
    fn new(site: &Site, crs: String) -> Result<Self, String> {
        let (bbox, span) = wms_extent(site)?;
        let (source_bbox, displacement) = wms_source(site, bbox, &crs)?;
        Ok(Self { bbox, span, crs, source_bbox, displacement })
    }

    fn direct(&self) -> bool {
        self.displacement.is_none()
    }

    fn size(&self, image: [u32; 2]) -> WmsSize {
        let source = self.displacement.map_or(image, |measure| projected_source_size(measure, self.span, image));
        WmsSize { image, source }
    }

    fn at(&self, resolution: f64) -> WmsSize {
        self.size(raster_size(self.span, resolution))
    }

    /// The finest resolution in whole centimetres per pixel, never finer
    /// than `resolution`, at which a manual import stays within
    /// [`MAX_TOTAL_PX`]; `resolution` itself when it already does.
    fn fit(&self, resolution: f64) -> Result<f64, String> {
        if self.at(resolution).within_limit() {
            return Ok(resolution);
        }
        let fits = |cm: u64| self.at(cm as f64 / 100.0).within_limit();
        // `lo` is finer than asked or too large; `hi` fits. A 1 × 1 image
        // (one pixel over the long side) always fits.
        let mut lo = (resolution * 100.0).floor() as u64;
        let mut hi = ((self.span[0].max(self.span[1]) * 100.0).ceil() as u64).max(lo + 1);
        if !fits(hi) {
            return Err(tr("Het WMS-bronbeeld past bij geen enkele resolutie.", "The WMS source image fits at no resolution.").into());
        }
        // Coarser never makes a grid larger, as in [`finest_size`].
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if fits(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Ok(hi as f64 / 100.0)
    }
}

/// The grids a manual WMS import of `site` from `layer` makes at
/// `resolution`: what the import checks against its pixel budget. Offline;
/// an Err when the layer's CRS is not loaded yet.
pub fn wms_size(site: &Site, layer: &WmsLayer, resolution: f64) -> Result<WmsSize, String> {
    valid_resolution(resolution)?;
    Ok(WmsGrid::new(site, request_crs(layer, &site.crs))?.at(resolution))
}

/// The coarser choice for a manual WMS import over [`MAX_TOTAL_PX`]: the
/// finest resolution in whole centimetres per pixel, never finer than asked,
/// at which both the image and its source fit. Offline, as [`wms_size`].
pub fn wms_fit(site: &Site, layer: &WmsLayer, resolution: f64) -> Result<f64, String> {
    valid_resolution(resolution)?;
    WmsGrid::new(site, request_crs(layer, &site.crs))?.fit(resolution)
}

fn valid_resolution(resolution: f64) -> Result<(), String> {
    if !resolution.is_finite() || resolution <= 0.0 {
        return Err(tr("Ongeldige WMS-resolutie.", "Invalid WMS resolution.").into());
    }
    Ok(())
}

pub fn import_wms(
    site: &Site,
    caps: &WmsCaps,
    layer: &WmsLayer,
    opt: &Options,
    out_dir: &Path,
    progress: &dyn Fn(String),
) -> Result<WmsImport, String> {
    import_wms_mosaic(site, caps, layer, opt, false, out_dir, progress)
}

pub(crate) fn import_aerial_wms(
    site: &Site,
    caps: &WmsCaps,
    layer: &WmsLayer,
    finest: f64,
    out_dir: &Path,
    progress: &dyn Fn(String),
) -> Result<WmsImport, String> {
    let opt = Options { resolution: finest, format: default_format(caps, &layer.name), confirmed_large: false };
    import_wms_mosaic(site, caps, layer, &opt, true, out_dir, progress)
}

/// The largest local displacement in project units when moving along a
/// source axis, scaled to the full span of that axis. A rotated source
/// envelope may need many more rows than the drawing extent.
fn source_displacement(bbox: [f64; 4], to_project: &Transformer) -> Result<[[f64; 2]; 2], String> {
    let span = [bbox[2] - bbox[0], bbox[3] - bbox[1]];
    let mut displacement = [[0.0_f64; 2]; 2];
    for y in [0.0, 0.5, 1.0] {
        for x in [0.0, 0.5, 1.0] {
            let p = [bbox[0] + x * span[0], bbox[1] + y * span[1]];
            let q = to_project.apply(p)?;
            for (axis, position) in [x, y].into_iter().enumerate() {
                let mut neighbor = p;
                let sign = if position == 1.0 { -1.0 } else { 1.0 };
                neighbor[axis] += sign * span[axis] / 1024.0;
                let r = to_project.apply(neighbor)?;
                for (d, (a, b)) in displacement[axis].iter_mut().zip(q.into_iter().zip(r)) {
                    *d = d.max((a - b).abs() * 1024.0);
                }
            }
        }
    }
    if displacement.iter().any(|d| !d.iter().all(|n| n.is_finite()) || *d == [0.0, 0.0]) {
        return Err(tr("Ongeldige WMS-bronprojectie.", "Invalid WMS source projection.").into());
    }
    Ok(displacement)
}

/// The grid a WMS request in `crs` covers for the drawing extent `bbox`:
/// its bounding box in `crs` and, when that is not the project CRS, how far
/// its axes reach in the drawing (see [`projected_source_size`]).
fn wms_source(site: &Site, bbox: [f64; 4], crs: &str) -> Result<([f64; 4], Option<[[f64; 2]; 2]>), String> {
    if crs == site.crs {
        return Ok((bbox, None));
    }
    let source = envelope(bbox, &Transformer::new(&site.crs, crs)?)?;
    let measure = source_displacement(source, &Transformer::new(crs, &site.crs)?)?;
    Ok((source, Some(measure)))
}

fn projected_source_size(displacement: [[f64; 2]; 2], span: [f64; 2], px: [u32; 2]) -> [u32; 2] {
    let [sx, sy] = [span[0] / f64::from(px[0]), span[1] / f64::from(px[1])];
    displacement.map(|[dx, dy]| ((dx / sx).hypot(dy / sy).ceil() as u32).max(1))
}

#[derive(Debug)]
struct WmsTile {
    bbox: [f64; 4],
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Both bounding boxes and copy offsets come from the same pixel edges.
/// Balance each axis across requests to avoid a one-pixel tile at the edge.
fn wms_tiles(bbox: [f64; 4], [w, h]: [u32; 2], [max_w, max_h]: [u32; 2]) -> impl ExactSizeIterator<Item = WmsTile> {
    let (cols, rows) = (w.div_ceil(max_w), h.div_ceil(max_h));
    let east = move |x| bbox[0] + (bbox[2] - bbox[0]) * (f64::from(x) / f64::from(w));
    let north = move |y| bbox[3] - (bbox[3] - bbox[1]) * (f64::from(y) / f64::from(h));
    let edge = |i, size, n| ((u64::from(i) * u64::from(size)) / u64::from(n)) as u32;
    (0..cols * rows).map(move |i| {
        // Number the parts west to east, south to north, as before.
        let (col, row) = (i / rows, rows - 1 - i % rows);
        let (x0, x1) = (edge(col, w, cols), edge(col + 1, w, cols));
        let (y0, y1) = (edge(row, h, rows), edge(row + 1, h, rows));
        WmsTile {
            bbox: [east(x0), north(y1), east(x1), north(y0)],
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        }
    })
}

// The PDOK orthophoto is sampled on the RD grid. Independent off-grid
// requests can differ by a source pixel at their join, even if their BBOX
// edges coincide. Use native-aligned request grids, then sample the original
// drawing grid at its pixel centres.
fn is_pdok_orthophoto(caps: &WmsCaps, layer: &WmsLayer) -> bool {
    layer.name == "Actueel_orthoHR"
        && caps.source_url.starts_with("https://service.pdok.nl/hwh/luchtfotorgb/wms/")
}

fn pdok_request_step(pitch: [f64; 2]) -> [f64; 2] {
    let native = super::foto::Photo::Pdok.finest();
    pitch.map(|res| {
        if res >= native {
            native * (res / native).floor()
        } else {
            native / (native / res).ceil()
        }
    })
}

fn aligned_request(tile: &WmsTile, [sx, sy]: [f64; 2]) -> ([f64; 4], u32, u32) {
    let west = (tile.bbox[0] / sx).floor();
    let south = (tile.bbox[1] / sy).floor();
    let east = (tile.bbox[2] / sx).ceil();
    let north = (tile.bbox[3] / sy).ceil();
    ([west * sx, south * sy, east * sx, north * sy], (east - west) as u32, (north - south) as u32)
}

// Treat values within a few ulps of an integer as an exact pixel edge.
fn exact_pixel_edge(index: f64) -> f64 {
    let edge = index.round();
    if (index - edge).abs() <= 4.0 * f64::EPSILON * index.abs().max(1.0) { edge } else { index }
}

fn paste_wms_tile(
    mosaic: &mut RgbaImage,
    img: &RgbaImage,
    tile: &WmsTile,
    request_bbox: [f64; 4],
    grid_bbox: [f64; 4],
    aligned_step: Option<[f64; 2]>,
) {
    if let Some([sx, sy]) = aligned_step {
        // Use the centre of the pixel in the *whole* output grid. On an
        // exact source edge always choose the pixel to its east or south.
        let east_stride = (grid_bbox[2] - grid_bbox[0]) / f64::from(mosaic.width()) / sx;
        let north_stride = (grid_bbox[1] - grid_bbox[3]) / f64::from(mosaic.height()) / sy;
        let source_left = (request_bbox[0] / sx).round() as i64;
        let source_top = (request_bbox[3] / sy).round() as i64;
        let west = grid_bbox[0] / sx;
        let north = grid_bbox[3] / sy;
        let columns: Vec<u32> = (tile.x..tile.x + tile.width).map(|x| {
            let source = exact_pixel_edge((f64::from(x) + 0.5).mul_add(east_stride, west));
            (source.floor() as i64 - source_left).clamp(0, i64::from(img.width()) - 1) as u32
        }).collect();
        for y in tile.y..tile.y + tile.height {
            let source = exact_pixel_edge((f64::from(y) + 0.5).mul_add(north_stride, north));
            let row = (source_top - source.ceil() as i64).clamp(0, i64::from(img.height()) - 1) as u32;
            for (x, col) in (tile.x..tile.x + tile.width).zip(columns.iter().copied()) {
                mosaic.put_pixel(x, y, *img.get_pixel(col, row));
            }
        }
    } else if img.dimensions() == (tile.width, tile.height) {
        image::imageops::replace(mosaic, img, i64::from(tile.x), i64::from(tile.y));
    } else {
        // The one-pixel tile was fetched with extra samples to check content.
        mosaic.put_pixel(tile.x, tile.y, *img.get_pixel(img.width() / 2, img.height() / 2));
    }
}

fn fetch_wms_tile(url: &str, width: u32, height: u32, pdok_orthophoto: bool) -> Result<RgbaImage, String> {
    let bytes = http::get_image(url)?;
    if bytes.starts_with(&[0xff, 0xd8]) && !bytes.ends_with(&[0xff, 0xd9]) {
        return Err(tr("WMS-deel bevat een afgebroken JPEG.", "WMS part contains a truncated JPEG.").into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| e.to_string())?.into_rgba8();
    if img.dimensions() != (width, height) {
        return Err(tr("WMS-deel heeft afwijkende afmetingen.", "WMS part has unexpected dimensions.").into());
    }
    // A white PDOK orthophoto tile is a known empty response. A uniform
    // colour in a different raster, such as Sentinel-2, may be real data.
    if pdok_orthophoto && (width > 1 || height > 1) {
        let first = img.get_pixel(0, 0);
        let empty = if first.0 == [255; 4] {
            img.pixels().all(|pixel| pixel == first)
        } else {
            first[3] == 0 && img.pixels().all(|pixel| pixel[3] == 0)
        };
        if empty {
            return Err(tr("PDOK gaf een leeg luchtfotodeel terug.", "PDOK returned an empty aerial photo part.").into());
        }
    }
    Ok(img)
}

fn import_wms_mosaic(
    site: &Site,
    caps: &WmsCaps,
    layer: &WmsLayer,
    opt: &Options,
    automatic: bool,
    out_dir: &Path,
    progress: &dyn Fn(String),
) -> Result<WmsImport, String> {
    wms_extent(site)?;
    valid_resolution(opt.resolution)?;
    let (identifier, transform) = wms_crs(&layer.crs, &site.crs);
    super::crs::ensure(&transform)?;
    let grid = WmsGrid::new(site, transform)?;
    let (bbox, span, source_bbox, direct) = (grid.bbox, grid.span, grid.source_bbox, grid.direct());
    let crs = grid.crs.clone();
    let budget = pixel_budget(automatic, opt.confirmed_large);
    let fits = |px: [u32; 2]| grid.size(px).fits(budget);
    let native = raster_size(span, opt.resolution);
    let px = if automatic { finest_size(span, opt.resolution, fits) } else { native };
    if !fits(px) {
        return Err(tr(
            "Het WMS-beeld of bronbeeld is te groot voor deze resolutie. Kies grovere pixels of een kleiner gebied.",
            "The WMS image or its source is too large for this resolution. Choose coarser pixels or a smaller area.",
        ).into());
    }
    let source_px = grid.size(px).source;
    let request_limit = [caps.max_width, caps.max_height].map(|n| n.unwrap_or(MAX_TILE_PX).min(MAX_TILE_PX));
    let mut tile_size = request_limit;
    let pitch = [(source_bbox[2] - source_bbox[0]) / f64::from(source_px[0]), (source_bbox[3] - source_bbox[1]) / f64::from(source_px[1])];
    let pdok_orthophoto = is_pdok_orthophoto(caps, layer);
    let aligned_step = (pdok_orthophoto && direct && crs == "EPSG:28992" && tile_size.iter().all(|&n| n > 2))
        .then(|| pdok_request_step(pitch));
    if let Some(step) = aligned_step {
        for axis in 0..2 {
            // Reserve the two edge pixels the outward snap can add.
            tile_size[axis] = (f64::from(tile_size[axis] - 2) * step[axis] / pitch[axis]).floor().max(1.0) as u32;
        }
    }
    let tiles = wms_tiles(source_bbox, source_px, tile_size);
    let parts = tiles.len() as u32;
    let mut missing = Vec::new();
    let mut last_error = String::new();
    let mut mosaic = RgbaImage::new(source_px[0], source_px[1]);
    for (i, tile) in tiles.enumerate() {
        let part = i as u32 + 1;
        let (request_bbox, mut width, mut height) = aligned_step
            .map(|step| aligned_request(&tile, step))
            .unwrap_or((tile.bbox, tile.width, tile.height));
        let extra_samples = pdok_orthophoto && width == 1 && height == 1;
        if extra_samples {
            // One output pixel needs a few source samples to distinguish a
            // valid crop from a service's constant-colour error response.
            width = request_limit[0].min(2);
            height = request_limit[1].min(2);
        }
        let url = get_map_url(caps, &layer.name, identifier, request_bbox, width, height, &opt.format);
        progress(format!("{} {part}/{parts}…", tr("Kaartdeel ophalen", "Fetching map part")));
        let raster = fetch_wms_tile(&url, width, height, pdok_orthophoto).or_else(|_| {
            progress(format!("{} {part}/{parts}…", tr("Kaartdeel opnieuw ophalen", "Retrying map part")));
            fetch_wms_tile(&url, width, height, pdok_orthophoto)
        });
        match raster {
            Ok(img) => paste_wms_tile(
                &mut mosaic, &img, &tile, request_bbox, source_bbox,
                aligned_step.filter(|_| !extra_samples),
            ),
            Err(err) => {
                missing.push(part);
                last_error = err;
            }
        }
    }
    if missing.len() == parts as usize {
        return Err(format!("{} ({parts}). {last_error}", tr("Alle WMS-delen ontbreken na opnieuw proberen", "All WMS parts are missing after retrying")));
    }
    if !direct {
        progress(format!("{} {}…", tr("Kaartbeeld herprojecteren naar", "Reprojecting map image to"), site.crs));
        mosaic = warp(&mosaic, &crs, source_bbox, &site.crs, bbox, px[0], px[1])?;
    }
    // Preserve transparent gaps, and use PNG for dimensions JPEG cannot encode.
    let jpeg = opt.format == "image/jpeg" && missing.is_empty() && px.iter().all(|&n| n <= u16::MAX.into());
    let path = save_wms_mosaic(&mosaic, &layer.name, out_dir, jpeg)?;
    Ok(WmsImport { image: PlacedImage { path, bbox, px }, parts, missing })
}

fn save_wms_mosaic(img: &RgbaImage, layer: &str, out_dir: &Path, jpeg: bool) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let ext = if jpeg { "jpg" } else { "png" };
    let path = out_dir.join(format!("{}_{stamp:x}.{ext}", slug(layer)));
    let mut out = crate::output::create_new(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let result = if jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(img)
    } else {
        img.write_to(&mut out, ImageFormat::Png)
    };
    if let Err(e) = result {
        // Outside managed mode the new file has its name already.
        if out.abandon() {
            let _ = std::fs::remove_file(&path);
        }
        return Err(format!("{}: {e}", path.display()));
    }
    // Published (folder still in the work folder) before the drawing
    // refers to it.
    out.finish()
}

const ORIGIN: f64 = std::f64::consts::PI * 6_378_137.0;
const MAX_TILES: u32 = 64;

/// A tile URL from a template: `{z}`, `{x}`, `{y}`, `{-y}` (TMS row order)
/// and `{q}` (Bing quadkey), the placeholders QGIS writes for XYZ connections.
pub fn tile_url(template: &str, z: i32, x: i64, y: i64) -> String {
    let quadkey = || {
        (1..=z)
            .rev()
            .map(|i| {
                let m = 1i64 << (i - 1);
                char::from(b'0' + ((x & m != 0) as u8) + 2 * ((y & m != 0) as u8))
            })
            .collect::<String>()
    };
    let mut url = template.replace("{z}", &z.to_string()).replace("{x}", &x.to_string());
    if url.contains("{-y}") {
        url = url.replace("{-y}", &((1i64 << z) - 1 - y).to_string());
    }
    if url.contains("{q}") {
        url = url.replace("{q}", &quadkey());
    }
    url.replace("{y}", &y.to_string())
}

/// The zoom level is below what the server provides (QGIS `zmin`).
fn below_min_zoom(server: &MapServer, z: i32) -> Result<(), String> {
    match server.min_zoom {
        Some(min) if z < min as i32 => Err(format!(
            "{} {min}; {} {z}. {}",
            crate::lang::tr("Deze tegelserver levert pas tegels vanaf zoomniveau", "This tile server only provides tiles from zoom level"),
            crate::lang::tr("dit gebied vraagt zoomniveau", "this area needs zoom level"),
            crate::lang::tr("Kies een kleiner gebied of een grotere resolutie.", "Choose a smaller area or a finer resolution."),
        )),
        _ => Ok(()),
    }
}

/// The most pixels of a map import that picks its own resolution (ribbon
/// command, PDOK page, a script without `RES=`): about nine 2048-pixel WMS
/// requests and 100 MB of RGBA while building it, a few seconds of work, and
/// well under the [`MAX_TOTAL_PX`] at which a manual import asks first.
const MAP_BUDGET_PX: f64 = 25e6;
/// A WMS map is drawn for screens, its labels in pixels: below 10 cm/px the
/// house numbers of the PDOK cadastral map are too small to read, at 25 cm
/// its lines are half a metre wide.
const FINEST_MAP: f64 = 0.10;
const MAP_STEPS: [f64; 10] = [0.10, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 25.0, 50.0, 100.0];
/// The size of a WMS 1.3 standard rendering pixel, in metres.
const STANDARD_PIXEL: f64 = 0.00028;
/// A WMS layer draws below its maximum scale denominator, and servers round
/// the scale of a request their own way: a request at that limit stays this
/// much inside it.
const INSIDE_SCALE_LIMIT: f64 = 0.995;

/// `finest`, then the steps of the ladder above it.
fn map_ladder(finest: f64) -> impl Iterator<Item = f64> {
    std::iter::once(finest).chain(MAP_STEPS.into_iter().filter(move |&step| step > finest))
}

/// Bisection between a resolution `good` that passes `test` and one `bad`
/// that does not: the passing resolution nearest to where that changes.
fn edge(mut good: f64, mut bad: f64, test: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..64 {
        let mid = good + (bad - good) / 2.0;
        if test(mid) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    good
}

/// The resolution of a map import over `span` (metres) that picks its own:
/// `finest` when that stays within [`MAP_BUDGET_PX`], else the finest step of
/// the ladder that does, and beyond the ladder exactly the budget.
pub fn map_resolution(span: [f64; 2], finest: f64) -> f64 {
    let fits = |res: f64| pixel_count(raster_size(span, res)) as f64 <= MAP_BUDGET_PX;
    map_ladder(finest)
        .find(|&res| fits(res))
        // A side under one pixel still counts as one.
        .unwrap_or_else(|| (span[0] * span[1] / MAP_BUDGET_PX).sqrt().max(span[0].max(span[1]) / MAP_BUDGET_PX).max(finest))
}

/// [`map_resolution`] for a WMS layer: not finer than 10 cm, within the
/// budget for both the drawing grid and the grid requested from the server
/// in its own CRS, as the import builds them, and at a scale the layer draws
/// at. That scale is the one GetMap receives: the request BBOX over its whole
/// pixels. An area whose ladder step would pass the scale at which the layer
/// stops drawing gets a request just inside that scale. A list of layers
/// (`a,b`) gets a scale at which all of them draw when one fits, else one at
/// which at least one does; the import is refused when none can (the image
/// would stay empty).
pub fn wms_map_resolution(site: &Site, caps: &WmsCaps, layer: &WmsLayer) -> Result<f64, String> {
    wms_extent(site)?;
    let crs = request_crs(layer, &site.crs);
    super::crs::ensure(&crs)?;
    let grid = WmsGrid::new(site, crs)?;
    let fits = |res: f64| grid.at(res).pixels() as f64 <= MAP_BUDGET_PX;
    // Scale denominators count metres: a request in feet or degrees is
    // converted (WMS 1.3 counts a degree as 1/360 of the equator).
    let metre = super::crs::metres_per_unit(&grid.crs).ok_or_else(|| {
        crate::lang::tr_format!("onbekende eenheid van coördinatenstelsel {}.", "unknown unit of coordinate system {}.", grid.crs)
    })?;
    let pitch = |res: f64| {
        let source = grid.at(res).source;
        let [x, y] = [0, 1].map(|axis| (grid.source_bbox[axis + 2] - grid.source_bbox[axis]) / f64::from(source[axis]) * metre);
        [x.min(y), x.max(y)]
    };
    let at = |range| scaled_map_resolution(grid.span, range, &fits, &pitch);
    let names: Vec<&str> = layer.name.split(',').map(str::trim).collect();
    match at(caps.scale_range(&layer.name)) {
        Err(_) if names.len() > 1 => {
            // The finest at which one of them draws, else the refusal of the
            // one that draws furthest out.
            let ranges: Vec<[f64; 2]> = names.iter().map(|name| caps.scale_range(name)).collect();
            match ranges.iter().filter_map(|&range| at(range).ok()).min_by(f64::total_cmp) {
                Some(res) => Ok(res),
                None => at(ranges.into_iter().max_by(|a, b| a[1].total_cmp(&b[1])).unwrap_or([0.0, f64::INFINITY])),
            }
        }
        result => result,
    }
}

/// [`wms_map_resolution`] for a layer that draws between the scale
/// denominators `min_scale` and `max_scale`. `pitch` gives the shorter and
/// the longer side of a pixel of the GetMap request, in metres.
fn scaled_map_resolution(span: [f64; 2], [min_scale, max_scale]: [f64; 2], fits: &dyn Fn(f64) -> bool, pitch: &dyn Fn(f64) -> [f64; 2]) -> Result<f64, String> {
    let finest_pixel = min_scale * STANDARD_PIXEL / INSIDE_SCALE_LIMIT;
    let limit = max_scale * STANDARD_PIXEL;
    let coarsest_pixel = limit * INSIDE_SCALE_LIMIT;
    // A grid of one or two pixels always fits.
    let one_pixel = |from: f64| (span[0].max(span[1]) * 2.0).max(from);
    let drawn = |res: f64| pitch(res)[0] >= finest_pixel;
    let shown = |res: f64| drawn(res) && pitch(res)[1] <= coarsest_pixel;
    let finest = if drawn(FINEST_MAP) {
        FINEST_MAP
    } else if drawn(one_pixel(FINEST_MAP)) {
        edge(one_pixel(FINEST_MAP), FINEST_MAP, &drawn)
    } else {
        return Err(crate::lang::tr_format!(
            "deze kaart tekent alleen bij {} m/px of grover (schaal 1:{}); dit gebied is daarvoor te klein.",
            "this map only draws at {} m/px or coarser (scale 1:{}); this area is too small for that.",
            format_resolution(min_scale * STANDARD_PIXEL), min_scale
        ));
    };
    // Coarser steps are drawn too, but may pass the outer limit.
    if let Some(res) = map_ladder(finest).find(|&res| fits(res)).filter(|&res| shown(res)) {
        return Ok(res);
    }
    let needed = if fits(finest) { finest } else { edge(one_pixel(finest), finest, fits) };
    if coarsest_pixel.is_infinite() {
        // Beyond the ladder: the finest resolution whose grids fit.
        return Ok(needed);
    }
    if pitch(needed)[1] > limit {
        return Err(crate::lang::tr_format!(
            "deze kaart tekent alleen bij {} m/px of fijner (schaal 1:{}); dit gebied vraagt {} m/px. Kies een kleiner gebied.",
            "this map only draws at {} m/px or finer (scale 1:{}); this area needs {} m/px. Choose a smaller area.",
            format_resolution(limit), max_scale, format_resolution(pitch(needed)[1])
        ));
    }
    if !shown(needed) {
        // Within the limit, but not the margin for rounding: the finest
        // grid that fits is as far inside as this area can get.
        return Ok(needed);
    }
    // The coarsest request still inside the limit.
    Ok(edge(needed, one_pixel(needed), |res| pitch(res)[1] <= coarsest_pixel))
}

/// [`map_resolution`] for tiles: not finer than the server's deepest level,
/// measured in the drawing (an ArcGIS tile cache tells its own levels).
pub fn xyz_map_resolution(site: &Site, server: &MapServer) -> Result<f64, String> {
    let finest = if super::arcgis::is_tile_cache(&server.url) {
        let (crs, pixel) = super::arcgis::finest_level(&server.url)?;
        drawing_pitch(site, &crs, pixel)?
    } else {
        drawing_pitch(site, "EPSG:3857", mercator_pixel(xyz_max_zoom(server)))?
    };
    Ok(map_resolution([site.width, site.height], finest))
}

fn xyz_max_zoom(server: &MapServer) -> i32 {
    server.max_zoom.unwrap_or(19) as i32
}

/// Web-mercator metres per pixel of a 256-pixel tile at zoom `z`.
fn mercator_pixel(z: i32) -> f64 {
    2.0 * ORIGIN / (256.0 * 2f64.powi(z))
}

/// The size in the drawing (project CRS units) of a pixel that is `pixel`
/// units of `src_crs` wide, at the centre of the import area: the longer of
/// its two sides, so an image sized by it never gets finer than its source.
pub(crate) fn drawing_pitch(site: &Site, src_crs: &str, pixel: f64) -> Result<f64, String> {
    if src_crs == site.crs {
        return Ok(pixel);
    }
    let to_drawing = Transformer::new(src_crs, &site.crs)?;
    let centre = Transformer::new(&site.crs, src_crs)?.apply([site.origin_e, site.origin_n])?;
    let origin = to_drawing.apply(centre)?;
    let side = |step: [f64; 2]| -> Result<f64, String> {
        let q = to_drawing.apply([centre[0] + step[0], centre[1] + step[1]])?;
        Ok((q[0] - origin[0]).hypot(q[1] - origin[1]))
    };
    let pitch = side([pixel, 0.0])?.max(side([0.0, pixel])?);
    if pitch.is_finite() && pitch > 0.0 {
        Ok(pitch)
    } else {
        Err(tr("Ongeldige bronprojectie van de tegels.", "Invalid source projection of the tiles.").into())
    }
}

/// The resolution of an image as text, e.g. `0.100` or `0.100 × 0.098`, in
/// metres of a CRS whose unit is `metre` metres long (east, north).
pub fn image_resolution(image: &PlacedImage, metre: [f64; 2]) -> String {
    let [west, south, east, north] = image.bbox;
    let [width, height] = image.px;
    let x = format_resolution((east - west) / f64::from(width) * metre[0]);
    let y = format_resolution((north - south) / f64::from(height) * metre[1]);
    if x == y { x } else { format!("{x} × {y}") }
}

fn format_resolution(res: f64) -> String {
    format!("{res:.3}")
}

#[cfg(test)]
mod map_resolution_tests {
    use super::*;

    fn pixels(span: [f64; 2], res: f64) -> f64 {
        pixel_count(raster_size(span, res)) as f64
    }

    #[test]
    fn small_areas_get_the_finest_map() {
        // The 213 × 278 m site of the pixelated cadastral map: 25 cm before.
        assert_eq!(map_resolution([213.0, 278.0], FINEST_MAP), 0.10);
        // 500 × 500 m at 10 cm is exactly the budget.
        assert_eq!(map_resolution([500.0, 500.0], FINEST_MAP), 0.10);
        assert_eq!(map_resolution([501.0, 501.0], FINEST_MAP), 0.25);
    }

    #[test]
    fn medium_and_large_areas_step_down_the_ladder() {
        assert_eq!(map_resolution([1000.0, 1000.0], FINEST_MAP), 0.25);
        assert_eq!(map_resolution([2000.0, 1500.0], FINEST_MAP), 0.5);
        assert_eq!(map_resolution([5000.0, 5000.0], FINEST_MAP), 1.0);
        assert_eq!(map_resolution([30_000.0, 30_000.0], FINEST_MAP), 10.0);
        // A long, thin corridor counts by its pixels, not its long side.
        assert_eq!(map_resolution([20_000.0, 50.0], FINEST_MAP), 0.25);
    }

    #[test]
    fn huge_areas_beyond_the_ladder_fill_the_budget() {
        let span = [1_000_000.0, 1_000_000.0];
        assert_eq!(map_resolution(span, FINEST_MAP), 200.0);
        assert!(pixels(span, 200.0) <= MAP_BUDGET_PX);
    }

    #[test]
    fn every_choice_stays_within_the_budget_and_never_finer_than_asked() {
        for w in [1.0, 37.0, 213.0, 999.0, 4321.0, 77_777.0, 2_500_000.0, 1e10] {
            for h in [0.001, 0.5, 278.0, 1500.0, 60_000.0] {
                for finest in [0.05, FINEST_MAP, 0.184, 7.0, 300.0] {
                    let res = map_resolution([w, h], finest);
                    assert!(res >= finest, "{w} × {h} from {finest}: {res}");
                    assert!(pixels([w, h], res) <= MAP_BUDGET_PX, "{w} × {h} from {finest}: {res}");
                }
            }
        }
    }

    #[test]
    fn a_finest_between_steps_is_tried_first() {
        // Tiles at zoom 19 near Dordrecht are about 18 cm.
        assert_eq!(map_resolution([213.0, 278.0], 0.184), 0.184);
        assert_eq!(map_resolution([1000.0, 1000.0], 0.184), 0.25);
    }

    fn site(width: f64, height: f64) -> Site {
        Site { width, height, ..Site::default() }
    }

    fn cadastre() -> WmsCaps {
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>K</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:28992</CRS>
              <Layer><Name>Kadastralekaart</Name><Title>K</Title><MaxScaleDenominator>6001</MaxScaleDenominator></Layer>
              <Layer><Name>grof</Name><Title>G</Title><MinScaleDenominator>2000</MinScaleDenominator></Layer>
              <Layer><Name>vrij</Name><Title>V</Title></Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        super::super::caps::parse_wms("https://example.org/wms", xml).unwrap()
    }

    fn layer(caps: &WmsCaps, name: &str) -> WmsLayer {
        caps.layers.iter().find(|l| l.name == name).unwrap().clone()
    }

    #[test]
    fn wms_resolution_respects_the_scales_the_layer_draws_at() {
        let caps = cadastre();
        let kadaster = layer(&caps, "Kadastralekaart");
        assert_eq!(wms_map_resolution(&site(213.0, 278.0), &caps, &kadaster), Ok(0.10));
        // 1 m/px is scale 1:3571, within 1:6001.
        assert_eq!(wms_map_resolution(&site(4000.0, 4000.0), &caps, &kadaster), Ok(1.0));
        // 2.5 m/px (1:8929) would come back empty, 1 m/px is over the
        // budget: just inside 1:6001 still fits (about 12.9 million pixels).
        let res = wms_map_resolution(&site(6000.0, 6000.0), &caps, &kadaster).unwrap();
        let limit = 6001.0 * STANDARD_PIXEL * INSIDE_SCALE_LIMIT;
        let [x, y] = grid_pitch([6000.0, 6000.0], res);
        assert!(x <= limit && y <= limit && x > limit - 0.01, "{res}: {x} × {y}");
        assert!(pixels([6000.0, 6000.0], res) <= MAP_BUDGET_PX, "{res}");
        // Within 1:6001 only without the margin (1.676 m/px): still drawn.
        let res = wms_map_resolution(&site(8380.0, 8380.0), &caps, &kadaster).unwrap();
        let [x, y] = grid_pitch([8380.0, 8380.0], res);
        assert!(x.max(y) <= 6001.0 * STANDARD_PIXEL && x.max(y) > limit, "{res}: {x} × {y}");
        assert!(pixels([8380.0, 8380.0], res) <= MAP_BUDGET_PX, "{res}");
        // Too large even there: refused, naming the limit and what it needs.
        let err = wms_map_resolution(&site(10_000.0, 10_000.0), &caps, &kadaster).unwrap_err();
        assert!(err.contains("1.680") && err.contains("2.000"), "{err}");
        assert_eq!(wms_map_resolution(&site(6000.0, 6000.0), &caps, &layer(&caps, "vrij")), Ok(2.5));
        // Drawn only from 1:2000 on (56 cm/px): no finer than that.
        let res = wms_map_resolution(&site(213.0, 278.0), &caps, &layer(&caps, "grof")).unwrap();
        let [x, y] = grid_pitch([213.0, 278.0], res);
        assert!(x.min(y) >= 0.56 && x.max(y) < 0.57, "{res}: {x} × {y}");
    }

    /// The pixel of the grid the import builds over `span` at `res`.
    fn grid_pitch(span: [f64; 2], res: f64) -> [f64; 2] {
        let px = raster_size(span, res);
        [span[0] / f64::from(px[0]), span[1] / f64::from(px[1])]
    }

    #[test]
    fn wms_scale_limits_count_the_pixels_of_the_request() {
        // A 9 × 9 km web-mercator drawing at 3° E, 52° N, from a layer served
        // only in UTM 31N that draws up to 1:6001 (1.680 m/px).
        let mut area = Site { crs: "EPSG:3857".into(), lon: 3.0, lat: 52.0, width: 9000.0, height: 9000.0, ..Site::default() };
        area.reproject_origin();
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>K</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:32631</CRS>
              <Layer><Name>utm</Name><Title>U</Title><MaxScaleDenominator>6001</MaxScaleDenominator></Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        let caps = super::super::caps::parse_wms("https://example.org/wms", xml).unwrap();
        // 2.5 m of web mercator is about 1.54 m in UTM: within the limit,
        // although the drawing grid alone is coarser than 1:6001.
        let res = wms_map_resolution(&area, &caps, &layer(&caps, "utm")).unwrap();
        assert_eq!(res, 2.5);
        let (bbox, span) = wms_extent(&area).unwrap();
        let (source_bbox, measure) = wms_source(&area, bbox, "EPSG:32631").unwrap();
        let source = projected_source_size(measure.unwrap(), span, raster_size(span, res));
        for axis in 0..2 {
            let pitch = (source_bbox[axis + 2] - source_bbox[axis]) / f64::from(source[axis]);
            assert!(pitch > 1.4 && pitch <= 6001.0 * STANDARD_PIXEL * INSIDE_SCALE_LIMIT, "{pitch}");
        }
        assert!(pixel_count(source) as f64 <= MAP_BUDGET_PX);
        // An area that needs a coarser request in UTM too is still refused.
        area.width = 15_000.0;
        area.height = 15_000.0;
        assert!(wms_map_resolution(&area, &caps, &layer(&caps, "utm")).is_err());
    }

    #[test]
    fn wms_scale_limits_measure_a_source_in_feet_in_metres() {
        // A 3 × 3 km drawing in New York Long Island (metres), from a layer
        // served in the same projection in US survey feet up to 1:6001.
        let lcc = "+proj=lcc +lat_0=40.1666666666667 +lon_0=-74 +lat_1=41.0333333333333 +lat_2=40.6666666666667 +x_0=300000 +y_0=0 +ellps=GRS80 +towgs84=0,0,0,0,0,0,0";
        for (code, units) in [("EPSG:32118", "+units=m"), ("EPSG:2263", "+units=us-ft")] {
            super::super::crs::register(super::super::crs::CrsInfo { code: code.into(), name: code.into(), region: "test".into(), proj4: format!("{lcc} {units} +no_defs") });
        }
        let mut area = Site { crs: "EPSG:32118".into(), lon: -73.98, lat: 40.75, width: 3000.0, height: 3000.0, ..Site::default() };
        area.reproject_origin();
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>K</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:2263</CRS>
              <Layer><Name>feet</Name><Title>F</Title><MaxScaleDenominator>6001</MaxScaleDenominator></Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        let caps = super::super::caps::parse_wms("https://example.org/wms", xml).unwrap();
        let res = wms_map_resolution(&area, &caps, &layer(&caps, "feet")).unwrap();
        // A request pixel of more than 1.67 ft, inside 1:6001 (1.672 m).
        let (bbox, span) = wms_extent(&area).unwrap();
        let (source_bbox, measure) = wms_source(&area, bbox, "EPSG:2263").unwrap();
        let source = projected_source_size(measure.unwrap(), span, raster_size(span, res));
        for axis in 0..2 {
            let feet = (source_bbox[axis + 2] - source_bbox[axis]) / f64::from(source[axis]);
            let metres = feet * 1200.0 / 3937.0;
            assert!(feet > 1.67 && metres <= 6001.0 * STANDARD_PIXEL * INSIDE_SCALE_LIMIT, "{res}: {feet} ft");
        }
        assert!(pixel_count(source) as f64 <= MAP_BUDGET_PX);
    }

    #[test]
    fn a_layer_list_draws_at_a_scale_where_one_of_them_can() {
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>K</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:28992</CRS>
              <Layer><Name>Kadastralekaart</Name><Title>K</Title><MaxScaleDenominator>6001</MaxScaleDenominator>
                <Layer><Name>Perceel</Name><Title>P</Title><MinScaleDenominator>50</MinScaleDenominator></Layer>
                <Layer><Name>Nummeraanduidingreeks</Name><Title>N</Title><MinScaleDenominator>50</MinScaleDenominator><MaxScaleDenominator>2001</MaxScaleDenominator></Layer>
              </Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        let caps = super::super::caps::parse_wms("https://example.org/wms", xml).unwrap();
        let both = WmsLayer { name: "Perceel,Nummeraanduidingreeks".into(), title: "K".into(), crs: vec![], bbox: None };
        // 1 km: both draw at 25 cm.
        assert_eq!(wms_map_resolution(&site(1000.0, 1000.0), &caps, &both), Ok(0.25));
        // 3 km: the house numbers would need 0.56 m/px, over the budget;
        // the parcels still draw at 1 m.
        assert_eq!(wms_map_resolution(&site(3000.0, 3000.0), &caps, &both), Ok(1.0));
        // 15 km: neither; the refusal names the parcels' limit.
        let err = wms_map_resolution(&site(15_000.0, 15_000.0), &caps, &both).unwrap_err();
        assert!(err.contains("1.680"), "{err}");
    }

    #[test]
    fn wms_resolution_counts_the_reprojected_source_grid() {
        // An 8 km × 30 m RD corridor from a WMS that only serves web mercator.
        let mut corridor = site(8000.0, 30.0);
        corridor.set_origin(107_729.0, 447_648.0);
        let mercator = WmsLayer { name: "kaart".into(), title: "kaart".into(), crs: vec!["EPSG:3857".into()], bbox: None };
        let res = wms_map_resolution(&corridor, &cadastre(), &mercator).unwrap();
        // The drawing grid alone would take 10 cm (24 million pixels), but
        // the rotated, stretched source grid then needs about 85 million.
        let (bbox, span) = wms_extent(&corridor).unwrap();
        let (_, measure) = wms_source(&corridor, bbox, "EPSG:3857").unwrap();
        let source = |res| pixel_count(projected_source_size(measure.unwrap(), span, raster_size(span, res))) as f64;
        assert!(pixels(span, FINEST_MAP) <= MAP_BUDGET_PX);
        assert!(source(FINEST_MAP) > MAP_BUDGET_PX);
        assert_eq!(res, 0.25);
        assert!(source(res) <= MAP_BUDGET_PX);
    }

    #[test]
    fn huge_wms_areas_beyond_the_ladder_fit_both_grids() {
        let area = site(3_000_000.0, 3_000_000.0);
        let caps = cadastre();
        let res = wms_map_resolution(&area, &caps, &layer(&caps, "vrij")).unwrap();
        assert!(res > 100.0 && pixels([3e6, 3e6], res) <= MAP_BUDGET_PX, "{res}");
        assert!(pixels([3e6, 3e6], res * 0.999) > MAP_BUDGET_PX, "{res}");
    }

    #[test]
    fn tiles_are_not_asked_finer_than_the_deepest_zoom_level() {
        let osm = MapServer { max_zoom: Some(19), ..super::super::servers::find("osm-tiles").unwrap() };
        // Zoom 19 at Dordrecht: about 18.5 cm of RD.
        let res = xyz_map_resolution(&site(213.0, 278.0), &osm).unwrap();
        assert!((res - 0.185).abs() < 1e-3, "{res}");
        assert_eq!(xyz_map_resolution(&site(1000.0, 1000.0), &osm).unwrap(), 0.25);
        assert_eq!(xyz_plan(&site(213.0, 278.0), &osm, res).unwrap().z, 19);
    }

    #[test]
    fn tile_output_is_sized_by_the_tiles_in_drawing_units() {
        let osm = MapServer { max_zoom: Some(19), ..super::super::servers::find("osm-tiles").unwrap() };
        let pixel = mercator_pixel(19);
        // A web-mercator drawing measures the tiles in their own metres
        // (0.299 m at zoom 19), not in the 0.185 m of ground they cover.
        let mut mercator = Site { crs: "EPSG:3857".into(), ..Site::default() };
        mercator.reproject_origin();
        assert_eq!(drawing_pitch(&mercator, "EPSG:3857", pixel), Ok(pixel));
        let plan = xyz_plan(&mercator, &osm, 0.185).unwrap();
        assert_eq!(plan.z, 19);
        // 500 m holds 1674.6 of those pixels: whole ones only.
        assert_eq!(plan.size, [1674, 1674]);
        assert!(plan.size.iter().all(|&n| 500.0 / f64::from(n) >= pixel), "{:?}", plan.size);
        // In RD the same tiles are about 0.185 m.
        let rd = drawing_pitch(&Site::default(), "EPSG:3857", pixel).unwrap();
        assert!((rd - 0.185).abs() < 1e-3, "{rd}");
    }

    #[test]
    fn image_resolution_names_both_axes_only_when_they_differ() {
        let image = |px| PlacedImage { path: "map.png".into(), bbox: [0.0, 0.0, 213.0, 278.0], px };
        assert_eq!(image_resolution(&image([2130, 2780]), [1.0; 2]), "0.100");
        assert_eq!(image_resolution(&image([2130, 1390]), [1.0; 2]), "0.100 × 0.200");
        // A project in US survey feet: 0.1 ft is 3 cm.
        assert_eq!(image_resolution(&image([2130, 2780]), [1200.0 / 3937.0; 2]), "0.030");
    }

    /// A local HTTP server that answers each request line with `respond`
    /// (status, content type, body); it runs until the test process ends.
    fn local_server(respond: impl Fn(&str) -> (&'static str, &'static str, Vec<u8>) + Send + 'static) -> String {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut conn) = conn else { continue };
                let mut reader = std::io::BufReader::new(&mut conn);
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                    line.clear();
                }
                let (status, kind, body) = respond(&request);
                let _ = write!(conn, "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = conn.write_all(&body);
            }
        });
        base
    }

    /// A uniform tile in `colour`, as PNG.
    fn tile_png(colour: [u8; 4]) -> Vec<u8> {
        let mut png = Vec::new();
        RgbaImage::from_pixel(256, 256, Rgba(colour)).write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png).unwrap();
        png
    }

    const TILE_COLOUR: [u8; 4] = [200, 40, 40, 255];

    /// A local ArcGIS tile cache in RD with `lods` (level, m/px) that has
    /// tiles of [`TILE_COLOUR`] at the levels `has_level` accepts.
    fn arcgis_cache(lods: &[(u32, f64)], has_level: impl Fn(u32) -> bool + Send + 'static) -> MapServer {
        arcgis_cache_tiles(lods, move |level, _, _| has_level(level).then_some(TILE_COLOUR))
    }

    /// A local ArcGIS tile cache in RD with `lods` (level, m/px) answering
    /// each tile (level, row, column) with a uniform tile in the colour
    /// `tile` gives, or 404 for none.
    fn arcgis_cache_tiles(lods: &[(u32, f64)], tile: impl Fn(u32, i64, i64) -> Option<[u8; 4]> + Send + 'static) -> MapServer {
        let lods: Vec<_> = lods.iter().map(|(level, res)| serde_json::json!({ "level": level, "resolution": res })).collect();
        let json = serde_json::json!({ "tileInfo": {
            "rows": 256, "cols": 256,
            "origin": { "x": -285401.92, "y": 903401.92 },
            "spatialReference": { "wkid": 28992, "latestWkid": 28992 },
            "lods": lods,
        }})
        .to_string();
        let base = local_server(move |request| {
            // "GET …/tile/{level}/{row}/{col} HTTP/1.1"
            let path = request.split_whitespace().nth(1).unwrap_or("");
            let parts: Vec<i64> = path.split("/tile/").nth(1).into_iter().flat_map(|rest| rest.split('/')).filter_map(|n| n.parse().ok()).collect();
            let colour = match parts[..] {
                [level, row, col] => tile(level as u32, row, col),
                _ => None,
            };
            match colour {
                _ if request.contains("f=json") => ("200 OK", "application/json", json.clone().into_bytes()),
                Some(colour) => ("200 OK", "image/png", tile_png(colour)),
                None => ("404 Not Found", "text/plain", Vec::new()),
            }
        });
        MapServer { url: format!("{base}/arcgis/rest/services/Tijdreis/MapServer"), max_zoom: None, ..super::super::servers::tijdreis(1900) }
    }

    /// A directory of its own for one test's import.
    fn import_dir() -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!("ois-tile-test-{}-{n}-{}", std::process::id(), stamp()))
    }

    /// Asserts that the saved image is filled with tile pixels.
    fn assert_tile_pixels(image: &PlacedImage) {
        let saved = image::open(&image.path).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (image.px[0], image.px[1]));
        let (w, h) = saved.dimensions();
        for (x, y) in [(w / 2, h / 2), (0, 0), (w - 1, h - 1)] {
            assert_eq!(saved.get_pixel(x, y).0, TILE_COLOUR, "pixel {x},{y} of {w} × {h}");
        }
    }

    /// The spacing of an imported image's pixels in the drawing.
    fn spacing(image: &PlacedImage) -> [f64; 2] {
        let [west, south, east, north] = image.bbox;
        [(east - west) / f64::from(image.px[0]), (north - south) / f64::from(image.px[1])]
    }

    #[test]
    fn a_tile_cache_starts_at_its_own_finest_level() {
        let cache = arcgis_cache(&[(0, 3440.64), (1, 8.0), (2, 0.21)], |_| true);
        assert_eq!(xyz_map_resolution(&site(213.0, 278.0), &cache), Ok(0.21));
    }

    #[test]
    fn a_tile_cache_image_is_no_finer_than_the_level_it_fetched() {
        // A cache that serves 8 m/px at best, asked for 18.5 cm: 26.6 ×
        // 34.75 of its pixels, whole ones only.
        let cache = arcgis_cache(&[(0, 3440.64), (1, 8.0)], |_| true);
        let dir = import_dir();
        let opt = Options { resolution: 0.185, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(213.0, 278.0), &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [26, 34]);
        assert!(spacing(&images[0]).iter().all(|&s| s >= 8.0), "{:?}", spacing(&images[0]));
    }

    #[test]
    fn a_tile_cache_image_steps_down_with_the_tile_limit() {
        // 50 cm over 3 km takes some 600 tiles: the 8 m level is fetched.
        let cache = arcgis_cache(&[(0, 3440.64), (1, 8.0), (2, 0.5)], |_| true);
        let dir = import_dir();
        let opt = Options { resolution: 0.5, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(3000.0, 3000.0), &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [375, 375]);
        assert!(spacing(&images[0]).iter().all(|&s| s >= 8.0), "{:?}", spacing(&images[0]));
    }

    #[test]
    fn a_tile_cache_level_without_tiles_here_gives_way_to_a_coarser_one() {
        // 100 m in RD from a cache with 0.5 and 0.125 m/px, whose tiles here
        // exist only at 0.5 m/px: the automatic choice starts at 0.125.
        let cache = arcgis_cache(&[(0, 3440.64), (1, 0.5), (2, 0.125)], |level| level == 1);
        let area = site(100.0, 100.0);
        let res = xyz_map_resolution(&area, &cache).unwrap();
        assert_eq!(res, 0.125);
        let dir = import_dir();
        let opt = Options { resolution: res, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&area, &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [200, 200]);
    }

    #[test]
    fn a_tile_cache_level_of_empty_tiles_here_gives_way_to_a_coarser_one() {
        // The 0.125 m/px level answers with transparent tiles only: the
        // complete 0.5 m/px level is used.
        let cache = arcgis_cache_tiles(&[(0, 3440.64), (1, 0.5), (2, 0.125)], |level, _, _| match level {
            2 => Some([0, 0, 0, 0]),
            _ => Some(TILE_COLOUR),
        });
        let dir = import_dir();
        let opt = Options { resolution: 0.125, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(100.0, 100.0), &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [200, 200]);
    }

    #[test]
    fn a_tile_cache_level_with_gaps_here_gives_way_to_a_complete_coarser_one() {
        // The 0.125 m/px level has every other tile (a checkerboard), the
        // 0.5 m/px level all of them: the complete level is used.
        let cache = arcgis_cache_tiles(&[(0, 3440.64), (1, 0.5), (2, 0.125)], |level, row, col| match level {
            2 => ((row + col) % 2 == 0).then_some(TILE_COLOUR),
            _ => Some(TILE_COLOUR),
        });
        let dir = import_dir();
        let opt = Options { resolution: 0.125, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(100.0, 100.0), &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [200, 200]);
    }

    #[test]
    fn a_tile_cache_level_with_gaps_is_kept_over_a_far_coarser_one() {
        // Gaps no level within four times coarser fills are the edge of the
        // map: the 8 m/px level would only look complete, so the 0.125 m/px
        // level is kept, gaps and all.
        let cache = arcgis_cache_tiles(&[(0, 3440.64), (1, 8.0), (2, 0.125)], |level, row, col| match level {
            2 => ((row + col) % 2 == 0).then_some(TILE_COLOUR),
            _ => Some(TILE_COLOUR),
        });
        let dir = import_dir();
        let opt = Options { resolution: 0.125, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(100.0, 100.0), &cache, &opt, &dir, &|_| {}).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [800, 800]);
    }

    #[test]
    fn a_sparse_tile_cache_level_gives_way_to_a_complete_far_coarser_one() {
        // The 0.1 m/px level has one tile of the 16 or more here, the
        // 0.5 m/px level all of them: five times coarser, past the usual
        // limit, but what the fine level shows is too little to keep, so the
        // complete level is used.
        let first = std::sync::atomic::AtomicBool::new(true);
        let cache = arcgis_cache_tiles(&[(0, 3440.64), (1, 0.5), (2, 0.1)], move |level, _, _| match level {
            2 => first.swap(false, std::sync::atomic::Ordering::Relaxed).then_some(TILE_COLOUR),
            _ => Some(TILE_COLOUR),
        });
        let dir = import_dir();
        let opt = Options { resolution: 0.1, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(100.0, 100.0), &cache, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(images[0].px, [200, 200]);
    }

    #[test]
    fn a_tile_cache_without_tiles_here_is_an_error() {
        let cache = arcgis_cache(&[(0, 3440.64), (1, 0.5), (2, 0.125)], |_| false);
        let dir = import_dir();
        let opt = Options { resolution: 0.125, format: "image/png".into(), confirmed_large: false };
        let result = import_xyz(&site(100.0, 100.0), &cache, &opt, &dir, &|_| {});
        let _ = std::fs::remove_dir_all(&dir);
        assert!(result.is_err(), "{result:?}");
    }

    /// A local tile server answering each tile (z, x, y) with the status
    /// `answer` gives (tiles of [`TILE_COLOUR`] for "200 OK"), recording the
    /// zoom level of each request.
    fn tiles_answered_by(answer: impl Fn(i32, i64, i64) -> &'static str + Send + 'static) -> (MapServer, std::sync::Arc<std::sync::Mutex<Vec<i32>>>) {
        let png = tile_png(TILE_COLOUR);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        let base = local_server(move |request| {
            let path = request.split_whitespace().nth(1).unwrap_or("");
            let mut parts = path.trim_start_matches('/').trim_end_matches(".png").split('/').map(|p| p.parse::<i64>().unwrap_or(-1));
            let [z, x, y] = [(); 3].map(|_| parts.next().unwrap_or(-1));
            log.lock().unwrap().push(z as i32);
            match answer(z as i32, x, y) {
                "200 OK" => ("200 OK", "image/png", png.clone()),
                status => (status, "text/plain", Vec::new()),
            }
        });
        let server = MapServer { url: format!("{base}/{{z}}/{{x}}/{{y}}.png"), max_zoom: Some(19), ..super::super::servers::find("osm-tiles").unwrap() };
        (server, asked)
    }

    /// A local tile server with tiles up to zoom `deepest`.
    fn tile_server(deepest: i32) -> (MapServer, std::sync::Arc<std::sync::Mutex<Vec<i32>>>) {
        tiles_answered_by(move |z, _, _| if z <= deepest { "200 OK" } else { "404 Not Found" })
    }

    #[test]
    fn a_tile_import_falls_back_to_a_level_the_server_has() {
        // A server that states no deepest level and stops at zoom 18; zoom 19
        // would be chosen for 18.5 cm.
        let (server, asked) = tile_server(18);
        let dir = import_dir();
        let opt = Options { resolution: 0.185, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&site(213.0, 278.0), &server, &opt, &dir, &|_| {}).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let asked = asked.lock().unwrap();
        assert_eq!(asked[0], 19);
        assert!(asked.len() > 1 && asked[1..].iter().all(|&z| z == 18), "{asked:?}");
        assert!(images[0].path.to_string_lossy().contains("_z18_"), "{:?}", images[0].path);
        let pitch = drawing_pitch(&site(213.0, 278.0), "EPSG:3857", mercator_pixel(18)).unwrap();
        assert!(spacing(&images[0]).iter().all(|&s| s >= pitch), "{:?}", spacing(&images[0]));
    }

    #[test]
    fn a_tile_server_without_tiles_is_given_up_after_a_few_levels() {
        let (server, asked) = tile_server(-1);
        let dir = import_dir();
        let opt = Options { resolution: 0.185, format: "image/png".into(), confirmed_large: false };
        assert!(import_xyz(&site(213.0, 278.0), &server, &opt, &dir, &|_| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(*asked.lock().unwrap(), vec![19, 18, 17, 16]);
    }

    #[test]
    fn a_tile_missing_after_the_first_steps_down_a_level() {
        // Dordrecht at 18.5 cm: twelve tiles of zoom 19, whose last one the
        // server lacks; all of zoom 18 is there.
        let area = site(213.0, 278.0);
        let osm = MapServer { max_zoom: Some(19), ..super::super::servers::find("osm-tiles").unwrap() };
        let fine = xyz_plan(&area, &osm, 0.185).unwrap();
        assert_eq!(fine.z, 19);
        let last = (fine.x[1], fine.y[1]);
        let (server, asked) = tiles_answered_by(move |z, x, y| if z == 19 && (x, y) == last { "404 Not Found" } else { "200 OK" });
        let dir = import_dir();
        let opt = Options { resolution: 0.185, format: "image/png".into(), confirmed_large: false };
        let images = import_xyz(&area, &server, &opt, &dir, &|_| {}).unwrap();
        assert_tile_pixels(&images[0]);
        let _ = std::fs::remove_dir_all(&dir);
        let asked = asked.lock().unwrap();
        let tiles = ((fine.x[1] - fine.x[0] + 1) * (fine.y[1] - fine.y[0] + 1)) as usize;
        assert!(tiles > 1 && asked.len() > tiles, "{asked:?}");
        assert!(asked[..tiles].iter().all(|&z| z == 19) && asked[tiles..].iter().all(|&z| z == 18), "{asked:?}");
        assert!(images[0].path.to_string_lossy().contains("_z18_"), "{:?}", images[0].path);
    }

    #[test]
    fn a_refused_tile_is_not_taken_for_a_missing_level() {
        // A login or rate limit ends the import at the level it was asked.
        for status in ["401 Unauthorized", "403 Forbidden", "429 Too Many Requests"] {
            let (server, asked) = tiles_answered_by(move |_, _, _| status);
            let dir = import_dir();
            let opt = Options { resolution: 0.185, format: "image/png".into(), confirmed_large: false };
            let err = import_xyz(&site(213.0, 278.0), &server, &opt, &dir, &|_| {}).unwrap_err();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(err.starts_with(&format!("HTTP {}", &status[..3])), "{err}");
            assert_eq!(*asked.lock().unwrap(), vec![19], "{status}");
        }
    }
}

/// The image a tile import makes: at most 4096 px on the long side.
pub fn xyz_size(site: &Site, resolution: f64) -> [u32; 2] {
    let res = resolution.max(site.width.max(site.height) / 4096.0);
    [site.width, site.height].map(|length| ((length / res).round() as u32).max(1))
}

/// The tiles a web-mercator tile import fetches and the image it makes.
#[derive(Debug)]
pub struct XyzPlan {
    pub z: i32,
    /// Tile columns `x0..=x1` and rows `y0..=y1`.
    x: [i64; 2],
    y: [i64; 2],
    /// The image: no finer than the tiles of zoom `z`, in drawing units.
    pub size: [u32; 2],
}

/// The zoom level of a tile import at `resolution` (drawing units per
/// pixel) within [`MAX_TILES`], and the image size that level supports.
/// Not for ArcGIS tile caches, whose levels only the server knows.
pub fn xyz_plan(site: &Site, server: &MapServer, resolution: f64) -> Result<XyzPlan, String> {
    xyz_plan_upto(site, server, resolution, xyz_max_zoom(server))
}

/// [`xyz_plan`] no deeper than `max_zoom`.
fn xyz_plan_upto(site: &Site, server: &MapServer, resolution: f64, max_zoom: i32) -> Result<XyzPlan, String> {
    let merc = envelope(site.bbox(), &Transformer::new(&site.crs, "EPSG:3857")?)?;
    // Each level up halves the pixel.
    let z_ideal = f64::from(max_zoom) + (drawing_pitch(site, "EPSG:3857", mercator_pixel(max_zoom))? / resolution).log2();
    let min_zoom = (server.min_zoom.unwrap_or(0) as i32).min(max_zoom);
    let mut z = (z_ideal.ceil() as i32).clamp(min_zoom, max_zoom);
    let range = |z: i32| {
        let size = 2.0 * ORIGIN / 2f64.powi(z);
        let x0 = ((merc[0] + ORIGIN) / size).floor() as i64;
        let x1 = ((merc[2] + ORIGIN) / size).floor() as i64;
        let y0 = ((ORIGIN - merc[3]) / size).floor() as i64;
        let y1 = ((ORIGIN - merc[1]) / size).floor() as i64;
        ([x0, x1], [y0, y1])
    };
    let mut r = range(z);
    while z > 0 && ((r.0[1] - r.0[0] + 1) * (r.1[1] - r.1[0] + 1)) as u32 > MAX_TILES {
        z -= 1;
        r = range(z);
    }
    below_min_zoom(server, z)?;
    // No finer than the tiles of the zoom level the tile limit allowed.
    let pitch = drawing_pitch(site, "EPSG:3857", mercator_pixel(z))?;
    Ok(XyzPlan { z, x: r.0, y: r.1, size: tile_image_size(site, resolution, pitch) })
}

/// [`xyz_size`] at `resolution`, but on each axis no more pixels than the
/// tiles fetched hold: `pitch` is the size of one of their pixels in the
/// drawing.
fn tile_image_size(site: &Site, resolution: f64, pitch: f64) -> [u32; 2] {
    let wanted = xyz_size(site, resolution.max(pitch));
    // A length that is a whole number of pixels may divide just under it.
    let held = [site.width, site.height].map(|length| ((length / pitch * (1.0 + 1e-9)).floor() as u32).max(1));
    [wanted[0].min(held[0]), wanted[1].min(held[1])]
}

/// How many levels a tile import steps up from a deepest level the server
/// does not have.
const MISSING_LEVELS: i32 = 3;

/// The tiles of `plan`, stitched; a failure says whether the server lacks a
/// tile ([`http::is_missing`]) rather than refusing the request.
fn fetch_tiles(server: &MapServer, plan: &XyzPlan, progress: &dyn Fn(String)) -> Result<RgbaImage, (bool, String)> {
    let XyzPlan { z, x: [x0, x1], y: [y0, y1], .. } = *plan;
    let (nx, ny) = ((x1 - x0 + 1) as u32, (y1 - y0 + 1) as u32);
    let mut canvas = RgbaImage::new(nx * 256, ny * 256);
    let total = nx * ny;
    let mut done = 0;
    for ty in y0..=y1 {
        for tx in x0..=x1 {
            done += 1;
            progress(format!("Tegels ophalen {done}/{total} (zoom {z})…"));
            let url = tile_url(&server.url, z, tx, ty);
            let tile = http::get_image(&url).and_then(|bytes| decode(&bytes)).map_err(|e| (http::is_missing(&e), e))?;
            image::imageops::overlay(&mut canvas, &tile, (tx - x0) * 256, (ty - y0) * 256);
            // Tile servers ask for modest request rates.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    Ok(canvas)
}

pub fn import_xyz(site: &Site, server: &MapServer, opt: &Options, out_dir: &Path, progress: &dyn Fn(String)) -> Result<Vec<PlacedImage>, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let bbox = site.bbox();
    if super::arcgis::is_tile_cache(&server.url) {
        let (canvas, crs, src_bbox, pixel) = super::arcgis::fetch(site, &server.url, opt.resolution, MAX_TILES, progress)?;
        progress(format!("Herprojecteren naar {}…", site.crs));
        // No finer than the level the tile limit allowed.
        let [w, h] = tile_image_size(site, opt.resolution, drawing_pitch(site, &crs, pixel)?);
        let img = warp(&canvas, &crs, src_bbox, &site.crs, bbox, w.max(1), h.max(1))?;
        let path = save(&img, &out_dir.join(format!("{}_{}.png", slug(&server.id), stamp())), false)?;
        return Ok(vec![PlacedImage { path, bbox, px: [w, h] }]);
    }
    let mut plan = xyz_plan(site, server, opt.resolution)?;
    let min_zoom = server.min_zoom.unwrap_or(0) as i32;
    let deepest = plan.z;
    let canvas = loop {
        match fetch_tiles(server, &plan, progress) {
            Ok(canvas) => break canvas,
            // Most servers only state a default deepest level (19); one that
            // stops earlier, or covers this area only partly at that level,
            // lacks a tile of it somewhere. A refusal (login, rate limit) is
            // not retried.
            Err((true, _)) if plan.z > min_zoom && deepest - plan.z < MISSING_LEVELS => {
                progress(format!("Zoom {} {}…", plan.z, tr("niet beschikbaar, een niveau grover", "not available, one level coarser")));
                plan = xyz_plan_upto(site, server, opt.resolution, plan.z - 1)?;
            }
            Err((_, e)) => return Err(e),
        }
    };
    let XyzPlan { z, x: [x0, x1], y: [y0, y1], size: [w, h] } = plan;
    let size = 2.0 * ORIGIN / 2f64.powi(z);
    let src_bbox = [
        x0 as f64 * size - ORIGIN,
        ORIGIN - (y1 + 1) as f64 * size,
        (x1 + 1) as f64 * size - ORIGIN,
        ORIGIN - y0 as f64 * size,
    ];
    progress(format!("Herprojecteren naar {}…", site.crs));
    let img = warp(&canvas, "EPSG:3857", src_bbox, &site.crs, bbox, w.max(1), h.max(1))?;
    let path = save(&img, &out_dir.join(format!("{}_z{z}_{}.png", slug(&server.id), stamp())), false)?;
    Ok(vec![PlacedImage { path, bbox, px: [w, h] }])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aerial_size(span: [f64; 2], resolution: f64) -> [u32; 2] {
        finest_size(span, resolution, |px| pixel_count(px) <= MAX_AERIAL_PX)
    }

    #[test]
    fn pixel_budget_lifts_the_soft_limit_only_after_confirmation() {
        assert_eq!(pixel_budget(false, false), MAX_TOTAL_PX as u64);
        assert_eq!(pixel_budget(false, true), u64::MAX);
        assert_eq!(pixel_budget(true, false), MAX_AERIAL_PX);
        assert_eq!(pixel_budget(true, true), MAX_AERIAL_PX);
    }

    fn layer(crs: &[&str]) -> WmsLayer {
        WmsLayer { name: "kaart".into(), title: "Kaart".into(), crs: crs.iter().map(|c| c.to_string()).collect(), bbox: None }
    }

    #[test]
    fn the_coarser_wms_choice_fits_the_reprojected_source() {
        // 800 × 800 m in Web Mercator from a layer that only offers lon/lat.
        let site = Site { crs: "EPSG:3857".into(), origin_e: 500_000.0, origin_n: 6_800_000.0, width: 800.0, height: 800.0, ..Site::default() };
        let l = layer(&["EPSG:4326"]);
        let at = |r| wms_size(&site, &l, r).unwrap();
        // At 0.10 m/px the image fits, but the source it is reprojected
        // from needs more rows: over the limit, so the import asks.
        assert_eq!(at(0.10).image, [8000, 8000]);
        assert!(pixel_count(at(0.10).source) > MAX_TOTAL_PX as u64, "{:?}", at(0.10));
        assert!(!at(0.10).within_limit());
        assert!(!at(0.08).within_limit());
        // The coarser choice is the finest whole centimetre that does fit.
        let fit = wms_fit(&site, &l, 0.08).unwrap();
        assert_eq!(fit, 0.11);
        assert!(at(fit).within_limit());
    }

    #[test]
    fn the_coarser_wms_choice_uses_the_whole_pixel_grid() {
        // 2000.1 m at 0.25 m/px is 8000 whole pixels: 8000 × 8000 fits.
        let site = Site { width: 2000.1, height: 2000.0, ..Site::default() };
        let l = layer(&["EPSG:28992"]);
        assert!(!wms_size(&site, &l, 0.24).unwrap().within_limit());
        assert_eq!(wms_size(&site, &l, 0.25).unwrap(), WmsSize { image: [8000, 8000], source: [8000, 8000] });
        assert_eq!(wms_fit(&site, &l, 0.24).unwrap(), 0.25);
        // Within the limit the chosen resolution stays, also between centimetres.
        assert_eq!(wms_fit(&site, &l, 0.255).unwrap(), 0.255);
        assert_eq!(wms_fit(&site, &l, 0.245).unwrap(), 0.25);
    }

    #[test]
    fn the_coarser_wms_choice_is_the_finest_whole_centimetre_that_fits() {
        let l = layer(&["EPSG:28992"]);
        for (w, h, res) in [(637.0, 677.0, 0.08), (1000.0, 1000.0, 0.02), (5000.0, 300.0, 0.1), (2000.0, 2000.0, 0.2), (8000.0, 8000.0, 0.5), (20_000.0, 10.0, 0.0001)] {
            let site = Site { width: w, height: h, ..Site::default() };
            let fit = wms_fit(&site, &l, res).unwrap();
            assert!(fit > res, "{w}×{h} at {res}: {fit}");
            assert!(wms_size(&site, &l, fit).unwrap().within_limit(), "{w}×{h} at {res}: {fit}");
            let cm = (fit * 100.0).round();
            assert_eq!(cm / 100.0, fit, "{fit} is not whole centimetres");
            let finer = (cm - 1.0) / 100.0;
            if finer >= res {
                assert!(!wms_size(&site, &l, finer).unwrap().within_limit(), "{w}×{h}: {fit} is not the finest that fits");
            }
        }
    }

    #[test]
    fn xyz_size_keeps_at_least_one_pixel_per_side() {
        let site = Site { width: 10.0, height: 2000.0, ..Site::default() };
        assert_eq!(xyz_size(&site, 25.0), [1, 80]);
    }

    #[test]
    fn unconfirmed_large_wms_is_refused_before_any_request() {
        // 8000 × 8001 px at 1 m/px: just over the soft limit.
        let site = Site { width: 8000.0, height: 8001.0, ..Site::default() };
        let (result, requests, _) = wms_fixture(vec![], TINY_WMS, None, &site, 1.0, "image/png");
        assert!(result.is_err());
        assert!(requests.is_empty());
    }

    #[test]
    fn aerial_tiles_share_one_grid_at_the_source_resolution() {
        let bbox = [120000.13, 425000.17, 120401.16, 425210.20];
        let span = [bbox[2] - bbox[0], bbox[3] - bbox[1]];
        let px = aerial_size(span, 0.08);
        assert_eq!(px, [5012, 2625]);
        let tiles: Vec<_> = wms_tiles(bbox, px, [2000, 1500]).collect();
        assert_eq!(tiles.len(), 6);
        assert_eq!(tiles[0].bbox[0..2], bbox[0..2]);
        assert_eq!(tiles[5].bbox[2..4], bbox[2..4]);
        assert_eq!(tiles[0].bbox[3], tiles[1].bbox[1]);
        assert_eq!(tiles[0].bbox[2], tiles[2].bbox[0]);
        assert_eq!((tiles[0].x, tiles[0].y), (0, 1312));
        assert_eq!((tiles[1].x, tiles[1].y), (0, 0));
        assert_eq!((tiles[2].x, tiles[2].y), (1670, 1312));
        for tile in tiles {
            assert!(tile.width <= 2000 && tile.height <= 1500);
            assert!(((tile.bbox[2] - tile.bbox[0]) / f64::from(tile.width) - span[0] / f64::from(px[0])).abs() < 1e-10);
            assert!(((tile.bbox[3] - tile.bbox[1]) / f64::from(tile.height) - span[1] / f64::from(px[1])).abs() < 1e-10);
        }
    }

    #[test]
    fn aerial_size_uses_the_finest_grid_that_fits() {
        assert_eq!(aerial_size([500.0, 500.0], 0.08), [6250, 6250]);
        for span in [[801.0, 610.0], [20_000.0, 20_000.0], [20_000.0, 10.0]] {
            let px = aerial_size(span, 0.08);
            assert!(pixel_count(px) <= MAX_AERIAL_PX);
            let pitch = (span[0] / f64::from(px[0])).min(span[1] / f64::from(px[1]));
            assert!(pitch >= 0.08);
            if px != raster_size(span, 0.08) {
                let next = (span[0] / f64::from(px[0] + 1)).max(span[1] / f64::from(px[1] + 1));
                let finer = raster_size(span, next.next_down());
                assert!(pixel_count(finer) > MAX_AERIAL_PX, "{span:?}: {px:?} -> {finer:?}");
            }
        }
    }

    #[test]
    fn projected_wms_requests_enough_source_rows_at_maastricht() {
        let mut site = Site {
            lon: 5.69, lat: 50.85, crs: "EPSG:31370".into(),
            width: 883.0, height: 30.0, ..Site::default()
        };
        site.reproject_origin();
        let (bbox, span) = wms_extent(&site).unwrap();
        let source_crs = "EPSG:3857";
        let source = envelope(bbox, &Transformer::new(&site.crs, source_crs).unwrap()).unwrap();
        let inverse = Transformer::new(source_crs, &site.crs).unwrap();
        let displacement = source_displacement(source, &inverse).unwrap();
        let output = raster_size(span, 0.08);
        let source_px = projected_source_size(displacement, span, output);
        let center = [(source[0] + source[2]) / 2.0, (source[1] + source[3]) / 2.0];
        let project_row_length = |rows: u32| {
            let p = inverse.apply(center).unwrap();
            let n = center[1] + (source[3] - source[1]) / f64::from(rows);
            let q = inverse.apply([center[0], n]).unwrap();
            (p[0] - q[0]).hypot(p[1] - q[1])
        };
        assert!(project_row_length(output[1]) > 0.12);
        assert!(project_row_length(source_px[1]) <= 0.08);
        assert!(pixel_count(source_px) <= MAX_AERIAL_PX);

        let fits = |px| pixel_count(px) <= 1_000_000
            && pixel_count(projected_source_size(displacement, span, px)) <= 1_000_000;
        let reduced = finest_size(span, 0.08, fits);
        assert!(fits(reduced));
        assert!(!fits(output));
        assert!(reduced[0] < output[0]);
    }

    #[test]
    fn wms_request_crs_prefers_transformable() {
        let layer = |crs: &[&str]| WmsLayer { name: "l".into(), title: "l".into(), crs: crs.iter().map(|c| c.to_string()).collect(), bbox: None };
        assert_eq!(request_crs(&layer(&["EPSG:28992", "EPSG:3857"]), "EPSG:28992"), "EPSG:28992");
        assert_eq!(request_crs(&layer(&["EPSG:25832", "EPSG:900913"]), "EPSG:28992"), "EPSG:3857");
        // No common fallback: a built-in system before an unknown first one.
        assert_eq!(request_crs(&layer(&["EPSG:2180", "EPSG:25833"]), "EPSG:28992"), "EPSG:25833");
        assert_eq!(request_crs(&layer(&["EPSG:2180"]), "EPSG:28992"), "EPSG:2180");
    }

    #[test]
    fn wms_rd_join_samples_distinct_source_columns() {
        let bbox = [108200.0 - 882.64 / 2.0, 447595.0, 108200.0 + 882.64 / 2.0, 447605.0];
        let px = [11033, 125];
        let step = [0.08; 2];
        let tiles: Vec<_> = wms_tiles(bbox, px, [2045; 2]).collect();
        assert_eq!(tiles[4].x, 7355);
        let color = |i: u32| Rgba([i as u8, (i >> 8) as u8, (i >> 16) as u8, 255]);
        let mut mosaic = RgbaImage::new(px[0], px[1]);
        for tile in &tiles[3..5] {
            let (request, w, h) = aligned_request(tile, step);
            let first = (request[0] / step[0]).round() as u32;
            let image = RgbaImage::from_fn(w, h, |x, _| color(first + x));
            paste_wms_tile(&mut mosaic, &image, tile, request, bbox, Some(step));
        }
        for y in 0..px[1] {
            assert_eq!(*mosaic.get_pixel(7354, y), color(1354338));
            assert_eq!(*mosaic.get_pixel(7355, y), color(1354339));
        }
    }

    #[test]
    fn pdok_requests_share_the_native_grid_across_the_gouda_join() {
        let caps = super::super::caps::parse_wms(
            "https://service.pdok.nl/hwh/luchtfotorgb/wms/v1_0",
            r#"<WMS_Capabilities><Capability><Layer><Name>Actueel_orthoHR</Name>
                <CRS>EPSG:28992</CRS></Layer></Capability></WMS_Capabilities>"#,
        ).unwrap();
        let [west, south, east, north] = [107758.5, 447453.0, 108641.5, 447747.0];
        let px = raster_size([east - west, north - south], 0.08);
        let pitch = [(east - west) / f64::from(px[0]), (north - south) / f64::from(px[1])];
        assert!(is_pdok_orthophoto(&caps, &caps.layers[0]));
        let step = pdok_request_step(pitch);
        assert_eq!(step, [0.08; 2]);
        let tiles: Vec<_> = wms_tiles([west, south, east, north], px, [2045, 2046]).collect();
        let left = &tiles[7];
        let right = &tiles[9];
        assert_eq!(left.bbox[2], right.bbox[0]);
        let (lb, w, h) = aligned_request(left, step);
        let (rb, rw, rh) = aligned_request(right, step);
        assert!(w <= 2048 && h <= 2048 && rw <= 2048 && rh <= 2048);
        assert!((lb[2] - rb[0] - step[0]).abs() < 1e-9);
        for (i, bound) in lb.into_iter().chain(rb).enumerate() {
            let index = bound / step[i % 2];
            assert!((index - index.round()).abs() < 1e-8);
        }
    }

    fn wms_fixture(
        responses: Vec<(&'static str, Vec<u8>)>,
        caps_xml: &str,
        source_url: Option<&str>,
        site: &Site,
        resolution: f64,
        format: &str,
    ) -> (Result<WmsImport, String>, Vec<String>, PathBuf) {
        use std::io::{BufRead, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/wms", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&calls);
        let worker = std::thread::spawn(move || {
            for (mime, body) in responses {
                let (mut conn, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(&mut conn);
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                let request = line.clone();
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                requests.lock().unwrap().push(request);
                write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                conn.write_all(&body).unwrap();
            }
        });
        let mut caps = super::super::caps::parse_wms(source_url.unwrap_or(&url), caps_xml).unwrap();
        caps.get_map_url = url;
        let opt = Options { resolution, format: format.into(), confirmed_large: false };
        let dir = std::env::temp_dir().join(format!("ois-wms-test-{}-{:?}-{}", std::process::id(), std::thread::current().id(), stamp()));
        let result = import_wms(site, &caps, &caps.layers[0], &opt, &dir, &|_| {});
        if worker.is_finished() {
            worker.join().unwrap();
        }
        let calls = std::mem::take(&mut *calls.lock().unwrap());
        (result, calls, dir)
    }

    const TINY_WMS: &str = r#"<WMS_Capabilities version="1.3.0">
        <Service><MaxWidth>2</MaxWidth><MaxHeight>2</MaxHeight></Service>
        <Capability><Layer><Name>ortho</Name><CRS>EPSG:28992</CRS></Layer></Capability>
        </WMS_Capabilities>"#;

    const PDOK_WMS: &str = "https://service.pdok.nl/hwh/luchtfotorgb/wms/v1_0";

    fn coloured_tile() -> RgbaImage {
        let mut img = RgbaImage::from_pixel(2, 2, Rgba([255; 4]));
        img.put_pixel(0, 0, Rgba([32, 64, 96, 255]));
        img
    }

    #[test]
    fn wms_retries_white_tiles_and_names_missing_parts() {
        let white = RgbaImage::from_pixel(2, 2, Rgba([255; 4]));
        let site = Site { width: 6.0, height: 2.0, ..Site::default() };
        let (result, requests, dir) = wms_fixture(vec![
            ("image/png", png_bytes(white.clone())),
            ("image/png", png_bytes(coloured_tile())),
            ("image/png", png_bytes(white.clone())),
            ("image/png", png_bytes(white)),
            ("text/xml", b"<ServiceException>laadfout</ServiceException>".to_vec()),
            ("image/png", b"<ServiceException>laadfout</ServiceException>".to_vec()),
        ], &TINY_WMS.replace("ortho", "Actueel_orthoHR"), Some(PDOK_WMS), &site, 1.0, "image/png");
        assert_eq!(requests.len(), 6, "blank and invalid replies each need a retry: {result:?}");
        assert!(requests.iter().all(|line| line.contains("WIDTH=2") && line.contains("HEIGHT=2") && line.contains("EXCEPTIONS=XML")));
        let result = result.unwrap();
        assert_eq!(result.parts, 3);
        assert_eq!(result.missing, [2, 3]);
        assert_eq!(result.image.bbox, site.bbox());
        assert_eq!(result.image.px, [6, 2]);
        let image = image::open(&result.image.path).unwrap().into_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [32, 64, 96, 255]);
        assert_eq!(image.get_pixel(1, 0).0, [255; 4]);
        assert!(image.enumerate_pixels().filter(|(x, _, _)| *x >= 2).all(|(_, _, p)| p[3] == 0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wms_retries_truncated_jpeg() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&coloured_tile()).unwrap();
        let truncated = jpeg[..jpeg.len() - 2].to_vec();
        let site = Site { width: 2.0, height: 2.0, ..Site::default() };
        let (result, requests, dir) = wms_fixture(vec![
            ("image/jpeg", truncated),
            ("image/jpeg", jpeg),
        ], TINY_WMS, None, &site, 1.0, "image/jpeg");
        assert_eq!(requests.len(), 2, "{result:?}");
        assert_eq!(requests[0], requests[1]);
        assert!(result.unwrap().missing.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wms_validates_more_than_one_sample_for_one_output_pixel() {
        let site = Site { width: 10.0, height: 10.0, ..Site::default() };
        let (result, requests, dir) = wms_fixture(vec![("image/png", png_bytes(coloured_tile()))], &TINY_WMS.replace("ortho", "Actueel_orthoHR"), Some(PDOK_WMS), &site, 10.0, "image/png");
        assert_eq!(requests.len(), 1);
        let result = result.unwrap();
        assert!(requests[0].contains("WIDTH=2") && requests[0].contains("HEIGHT=2"));
        assert_eq!(result.image.px, [1, 1]);
        assert_eq!(result.image.bbox, site.bbox());
        assert_eq!(image::image_dimensions(result.image.path).unwrap(), (1, 1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn wms_preserves_uniform_thematic_polygons_at_both_resolutions() {
        let caps = TINY_WMS.replace("ortho", "BRO Bodemkaart");
        let site = Site { width: 2.0, height: 2.0, ..Site::default() };
        let color = Rgba([50, 211, 73, 255]);
        for (resolution, size) in [(1.0, 2), (2.0, 1)] {
            let image = RgbaImage::from_pixel(size, size, color);
            let (result, requests, dir) = wms_fixture(
                vec![("image/png", png_bytes(image))], &caps, None, &site, resolution, "image/png",
            );
            let result = result.unwrap();
            assert_eq!(requests.len(), 1);
            let output = image::open(result.image.path).unwrap().into_rgba8();
            assert_eq!(output.dimensions(), (size, size));
            assert!(output.pixels().all(|pixel| *pixel == color));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn wms_preserves_valid_uniform_sentinel_crops() {
        let caps = TINY_WMS.replace("ortho", "s2cloudless-2023");
        let site = Site { width: 10.0, height: 10.0, ..Site::default() };
        for (resolution, size, rgb) in [(5.0, 2, [27, 54, 37]), (20.0, 1, [81, 107, 82])] {
            let color = Rgba([rgb[0], rgb[1], rgb[2], 255]);
            let image = RgbaImage::from_pixel(size, size, color);
            let (result, requests, dir) = wms_fixture(
                vec![("image/png", png_bytes(image))], &caps, None, &site, resolution, "image/png",
            );
            let result = result.expect("a valid Sentinel crop can be uniform");
            assert_eq!(requests.len(), 1);
            assert!(result.missing.is_empty());
            let output = image::open(result.image.path).unwrap().into_rgba8();
            assert_eq!(output.dimensions(), (size, size));
            assert!(output.pixels().all(|pixel| *pixel == color));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn png_bytes(img: RgbaImage) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }
}

/// A small preview raster for the workbench map, with its corners in lon/lat
/// (upper-left, upper-right, lower-right, lower-left).
pub struct Preview {
    pub rgba: Vec<u8>,
    pub size: [usize; 2],
    pub corners: [[f64; 2]; 4],
}

fn corners_lonlat(b: [f64; 4], from: &str) -> Result<[[f64; 2]; 4], String> {
    let t = Transformer::new(from, "EPSG:4326")?;
    Ok([t.apply([b[0], b[3]])?, t.apply([b[2], b[3]])?, t.apply([b[2], b[1]])?, t.apply([b[0], b[1]])?])
}

fn preview_size(site: &Site, max_px: u32) -> (u32, u32) {
    let r = site.width / site.height;
    if r >= 1.0 { (max_px, ((max_px as f64 / r).round() as u32).max(1)) } else { (((max_px as f64 * r).round() as u32).max(1), max_px) }
}

/// "Test" for a WMS layer: one GetMap of the import area, as the server
/// delivers it (no reprojection; corners place it on the map).
pub fn preview_wms(site: &Site, caps: &WmsCaps, layer: &WmsLayer, format: &str, max_px: u32) -> Result<Preview, String> {
    let (identifier, data_crs) = wms_crs(&layer.crs, &site.crs);
    super::crs::ensure(&data_crs)?;
    let b = if data_crs == site.crs { site.bbox() } else { envelope(site.bbox(), &Transformer::new(&site.crs, &data_crs)?)? };
    let (w, h) = preview_size(site, max_px);
    let img = decode(&http::get_image(&get_map_url(caps, &layer.name, identifier, b, w, h, format))?)?;
    Ok(Preview { size: [img.width() as usize, img.height() as usize], rgba: img.into_raw(), corners: corners_lonlat(b, &data_crs)? })
}

/// "Test" for a tile server: the tiles covering the import area, stitched.
pub fn preview_xyz(site: &Site, server: &MapServer) -> Result<Preview, String> {
    if super::arcgis::is_tile_cache(&server.url) {
        let res = site.width.max(site.height) / 768.0;
        let (canvas, crs, b, _) = super::arcgis::fetch(site, &server.url, res, 9, &|_| {})?;
        return Ok(Preview { size: [canvas.width() as usize, canvas.height() as usize], rgba: canvas.into_raw(), corners: corners_lonlat(b, &crs)? });
    }
    let merc = envelope(site.bbox(), &Transformer::new(&site.crs, "EPSG:3857")?)?;
    let mut z = (server.max_zoom.unwrap_or(19) as i32).min(19);
    let range = |z: i32| {
        let size = 2.0 * ORIGIN / 2f64.powi(z);
        (size, ((merc[0] + ORIGIN) / size).floor() as i64, ((merc[2] + ORIGIN) / size).floor() as i64,
         ((ORIGIN - merc[3]) / size).floor() as i64, ((ORIGIN - merc[1]) / size).floor() as i64)
    };
    let mut r = range(z);
    while z > 0 && (r.2 - r.1 + 1) * (r.4 - r.3 + 1) > 9 {
        z -= 1;
        r = range(z);
    }
    below_min_zoom(server, z)?;
    let (size, x0, x1, y0, y1) = r;
    let mut canvas = RgbaImage::new(((x1 - x0 + 1) * 256) as u32, ((y1 - y0 + 1) * 256) as u32);
    for ty in y0..=y1 {
        for tx in x0..=x1 {
            let url = tile_url(&server.url, z, tx, ty);
            let tile = decode(&http::get_image(&url)?)?;
            image::imageops::overlay(&mut canvas, &tile, (tx - x0) * 256, (ty - y0) * 256);
        }
    }
    let b = [x0 as f64 * size - ORIGIN, ORIGIN - (y1 + 1) as f64 * size, (x1 + 1) as f64 * size - ORIGIN, ORIGIN - y0 as f64 * size];
    Ok(Preview { size: [canvas.width() as usize, canvas.height() as usize], rgba: canvas.into_raw(), corners: corners_lonlat(b, "EPSG:3857")? })
}
