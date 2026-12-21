use roxmltree::{Document, Node};

use super::file;
use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, End, Fault, Note, Offered, Part, Server, Session, Technique};

pub struct Reader;

const ATOM: &str = "http://www.w3.org/2005/Atom";
const GEORSS: &str = "http://www.georss.org/georss";
const DEEPEST: usize = 3;
const MOST_FILES: usize = 40;
const FILES: &[&str] = &["zip", "gml", "gpkg", "geojson", "kml", "kmz", "shp", "csv"];
const NOT_DATA: &[&str] = &["self", "describedby", "search", "related", "up", "via", "license"];

struct Link {
    href: String,
    rel: String,
    kind: String,
}

struct Entry {
    title: String,
    rights: String,
    links: Vec<Link>,
    crs: Vec<String>,
    around: Option<[f64; 4]>,
}

struct Feed {
    title: String,
    subtitle: String,
    rights: String,
    entries: Vec<Entry>,
}

struct Found {
    url: String,
    crs: Option<String>,
    said: String,
}

fn atom<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| c.tag_name().name() == name && c.tag_name().namespace() == Some(ATOM))
}

fn text_of(node: Node, name: &str) -> String {
    atom(node, name).map(|n| n.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default()
}

fn crs_of(term: &str) -> Option<String> {
    let lower = term.to_ascii_lowercase();
    let code = lower.split("/def/crs/epsg/").nth(1).and_then(|rest| rest.rsplit('/').next())
        .or_else(|| lower.strip_prefix("epsg:"))?;
    code.chars().all(|c| c.is_ascii_digit()).then(|| format!("EPSG:{code}"))
}

fn around(entry: Node) -> Option<[f64; 4]> {
    let shape = entry.children().find(|c| c.tag_name().namespace() == Some(GEORSS) && matches!(c.tag_name().name(), "polygon" | "box"))?;
    let numbers: Vec<f64> = shape.text()?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    if numbers.len() < 4 || numbers.len() % 2 == 1 {
        return None;
    }
    let (lats, lons): (Vec<f64>, Vec<f64>) = numbers.chunks(2).map(|p| (p[0], p[1])).unzip();
    let span = |v: &[f64]| v.iter().fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(*x), hi.max(*x)));
    let ((s, n), (w, e)) = (span(&lats), span(&lons));
    Some([w, s, e, n])
}

fn read_feed(text: &str) -> Result<Feed, String> {
    let document = Document::parse(text).map_err(|e| format!("Atom: {e}"))?;
    let root = document.root_element();
    if root.tag_name().name() != "feed" || root.tag_name().namespace() != Some(ATOM) {
        return Err(tr("geen Atom-feed", "not an Atom feed").into());
    }
    let entries = root.children().filter(|c| c.tag_name().name() == "entry" && c.tag_name().namespace() == Some(ATOM)).map(|entry| Entry {
        title: text_of(entry, "title"),
        rights: text_of(entry, "rights"),
        links: entry.children().filter(|c| c.tag_name().name() == "link" && c.tag_name().namespace() == Some(ATOM)).filter_map(|l| Some(Link {
            href: l.attribute("href")?.trim().to_owned(),
            rel: l.attribute("rel").unwrap_or("alternate").to_ascii_lowercase(),
            kind: l.attribute("type").unwrap_or_default().to_ascii_lowercase(),
        })).collect(),
        crs: entry.children().filter(|c| c.tag_name().name() == "category").filter_map(|c| c.attribute("term").and_then(crs_of)).collect(),
        around: around(entry),
    }).collect();
    Ok(Feed { title: text_of(root, "title"), subtitle: text_of(root, "subtitle"), rights: text_of(root, "rights"), entries })
}

fn suffix(href: &str) -> String {
    let path = href.split(['?', '#']).next().unwrap_or(href);
    path.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default()
}

fn is_file(link: &Link) -> bool {
    let ext = suffix(&link.href);
    FILES.contains(&ext.as_str()) || (ext != "xml" && ["zip", "gml", "geopackage", "geo+json"].iter().any(|k| link.kind.contains(k)))
}

