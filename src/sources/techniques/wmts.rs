
use std::collections::BTreeMap;

use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::gis::site::{envelope, Site};
use crate::gis::tilegrid::{Level, TileGrid, TileRange, TileWindow};
use crate::lang::tr;
use crate::gis::raster;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::image::{Asked, Pictured, Pictures};

pub struct Reader;

const STANDARD_PIXEL: f64 = 0.00028;
const DEGREE: f64 = std::f64::consts::PI * 6_378_137.0 / 180.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub id: String,
    pub scale: f64,
    pub corner: [f64; 2],
    pub tile: [u32; 2],
    pub size: [i64; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct MatrixSet {
    pub id: String,
    pub crs: String,
    pub matrices: Vec<Matrix>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layer {
    pub id: String,
    pub title: String,
    pub description: String,
    pub said: String,
    pub wgs84: Option<[f64; 4]>,
    pub style: String,
    pub formats: Vec<String>,
    pub sets: Vec<String>,
    pub limits: BTreeMap<String, BTreeMap<String, TileRange>>,
    pub templates: Vec<(String, String)>,
    pub dimensions: Vec<(String, String)>,
    pub legends: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Caps {
    pub provider: String,
    pub constraints: String,
    pub layers: Vec<Layer>,
    pub sets: Vec<MatrixSet>,
    pub get_tile: Option<String>,
}

pub fn crs_of(said: &str) -> Option<String> {
    let said = said.trim();
    if said.ends_with("CRS84") {
        return Some("EPSG:4326".into());
    }
    let code: String = said.rsplit([':', '/']).find(|p| !p.is_empty())?.chars().filter(char::is_ascii_digit).collect();
    match code.as_str() {
        "" => None,
        "900913" | "102100" | "102113" => Some("EPSG:3857".into()),
        _ => Some(format!("EPSG:{code}")),
    }
}

fn numbers(text: &str) -> Vec<f64> {
    text.split_whitespace().filter_map(|n| n.parse().ok()).collect()
}

fn named<'a, 'i>(n: roxmltree::Node<'a, 'i>, tag: &'static str) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    n.children().filter(move |c| c.tag_name().name() == tag)
}

fn text(n: roxmltree::Node, tag: &'static str) -> String {
    named(n, tag).next().and_then(|c| c.text()).map(|t| t.trim().to_owned()).unwrap_or_default()
}

pub fn parse(xml: &str) -> Result<Caps, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let contents = doc.descendants().find(|n| n.tag_name().name() == "Contents").ok_or(crate::lang::tr("WMTS: Contents ontbreekt", "WMTS: Contents is missing"))?;
    let sets = named(contents, "TileMatrixSet")
        .filter_map(|set| {
            let crs = crs_of(&text(set, "SupportedCRS"))?;
            let matrices = named(set, "TileMatrix")
                .filter_map(|m| {
                    let corner = numbers(&text(m, "TopLeftCorner"));
                    Some(Matrix {
                        id: text(m, "Identifier"),
                        scale: text(m, "ScaleDenominator").parse().ok()?,
                        corner: [*corner.first()?, *corner.get(1)?],
                        tile: [text(m, "TileWidth").parse().ok()?, text(m, "TileHeight").parse().ok()?],
                        size: [text(m, "MatrixWidth").parse().ok()?, text(m, "MatrixHeight").parse().ok()?],
                    })
                })
                .collect();
            Some(MatrixSet { id: text(set, "Identifier"), crs, matrices })
        })
        .collect();
    let layers = named(contents, "Layer")
        .map(|l| {
            let styles: Vec<roxmltree::Node> = named(l, "Style").collect();
            let style = styles.iter().find(|s| matches!(s.attribute("isDefault"), Some("true" | "1"))).or(styles.first());
            let legends = styles.iter().filter_map(|s| {
                let url = named(*s, "LegendURL").next()?.attributes().find(|a| a.name() == "href")?;
                Some((text(*s, "Identifier"), url.value().to_owned()))
            }).collect();
            let wgs84 = named(l, "WGS84BoundingBox").next().map(|b| [numbers(&text(b, "LowerCorner")), numbers(&text(b, "UpperCorner"))]).filter(|[lo, hi]| lo.len() == 2 && hi.len() == 2).map(|[lo, hi]| [lo[0], lo[1], hi[0], hi[1]]);
            Layer {
                id: text(l, "Identifier"),
                title: text(l, "Title"),
                description: text(l, "Abstract"),
                said: l.descendants().filter(|n| n.is_element()).filter_map(|n| n.text().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)).collect::<Vec<_>>().join("\n"),
                wgs84,
                style: style.map(|s| text(*s, "Identifier")).unwrap_or_default(),
                formats: named(l, "Format").filter_map(|f| f.text()).map(|f| f.trim().to_owned()).collect(),
                sets: named(l, "TileMatrixSetLink").map(|s| text(s, "TileMatrixSet")).collect(),
                limits: named(l, "TileMatrixSetLink").filter_map(|s| {
                    let limits = named(s, "TileMatrixSetLimits").next()?;
                    let levels = named(limits, "TileMatrixLimits").map(|m| {
                        let bounds = |min, max| [text(m, min).parse().unwrap_or(0), text(m, max).parse().unwrap_or(i64::MAX)];
                        (text(m, "TileMatrix"), TileRange { columns: bounds("MinTileCol", "MaxTileCol"), rows: bounds("MinTileRow", "MaxTileRow") })
                    }).collect::<BTreeMap<_, _>>();
                    (!levels.is_empty()).then(|| (text(s, "TileMatrixSet"), levels))
                }).collect(),
                templates: named(l, "ResourceURL")
                    .filter(|r| r.attribute("resourceType") == Some("tile"))
                    .filter_map(|r| Some((r.attribute("format").unwrap_or_default().to_owned(), r.attribute("template")?.to_owned())))
                    .collect(),
                dimensions: named(l, "Dimension").map(|d| (text(d, "Identifier"), text(d, "Default"))).collect(),
                legends,
            }
        })
        .collect();
    let get_tile = doc.descendants()
        .find(|n| n.tag_name().name() == "Operation" && n.attribute("name") == Some("GetTile"))
        .and_then(|op| op.descendants().find(|n| n.tag_name().name() == "Get"))
        .and_then(|get| get.attributes().find(|a| a.name() == "href").map(|a| a.value().to_owned()));
    let first = |tag| doc.descendants().find(|n| n.tag_name().name() == tag).and_then(|n| n.text()).unwrap_or_default().trim().to_owned();
    Ok(Caps { layers, sets, get_tile, provider: first("ProviderName"), constraints: first("AccessConstraints") })
}

pub(crate) fn capabilities_url(url: &str) -> String {
    if url.to_ascii_lowercase().contains("getcapabilities") || url.ends_with(".xml") {
        return url.to_owned();
    }
    http::with_params(&http::clean_service_url(url), &[("SERVICE", "WMTS".into()), ("REQUEST", "GetCapabilities".into()), ("VERSION", "1.0.0".into())])
}

pub(crate) fn capabilities(server: &Server) -> Result<Caps, Fault> {
    let fetched = server.get(&capabilities_url(&server.form.url))?;
    let xml = http::decode_text(fetched.body);
    if let Some(e) = http::service_error(&xml) {
        return Err(Fault::Failed(format!("WMTS · {e}")));
    }
    parse(&xml).map_err(|e| Fault::Failed(format!("WMTS GetCapabilities · {e}")))
}

fn metres_per_unit(crs: &str) -> f64 {
    if crs::is_geographic(crs) { DEGREE } else { crs::metres_per_unit(crs).unwrap_or(1.0) }
}

fn corner_order(set: &MatrixSet, layer: &Layer) -> bool {
    let declared = crs::northing_first(&set.crs);
    let Some(top) = set.matrices.iter().min_by(|a, b| a.scale.total_cmp(&b.scale)) else { return declared };
    let Some(box_here) = layer.wgs84.and_then(|b| Transformer::new("EPSG:4326", &set.crs).ok().and_then(|t| envelope(b, &t).ok())) else { return declared };
    let holds = |swap: bool| {
        let [x, y] = if swap { [top.corner[1], top.corner[0]] } else { top.corner };
        let unit = top.scale * STANDARD_PIXEL / metres_per_unit(&set.crs);
        let far = [x + top.size[0] as f64 * top.tile[0] as f64 * unit, y - top.size[1] as f64 * top.tile[1] as f64 * unit];
        let slack = (far[0] - x).abs().max((y - far[1]).abs()) * 1e-6;
        x <= box_here[0] + slack && y >= box_here[3] - slack && far[0] >= box_here[2] - slack && far[1] <= box_here[1] + slack
    };
    if holds(declared) { declared } else if holds(!declared) { !declared } else { declared }
}

fn replace_named(template: &str, name: &str, value: &str) -> String {
    let lower = template.to_ascii_lowercase();
    let key = format!("{{{}}}", name.to_ascii_lowercase());
    match lower.find(&key) {
        Some(at) => format!("{}{value}{}", &template[..at], replace_named(&template[at + key.len()..], name, value)),
        None => template.to_owned(),
    }
}

pub fn choose_set<'a>(caps: &'a Caps, layer: &Layer, asked: Option<&str>, site_crs: &str) -> Result<&'a MatrixSet, String> {
    let linked = || caps.sets.iter().filter(|s| layer.sets.contains(&s.id));
    if let Some(asked) = asked {
        return linked().find(|s| s.id == asked).ok_or_else(|| format!("tiles.matrix_set «{asked}» · {} {}", tr("niet bij deze laag; wel", "not linked to this layer; linked are"), layer.sets.join(", ")));
    }
    let site = crs::normalize(site_crs);
    linked().find(|s| crs::normalize(&s.crs) == site)
        .or_else(|| linked().find(|s| s.crs == "EPSG:3857"))
        .or_else(|| linked().next())
        .ok_or_else(|| format!("{} · {}", layer.id, tr("deze laag noemt geen tegelraster", "this layer names no tile matrix set")))
}

