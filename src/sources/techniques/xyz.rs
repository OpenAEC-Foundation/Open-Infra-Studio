
use crate::gis::raster;
use crate::gis::servers::{MapServer, ServerKind};
use crate::gis::site::Site;
use crate::gis::tilegrid::TileGrid;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::image::{Asked, Pictured, Pictures};

pub struct Reader;

pub const TILES: &str = "tiles";

pub(super) fn is_template(address: &str) -> bool {
    address.contains("{z}") && address.contains("{x}") && (address.contains("{y}") || address.contains("{-y}"))
}

pub(in crate::sources) fn is_vector_template(address: &str) -> bool {
    is_template(address) && matches!(super::file::suffix(&super::file::file_name(address)).as_deref(), Some("pbf" | "mvt"))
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
        attribution: form.credit(),
        default_layer: String::new(),
        exact_layer: false,
        max_zoom: tiles.and_then(|t| t.max_zoom).map(u32::from),
        min_zoom: tiles.and_then(|t| t.min_zoom).map(u32::from),
        builtin: false,
    }
}

pub(crate) fn grid(server: &Server, max_zoom: Option<u8>) -> Result<TileGrid, Fault> {
    let mut source = map_server(server);
    if let Some(zoom) = max_zoom {
        source.max_zoom = Some(u32::from(zoom));
    }
    let mut grid = raster::xyz_grid(server.caller(), &source)?;
    if let Some(size) = server.form.tiles.as_ref().and_then(|t| t.size).filter(|s| *s > 0) {
        for level in &mut grid.levels {
            level.resolution *= f64::from(level.tile[0]) / f64::from(size);
            level.tile = [size, size];
        }
    }
    Ok(grid)
}

impl Pictures for Reader {
    fn grids(&self, server: &Server, _: &Site) -> Result<Vec<TileGrid>, Fault> {
        Ok(vec![grid(server, None)?])
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let opt = raster::Options { resolution: asked.resolution, format: String::new(), confirmed_large: false };
        if server.form.tiles.as_ref().and_then(|t| t.size).is_some_and(|s| s != 256) {
            return Ok(raster::import_tiles(server.caller(), asked.placement, asked.site, grid(server, None)?, &opt, u32::MAX, &server.form.id, asked.out_dir, asked.progress)?.into());
        }
        Ok(raster::import_xyz(server.caller(), asked.placement, asked.site, &map_server(server), &opt, u32::MAX, asked.out_dir, asked.progress)?.into())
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
