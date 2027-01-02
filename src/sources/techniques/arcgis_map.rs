use image::RgbaImage;
use serde_json::Value as Json;

use crate::gis::raster::{self, Options, PlacedImage};
use crate::gis::site::Site;
use crate::gis::http::{self, Caller};
use crate::gis::{arcgis, crs};
use crate::gis::tilegrid::TileGrid;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, OwnerSays, Server, Session, Technique};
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

pub(crate) fn format(json: &Json) -> String {
    let offered = json["supportedImageFormatTypes"].as_str().unwrap_or_default();
    ["png32", "png", "jpg", "jpeg"].into_iter().find(|f| offered.split(',').any(|s| s.trim().eq_ignore_ascii_case(f))).unwrap_or("png32").into()
}

pub(crate) fn export_url(base: &str, crs: &str, part: [f64; 4], [w, h]: [u32; 2], shown: &str, json: &Json) -> Result<String, String> {
    let mut params = vec![
        ("bbox", format!("{},{},{},{}", part[0], part[1], part[2], part[3])),
        ("size", format!("{w},{h}")),
        ("format", format(json)), ("f", "image".into()),
    ];
    let target = crs::normalize(crs);
    let native_wkt = arcgis::service_system(json).is_some_and(|(own, number)| number.is_none() && own == target);
    if !native_wkt {
        let wkid = target.strip_prefix("EPSG:").or_else(|| target.strip_prefix("ESRI:")).and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| format!("{crs} · {}", tr("geen EPSG- of ESRI-code", "no EPSG or ESRI code")))?;
        params.extend([("bboxSR", wkid.to_string()), ("imageSR", wkid.to_string())]);
    }
    let operation = if base.to_ascii_lowercase().ends_with("/imageserver") {
        "exportImage"
    } else {
        params.extend([("dpi", "96".into()), ("transparent", "true".into())]);
        if !shown.is_empty() {
            params.push(("layers", format!("show:{shown}")));
        }
        "export"
    };
    Ok(http::with_params(&format!("{base}/{operation}"), &params))
}

pub(crate) fn limits(json: &Json) -> [u32; 2] {
    ["maxImageWidth", "maxImageHeight"].map(|k| json[k].as_u64().filter(|n| *n > 0).map_or(PART, |n| n.min(u64::from(PART)) as u32))
}

pub(crate) fn place(caller: &Caller, asked: &Asked, base: &str, json: &Json, layers: &[String]) -> Result<Pictured, Fault> {
    let &Asked { placement, site, resolution: res, out_dir, progress } = asked;
    if layers.iter().all(|l| l == WHOLE) && cached(json) {
        let opt = Options { resolution: res, format: String::new(), confirmed_large: false };
        return Ok(raster::import_tiles(caller, placement, site, arcgis::grid_of(base, json)?, &opt, u32::MAX, base, out_dir, progress)?.into());
    }
    let bbox = site.bbox();
    let px = [((bbox[2] - bbox[0]) / res).round().max(1.0) as u32, ((bbox[3] - bbox[1]) / res).round().max(1.0) as u32];
    if u64::from(px[0]) * u64::from(px[1]) > raster::MAX_TOTAL_PX as u64 {
        return Err(tr("Het beeld is te groot voor deze resolutie. Kies grovere pixels of een kleiner gebied.", "The image is too large for this resolution. Choose coarser pixels or a smaller area.").into());
    }
    let placed = [bbox[0], bbox[3] - f64::from(px[1]) * res, bbox[0] + f64::from(px[0]) * res, bbox[3]];
    let most = limits(json);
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
            let bytes = caller.get_image(&export_url(base, &site.crs, part, [w, h], &shown, json)?)?;
            let img = image::load_from_memory(&bytes).map_err(|e| format!("ArcGIS export: {e}"))?.to_rgba8();
            if img.dimensions() != (w, h) {
                return Err(format!("ArcGIS export {}×{} · {} {w}×{h}", img.width(), img.height(), tr("gevraagd was", "asked was")).into());
            }
            image::imageops::overlay(&mut canvas, &img, i64::from(x0), i64::from(y0));
        }
    }
    let path = raster::save_unless_there(&canvas, out_dir, "arcgis_export", false)?;
    let extent = ["xmin", "ymin", "xmax", "ymax"].map(|side| json["fullExtent"][side].as_f64().unwrap_or(f64::NAN));
    let reference = &json["fullExtent"]["spatialReference"];
    let code = arcgis::system_of(reference).or_else(|| arcgis::system_of(&json["spatialReference"]));
    let notes = code.filter(|code| beyond(extent, code, site)).map(|_| Note::Partial).into_iter().collect();
    Ok(Pictured { images: vec![PlacedImage::of(&canvas, path, placed)], legends: Vec::new(), notes })
}

impl Pictures for Reader {
    fn request_side(&self, server: &Server) -> Result<u32, Fault> {
        let [w, h] = limits(&service(server)?.1);
        Ok(w.min(h))
    }

    fn grids(&self, server: &Server, _: &Site) -> Result<Vec<TileGrid>, Fault> {
        let (base, json) = service(server)?;
        let whole = server.form.layers.iter().all(|l| l.name == WHOLE) && cached(&json);
        if whole { Ok(vec![arcgis::grid_of(&base, &json).map_err(Fault::Failed)?]) } else { Ok(Vec::new()) }
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let (base, json) = service(server)?;
        let layers: Vec<String> = server.form.layers.iter().map(|l| l.name.clone()).collect();
        place(server.caller(), asked, &base, &json, &layers)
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
        described(server, &json)
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }
}

pub(crate) fn described(server: &Server, json: &Json) -> Result<Offered, Fault> {
    let layer = json["layers"].as_array().into_iter().flatten().find(|l| l["id"].as_u64().map(|i| i.to_string()).as_deref() == Some(server.layer.name.as_str()));
    if server.layer.name != WHOLE && layer.is_none() {
        return Err(format!("{} · {}", server.layer.name, tr("deze laag staat niet in de dienst", "the service has no such layer")).into());
    }
    let title = layer.and_then(|l| l["name"].as_str()).or(json["mapName"].as_str()).unwrap_or_default().to_owned();
    Ok(Offered {
        name: server.layer.name.clone(),
        title,
        extent: arcgis_layer::lonlat_extent(json, "fullExtent"),
        description: json["serviceDescription"].as_str().or(json["description"].as_str()).unwrap_or_default().to_owned(),
        said: [json["copyrightText"].as_str(), json["documentInfo"]["Title"].as_str()].into_iter().flatten().collect::<Vec<_>>().join("\n"),
        ..Offered::default()
    })
}
