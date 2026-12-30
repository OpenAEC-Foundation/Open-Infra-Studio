
use super::geotiff;
use crate::gis::caps::{self, WmsCaps, WmsLayer};
use crate::gis::site::Site;
use crate::gis::{http, raster};
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::form::{AxisOrder, Subject};
use crate::sources::heights::{self, Coarser, Coverage, Grids, Lattice, Raw};
use crate::sources::image::{beyond, Asked, Note, Pictured, Pictures};
use crate::xmldoc;

pub struct Reader;

const VERSION_THAT_READS_EAST_FIRST_IN_EVERY_CRS: &str = "1.1.1";

fn is_wms(address: &str) -> bool {
    let upper = address.to_ascii_uppercase();
    let path = upper.split('?').next().unwrap_or_default().trim_end_matches('/');
    upper.contains("SERVICE=WMS") || path.ends_with("/WMS") || path.ends_with("/WMS-R") || path.ends_with("/WMS-V")
}

struct Entry {
    title: String,
    description: String,
    said: String,
}

fn entry(xml: &str, name: &str) -> Option<Entry> {
    let doc = xmldoc::parse(xml, true).ok()?;
    let child = |n: roxmltree::Node, tag: &str| n.children().find(|c| c.tag_name().name() == tag).and_then(|c| c.text()).map(|t| t.trim().to_owned()).unwrap_or_default();
    let layer = doc.descendants().find(|n| n.tag_name().name() == "Layer" && child(*n, "Name") == name)?;
    let mut said: Vec<String> = layer.descendants()
        .filter(|n| n.is_element() && n.ancestors().find(|a| a.tag_name().name() == "Layer") == Some(layer))
        .filter_map(|n| n.text().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned))
        .collect();
    said.extend(layer.ancestors().filter(|a| a.tag_name().name() == "Layer" && *a != layer).flat_map(|a| [child(a, "Title"), child(a, "Abstract")]).filter(|t| !t.is_empty()));
    Some(Entry { title: child(layer, "Title"), description: child(layer, "Abstract"), said: said.join("\n") })
}

struct Service {
    caps: WmsCaps,
    entry: Entry,
}

fn in_stated_axis_order(server: &Server, mut caps: WmsCaps) -> WmsCaps {
    if server.form.axis_order == AxisOrder::EastNorth {
        caps.version = VERSION_THAT_READS_EAST_FIRST_IN_EVERY_CRS.into();
    }
    if let Some(style) = server.form.tiles.as_ref().and_then(|t| t.style.as_ref()) {
        caps.styles.clone_from(style);
    }
    caps
}

pub(crate) fn capabilities(server: &Server) -> Result<(String, WmsCaps), Fault> {
    let url = http::clean_service_url(&server.form.url);
    let fetched = server.get(&http::with_params(&url, &[("SERVICE", "WMS".into()), ("REQUEST", "GetCapabilities".into())]))?;
    let xml = http::decode_text(fetched.body);
    if let Some(e) = http::service_error(&xml) {
        return Err(Fault::Failed(format!("WMS · {e}")));
    }
    let caps = in_stated_axis_order(server, caps::parse_wms(&url, &xml).map_err(|e| Fault::Failed(format!("WMS GetCapabilities · {e}")))?);
    Ok((xml, caps))
}

fn service(server: &Server) -> Result<Service, Fault> {
    let (xml, caps) = capabilities(server)?;
    let name = &server.layer.name;
    let entry = entry(&xml, name).ok_or_else(|| Fault::Failed(format!("{name} · {}", tr("deze laag staat niet in de dienst", "the service has no such layer"))))?;
    Ok(Service { caps, entry })
}

struct Grid {
    caps: WmsCaps,
    layer: String,
    crs: String,
    request_crs: String,
    format: String,
    cell: Option<f64>,
    band: u32,
    nodata: Vec<f64>,
    said: String,
}

impl Coverage for Grid {
    fn crs(&self) -> String {
        self.crs.clone()
    }

    fn cell(&self) -> Option<f64> {
        self.cell
    }

    fn coarser(&self) -> Coarser {
        Coarser::Picked
    }

    fn most(&self) -> usize {
        let side = |n: Option<u32>| n.map_or(heights::SIDE, |n| n as usize);
        side(self.caps.max_width).min(side(self.caps.max_height)).pow(2)
    }