pub fn grid(caps: &Caps, layer_id: &str, asked_set: Option<&str>, asked_format: Option<&str>, site_crs: &str) -> Result<TileGrid, String> {
    let layer = caps.layers.iter().find(|l| l.id == layer_id).ok_or_else(|| format!("{layer_id} · {}", tr("deze laag staat niet in de dienst", "the service has no such layer")))?;
    let set = choose_set(caps, layer, asked_set, site_crs)?;
    let swap = corner_order(set, layer);
    let unit = metres_per_unit(&set.crs);
    let limits = layer.limits.get(&set.id);
    let levels: Vec<Level> = set.matrices.iter()
        .filter(|m| m.scale.is_finite() && m.scale > 0.0 && !m.tile.contains(&0) && m.size.iter().all(|n| *n > 0))
        .filter_map(|m| {
            let full = TileRange { columns: [0, m.size[0] - 1], rows: [0, m.size[1] - 1] };
            let available = match limits {
                Some(bounds) => full.intersection(bounds.get(&m.id)?)?,
                None => full,
            };
            Some(Level {
                id: m.id.clone(),
                resolution: m.scale * STANDARD_PIXEL / unit,
                origin: if swap { [m.corner[1], m.corner[0]] } else { m.corner },
                tile: m.tile,
                matrix: Some(TileWindow { extent: full, available }),
            })
        })
        .collect();
    if levels.is_empty() {
        return Err(format!("{} · {}", set.id, tr("geen bruikbare tegelniveaus", "no usable tile levels")));
    }
    let format = asked_format.map(str::to_owned)
        .or_else(|| layer.templates.first().map(|(f, _)| f.clone()))
        .or_else(|| layer.formats.first().cloned())
        .unwrap_or_else(|| "image/png".into());
    let filled = |template: &str| {
        let mut url = replace_named(template, "TileMatrixSet", &set.id);
        url = replace_named(&url, "Style", &layer.style);
        for (name, default) in &layer.dimensions {
            url = replace_named(&url, name, default);
        }
        url
    };
    let template = match layer.templates.iter().find(|(f, _)| *f == format).or(layer.templates.first()) {
        Some((_, template)) => filled(template),
        None => {
            let base = caps.get_tile.clone().ok_or_else(|| tr("WMTS: geen tegeladres (ResourceURL of GetTile)", "WMTS: no tile address (ResourceURL or GetTile)").to_string())?;
            http::with_params(&base, &[
                ("SERVICE", "WMTS".into()), ("REQUEST", "GetTile".into()), ("VERSION", "1.0.0".into()),
                ("LAYER", layer.id.clone()), ("STYLE", layer.style.clone()), ("FORMAT", format.clone()),
                ("TILEMATRIXSET", set.id.clone()), ("TILEMATRIX", "{TileMatrix}".into()), ("TILEROW", "{TileRow}".into()), ("TILECOL", "{TileCol}".into()),
            ]).replace("%7B", "{").replace("%7D", "}")
        }
    };
    Ok(TileGrid {
        crs: set.crs.clone(),
        levels,
        blank_is_missing: false,
        url: Box::new(move |level, row, col| {
            let url = replace_named(&template, "TileMatrix", &level.id);
            replace_named(&replace_named(&url, "TileRow", &row.to_string()), "TileCol", &col.to_string())
        }),
    })
}