fn is_feed(link: &Link) -> bool {
    !is_file(link) && (link.kind.contains("atom") || matches!(suffix(&link.href).as_str(), "xml" | "atom"))
}

fn meets(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

fn feed(server: &Server, url: &str) -> Result<Feed, Fault> {
    let fetched = server.get(url)?;
    read_feed(&http::decode_text(fetched.body)).map_err(|e| Fault::Failed(format!("{url} · {e}")))
}

fn lonlat(area: &Area) -> Option<[f64; 4]> {
    let t = Transformer::new(&area.crs, "EPSG:4326").ok()?;
    let [w, s, e, n] = area.bbox;
    let corners: Vec<[f64; 2]> = [[w, s], [e, s], [w, n], [e, n]].into_iter().filter_map(|p| t.probe(p).ok()).collect();
    (corners.len() == 4).then(|| [
        corners.iter().map(|p| p[0]).fold(f64::MAX, f64::min), corners.iter().map(|p| p[1]).fold(f64::MAX, f64::min),
        corners.iter().map(|p| p[0]).fold(f64::MIN, f64::max), corners.iter().map(|p| p[1]).fold(f64::MIN, f64::max),
    ])
}

fn walk(server: &Server, url: &str, area: Option<[f64; 4]>, depth: usize, first: bool, into: &mut Vec<Found>, said: &mut Vec<String>) -> Result<(), Fault> {
    let feed = feed(server, url)?;
    if depth == 0 {
        said.extend([feed.title.clone(), feed.subtitle.clone()].into_iter().filter(|s| !s.is_empty()));
        if !feed.rights.is_empty() {
            said.push(format!("{}: {}", tr("Rechten van de dienst", "Rights of the service"), feed.rights));
        }
    }
    let placed = feed.entries.iter().any(|e| e.around.is_some());
    for entry in &feed.entries {
        match (area, entry.around) {
            (Some(a), Some(b)) if !meets(a, b) => continue,
            (Some(_), None) if placed => {
                said.push(format!("{}: {}", tr("Zegt niet waar het ligt en is overgeslagen", "Does not say where it lies and was skipped"), entry.title));
                continue;
            }
            _ => {}
        }
        for link in entry.links.iter().filter(|l| !NOT_DATA.contains(&l.rel.as_str())) {
            if first && !into.is_empty() {
                return Ok(());
            }
            if is_file(link) {
                if into.iter().any(|f| f.url == link.href) {
                    continue;
                }
                let crs = match entry.crs.as_slice() {
                    [one] => Some(one.clone()),
                    many => many.iter().find(|c| link.href.contains(c.trim_start_matches("EPSG:"))).cloned(),
                };
                let rights = [&entry.rights, &feed.rights].into_iter().find(|r| !r.is_empty()).cloned().unwrap_or_default();
                let said = format!("{} · {}: {rights}", entry.title, tr("rechten", "rights"));
                into.push(Found { url: link.href.clone(), crs, said });
            } else if is_feed(link) && depth < DEEPEST && link.href != url {
                walk(server, &link.href, area, depth + 1, first, into, said)?;
            }
        }
    }
    Ok(())
}

fn chosen(server: &Server, found: Vec<Found>) -> Vec<Found> {
    let mut offered: Vec<String> = Vec::new();
    for crs in found.iter().filter_map(|f| f.crs.clone()) {
        if !offered.contains(&crs) {
            offered.push(crs);
        }
    }
    let wanted = server.form.crs.clone().map(|c| crs::normalize(&c))
        .or_else(|| server.area.as_ref().map(|a| crs::normalize(&a.crs)).filter(|c| offered.contains(c)))
        .or_else(|| offered.iter().find(|c| !crs::is_geographic(c)).cloned())
        .or_else(|| offered.first().cloned());
    match wanted {
        Some(wanted) => found.into_iter().filter(|f| f.crs.as_ref().is_none_or(|c| *c == wanted)).collect(),
        None => found,
    }
}

fn first_file(server: &Server, here: Option<&Area>) -> Result<(Found, String), Fault> {
    let (mut found, mut said) = (Vec::new(), Vec::new());
    walk(server, &server.form.url, here.and_then(lonlat), 0, true, &mut found, &mut said)?;
    let first = chosen(server, found).into_iter().next().ok_or_else(|| Fault::Failed(tr("deze feed noemt hier geen bestand", "this feed names no file here").into()))?;
    Ok((first, said.join("\n")))
}

struct Files<'a> {
    parts: Vec<file::Download<'a>>,
    crs: String,
}