    fn said(&self) -> String {
        self.said.clone()
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let (w, h) = (((b[2] - b[0]) / cell).round().max(1.0) as usize, ((b[3] - b[1]) / cell).round().max(1.0) as usize);
        let asked = lattice(b, w, h);
        let url = raster::get_map_url(&self.caps, &self.layer, &self.request_crs, b, w as u32, h as u32, &self.format);
        let fetched = server.get(&url)?;
        if !geotiff::is_tiff(&fetched.body) {
            let body = http::decode_text(fetched.body);
            return Err(Fault::Failed(http::service_error(&body).unwrap_or_else(|| format!("WMS {} · {}", self.layer, tr("gaf geen GeoTIFF terug", "returned no GeoTIFF")))));
        }
        Ok(vec![geotiff::decode_on(&fetched.body, self.band, &self.nodata, asked).map_err(Fault::Failed)?])
    }
}

pub(crate) fn lattice(b: [f64; 4], w: usize, h: usize) -> Lattice {
    Lattice { x0: b[0], y1: b[3], dx: (b[2] - b[0]) / w as f64, dy: (b[3] - b[1]) / h as f64, w, h }
}

pub(crate) fn numeric(caps: &WmsCaps, asked: Option<&str>) -> Option<String> {
    if let Some(format) = asked {
        return Some(format.to_owned());
    }
    let offered = |part: &str| caps.formats.iter().find(|f| f.to_ascii_lowercase().contains(part)).cloned();
    offered("geotiff").or_else(|| offered("tiff"))
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        let Service { caps, entry } = service(server)?;
        let crs = server.form.crs.clone().ok_or_else(|| Fault::Failed(format!("crs · {}", tr("een WMS zegt niet in welk stelsel de hoogtes liggen; noem het in het formulier", "a WMS does not say which CRS holds the heights; name it in the form"))))?;
        let format = numeric(&caps, server.form.tiles.as_ref().and_then(|t| t.format.as_deref()))
            .ok_or_else(|| Fault::Failed(format!("WMS · {}", tr("de dienst levert geen GeoTIFF, dus geen hoogtegetallen", "the service offers no GeoTIFF, so no height numbers"))))?;
        let layer = caps.resolve_layer(Some(&server.layer.name), "")?;
        let requested = server.form.request_crs.as_deref().unwrap_or(&crs);
        let (identifier, transform) = raster::wms_crs(&layer.crs, requested);
        if transform != raster::wms_transform(&crs) {
            return Err(format!("{} · {requested}", layer.name).into());
        }
        Ok(Box::new(Grid {
            layer: server.layer.name.clone(),
            request_crs: identifier.to_owned(),
            cell: heights::stated_cell(server.form, &crs),
            crs,
            format,
            band: heights::band(server.form, server.layer),
            nodata: heights::nodata(server.form),
            said: [entry.title, entry.description, entry.said].join("\n"),
            caps,
        }))
    }
}

fn legend(xml: &str, name: &str, style: &str, caps: &WmsCaps) -> Option<String> {
    let doc = xmldoc::parse(xml, true).ok()?;
    let layer = doc.descendants().find(|n| n.tag_name().name() == "Layer" && n.children().any(|c| c.tag_name().name() == "Name" && c.text().map(str::trim) == Some(name)))?;
    let selected = layer.ancestors().filter(|n| n.tag_name().name() == "Layer")
        .flat_map(|n| n.children().filter(|c| c.tag_name().name() == "Style"))
        .find(|s| style.is_empty() || s.children().any(|c| c.tag_name().name() == "Name" && c.text().map(str::trim) == Some(style)));
    let given = selected.into_iter().flat_map(|s| s.descendants().filter(|n| n.tag_name().name() == "LegendURL"))
        .flat_map(|l| l.descendants().filter(|n| n.tag_name().name() == "OnlineResource"))
        .find_map(|o| o.attributes().find(|a| a.name() == "href").map(|a| a.value().to_owned()));
    given.or_else(|| xml.contains("GetLegendGraphic").then(|| http::with_params(&caps.get_map_url, &[
        ("SERVICE", "WMS".into()), ("VERSION", caps.version.clone()), ("REQUEST", "GetLegendGraphic".into()),
        ("LAYER", name.into()), ("STYLE", style.into()), ("FORMAT", "image/png".into()), ("SLD_VERSION", "1.1.0".into()),
    ])))
}

fn drawn(server: &Server) -> Result<(String, WmsCaps, WmsLayer), Fault> {
    let (xml, caps) = capabilities(server)?;
    let names: Vec<&str> = server.form.layers.iter().map(|l| l.name.as_str()).collect();
    let mut layer = caps.resolve_layer(Some(&names.join(",")), "").map_err(Fault::Failed)?;
    if let Some(request) = &server.form.request_crs {
        layer.crs.retain(|c| raster::wms_transform(c) == raster::wms_transform(request));
        if layer.crs.is_empty() {
            return Err(format!("{} · {request}", layer.name).into());
        }
    }
    Ok((xml, caps, layer))
}