fn layer_grid(caps: &Caps, server: &Server, layer: &str, site: &Site) -> Result<TileGrid, Fault> {
    let tiles = server.form.tiles.as_ref();
    grid(caps, layer, tiles.and_then(|t| t.matrix_set.as_deref()), tiles.and_then(|t| t.format.as_deref()), &site.crs).map_err(Fault::Failed)
}

impl Pictures for Reader {
    fn grids(&self, server: &Server, site: &Site) -> Result<Vec<TileGrid>, Fault> {
        let caps = styled(server)?;
        server.form.layers.iter().map(|layer| layer_grid(&caps, server, &layer.name, site)).collect()
    }

    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let caps = styled(server)?;
        let mut pictured = Pictured::default();
        for layer in &server.form.layers {
            let grid = layer_grid(&caps, server, &layer.name, asked.site)?;
            let opt = raster::Options { resolution: asked.resolution, format: String::new(), confirmed_large: false };
            pictured.add(raster::import_tiles(server.caller(), asked.placement, asked.site, grid, &opt, u32::MAX, &layer.name, asked.out_dir, asked.progress)?);
            pictured.legends.extend(caps.layers.iter().find(|l| l.id == layer.name).and_then(|l| l.legends.get(&l.style).cloned()));
        }
        Ok(pictured)
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("wmts · {}", tr("levert beelden, geen objecten; zet delivery op image", "delivers images, not objects; set delivery to image")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let lower = address.to_ascii_lowercase();
        let path = lower.split('?').next().unwrap_or_default();
        let answered = answer.is_some_and(|a| a.text.contains("<Capabilities") && a.text.contains("opengis.net/wmts"));
        (answered || lower.contains("service=wmts") || path.ends_with("/wmts") || path.contains("/wmts/") || path.ends_with("wmtscapabilities.xml")).then(|| (address.to_owned(), None))
    }

