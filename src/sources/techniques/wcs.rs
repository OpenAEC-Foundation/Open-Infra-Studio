
use super::geotiff;
use crate::gis::crs;
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::heights::{self, Coverage, Grids, Raw};

pub struct Reader;

fn plain(url: &str) -> String {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let kept: Vec<&str> = query.split('&').filter(|kv| {
        let key = kv.split('=').next().unwrap_or_default().to_ascii_uppercase();
        !kv.is_empty() && !matches!(key.as_str(), "SERVICE" | "REQUEST" | "VERSION" | "COVERAGEID" | "COVERAGE" | "IDENTIFIER" | "FORMAT" | "SUBSET")
    }).collect();
    if kept.is_empty() { path.to_owned() } else { format!("{path}?{}", kept.join("&")) }
}

fn ask(base: &str, request: &str) -> String {
    let joint = if base.contains('?') { '&' } else { '?' };
    format!("{base}{joint}SERVICE=WCS&VERSION=2.0.1&REQUEST={request}")
}

fn text(server: &Server, url: &str) -> Result<String, Fault> {
    let fetched = server.get(url)?;
    let body = http::decode_text(fetched.body);
    match http::service_error(&body) {
        Some(e) => Err(Fault::Failed(format!("WCS · {e}"))),
        None => Ok(body),
    }
}

