use crate::civiel::api::Args;
use crate::gis::{arcgis, crs, http, raster, tilegrid::TileGrid};
use crate::lang::tr;
use crate::sources::fetch::{Area, Fault, Offered, Server};
use crate::sources::form::{Delivery, Evidence, Form, Scheme, Subject, Terms, Tiles};
use crate::sources::forms::question;
use crate::sources::techniques::{arcgis_image, arcgis_map, geotiff::{self, Pixels}, wms, wmts, xyz};

pub(super) fn subject(args: &Args) -> Option<Subject> {
    match args.str("KIND")?.to_ascii_lowercase().as_str() {
        "aerial" => Some(Subject::Aerial),
        "map" | "basemap" | "image" => Some(Subject::Basemap),
        "height" | "heights" => Some(Subject::Height),
        _ => None,
    }
}

pub(super) fn select(args: &Args, spot: &mut super::recognise::Spot) {
    let picture = matches!(subject(args), Some(Subject::Aerial | Subject::Basemap));
    match spot.technique {
        "arcgis_layer" if spot.url.to_ascii_lowercase().ends_with("/mapserver") && (picture || args.str("LAYER") == Some(arcgis_map::WHOLE)) => spot.technique = "arcgis_map",
        "height_tiles" if picture => spot.technique = "xyz",
        "xyz" if subject(args) == Some(Subject::Height) => spot.technique = "height_tiles",
        _ => {}
    }
}

fn photo(offered: &Offered) -> bool {
    let name = format!("{} {} {}", offered.title, offered.name, offered.said).to_lowercase();
    raster::is_photo(&name) || ["aerial", "ortofot", "ortoimag", "luftbild", "orthofot"].iter().any(|w| name.contains(w))
}

fn retry(args: &Args, option: &str) -> String {
    let mut given = args.only(&["ADDRESS", "BY", "DATASET", "FORM", "LAYER", "AREA", "CRS", "STYLE", "MATRIX_SET", "KIND", "MAX_ZOOM"]);
    for key in ["ADDRESS", "DATASET"] {
        if let Some(address) = given.get_mut(key) {
            *address = http::without_the_signature(address);
        }
    }
    given.remove(option.split('=').next().unwrap_or_default());
    format!(">GIS_FORM_DRAFT {} {option}", crate::civiel::api::spelled(&given))
}

pub(super) fn picture_choices(args: &Args) -> String {
    format!("{}\n{}", retry(args, "KIND=map"), retry(args, "KIND=aerial"))
}

pub(super) fn classify(args: &Args, form: &mut Form, offered: &Offered, pixels: Option<&Pixels>) -> Result<(), Fault> {
    let wanted = subject(args);
    let aerial = photo(offered);
    let words = format!("{} {} {}", offered.name, offered.title, offered.said).to_lowercase();
    let has = |terms: &[&str]| words.split(|c: char| !c.is_alphabetic()).any(|word| terms.contains(&word));
    let relief = has(&["hillshade", "hillshademap", "hillshading", "hsd"]) || words.contains("shaded relief") || words.contains("shaded_relief");
    let elevation = has(&["elevation", "height", "heights", "hoogte", "höhenmodell", "dtm", "dsm", "dem", "dgm"]) || words.contains("terrain model");
    let ask = || format!("{}\n{}\n{}", tr("Is dit een kaart, een luchtfoto of zijn het hoogtes?", "Is this a map, an aerial photo or measured heights?"), picture_choices(args), retry(args, "KIND=heights"));
    let height = match pixels {
        Some(p) if p.colour() => {
            if wanted == Some(Subject::Height) {
                return Err(format!("{}\n{}", tr("Deze laag geeft kleuren, geen hoogtes.", "This layer supplies colours, not measured heights."), picture_choices(args)).into());
            }
            false
        }
        Some(p) if p.bands == 1 => match wanted {
            Some(Subject::Height) => true,
            Some(_) => false,
            None if p.bits == 8 && relief => false,
            None if p.vertical => true,
            None if p.bits <= 8 && aerial => false,
            None if p.bits > 8 && elevation => true,
            None => return Err(ask().into()),
        },
        Some(_) if wanted.is_none() => return Err(ask().into()),
        None if wanted == Some(Subject::Height) => return Err(format!("{}\n{}", tr("Deze dienst geeft alleen beelden.", "This service supplies pictures only."), picture_choices(args)).into()),
        _ => wanted == Some(Subject::Height),
    };
    form.delivery = if height { Delivery::Heights } else { Delivery::Image };
    form.subject = Some(if height { Subject::Height } else { wanted.unwrap_or(if aerial { Subject::Aerial } else { Subject::Basemap }) });
    Ok(())
}