    fn capabilities(&self) -> Option<&'static str> {
        Some("WMTS")
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let caps = capabilities(server)?;
        Ok(caps.layers.iter().map(|l| Offered {
            name: l.id.clone(),
            title: l.title.clone(),
            description: l.description.clone(),
            crs: caps.sets.iter().filter(|s| l.sets.contains(&s.id)).map(|s| s.crs.clone()).collect(),
            extent: l.wgs84,
            ..Offered::default()
        }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let caps = capabilities(server)?;
        described(server, &caps)
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }
}

pub(crate) fn described(server: &Server, caps: &Caps) -> Result<Offered, Fault> {
    let layer = caps.layers.iter().find(|l| l.id == server.layer.name).ok_or_else(|| format!("{} · {}", server.layer.name, tr("deze laag staat niet in de dienst", "the service has no such layer")))?;
    Ok(Offered {
        name: layer.id.clone(),
        title: layer.title.clone(),
        description: layer.description.clone(),
        crs: caps.sets.iter().filter(|s| layer.sets.contains(&s.id)).map(|s| s.crs.clone()).collect(),
        extent: layer.wgs84,
        said: layer.said.clone(),
        ..Offered::default()
    })
}

fn styled(server: &Server) -> Result<Caps, Fault> {
    let mut caps = capabilities(server)?;
    if let Some(style) = server.form.tiles.as_ref().and_then(|t| t.style.as_ref()) {
        for layer in &mut caps.layers {
            layer.style.clone_from(style);
        }
    }
    Ok(caps)
}