pub fn code_of(uri: &str) -> Option<String> {
    let number = uri.trim().rsplit(['/', ':']).next()?;
    let epsg = uri.contains("EPSG");
    (epsg && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then(|| format!("EPSG:{number}"))
}

fn named<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<roxmltree::Node<'a, 'a>> {
    node.descendants().find(|n| n.tag_name().name() == name)
}

fn numbers(text: &str) -> Vec<f64> {
    text.split_whitespace().filter_map(|t| t.parse().ok()).collect()
}

fn eastward(label: &str) -> Option<bool> {
    match label.to_ascii_lowercase().as_str() {
        "x" | "e" | "east" | "easting" | "lon" | "long" | "longitude" | "i" => Some(true),
        "y" | "n" | "north" | "northing" | "lat" | "latitude" | "j" => Some(false),
        _ => None,
    }
}

struct Described {
    id: String,
    crs: String,
    labels: [String; 2],
    cell: Option<f64>,
    extent: Option<[f64; 4]>,
    nodata: Option<f64>,
    said: String,
}

fn describe(server: &Server) -> Result<Described, Fault> {
    let id = &server.layer.name;
    let url = format!("{}&COVERAGEID={id}", ask(&plain(&server.form.url), "DescribeCoverage"));
    let body = text(server, &url)?;
    let doc = roxmltree::Document::parse(&body).map_err(|e| Fault::Failed(format!("WCS DescribeCoverage · {e}")))?;
    let root = doc.root_element();
    let envelope = named(root, "Envelope").ok_or_else(|| Fault::Failed(format!("{id} · {}", tr("de dienst beschrijft deze dekking niet", "the service does not describe this coverage"))))?;
    let crs = envelope.attribute("srsName").and_then(code_of).ok_or_else(|| Fault::Failed(format!("{id} · {}", tr("geen stelsel in de beschrijving", "no CRS in the description"))))?;
    let listed: Vec<String> = envelope.attribute("axisLabels").or_else(|| named(root, "axisLabels").and_then(|n| n.text())).unwrap_or("x y").split_whitespace().map(str::to_owned).collect();
    let north_first = crs::northing_first(&crs);
    let labels = match (listed.first(), listed.get(1)) {
        (Some(a), Some(b)) => match (eastward(a), eastward(b)) {
            (Some(false), _) | (_, Some(true)) => [b.clone(), a.clone()],
            (Some(true), _) | (_, Some(false)) => [a.clone(), b.clone()],
            _ if north_first => [b.clone(), a.clone()],
            _ => [a.clone(), b.clone()],
        },
        _ => ["x".into(), "y".into()],
    };
    let corners = |name: &str| named(envelope, name).and_then(|n| n.text()).map(numbers).filter(|v| v.len() >= 2);
    let flip = |v: Vec<f64>| if north_first && listed.first().and_then(|l| eastward(l)) != Some(true) { [v[1], v[0]] } else { [v[0], v[1]] };
    let extent = corners("lowerCorner").zip(corners("upperCorner")).map(|(lo, hi)| {
        let (lo, hi) = (flip(lo), flip(hi));
        [lo[0], lo[1], hi[0], hi[1]]
    });
    let offsets: Vec<Vec<f64>> = root.descendants().filter(|n| n.tag_name().name() == "offsetVector").filter_map(|n| n.text()).map(numbers).collect();
    let cell = offsets.iter().map(|v| v.iter().map(|x| x * x).sum::<f64>().sqrt()).filter(|c| *c > 0.0).reduce(f64::min);
    let nodata = root.descendants().find(|n| n.tag_name().name() == "nilValue" || n.tag_name().name() == "NullValue").and_then(|n| n.text()).and_then(|t| t.trim().parse().ok());
    let said: Vec<String> = root.descendants().filter(|n| n.is_element())
        .flat_map(|n| {
            let mut out: Vec<String> = n.attributes().filter(|a| matches!(a.name(), "code" | "definition" | "srsName" | "uomLabels" | "name")).map(|a| format!("{}={}", a.name(), a.value())).collect();
            if let Some(t) = n.text().map(str::trim).filter(|t| !t.is_empty()) {
                out.push(t.to_owned());
            }
            out
        })
        .collect();
    Ok(Described { id: id.clone(), crs, labels, cell, extent, nodata, said: said.join("\n") })
}

struct Grid {
    described: Described,
    format: String,
    band: u32,
    nodata: Vec<f64>,
}

impl Coverage for Grid {
    fn crs(&self) -> String {
        self.described.crs.clone()
    }

    fn cell(&self) -> Option<f64> {
        self.described.cell
    }

    fn said(&self) -> String {
        self.described.said.clone()
    }

    fn extent(&self) -> Option<[f64; 4]> {
        self.described.extent
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let d = &self.described;
        let [x, y] = &d.labels;
        let mut url = format!("{}&COVERAGEID={}&SUBSET={x}({},{})&SUBSET={y}({},{})&FORMAT={}", ask(&plain(&server.form.url), "GetCoverage"), d.id, b[0], b[2], b[1], b[3], self.format);
        if let Some(native) = d.cell.or(server.form.cell) {
            if cell > native * 1.01 {
                url.push_str(&format!("&SCALEFACTOR={}", native / cell));
            }
        }
        let fetched = server.get(&url)?;
        if !geotiff::is_tiff(&fetched.body) {
            let body = http::decode_text(fetched.body);
            return Err(Fault::Failed(http::service_error(&body).unwrap_or_else(|| format!("WCS {} · {}", d.id, tr("gaf geen GeoTIFF terug", "returned no GeoTIFF")))));
        }
        let empty: Vec<f64> = self.nodata.iter().copied().chain(d.nodata).collect();
        let (raw, _) = geotiff::decode(&fetched.body, self.band, &empty).map_err(Fault::Failed)?;
        Ok(vec![raw])
    }
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        let described = describe(server)?;
        let format = server.form.tiles.as_ref().and_then(|t| t.format.clone()).unwrap_or_else(|| "image/tiff".into());
        Ok(Box::new(Grid { described, format, band: heights::band(server.form, server.layer), nodata: heights::nodata(server.form) }))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("wcs · {}", tr("levert hoogtes, geen objecten; zet delivery op heights", "delivers heights, not objects; set delivery to heights")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let upper = address.to_ascii_uppercase();
        let service = upper.contains("SERVICE=WCS") || upper.split('?').next().unwrap_or_default().trim_end_matches('/').ends_with("/WCS");
        let answered = answer.is_some_and(|a| a.text.contains("opengis.net/wcs") && a.text.contains("Capabilities"));
        if !service && !answered {
            return None;
        }
        let coverage = address.split(['?', '&']).find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            matches!(k.to_ascii_uppercase().as_str(), "COVERAGEID" | "COVERAGE" | "IDENTIFIER").then(|| v.to_owned())
        });
        Some((plain(address), coverage))
    }

    fn capabilities(&self) -> Option<&'static str> {
        Some("WCS")
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let body = text(server, &ask(&plain(&server.form.url), "GetCapabilities"))?;
        let doc = roxmltree::Document::parse(&body).map_err(|e| Fault::Failed(format!("WCS GetCapabilities · {e}")))?;
        Ok(doc.descendants().filter(|n| n.tag_name().name() == "CoverageSummary").filter_map(|n| {
            let name = named(n, "CoverageId").or_else(|| named(n, "Identifier")).and_then(|c| c.text())?.trim().to_owned();
            let title = named(n, "Title").and_then(|t| t.text()).unwrap_or_default().trim().to_owned();
            let corner = |b: roxmltree::Node, tag: &str| named(b, tag).and_then(|t| t.text()).map(numbers).filter(|v| v.len() >= 2);
            let extent = named(n, "WGS84BoundingBox").and_then(|b| {
                let lo = corner(b, "LowerCorner")?;
                let hi = corner(b, "UpperCorner")?;
                Some([lo[0], lo[1], hi[0], hi[1]])
            });
            Some(Offered { name, title, extent, ..Offered::default() })
        }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let d = describe(server)?;
        Ok(Offered { name: d.id.clone(), title: d.id, crs: vec![d.crs.clone()], storage: Some(d.crs), extent: d.extent, said: d.said, ..Offered::default() })
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}