fn terms(form: &mut Form, address: String, words: &str) {
    let text = words.trim();
    if !matches!(text.to_lowercase().as_str(), "" | "none" | "unknown") {
        form.terms = Some(Terms { read: vec![address], applies: vec![Evidence::words(text, "layer")], ..Terms::default() });
    }
}

pub(super) fn from_owner(form: &mut Form, owner: &super::fetch::OwnerSays) {
    for record in owner.item.iter().chain(&owner.portal) {
        if form.attribution.is_empty() {
            form.attribution = record["accessInformation"].as_str().unwrap_or_default().trim().to_owned();
        }
        let address = record["cite"].as_str().and_then(|s| s.strip_prefix("page ")).or_else(|| record["address"].as_str());
        if let Some((url, text)) = address.zip(record["licenseInfo"].as_str()).filter(|(_, s)| !s.trim().is_empty() && form.terms.is_none()) {
            form.terms = Some(Terms { read: vec![url.to_owned()], applies: vec![Evidence::words(text, format!("page {url}"))], ..Terms::default() });
        }
    }
}

fn tile(server: &Server, form: &mut Form, grid: TileGrid, area: &Area) -> Result<String, Fault> {
    let (url, level) = grid.at_centre(area.within(&grid.crs)?)?;
    let bytes = server.get(&url)?.body;
    let image = image::load_from_memory(&bytes).map_err(|e| format!("{} · {e}", level.id))?;
    let (w, h) = (image.width(), image.height());
    if [w, h] != level.tile && !(form.technique == "xyz" && w == h && w == 512) {
        return Err(format!("{w}×{h} · {} {}×{}", tr("verwacht", "expected"), level.tile[0], level.tile[1]).into());
    }
    let tiles = form.tiles.get_or_insert_with(Tiles::default);
    if tiles.format.is_none() {
        tiles.format = image::guess_format(&bytes).ok().map(|f| f.to_mime_type().to_owned());
    }
    if w == h {
        tiles.size = Some(w);
    }
    form.crs = Some(grid.crs.clone());
    let pitch = level.resolution * f64::from(level.tile[0]) / f64::from(w);
    Ok(format!("{} {} · {w}×{h} · {pitch} {} / pixel", tr("tegelniveau", "tile level"), level.id, grid.crs))
}

pub(super) fn survey(server: &Server, args: &Args, given: Option<&Area>, here: Option<&Area>) -> Result<(Form, Offered, Option<String>), Fault> {
    let mut form = server.form.clone();
    let preferred = form.crs.as_deref().or_else(|| given.or(here).map(|a| a.crs.as_str())).unwrap_or("EPSG:3857").to_owned();
    let probe = Probe { server, args, given, here, preferred };
    let (offered, sample) = match server.form.technique.as_str() {
        "wms" => probe.wms(&mut form)?,
        "wmts" => probe.wmts(&mut form)?,
        "xyz" => probe.xyz(&mut form)?,
        "arcgis_map" | "arcgis_image" => probe.arcgis(&mut form)?,
        _ => return Err(form.technique.into()),
    };
    Ok((form, offered, sample))
}

struct Probe<'a> {
    server: &'a Server<'a>,
    args: &'a Args,
    given: Option<&'a Area>,
    here: Option<&'a Area>,
    preferred: String,
}

