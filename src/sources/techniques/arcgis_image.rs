use serde_json::Value as Json;

use super::{arcgis_map, geotiff};
use crate::sources::image::{Asked, Pictured, Pictures};
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, OwnerSays, Server, Session, Technique};
use crate::sources::heights::{self, Coarser, Coverage, Grids, Raw};

pub struct Reader;

const EMPTY: f64 = -9999.0;

fn service_of(address: &str) -> Option<String> {
    let plain = address.split('?').next().unwrap_or(address).trim_end_matches('/');
    let lower = plain.to_ascii_lowercase();
    let end = lower.find("/imageserver").map(|i| i + "/imageserver".len())?;
    Some(plain[..end].to_owned())
}

fn wkid(sr: &Json) -> Option<u32> {
    let w = sr["latestWkid"].as_u64().or_else(|| sr["wkid"].as_u64())?;
    match w {
        102100 | 102113 => Some(3857),
        other => u32::try_from(other).ok(),
    }
}

fn answer(server: &Server, url: &str) -> Result<Json, Fault> {
    let json = server.json(url)?;
    match json.get("error") {
        Some(error) if matches!(error["code"].as_i64(), Some(401 | 403 | 498 | 499)) => Err(Fault::Locked(format!("ArcGIS {} · {}", error["code"], error["message"].as_str().unwrap_or_default()))),
        Some(error) => Err(Fault::Failed(format!("ArcGIS {} · {}", error["code"], error["message"].as_str().unwrap_or_default()))),
        None => Ok(json),
    }
}

struct Image {
    url: String,
    wkid: u32,
    cell: Option<f64>,
    most: usize,
    extent: Option<[f64; 4]>,
    nodata: Vec<f64>,
    band: u32,
    said: String,
}

impl Coverage for Image {
    fn crs(&self) -> String {
        format!("EPSG:{}", self.wkid)
    }

    fn cell(&self) -> Option<f64> {
        self.cell
    }

    fn coarser(&self) -> Coarser {
        Coarser::Picked
    }

    fn most(&self) -> usize {
        self.most
    }

    fn said(&self) -> String {
        self.said.clone()
    }

    fn extent(&self) -> Option<[f64; 4]> {
        self.extent
    }

    fn on_own_cells(&self, b: [f64; 4], cell: f64) -> ([f64; 4], f64) {
        let own = self.cell.filter(|n| cell <= n * 1.01).zip(self.extent);
        own.map_or((b, cell), |(n, e)| {
            let edge = |v: f64, from: f64, up: bool| from + if up { ((v - from) / n - 1e-6).ceil() } else { ((v - from) / n + 1e-6).floor() } * n;
            ([edge(b[0], e[0], false), edge(b[1], e[3], false), edge(b[2], e[0], true), edge(b[3], e[3], true)], n)
        })
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let (b, cell) = self.on_own_cells(b, cell);
        let (w, h) = (((b[2] - b[0]) / cell).round().max(1.0) as usize, ((b[3] - b[1]) / cell).round().max(1.0) as usize);
        let mut params = vec![
            ("bbox", format!("{},{},{},{}", b[0], b[1], b[2], b[3])),
            ("bboxSR", self.wkid.to_string()),
            ("imageSR", self.wkid.to_string()),
            ("size", format!("{w},{h}")),
            ("format", "tiff".into()),
            ("pixelType", "F32".into()),
            ("interpolation", "RSP_BilinearInterpolation".into()),
            ("noData", EMPTY.to_string()),
            ("noDataInterpretation", "esriNoDataMatchAny".into()),
            ("f", "image".into()),
        ];
        if self.band > 1 {
            params.push(("bandIds", (self.band - 1).to_string()));
        }
        let fetched = server.get(&http::with_params(&format!("{}/exportImage", self.url), &params))?;
        if !geotiff::is_tiff(&fetched.body) {
            let body = http::decode_text(fetched.body);
            let said = serde_json::from_str::<Json>(&body).ok().and_then(|j| j["error"]["message"].as_str().map(str::to_owned));
            return Err(Fault::Failed(said.unwrap_or_else(|| format!("ImageServer · {}", tr("gaf geen GeoTIFF terug", "returned no GeoTIFF")))));
        }
        let (raw, _) = geotiff::decode(&fetched.body, 1, &self.nodata).map_err(Fault::Failed)?;
        Ok(vec![raw])
    }
}

