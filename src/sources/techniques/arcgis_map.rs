use image::RgbaImage;
use serde_json::Value as Json;

use crate::gis::crs::Placement;
use crate::gis::raster::{self, Options, PlacedImage};
use crate::gis::site::Site;
use crate::gis::http::{self, Caller};
use crate::gis::arcgis;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, OwnerSays, Server, Session, Technique};
use crate::sources::form::Form;
use crate::sources::image::{beyond, Asked, Note, Pictured, Pictures};
use super::arcgis_layer;

pub struct Reader;

pub const WHOLE: &str = "map";

const PART: u32 = 2048;

fn service_of(address: &str) -> Option<String> {
    let plain = address.split('?').next().unwrap_or(address).trim_end_matches('/');
    let lower = plain.to_ascii_lowercase();
    let end = lower.find("/mapserver").map(|i| i + "/mapserver".len())?;
    Some(plain[..end].to_owned())
}

fn answer(server: &Server, url: &str) -> Result<Json, Fault> {
    let json = server.json(url)?;
    match json.get("error") {
        Some(error) if matches!(error["code"].as_i64(), Some(401 | 403 | 498 | 499)) => Err(Fault::Locked(format!("ArcGIS {} · {}", error["code"], error["message"].as_str().unwrap_or_default()))),
        Some(error) => Err(Fault::Failed(format!("ArcGIS {} · {}", error["code"], error["message"].as_str().unwrap_or_default()))),
        None => Ok(json),
    }
}

pub(crate) fn service(server: &Server) -> Result<(String, Json), Fault> {
    let base = service_of(&server.form.url).ok_or_else(|| Fault::Failed(format!("url · {}", tr("een ArcGIS MapServer-adres", "an ArcGIS MapServer address"))))?;
    let json = super::arcgis::described(server, &base, answer)?;
    Ok((base, json))
}

pub(crate) fn cached(json: &Json) -> bool {
    json["singleFusedMapCache"].as_bool().unwrap_or(false) && json["tileInfo"].is_object()
}

fn epsg(code: &str) -> Result<String, String> {
    let digits: String = code.rsplit(':').next().unwrap_or(code).chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() { Err(format!("{code} · {}", tr("geen EPSG-code", "no EPSG code"))) } else { Ok(digits) }
}

pub(crate) fn place(caller: &Caller, placement: &Placement, site: &Site, base: &str, json: &Json, layers: &[String], opt: &Options, out_dir: &std::path::Path, progress: &dyn Fn(String)) -> Result<Pictured, Fault> {
    if layers.iter().all(|l| l == WHOLE) && cached(json) {
        return Ok(raster::import_tiles(caller, placement, site, arcgis::grid_of(base, json)?, opt, base, out_dir, progress)?.into());
    }
    let wkid = epsg(&site.crs)?;
    let res = opt.resolution;
    let bbox = site.bbox();
    let px = [((bbox[2] - bbox[0]) / res).round().max(1.0) as u32, ((bbox[3] - bbox[1]) / res).round().max(1.0) as u32];
    if u64::from(px[0]) * u64::from(px[1]) > raster::MAX_TOTAL_PX as u64 {
        return Err(tr("Het beeld is te groot voor deze resolutie. Kies grovere pixels of een kleiner gebied.", "The image is too large for this resolution. Choose coarser pixels or a smaller area.").into());
    }
    let placed = [bbox[0], bbox[3] - f64::from(px[1]) * res, bbox[0] + f64::from(px[0]) * res, bbox[3]];
    let most = [json["maxImageWidth"].as_u64(), json["maxImageHeight"].as_u64()].map(|n| n.map_or(PART, |n| (n as u32).min(PART)));
    let shown = layers.iter().filter(|l| *l != WHOLE).cloned().collect::<Vec<_>>().join(",");
    let mut canvas = RgbaImage::new(px[0], px[1]);
    let columns = px[0].div_ceil(most[0]);
    let rows = px[1].div_ceil(most[1]);
    for row in 0..rows {
        for column in 0..columns {
            let (x0, y0) = (column * most[0], row * most[1]);
            let (w, h) = (most[0].min(px[0] - x0), most[1].min(px[1] - y0));
            let part = [placed[0] + f64::from(x0) * res, placed[3] - f64::from(y0 + h) * res, placed[0] + f64::from(x0 + w) * res, placed[3] - f64::from(y0) * res];
            progress(format!("{} {}/{}…", tr("Kaartdeel ophalen", "Fetching map part"), row * columns + column + 1, rows * columns));
            let mut params = vec![
                ("bbox", format!("{},{},{},{}", part[0], part[1], part[2], part[3])),
                ("bboxSR", wkid.clone()),
                ("imageSR", wkid.clone()),
                ("size", format!("{w},{h}")),
                ("dpi", "96".into()),
                ("format", "png32".into()),
                ("transparent", "true".into()),
                ("f", "image".into()),
            ];
            if !shown.is_empty() {
                params.push(("layers", format!("show:{shown}")));
            }
            let bytes = caller.get_image(&http::with_params(&format!("{base}/export"), &params))?;
            let img = image::load_from_memory(&bytes).map_err(|e| format!("ArcGIS export: {e}"))?.to_rgba8();
            if img.dimensions() != (w, h) {
                return Err(format!("ArcGIS export {}×{} · {} {w}×{h}", img.width(), img.height(), tr("gevraagd was", "asked was")).into());
            }
            image::imageops::overlay(&mut canvas, &img, i64::from(x0), i64::from(y0));
        }
    }
    std::fs::create_dir_all(out_dir).map_err(|e| format!("{}: {e}", out_dir.display()))?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let path = raster::save(&canvas, &out_dir.join(format!("arcgis_export_{stamp:x}.png")), false)?;
    let extent = ["xmin", "ymin", "xmax", "ymax"].map(|side| json["fullExtent"][side].as_f64().unwrap_or(f64::NAN));
    let reference = &json["fullExtent"]["spatialReference"];
    let wkid = reference["latestWkid"].as_u64().or_else(|| reference["wkid"].as_u64());
    let notes = wkid.filter(|w| beyond(extent, &arcgis::wkid_crs(*w), site)).map(|_| Note::Partial).into_iter().collect();
    Ok(Pictured { images: vec![PlacedImage::of(&canvas, path, placed)], legends: Vec::new(), notes })
}