impl Probe<'_> {
    fn area(&self, offered: &Offered) -> Result<Area, Fault> {
        super::ground_draft::sample_area(self.given, self.here, offered.extent)
            .ok_or_else(|| tr("Waar wil je het beeld zien? Geef AREA=west,zuid,oost,noord,EPSG:code of stel GIS_SITE in.", "Where do you want the picture? Give AREA=west,south,east,north,EPSG:code or set GIS_SITE.").into())
    }

    fn wms(&self, form: &mut Form) -> Result<(Offered, Option<String>), Fault> {
        let server = self.server;
        let args = self.args;
        let (xml, mut caps) = wms::capabilities(server)?;
        let mut offered = wms::described(server, &xml, &caps)?;
        let doc = crate::xmldoc::parse(&xml, true).map_err(|e| e.to_string())?;
        let text = |n: roxmltree::Node, tag: &str| n.children().find(|c| c.tag_name().name() == tag).and_then(|c| c.text()).unwrap_or_default().trim().to_owned();
        let service = doc.descendants().find(|n| n.tag_name().name() == "Service");
        if let Some(service) = service {
            form.provider = service.descendants().find(|n| n.tag_name().name() == "ContactOrganization").and_then(|n| n.text()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
            let constraints = text(service, "AccessConstraints");
            terms(form, http::with_params(&server.form.url, &[("SERVICE", "WMS".into()), ("REQUEST", "GetCapabilities".into())]), &constraints);
            offered.said.push_str(&format!("\n{constraints}"));
        }
        let layer = doc.descendants().find(|n| n.tag_name().name() == "Layer" && text(*n, "Name") == offered.name).ok_or_else(|| offered.name.clone())?;
        let inherited = |tag: &'static str| layer.ancestors().filter(|n| n.tag_name().name() == "Layer").flat_map(move |n| n.children().filter(move |c| c.tag_name().name() == tag));
        if offered.title == offered.name {
            if let Some(title) = layer.ancestors().skip(1).filter(|n| n.tag_name().name() == "Layer").map(|n| text(n, "Title")).find(|t| !t.is_empty()) {
                offered.title = format!("{title} · {}", offered.name);
            }
        }
        form.attribution = inherited("Attribution").map(|n| text(n, "Title")).find(|t| !t.is_empty()).unwrap_or_default();
        let styles: Vec<_> = inherited("Style").map(|n| text(n, "Name")).filter(|s| !s.is_empty()).collect();
        let style = args.str("STYLE").map(str::to_owned).or_else(|| styles.iter().find(|s| s.eq_ignore_ascii_case("default")).cloned()).or_else(|| (styles.len() == 1).then(|| styles[0].clone()));
        caps.styles = style.clone().unwrap_or_default();
        let (id, own) = raster::wms_crs(&offered.crs, &self.preferred);
        if server.form.crs.is_some() && raster::wms_transform(&self.preferred) != own {
            return Err(format!("{} · {} {}", self.preferred, tr("kies uit", "choose from"), offered.crs.join(", ")).into());
        }
        let stated = inherited("BoundingBox").find(|n| n.attribute("CRS").or_else(|| n.attribute("SRS")) == Some(id));
        if offered.extent.is_none() {
            offered.extent = stated.and_then(|n| {
                let v = |k| n.attribute(k)?.parse::<f64>().ok();
                let mut bbox = [v("minx")?, v("miny")?, v("maxx")?, v("maxy")?];
                if caps.version.starts_with("1.3") && crs::northing_first(id) {
                    bbox = [bbox[1], bbox[0], bbox[3], bbox[2]];
                }
                Area { crs: own.clone(), bbox }.lonlat()
            });
        }
        let area = self.area(&offered)?;
        if !crs::is_geographic(&own) {
            form.finest = stated.and_then(|n| n.attribute("resx")).and_then(|s| s.parse::<f64>().ok()).filter(|n| *n > 0.0).zip(crs::metres_per_unit(&own)).map(|(r, m)| r * m);
        }
        let [w, h] = [caps.max_width, caps.max_height].map(|n| n.unwrap_or(96).min(96));
        let numeric = wms::numeric(&caps, None);
        let aerial = subject(args).map_or_else(|| photo(&offered), |s| s == Subject::Aerial);
        let preferred_formats = if aerial { ["image/jpeg", "image/png"] } else { ["image/png", "image/jpeg"] };
        let picture = preferred_formats.iter().find_map(|f| caps.formats.iter().find(|s| s.eq_ignore_ascii_case(f))).cloned().or_else(|| numeric.clone()).unwrap_or_else(|| raster::default_format(&caps, &offered.name));
        let probe = if matches!(subject(args), Some(Subject::Aerial | Subject::Basemap)) { &picture } else { numeric.as_ref().unwrap_or(&picture) };
        let bbox = area.within(&own)?;
        let url = raster::get_map_url(&caps, &offered.name, id, bbox, w, h, probe);
        let bytes = server.get(&url)?.body;
        let (pixels, sample) = if geotiff::is_tiff(&bytes) {
            let p = Pixels::from_bytes(&bytes)?;
            let says = format!("{probe} · {} × {} bit", p.bands, p.bits);
            (Some(p), says)
        } else {
            let img = image::load_from_memory(&bytes).map_err(|e| http::service_error(&String::from_utf8_lossy(&bytes)).unwrap_or_else(|| e.to_string()))?;
            (None, format!("{probe} · {}×{} {:?}", img.width(), img.height(), img.color()))
        };
        classify(args, form, &offered, pixels.as_ref())?;
        let sample = if form.delivery == Delivery::Heights {
            let asked = wms::lattice(bbox, w as usize, h as usize);
            let raw = geotiff::decode_on(&bytes, 1, &[], asked)?;
            super::ground_draft::height_range(form, &[raw], asked.dx, &own)
                .ok_or_else(|| tr("Geen hoogtes hier. Kies een ander gebied.", "No heights here. Choose another area."))?
        } else {
            if pixels.is_some() && *probe == picture {
                raster::decode_wms(bytes, w, h)?;
            }
            sample
        };
        if id != own && super::form::horizontal(id) {
            form.request_crs = Some(id.to_owned());
        }
        form.crs = Some(own);
        let format = if form.delivery == Delivery::Image { Some(picture) } else { numeric };
        form.tiles = Some(Tiles { style, format, ..Tiles::default() });
        Ok((offered, Some(sample)))
    }

    fn wmts(&self, form: &mut Form) -> Result<(Offered, Option<String>), Fault> {
        let server = self.server;
        let args = self.args;
        let mut caps = wmts::capabilities(server)?;
        let offered = wmts::described(server, &caps)?;
        classify(args, form, &offered, None)?;
        form.provider = (!caps.provider.is_empty()).then(|| caps.provider.clone());
        terms(form, wmts::capabilities_url(&server.form.url), &caps.constraints);
        let index = caps.layers.iter().position(|l| l.id == offered.name).ok_or_else(|| offered.name.clone())?;
        if let Some(style) = args.str("STYLE") {
            caps.layers[index].style = style.to_owned();
        }
        let layer = &caps.layers[index];
        let style = Some(layer.style.clone());
        let format = layer.templates.first().map(|(f, _)| f.clone()).filter(|f| !f.is_empty()).or_else(|| layer.formats.first().cloned());
        let set = wmts::choose_set(&caps, layer, args.str("MATRIX_SET"), &self.preferred)?;
        if form.crs.is_some() && crs::normalize(&self.preferred) != crs::normalize(&set.crs) {
            return Err(format!("{} · {} {}", self.preferred, tr("kies een raster met MATRIX_SET=", "choose a grid with MATRIX_SET="), layer.sets.join(", ")).into());
        }
        let grid = wmts::grid(&caps, &offered.name, Some(&set.id), format.as_deref(), &self.preferred)?;
        form.tiles = Some(Tiles { matrix_set: Some(set.id.clone()), style, format, ..Tiles::default() });
        let sample = tile(server, form, grid, &self.area(&offered)?)?;
        Ok((offered, Some(sample)))
    }

    fn xyz(&self, form: &mut Form) -> Result<(Offered, Option<String>), Fault> {
        let server = self.server;
        let args = self.args;
        let mut offered = server.describe()?;
        offered.title = form.url.split('?').next().unwrap_or_default().split("/{").next().unwrap_or_default().trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_owned();
        classify(args, form, &offered, None)?;
        let scheme = if form.url.contains("{-y}") { Scheme::Tms } else { Scheme::Xyz };
        let max_zoom = args.str("MAX_ZOOM").map(|s| s.parse::<u8>().ok().filter(|z| *z <= 30).ok_or("MAX_ZOOM=0…30")).transpose()?;
        let grid = xyz::grid(server, Some(max_zoom.unwrap_or(0)))?;
        form.tiles = Some(Tiles { scheme: Some(scheme), max_zoom, ..Tiles::default() });
        let sample = match tile(server, form, grid, &self.area(&offered)?) {
            Err(Fault::Answered { status: 404, .. }) if max_zoom.is_none() => {
                let level = tr("hoogste zoomniveau", "highest zoom level");
                let line = retry(args, &format!("MAX_ZOOM=<{level}>"));
                return Err(format!("{}\n{line}", tr("De leverancier heeft geen tegel op niveau 0. Vul zijn hoogste zoomniveau in.", "The supplier has no tile at level 0. Enter its highest zoom level.")).into());
            }
            result => result?,
        };
        if max_zoom.is_none() {
            form.questions.push(question("tiles.max_zoom", tr("Wat is het hoogste zoomniveau van de leverancier? Vul tiles.max_zoom in.", "What is the supplier's highest zoom level? Fill in tiles.max_zoom."), Vec::new()));
        }
        Ok((offered, Some(sample)))
    }

    fn arcgis(&self, form: &mut Form) -> Result<(Offered, Option<String>), Fault> {
        let server = self.server;
        let args = self.args;
        let image = form.technique == "arcgis_image";
        let (offered, json) = if image {
            arcgis_image::described(server)?
        } else {
            let (_, json) = arcgis_map::service(server)?;
            (arcgis_map::described(server, &json)?, json)
        };
        let pixels = image.then(|| Pixels {
            bands: json["bandCount"].as_u64().unwrap_or(0) as u16,
            bits: json["pixelType"].as_str().and_then(|t| t.get(1..)?.parse().ok()).unwrap_or_default(),
            palette: json["hasColormap"] == true,
            vertical: json["heightUnit"].is_string() || json["serviceDataType"].as_str().is_some_and(|s| s.contains("Elevation")),
        });
        classify(args, form, &offered, pixels.as_ref())?;
        form.attribution = ["copyrightText", "accessInformation"].iter().filter_map(|k| json[*k].as_str()).map(str::trim).find(|t| !t.is_empty()).unwrap_or_default().to_owned();
        terms(form, http::with_params(&server.form.url, &[("f", "json".into())]), json["licenseInfo"].as_str().unwrap_or_default());
        let sr = &json["spatialReference"];
        let own = offered.storage.clone().or_else(|| sr["latestWkid"].as_u64().or_else(|| sr["wkid"].as_u64()).map(arcgis::wkid_crs)).unwrap_or_else(|| self.preferred.clone());
        form.crs = Some(own.clone());
        let sample = if form.delivery == Delivery::Heights {
            None
        } else if arcgis_map::cached(&json) && (image || offered.name == arcgis_map::WHOLE) {
            Some(tile(server, form, arcgis::grid_of(&server.form.url, &json)?, &self.area(&offered)?)?)
        } else {
            let size = arcgis_map::limits(&json).map(|n| n.min(96));
            let shown = if image || offered.name == arcgis_map::WHOLE { "" } else { &offered.name };
            let url = arcgis_map::export_url(&form.url, own.rsplit(':').next().unwrap_or_default(), self.area(&offered)?.within(&own)?, size, shown, &json);
            let img = image::load_from_memory(&server.get(&url)?.body).map_err(|e| e.to_string())?;
            form.tiles = Some(Tiles { format: Some(arcgis_map::format(&json)), ..Tiles::default() });
            Some(format!("{}×{} {:?}", img.width(), img.height(), img.color()))
        };
        Ok((offered, sample))
    }
}

pub(super) fn questions(form: &mut Form) {
    if form.coverage.is_none() {
        form.questions.push(question("coverage", tr("Welk gebied dekt de leverancier? Vul coverage.box in als [west,zuid,oost,noord] in graden.", "What area does the supplier cover? Fill in coverage.box as [west,south,east,north] in degrees."), Vec::new()));
    }
    let tiled = form.technique == "xyz" || form.technique == "wmts" || form.tiles.as_ref().is_some_and(|t| t.size.is_some());
    if !tiled && form.finest.is_none() && form.subject == Some(Subject::Aerial) {
        form.questions.push(question("finest", tr("Hoeveel meter is één pixel van de oorspronkelijke foto? Vul finest in als de leverancier dit noemt.", "How many metres does one pixel of the original photo cover? Fill in finest if the supplier gives it."), Vec::new()));
    }
    form.questions.push(question("check.expect.values", tr("Geef voor een herkenbaar vak het adres van hetzelfde beeld bij de leverancier. Zie >GIS_FORM_KINDS KIND=image voor een voorbeeld.", "Give the supplier's direct image link for a recognisable box. See >GIS_FORM_KINDS KIND=image for a complete example."), Vec::new()));
}