impl Technique for Reader {
    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        let plain = address.split('#').next().unwrap_or(address).to_owned();
        let path = plain.split('?').next().unwrap_or(&plain).to_ascii_lowercase();
        if path.ends_with(".atom") || path.ends_with(".atom.xml") {
            return Some((plain, None));
        }
        let head = answer?.text;
        (head.contains("<feed") && head.contains(ATOM)).then_some((plain, None))
    }

    fn offer(&self, server: &Server, here: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let (first, said) = first_file(server, here)?;
        let offered = file::offered(server, &first.url, file::pattern).map_err(Fault::Failed)?;
        Ok(offered.into_iter().map(|o| Offered { said: format!("{said}\n{}\n{}", first.said, o.said), ..o }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, String> {
        let (first, said) = first_file(server, server.area.as_ref()).map_err(Fault::message)?;
        let described = file::described(server, &first.url)?;
        Ok(Offered {
            name: file::pattern(&described.name),
            title: file::pattern(&described.title),
            count: None,
            extent: None,
            said: format!("{said}\n{}\n{}", first.said, described.said),
            ..described
        })
    }

    fn open<'a>(&self, server: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, String> {
        server.objects_only()?;
        let area = server.area.as_ref().ok_or_else(|| tr("Een Atom-feed levert per gebied; geef een gebied.", "An Atom feed delivers per area; give an area."))?;
        let around = lonlat(area).ok_or_else(|| format!("{} · {}", area.crs, tr("het gebied is niet in lengte en breedte om te zetten", "the area cannot be turned into longitude and latitude")))?;
        let (mut found, mut said) = (Vec::new(), Vec::new());
        walk(server, &server.form.url, Some(around), 0, false, &mut found, &mut said).map_err(Fault::message)?;
        let found = chosen(server, found);
        if found.is_empty() {
            return Err(tr("Deze feed noemt geen bestand dat dit gebied raakt.", "This feed names no file that touches this area.").into());
        }
        if found.len() > MOST_FILES {
            return Err(format!("{} {} {MOST_FILES}.", found.len(), tr("bestanden van deze feed raken het gebied; maak het gebied kleiner, tot hoogstens", "files of this feed touch the area; make the area smaller, to at most")));
        }
        let parts = found.iter().map(|f| file::downloaded(server, &f.url)).collect::<Result<Vec<_>, _>>()?;
        let crs = parts[0].crs().to_owned();
        if let Some(other) = parts.iter().map(|p| p.crs()).find(|c| crs::normalize(c) != crs::normalize(&crs)) {
            return Err(format!("{crs} · {other} · {}", tr("de bestanden in dit gebied staan in verschillende stelsels; zet crs in het formulier", "the files in this area are in different systems; set crs in the form")));
        }
        Ok(Box::new(Files { parts, crs }))
    }
}

impl Session for Files<'_> {
    fn crs(&self) -> &str {
        &self.crs
    }

    fn north_first(&self) -> bool {
        self.parts.first().is_some_and(|p| p.north_first())
    }

    fn fetch(&mut self, bbox: [f64; 4], room: u64) -> Part {
        let mut whole = Part { features: Vec::new(), matched: Some(0), end: End::All };
        for part in &mut self.parts {
            let got = part.fetch(bbox, room.saturating_sub(whole.features.len() as u64));
            whole.matched = whole.matched.zip(got.matched).map(|(a, b)| a + b);
            whole.features.extend(got.features);
            if got.end != End::All {
                whole.end = got.end;
                if matches!(whole.end, End::Failed(_) | End::Cancelled) {
                    break;
                }
            }
        }
        whole
    }

    fn notes(&self) -> Vec<Note> {
        self.parts.iter().flat_map(Session::notes).collect()
    }
}
