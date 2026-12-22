
use crate::gis::raster;
use crate::gis::servers::{MapServer, ServerKind};
use crate::gis::site::Site;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::image::{Asked, Pictured, Pictures};

pub struct Reader;

pub const TILES: &str = "tiles";

fn is_template(address: &str) -> bool {
    address.contains("{z}") && address.contains("{x}") && (address.contains("{y}") || address.contains("{-y}"))
}

fn map_server(server: &Server) -> MapServer {
    let form = server.form;
    let tiles = form.tiles.as_ref();
    MapServer {
        id: form.id.clone(),
        kind: ServerKind::Xyz,
        name: form.lasting_name().to_owned(),
        region: String::new(),
        url: form.url.clone(),
        attribution: form.attribution.clone(),
        default_layer: String::new(),
        exact_layer: false,
        max_zoom: tiles.and_then(|t| t.max_zoom).map(u32::from),
        min_zoom: tiles.and_then(|t| t.min_zoom).map(u32::from),
        builtin: false,
    }
}

impl Pictures for Reader {
    fn finest(&self, server: &Server, site: &Site) -> Result<Option<f64>, Fault> {
        Ok(raster::stated_pitch(server.caller(), site, &map_server(server))?)
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let map = map_server(server);
        let resolution = match asked.resolution {
            Some(r) => r,
            None => raster::xyz_map_resolution(server.caller(), asked.site, &map)?,
        };
        let opt = raster::Options { resolution, format: String::new(), confirmed_large: false };
        Ok(raster::import_xyz(server.caller(), asked.placement, asked.site, &map, &opt, asked.out_dir, asked.progress)?.into())
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("xyz · {}", tr("levert beelden, geen objecten; zet delivery op image", "delivers images, not objects; set delivery to image")).into())
    }

    fn recognise(&self, address: &str, _: Option<&Answer>) -> Option<(String, Option<String>)> {
        is_template(address).then(|| (address.to_owned(), Some(TILES.to_owned())))
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        Ok(vec![Offered { name: TILES.into(), title: server.form.name.get("en").cloned().unwrap_or_default(), crs: vec!["EPSG:3857".into()], ..Offered::default() }])
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        if !is_template(&server.form.url) {
            return Err(format!("url · {}", tr("een tegeladres met {z}, {x} en {y}", "a tile address with {z}, {x} and {y}")).into());
        }
        Ok(Offered { name: TILES.into(), title: server.form.name.get("en").cloned().unwrap_or_default(), crs: vec!["EPSG:3857".into()], storage: Some("EPSG:3857".into()), ..Offered::default() })
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }
}