impl Pictures for Reader {
    fn request_side(&self, server: &Server) -> Result<u32, Fault> {
        let (_, caps, layer) = drawn(server)?;
        Ok(raster::drawn_side(&caps, &layer))
    }

    fn requests(&self, server: &Server, parts: &[Site], resolution: f64) -> Result<Vec<[u32; 2]>, Fault> {
        let (_, caps, layer) = drawn(server)?;
        let each: Vec<Vec<[u32; 2]>> = parts.iter().map(|part| raster::wms_requests(part, &caps, &layer, resolution)).collect::<Result<_, _>>().map_err(Fault::Failed)?;
        Ok(each.concat())
    }

    fn suited(&self, server: &Server, site: &Site) -> Result<f64, Fault> {
        let (_, caps, layer) = drawn(server)?;
        raster::wms_map_resolution(site, &caps, &layer).map(|r| r * site.crs_unit_in_metres()).map_err(Fault::Failed)
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let (xml, caps, layer) = drawn(server)?;
        let names: Vec<&str> = server.form.layers.iter().map(|l| l.name.as_str()).collect();
        let format = server.form.tiles.as_ref().and_then(|t| t.format.clone()).unwrap_or_else(|| raster::default_format(&caps, &layer.name));
        let opt = raster::Options { resolution: asked.resolution, format, confirmed_large: true };
        let import = if server.form.subject == Some(Subject::Aerial) { raster::import_wms_photo } else { raster::import_wms };
        let result = match import(server.caller(), asked.placement, asked.site, &caps, &layer, &opt, asked.out_dir, asked.progress) {
            Err(e) if e.nothing_there => return Ok(Pictured { notes: vec![Note::Gaps { share: 1.0 }], ..Pictured::default() }),
            answered => answered.map_err(|e| e.told(|says| format!("{}. {says}", heights::form_name(server.form))))?,
        };
        let gaps = (!result.missing.is_empty()).then(|| Note::Gaps { share: result.missing.len() as f64 / f64::from(result.parts) });
        let partial = layer.bbox.filter(|b| beyond(*b, "EPSG:4326", asked.site)).map(|_| Note::Partial);
        let missing = (result.missing.len() > result.nothing_there).then(|| Note::PartMissing { why: tr("de leverancier antwoordde twee keer niet goed.", "the supplier failed to answer properly twice.").into() });
        let notes = gaps.into_iter().chain(partial).chain(missing).collect();
        let styles = caps.styles.split(',').chain(std::iter::repeat(""));
        let legends = names.iter().zip(styles).filter_map(|(n, style)| legend(&xml, n, style.trim(), &caps)).collect();
        Ok(Pictured { images: vec![result.image], legends, notes })
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("wms · {}", tr("levert hoogtes of beelden, geen objecten; zet delivery op heights of image", "delivers heights or images, not objects; set delivery to heights or image")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let answered = answer.is_some_and(|a| a.text.contains("<WMS_Capabilities") || a.text.contains("<WMT_MS_Capabilities"));
        if !answered && !is_wms(address) {
            return None;
        }
        let layer = address.split(['?', '&']).find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            k.eq_ignore_ascii_case("LAYERS").then(|| crate::sources::recognise::decoded(v.split(',').next().unwrap_or(v)))
        });
        Some((http::clean_service_url(address), layer))
    }

    fn capabilities(&self) -> Option<&'static str> {
        Some("WMS")
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let (_, caps) = capabilities(server)?;
        Ok(caps.layers.into_iter().map(|l| Offered { name: l.name, title: l.title, crs: l.crs, extent: l.bbox, ..Offered::default() }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let (xml, caps) = capabilities(server)?;
        described(server, &xml, &caps)
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }
}

pub(crate) fn described(server: &Server, xml: &str, caps: &WmsCaps) -> Result<Offered, Fault> {
    let layer = caps.resolve_layer(Some(&server.layer.name), "")?;
    let entry = entry(xml, &layer.name).ok_or_else(|| Fault::Failed(layer.name.clone()))?;
    Ok(Offered {
        name: layer.name,
        title: layer.title,
        description: entry.description,
        crs: layer.crs,
        storage: server.form.crs.clone(),
        extent: layer.bbox,
        said: entry.said,
        ..Offered::default()
    })
}
