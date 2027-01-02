use super::*;
use crate::gis::crs::{Placement, Transformer};
use crate::sources::{fetch::Area, heights, image as imagery};
use ::image::RgbaImage;
use base64::{engine::general_purpose::STANDARD, Engine};

pub(super) struct Picture {
    pub svg: String,
    pub caption: String,
    pub best: Option<f64>,
}

pub(super) fn read(form: &Form, site: &Site, cancelled: &dyn Fn() -> bool) -> Result<Picture, String> {
    let bbox = site.bbox();
    let pitch = ((bbox[2] - bbox[0]) / 272.).max((bbox[3] - bbox[1]) / 196.);
    let w = ((bbox[2] - bbox[0]) / pitch).round().clamp(1., 272.) as u32;
    let h = ((bbox[3] - bbox[1]) / pitch).round().clamp(1., 196.) as u32;
    let key = store::key_for(form).released();
    let server = imagery::server(form, key.as_deref(), cancelled)?;
    let mut best = None;
    let (bitmap, description) = if form.delivery == Delivery::Image {
        best = Some(imagery::planned(&server, site, None)?.used);
        let folder = tempfile::tempdir().map_err(|e| e.to_string())?;
        let placement = form.images_placed(&Placement::start(), &site.crs)?;
        let asked = imagery::Asked { placement: &placement, site, resolution: pitch, out_dir: folder.path(), progress: &|_| {} };
        let sample = imagery::fetch(&server, &asked)?;
        (
            imagery::ours_on(&sample.images, bbox, w, h)?,
            if form.subject == Some(crate::sources::form::Subject::Aerial) { tr("Luchtfoto", "Aerial photo") } else { tr("Kaart", "Map") }
                .to_owned(),
        )
    } else {
        let mut coverage = server.coverage().map_err(String::from)?;
        let crs = coverage.crs();
        let bounds = Area { crs: site.crs.clone(), bbox }.within(&crs)?;
        let step = ((bounds[2] - bounds[0]) / w as f64).max((bounds[3] - bounds[1]) / h as f64);
        let pieces = server.heights(coverage.as_mut(), bounds, step).map_err(String::from)?;
        let convert = Transformer::new(&site.crs, &crs)?;
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut values = Vec::new();
        for y in 0..h {
            if cancelled() {
                return Err(String::new());
            }
            for x in 0..w {
                let [e, n] = convert.probe([bbox[0] + (x as f64 + 0.5) * pitch, bbox[3] - (y as f64 + 0.5) * pitch])?;
                let value = heights::height_in(&pieces, e, n, false).filter(|v| v.is_finite());
                if let Some(z) = value {
                    low = low.min(z);
                    high = high.max(z)
                }
                values.push(value);
            }
        }
        if low > high {
            return Err(imagery::nothing_says().into());
        }
        let bitmap = RgbaImage::from_fn(w, h, |x, y| {
            let Some(z) = values[(y * w + x) as usize] else { return ::image::Rgba([0; 4]) };
            let t = (z - low) / (high - low).max(0.0001);
            ::image::Rgba([(24. + 214. * t) as u8, (86. + 132. * t) as u8, (128. - 42. * t) as u8, 255])
        });
        (bitmap, format!("{} · {low:.2} – {high:.2}", tr("Hoogtes in de bron", "Source elevations")))
    };
    let description = if form.delivery == Delivery::Image {
        if bitmap.pixels().all(|p| p[3] == 0) {
            return Err(imagery::nothing_says().into());
        }
        let first = bitmap.get_pixel(0, 0);
        if bitmap.pixels().all(|p| p == first) {
            format!("{description} · {}", tr("Eén effen kleur. Controleer de laag en het gebied.", "Only one colour. Check the layer and area."))
        } else {
            description
        }
    } else {
        description
    };
    let mut buffer = std::io::Cursor::new(Vec::new());
    bitmap.write_to(&mut buffer, ::image::ImageFormat::Png).map_err(|e| e.to_string())?;
    let data = STANDARD.encode(buffer.into_inner());
    Ok(Picture {
        svg: format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 {w} {h}"><rect width="{w}" height="{h}" fill="#f3f5f7"/><image width="{w}" height="{h}" xlink:href="data:image/png;base64,{data}"/></svg>"##
        ),
        caption: description,
        best,
    })
}

pub(super) fn metres(value: &str) -> Option<f64> {
    let v = value.trim().to_lowercase();
    let (text, divisor) = [("mm", 1000.), ("cm", 100.), ("m", 1.)].into_iter().find_map(|(unit, parts)| Some((v.strip_suffix(unit)?, parts))).unwrap_or((&v, 1.));
    text.trim().replace(',', ".").parse::<f64>().ok().map(|n| n / divisor).filter(|n| n.is_finite() && *n > 0.)
}

pub(super) fn pitch(metres: f64) -> String {
    let (v, unit) = if metres < 1. { (metres * 100., "cm") } else { (metres, "m") };
    let text = format!("{v:.5}");
    format!("{} {unit}", text.trim_end_matches('0').trim_end_matches('.'))
}

pub(super) fn size(site: &Site, resolution: &str, best: f64) -> String {
    let Some(value) = metres(resolution) else {
        return tr("Geef een afstand, bijvoorbeeld 25 cm of 1 m.", "Enter a distance, such as 25 cm or 1 m.").into();
    };
    let [w, h] = site.size_in_metres();
    let [x, y] = [w, h].map(|v| (v / value.max(best)).ceil().max(1.));
    format!("{} {:.0} × {:.0} {} · {:.0} × {:.0} m", tr("Ongeveer", "About"), x, y, tr("pixels", "pixels"), w, h)
}
