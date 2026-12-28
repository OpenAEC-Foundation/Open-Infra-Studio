
use std::collections::HashMap;

use super::geotiff;
use crate::gis::crs;
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::heights::{self, Coarser, Coverage, Grids, Raw, Wanted};

pub struct Reader;

fn plain(url: &str) -> String {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let kept: Vec<&str> = query.split('&').filter(|kv| {
        let key = kv.split('=').next().unwrap_or_default().to_ascii_uppercase();
        !kv.is_empty() && !matches!(key.as_str(), "SERVICE" | "REQUEST" | "VERSION" | "COVERAGEID" | "COVERAGE" | "IDENTIFIER" | "FORMAT" | "SUBSET")
    }).collect();
    if kept.is_empty() { path.to_owned() } else { format!("{path}?{}", kept.join("&")) }
}

const VERSION: &str = "2.0.1";
const FIRST_VERSION: &str = "1.0.0";

fn ask(base: &str, version: &str, request: &str) -> String {
    let joint = if base.contains('?') { '&' } else { '?' };
    format!("{base}{joint}SERVICE=WCS&VERSION={version}&REQUEST={request}")
}

fn may_know_another_version(fault: &Fault) -> bool {
    matches!(fault, Fault::Answered { .. } | Fault::Failed(_) | Fault::Refused(_))
}

fn may_be_about_the_question(fault: &Fault) -> bool {
    match fault {
        Fault::Answered { status, .. } => matches!(status, 400..=501 | 505) && !matches!(status, 408 | 425 | 429),
        fault => matches!(fault, Fault::Failed(_) | Fault::Refused(_)),
    }
}

fn in_either_version<T>(ask: impl Fn(&str) -> Result<T, Fault>) -> Result<T, Fault> {
    ask(VERSION).or_else(|fault| if may_know_another_version(&fault) { ask(FIRST_VERSION).map_err(|_| fault) } else { Err(fault) })
}

fn after_headers(part: &[u8]) -> usize {
    let names_content = |line: &&[u8]| line.trim_ascii().is_empty() || line.get(..8).is_some_and(|name| name.eq_ignore_ascii_case(b"content-"));
    part.split_inclusive(|b| *b == b'\n').take_while(names_content).map(<[u8]>::len).sum()
}

fn tiff_in(body: Vec<u8>) -> Option<Vec<u8>> {
    if geotiff::is_tiff(&body) {
        return Some(body);
    }
    let find = |bytes: &[u8], what: &[u8]| bytes.windows(what.len()).position(|w| w == what);
    let boundary = body.strip_prefix(b"\r\n").unwrap_or(&body);
    let boundary = &boundary[..boundary.iter().position(|b| matches!(b, b'\r' | b'\n'))?];
    if !boundary.starts_with(b"--") {
        return None;
    }
    let mut rest = &body[..];
    while let Some(at) = find(rest, boundary) {
        rest = &rest[at + boundary.len()..];
        let part = &rest[..find(rest, boundary).unwrap_or(rest.len())];
        let blank = [&b"\r\n\r\n"[..], b"\n\n"].into_iter().filter_map(|gap| find(part, gap).map(|i| i + gap.len())).min();
        if let Some(content) = blank.into_iter().chain([after_headers(part)]).map(|i| &part[i..]).find(|content| geotiff::is_tiff(content)) {
            return Some(content.to_vec());
        }
    }
    None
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
    tiff: Option<String>,
    crs: String,
    labels: [String; 2],
    cell: Option<f64>,
    extent: Option<[f64; 4]>,
    nodata: Option<f64>,
    said: String,
}

fn describe(server: &Server) -> Result<Described, Fault> {
    in_either_version(|version| describe_in(server, version))
}