fn describe(server: &Server) -> Result<(Image, Json), Fault> {
    let url = service_of(&server.form.url).ok_or_else(|| Fault::Failed(format!("url · {}", tr("een adres dat eindigt op /ImageServer", "an address ending in /ImageServer"))))?;
    let json = super::arcgis::described(server, &url, answer)?;
    let wkid = wkid(&json["spatialReference"]).or_else(|| wkid(&json["extent"]["spatialReference"])).ok_or_else(|| Fault::Failed(tr("de dienst noemt geen stelsel", "the service names no CRS").into()))?;
    let e = &json["extent"];
    let extent = (|| Some([e["xmin"].as_f64()?, e["ymin"].as_f64()?, e["xmax"].as_f64()?, e["ymax"].as_f64()?]))();
    let side = |k: &str| json[k].as_u64().unwrap_or(4000) as usize;
    let image = Image {
        url,
        wkid,
        cell: json["pixelSizeX"].as_f64().filter(|c| *c > 0.0),
        most: side("maxImageWidth").min(side("maxImageHeight")).pow(2),
        extent,
        nodata: heights::nodata(server.form).into_iter().chain([EMPTY]).chain(json["noDataValue"].as_f64()).chain(json["noDataValues"].as_array().into_iter().flatten().filter_map(Json::as_f64)).collect(),
        band: heights::band(server.form, server.layer),
        said: crate::sources::fetch::said(&json),
    };
    Ok((image, json))
}

impl Pictures for Reader {
    fn grids(&self, server: &Server, _: &crate::gis::site::Site) -> Result<Vec<crate::gis::tilegrid::TileGrid>, Fault> {
        let (image, json) = describe(server)?;
        if arcgis_map::cached(&json) { Ok(vec![crate::gis::arcgis::grid_of(&image.url, &json)?]) } else { Ok(Vec::new()) }
    }

    fn request_side(&self, server: &Server) -> Result<u32, Fault> {
        let [w, h] = arcgis_map::limits(&describe(server)?.1);
        Ok(w.min(h))
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let (image, json) = describe(server)?;
        arcgis_map::place(server.caller(), asked, &image.url, &json, &[])
    }
}

pub(crate) fn described(server: &Server) -> Result<(Offered, Json), Fault> {
    let (image, json) = describe(server)?;
    let offered = Offered { name: server.layer.name.clone(), title: json["name"].as_str().unwrap_or_default().to_owned(), crs: vec![image.crs()], storage: Some(image.crs()), cell: image.cell, extent: image.extent.and_then(|bbox| Area { crs: image.crs(), bbox }.lonlat()), said: image.said, ..Offered::default() };
    Ok((offered, json))
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        Ok(Box::new(describe(server)?.0))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("arcgis_image · {}", tr("levert hoogtes of beelden, geen objecten; zet delivery op heights of image", "delivers heights or images, not objects; set delivery to heights or image")).into())
    }

    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        service_of(address).map(|s| (s, Some("image".to_owned())))
    }

    fn owner_says(&self, form: &crate::sources::form::Form, caller: &http::Caller) -> OwnerSays {
        super::arcgis::owner_says(form, caller)
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let (image, json) = describe(server)?;
        Ok(vec![Offered {
            name: "image".into(),
            title: json["name"].as_str().unwrap_or_default().to_owned(),
            description: json["description"].as_str().unwrap_or_default().to_owned(),
            crs: vec![image.crs()],
            storage: Some(image.crs()),
            said: image.said,
            ..Offered::default()
        }])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        Ok(described(server)?.0)
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}