const DRAWN_MAP_METRES_PER_PIXEL: f64 = 0.25;

fn stated_pitch(form: &Form, base: &str, json: &Json, site: &Site) -> Result<Option<f64>, Fault> {
    if !(form.layers.iter().all(|l| l.name == WHOLE) && cached(json)) {
        return Ok(None);
    }
    let grid = arcgis::grid_of(base, json).map_err(Fault::Failed)?;
    raster::drawing_pitch(site, &grid.crs, grid.finest()).map(Some).map_err(Fault::Failed)
}

impl Pictures for Reader {
    fn finest(&self, server: &Server, site: &Site) -> Result<Option<f64>, Fault> {
        let (base, json) = service(server)?;
        stated_pitch(server.form, &base, &json, site)
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let (base, json) = service(server)?;
        let layers: Vec<String> = server.form.layers.iter().map(|l| l.name.clone()).collect();
        let finest = stated_pitch(server.form, &base, &json, asked.site)?.unwrap_or_else(|| asked.site.metres_to_crs(DRAWN_MAP_METRES_PER_PIXEL));
        let resolution = asked.resolution.unwrap_or_else(|| raster::map_resolution([asked.site.width, asked.site.height], finest));
        let opt = Options { resolution, format: String::new(), confirmed_large: false };
        place(server.caller(), asked.placement, asked.site, &base, &json, &layers, &opt, asked.out_dir, asked.progress)
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("arcgis_map · {}", tr("levert beelden, geen objecten; zet delivery op image", "delivers images, not objects; set delivery to image")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let base = service_of(address)?;
        answer.is_some_and(|a| cached(a.json)).then(|| (base, Some(WHOLE.to_owned())))
    }

    fn owner_says(&self, form: &crate::sources::form::Form, caller: &http::Caller) -> OwnerSays {
        super::arcgis::owner_says(form, caller)
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let (_, json) = service(server)?;
        let whole = Offered { name: WHOLE.into(), title: json["mapName"].as_str().unwrap_or_default().to_owned(), description: json["serviceDescription"].as_str().unwrap_or_default().to_owned(), ..Offered::default() };
        let layers = json["layers"].as_array().into_iter().flatten()
            .filter_map(|l| Some(Offered { name: l["id"].as_u64()?.to_string(), title: l["name"].as_str().unwrap_or_default().to_owned(), ..Offered::default() }));
        Ok(std::iter::once(whole).chain(layers).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let (_, json) = service(server)?;
        let layer = json["layers"].as_array().into_iter().flatten().find(|l| l["id"].as_u64().map(|i| i.to_string()).as_deref() == Some(server.layer.name.as_str()));
        if server.layer.name != WHOLE && layer.is_none() {
            return Err(format!("{} · {}", server.layer.name, tr("deze laag staat niet in de dienst", "the service has no such layer")).into());
        }
        let title = layer.and_then(|l| l["name"].as_str()).or(json["mapName"].as_str()).unwrap_or_default().to_owned();
        Ok(Offered {
            name: server.layer.name.clone(),
            title,
            extent: arcgis_layer::lonlat_extent(&json, "fullExtent"),
            description: json["serviceDescription"].as_str().or(json["description"].as_str()).unwrap_or_default().to_owned(),
            said: [json["copyrightText"].as_str(), json["documentInfo"]["Title"].as_str()].into_iter().flatten().collect::<Vec<_>>().join("\n"),
            ..Offered::default()
        })
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }
}