fn describe_in(server: &Server, version: &str) -> Result<Described, Fault> {
    let id = &server.layer.name;
    let first = version == FIRST_VERSION;
    let url = format!("{}&{}={id}", ask(&plain(&server.form.url), version, "DescribeCoverage"), if first { "COVERAGE" } else { "COVERAGEID" });
    let body = text(server, &url)?;
    let doc = roxmltree::Document::parse(&body).map_err(|e| Fault::Failed(format!("WCS DescribeCoverage · {e}")))?;
    let root = doc.root_element();
    let envelope = named(root, "Envelope").or_else(|| named(root, "EnvelopeWithTimePeriod")).ok_or_else(|| Fault::Failed(format!("{id} · {}", tr("de dienst beschrijft deze dekking niet", "the service does not describe this coverage"))))?;
    let crs = envelope.attribute("srsName").and_then(code_of).ok_or_else(|| Fault::Failed(format!("{id} · {}", tr("geen stelsel in de beschrijving", "no CRS in the description"))))?;
    let listed: Vec<String> = envelope.attribute("axisLabels").or_else(|| named(root, "axisLabels").and_then(|n| n.text())).unwrap_or("x y").split_whitespace().map(str::to_owned).collect();
    let north_first = !first && crs::northing_first(&crs);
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
    let positions: Vec<Vec<f64>> = envelope.children().filter(|n| n.tag_name().name() == "pos").filter_map(|n| n.text()).map(numbers).filter(|v| v.len() >= 2).collect();
    let ends = corners("lowerCorner").zip(corners("upperCorner")).or_else(|| Some((positions.first()?.clone(), positions.get(1)?.clone())));
    let extent = ends.map(|(lo, hi)| {
        let (lo, hi) = (flip(lo), flip(hi));
        [lo[0], lo[1], hi[0], hi[1]]
    });
    let offsets: Vec<Vec<f64>> = root.descendants().filter(|n| n.tag_name().name() == "offsetVector").filter_map(|n| n.text()).map(numbers).collect();
    let cell = offsets.iter().map(|v| v.iter().map(|x| x * x).sum::<f64>().sqrt()).filter(|c| *c > 0.0).reduce(f64::min).or_else(|| {
        let cells = |name: &str| named(root, name).and_then(|n| n.text()).map(numbers).filter(|v| v.len() >= 2);
        let (low, high, [w, s, e, n]) = (cells("low")?, cells("high")?, extent?);
        let across = ((high[0] - low[0]) * (high[1] - low[1])).abs();
        (across > 0.0).then(|| ((e - w) * (n - s) / across).abs().sqrt())
    });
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
    let tiff = root.descendants().filter(|n| n.tag_name().name() == "formats").flat_map(|n| n.text().unwrap_or_default().split_whitespace())
        .find(|f| f.to_ascii_lowercase().contains("tif")).map(str::to_owned);
    Ok(Described { id: id.clone(), tiff, crs, labels, cell, extent, nodata, said: said.join("\n") })
}

struct Grid {
    described: Described,
    format: String,
    band: u32,
    nodata: Vec<f64>,
    version: &'static str,
    averages: bool,
    ahead: HashMap<String, Result<http::Fetched, Fault>>,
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

    fn coarser(&self) -> Coarser {
        if self.averages { Coarser::Averaged } else { Coarser::Picked }
    }

    fn fetch_ahead(&mut self, server: &Server, wanted: &[Wanted], cell: f64) {
        let urls: Vec<String> = wanted.iter().map(|w| self.address(server, self.version, self.averages, w.bbox, cell)).collect();
        self.ahead.clear();
        let _ = server.get_each(urls, String::clone, |url, answer| {
            self.ahead.insert(url, answer);
            Ok(())
        });
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let version = if self.ahead.contains_key(&self.address(server, VERSION, self.averages, b, cell)) { VERSION } else { self.version };
        let fault = match self.asked(server, version, self.averages, b, cell) {
            Err(fault) if version == VERSION && may_be_about_the_question(&fault) => fault,
            answered => return answered.map(|raw| vec![raw]),
        };
        match self.asked(server, version, false, b, cell) {
            Ok(raw) if !self.averages => return Ok(vec![raw]),
            Ok(_) => return match self.asked(server, version, true, b, cell) {
                Err(refused) if may_be_about_the_question(&refused) => {
                    self.averages = false;
                    Err(refused)
                }
                answered => answered.map(|raw| vec![raw]),
            },
            Err(fault) if !may_be_about_the_question(&fault) => return Err(fault),
            Err(_) => {}
        }
        if let Some(tiff) = describe_in(server, FIRST_VERSION).ok().and_then(|d| d.tiff) {
            self.described.tiff = Some(tiff);
        }
        let raw = self.asked(server, FIRST_VERSION, false, b, cell).map_err(|_| fault.clone())?;
        if raw.z.iter().all(|z| z.is_nan()) {
            return Ok(vec![raw]);
        }
        self.version = FIRST_VERSION;
        if std::mem::take(&mut self.averages) { Err(fault) } else { Ok(vec![raw]) }
    }
}

impl Grid {
    fn address(&self, server: &Server, version: &str, averages: bool, b: [f64; 4], cell: f64) -> String {
        let d = &self.described;
        let [x, y] = &d.labels;
        let base = ask(&plain(&server.form.url), version, "GetCoverage");
        let mut url = if version == FIRST_VERSION {
            let step = d.cell.map_or(cell, |own| cell.max(own));
            let format = d.tiff.as_deref().unwrap_or("GeoTIFF");
            format!("{base}&COVERAGE={}&CRS={}&BBOX={},{},{},{}&RESX={step}&RESY={step}&FORMAT={format}", d.id, d.crs, b[0], b[1], b[2], b[3])
        } else {
            format!("{base}&COVERAGEID={}&SUBSET={x}({},{})&SUBSET={y}({},{})&FORMAT={}", d.id, b[0], b[2], b[1], b[3], self.format)
        };
        if let Some(own) = d.cell.filter(|own| version != FIRST_VERSION && cell > own * 1.01) {
            url.push_str(&format!("&SCALEFACTOR={}", own / cell));
        }
        if version != FIRST_VERSION && averages {
            url.push_str("&INTERPOLATION=AVERAGE");
        }
        url
    }

    fn asked(&mut self, server: &Server, version: &str, averages: bool, b: [f64; 4], cell: f64) -> Result<Raw, Fault> {
        let body = self.fetched(server, version, averages, b, cell)?;
        let empty: Vec<f64> = self.nodata.iter().copied().chain(self.described.nodata).collect();
        let (mut raw, _) = geotiff::decode(&body, self.band, &empty).map_err(Fault::Failed)?;
        raw.names_empty |= self.described.nodata.is_some();
        Ok(raw)
    }

    fn fetched(&mut self, server: &Server, version: &str, averages: bool, b: [f64; 4], cell: f64) -> Result<Vec<u8>, Fault> {
        let url = self.address(server, version, averages, b, cell);
        let answer = self.ahead.remove(&url).unwrap_or_else(|| server.get(&url))?.body;
        let said = (!geotiff::is_tiff(&answer)).then(|| http::service_error(&String::from_utf8_lossy(&answer[..answer.len().min(1 << 16)]))).flatten();
        match (tiff_in(answer), said) {
            (Some(tiff), _) => Ok(tiff),
            (None, Some(said)) => Err(Fault::Failed(said)),
            (None, None) => Err(Fault::Failed(format!("WCS {} · {}", self.described.id, tr("gaf geen GeoTIFF terug", "returned no GeoTIFF")))),
        }
    }
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        let described = describe(server)?;
        let format = server.form.tiles.as_ref().and_then(|t| t.format.clone()).unwrap_or_else(|| "image/tiff".into());
        let described = Described { cell: described.cell.or(server.form.cell), ..described };
        Ok(Box::new(Grid { described, format, band: heights::band(server.form, server.layer), nodata: heights::nodata(server.form), version: VERSION, averages: true, ahead: HashMap::new() }))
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
        in_either_version(|version| offered(&text(server, &ask(&plain(&server.form.url), version, "GetCapabilities"))?))
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let d = describe(server)?;
        let extent = d.extent.and_then(|bbox| Area { crs: d.crs.clone(), bbox }.lonlat());
        Ok(Offered { name: d.id.clone(), title: d.id, crs: vec![d.crs.clone()], storage: Some(d.crs), extent, said: d.said, ..Offered::default() })
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}

fn offered(body: &str) -> Result<Vec<Offered>, Fault> {
    let doc = roxmltree::Document::parse(body).map_err(|e| Fault::Failed(format!("WCS GetCapabilities · {e}")))?;
    Ok(doc.descendants().filter(|n| matches!(n.tag_name().name(), "CoverageSummary" | "CoverageOfferingBrief")).filter_map(|n| {
        let name = named(n, "CoverageId").or_else(|| named(n, "Identifier")).or_else(|| named(n, "name")).and_then(|c| c.text())?.trim().to_owned();
        let title = named(n, "Title").or_else(|| named(n, "label")).and_then(|t| t.text()).unwrap_or_default().trim().to_owned();
        let corner = |b: roxmltree::Node, tag: &str| named(b, tag).and_then(|t| t.text()).map(numbers).filter(|v| v.len() >= 2);
        let extent = named(n, "WGS84BoundingBox").and_then(|b| {
            let lo = corner(b, "LowerCorner")?;
            let hi = corner(b, "UpperCorner")?;
            Some([lo[0], lo[1], hi[0], hi[1]])
        }).or_else(|| {
            let mut ends = named(n, "lonLatEnvelope")?.children().filter(|c| c.tag_name().name() == "pos").filter_map(|c| c.text()).map(numbers).filter(|v| v.len() >= 2);
            let (lo, hi) = (ends.next()?, ends.next()?);
            Some([lo[0], lo[1], hi[0], hi[1]])
        });
        Some(Offered { name, title, extent, ..Offered::default() })
    }).collect())
}
