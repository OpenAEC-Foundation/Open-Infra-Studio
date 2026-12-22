use std::collections::{BTreeSet, HashMap};

use serde_json::Value as Json;

use super::geotiff::Cog;
use crate::gis::crs::{self, Transformer};
use crate::gis::http::{self, Caller};
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::heights::{self, Coverage, Grids, Raw};

pub struct Reader;

const OPEN: usize = 24;
const ITEMS: usize = 400;

enum Locator {
    File(String),
    Pattern { template: String, span: f64, index: Option<Index> },
    Stac { items: String },
    Catalogue { collection: String, items: Option<Vec<Item>> },
}

struct Index {
    url: String,
    names: Option<Vec<String>>,
}

impl Index {
    fn find(&mut self, server: &Server, pattern: &str) -> Result<Vec<String>, Fault> {
        let names = match &mut self.names {
            Some(names) => names,
            unread => {
                let text = http::decode_text(server.get(&self.url)?.body);
                let mut names: Vec<String> = text.split(|c: char| c.is_whitespace() || "\"'<>/=,;".contains(c)).filter(|n| is_file(n)).map(str::to_owned).collect();
                names.sort_unstable();
                names.dedup();
                unread.insert(names)
            }
        };
        let (folder, name) = pattern.rsplit_once('/').unwrap_or(("", pattern));
        let (start, end) = name.split_once('*').unwrap_or((name, ""));
        let from = names.partition_point(|n| n.as_str() < start);
        let mut found: Vec<String> = names[from..].iter().take_while(|n| n.starts_with(start))
            .filter(|n| n.len() >= start.len() + end.len() && n.ends_with(end))
            .map(|n| format!("{folder}/{n}")).collect();
        found.reverse();
        Ok(found)
    }
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
struct Item {
    bbox: [f64; 4],
    when: String,
    href: String,
}

const FETCHERS: usize = 16;

fn chosen<'a>(item: &'a Json, asset: &std::collections::BTreeMap<String, Json>) -> Option<&'a str> {
    let assets = item["assets"].as_object()?;
    let found = match asset.get("key").and_then(Json::as_str) {
        Some(key) => assets.get(key),
        None => assets.values().find(|a| wanted(a, asset)),
    };
    found.and_then(|a| a["href"].as_str())
}

fn when(item: &Json) -> String {
    let p = &item["properties"];
    p["datetime"].as_str().or(p["end_datetime"].as_str()).unwrap_or_default().to_owned()
}

fn catalogued(caller: &Caller, collection: &Json, url: &str, asset: &std::collections::BTreeMap<String, Json>) -> Result<Vec<Item>, Fault> {
    let links: Vec<String> = collection["links"].as_array().into_iter().flatten().filter(|l| l["rel"] == "item").filter_map(|l| l["href"].as_str()).filter_map(|h| http::joined(url, h)).collect();
    let store = crate::gis::servers::config_dir().join("catalogues");
    let stamp = format!("{}|{}|{}|{}", url, collection["updated"].as_str().unwrap_or_default(), links.len(), serde_json::to_string(asset).unwrap_or_default());
    let file = store.join(format!("{:016x}.json", {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        stamp.hash(&mut h);
        h.finish()
    }));
    if let Some(kept) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Vec<Item>>(&b).ok()) {
        return Ok(kept);
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = std::sync::Mutex::new(Vec::new());
    let failed = std::sync::Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..FETCHERS.min(links.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(link) = links.get(i) else { break };
                match caller.get_json(link) {
                    Ok(item) => {
                        let bbox = item["bbox"].as_array().map(|b| b.iter().filter_map(Json::as_f64).collect::<Vec<_>>()).filter(|b| b.len() >= 4);
                        if let (Some(b), Some(href)) = (bbox, chosen(&item, asset).and_then(|h| http::joined(link, h)).map(|h| caller.without_key(&h))) {
                            let (west, south, east, north) = if b.len() >= 6 { (b[0], b[1], b[3], b[4]) } else { (b[0], b[1], b[2], b[3]) };
                            found.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(Item { bbox: [west, south, east, north], when: when(&item), href });
                        }
                    }
                    Err(e) => {
                        failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e.told(|says| format!("{link} · {says}")));
                        break;
                    }
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return Err(e.into());
    }
    let mut items = found.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    items.sort_by(|a, b| a.href.cmp(&b.href));
    if std::fs::create_dir_all(&store).is_ok() {
        let _ = std::fs::write(&file, serde_json::to_vec(&items).unwrap_or_default());
    }
    Ok(items)
}

fn edge(spec: &str, value: f64) -> String {
    let (spec, divisor) = spec.split_once('/').map_or((spec, 1.0), |(s, d)| (s, d.parse().unwrap_or(1.0)));
    let value = value / divisor;
    let letters: String = spec.chars().take_while(char::is_ascii_alphabetic).collect();
    let width: usize = spec[letters.len()..].parse().unwrap_or(0);
    let hemisphere = match letters.as_str() {
        "ns" | "NS" | "ew" | "EW" => {
            let mut l = letters.chars();
            let (positive, negative) = (l.next().unwrap_or('n'), l.next().unwrap_or('s'));
            Some(if value >= 0.0 { positive } else { negative })
        }
        _ => None,
    };
    let magnitude = if hemisphere.is_some() { value.abs() } else { value };
    let number = if (magnitude - magnitude.round()).abs() < 1e-9 { format!("{:0width$}", magnitude.round() as i64, width = width) } else { format!("{magnitude}") };
    format!("{}{number}", hemisphere.map(String::from).unwrap_or_default())
}

pub fn fill(template: &str, west: f64, south: f64, span: f64) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}') else { break };
        let inner = &rest[open + 1..open + close];
        let (name, spec) = inner.split_once(':').unwrap_or((inner, ""));
        let value = match name {
            "west" => Some(west),
            "south" => Some(south),
            "east" => Some(west + span),
            "north" => Some(south + span),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(&edge(spec, v)),
            None => out.push_str(&rest[open..=open + close]),
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    out
}

fn patterned(url: &str) -> bool {
    ["{west", "{south", "{east", "{north"].iter().any(|p| url.contains(p))
}

fn catalogue(url: &str) -> bool {
    url.split('?').next().unwrap_or(url).to_ascii_lowercase().ends_with(".json")
}

fn is_file(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".tif") || path.ends_with(".tiff")
}

fn wanted(asset: &Json, choice: &std::collections::BTreeMap<String, Json>) -> bool {
    let media = asset["type"].as_str().unwrap_or_default().to_ascii_lowercase();
    let tiff = media.contains("tiff") || asset["href"].as_str().is_some_and(is_file);
    tiff && choice.iter().filter(|(k, _)| k.as_str() != "key").all(|(k, v)| match (asset.get(k), v) {
        (Some(a), Json::Number(n)) => a.as_f64().zip(n.as_f64()).is_some_and(|(a, n)| (a - n).abs() < 1e-9),
        (Some(a), v) => a == v,
        (None, _) => false,
    })
}

struct Files {
    locator: Locator,
    crs: String,
    cell: Option<f64>,
    band: u32,
    nodata: Vec<f64>,
    asset: std::collections::BTreeMap<String, Json>,
    open: HashMap<String, Cog>,
    order: Vec<String>,
    absent: BTreeSet<String>,
    said: String,
}

impl Files {
    fn urls(&mut self, server: &Server, b: [f64; 4]) -> Result<Vec<String>, Fault> {
        match &mut self.locator {
            Locator::File(url) => Ok(vec![url.clone()]),
            Locator::Pattern { template, span, index } => {
                let span = *span;
                let (i0, i1) = ((b[0] / span).floor() as i64, ((b[2] / span).ceil() as i64 - 1).max((b[0] / span).floor() as i64));
                let (j0, j1) = ((b[1] / span).floor() as i64, ((b[3] / span).ceil() as i64 - 1).max((b[1] / span).floor() as i64));
                if (i1 - i0 + 1) * (j1 - j0 + 1) > ITEMS as i64 {
                    return Err(Fault::Failed(format!("{} {}", (i1 - i0 + 1) * (j1 - j0 + 1), tr("bestanden is te veel voor één keer", "files is too many at once"))));
                }
                let mut urls = Vec::new();
                for j in j0..=j1 {
                    for i in i0..=i1 {
                        let url = fill(template, i as f64 * span, j as f64 * span, span);
                        match index {
                            Some(index) => urls.extend(index.find(server, &url)?),
                            None => urls.push(url),
                        }
                    }
                }
                Ok(urls)
            }
            Locator::Catalogue { collection, items } => {
                if items.is_none() {
                    let answer = server.json(collection)?;
                    *items = Some(catalogued(server.caller(), &answer, collection, &self.asset)?);
                }
                crs::ensure(&self.crs).map_err(Fault::Failed)?;
                let to_ll = Transformer::new(&self.crs, "EPSG:4326").map_err(Fault::Failed)?;
                let ll = envelope(b, &to_ll).map_err(Fault::Failed)?;
                let mut found: Vec<&Item> = items.iter().flatten().filter(|i| i.bbox[0] <= ll[2] && i.bbox[2] >= ll[0] && i.bbox[1] <= ll[3] && i.bbox[3] >= ll[1]).collect();
                if found.len() > ITEMS {
                    return Err(Fault::Failed(format!("{} {}", found.len(), tr("bestanden is te veel voor één keer", "files is too many at once"))));
                }
                found.sort_by(|a, b| b.when.cmp(&a.when));
                Ok(found.into_iter().map(|i| i.href.clone()).collect())
            }
            Locator::Stac { items } => {
                crs::ensure(&self.crs).map_err(Fault::Failed)?;
                let to_ll = Transformer::new(&self.crs, "EPSG:4326").map_err(Fault::Failed)?;
                let ll = envelope(b, &to_ll).map_err(Fault::Failed)?;
                let mut next = Some(http::with_params(items, &[("bbox", format!("{},{},{},{}", ll[0], ll[1], ll[2], ll[3])), ("limit", "100".into())]));
                let mut found: Vec<(String, String)> = Vec::new();
                while let Some(url) = next.take() {
                    let page = server.json(&url)?;
                    for item in page["features"].as_array().into_iter().flatten() {
                        let when = item["properties"]["datetime"].as_str().or(item["properties"]["end_datetime"].as_str()).unwrap_or_default().to_owned();
                        let assets = item["assets"].as_object().into_iter().flatten();
                        let chosen = match self.asset.get("key").and_then(Json::as_str) {
                            Some(key) => assets.filter(|(k, _)| k.as_str() == key).map(|(_, a)| a).next(),
                            None => assets.map(|(_, a)| a).find(|a| wanted(a, &self.asset)),
                        };
                        if let Some(href) = chosen.and_then(|a| a["href"].as_str()) {
                            found.push((when, href.to_owned()));
                        }
                    }
                    next = page["links"].as_array().into_iter().flatten().find(|l| l["rel"] == "next").and_then(|l| l["href"].as_str()).map(str::to_owned);
                    if found.len() > ITEMS {
                        return Err(Fault::Failed(format!("{} {}", found.len(), tr("bestanden is te veel voor één keer", "files is too many at once"))));
                    }
                }
                found.sort_by(|a, b| b.0.cmp(&a.0));
                Ok(found.into_iter().map(|(_, href)| href).collect())
            }
        }
    }

    fn cog(&mut self, server: &Server, url: &str) -> Result<Option<&mut Cog>, Fault> {
        if self.absent.contains(url) {
            return Ok(None);
        }
        if !self.open.contains_key(url) {
            match Cog::open(server.caller(), url) {
                Ok(cog) => {
                    if self.order.len() >= OPEN {
                        let old = self.order.remove(0);
                        self.open.remove(&old);
                    }
                    self.order.push(url.to_owned());
                    self.open.insert(url.to_owned(), cog);
                }
                Err(e) if e.is_missing() => {
                    self.absent.insert(url.to_owned());
                    return Ok(None);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(self.open.get_mut(url))
    }
}

impl Coverage for Files {
    fn crs(&self) -> String {
        self.crs.clone()
    }

    fn cell(&self) -> Option<f64> {
        self.cell
    }

    fn missing(&self) -> usize {
        self.absent.len()
    }

    fn said(&self) -> String {
        self.said.clone()
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let mut pieces = Vec::new();
        let (band, nodata) = (self.band, self.nodata.clone());
        for url in self.urls(server, b)? {
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let Some(cog) = self.cog(server, &url)? else { continue };
            let raw = cog.read(b, cell, band, &nodata).map_err(|e| Fault::Failed(format!("{url} · {e}")))?;
            if raw.at.w > 0 {
                pieces.push(raw);
            }
        }
        Ok(pieces)
    }
}

fn files(server: &Server) -> Result<Files, Fault> {
    let form = server.form;
    let url = form.url.clone();
    let asset = server.layer.asset.clone();
    let mut files = Files { locator: Locator::File(url.clone()), crs: form.crs.clone().unwrap_or_default(), cell: form.cell, band: heights::band(form, server.layer), nodata: heights::nodata(form), asset, open: HashMap::new(), order: Vec::new(), absent: BTreeSet::new(), said: String::new() };
    if patterned(&url) {
        let span = form.tiles.as_ref().and_then(|t| t.span).filter(|s| *s > 0.0).ok_or_else(|| Fault::Failed(format!("tiles.span · {}", tr("de breedte van één bestand in het stelsel van crs, bij een adres met {west}/{south}", "the width of one file in the CRS of crs, with an address holding {west}/{south}"))))?;
        if form.crs.is_none() {
            return Err(Fault::Failed(format!("crs · {}", tr("het stelsel waarin {west} en {south} staan", "the CRS {west} and {south} are given in"))));
        }
        if let Some((_, unknown)) = fill(&url, 0.0, 0.0, span).split_once('{') {
            return Err(Fault::Failed(format!("url · «{{{unknown}» · {}", tr("ken ik niet; geef {west}, {south}, {east} of {north}, zo nodig als {west:/1000}", "is not known; give {west}, {south}, {east} or {north}, if need be as {west:/1000}"))));
        }
        let index = form.tiles.as_ref().and_then(|t| t.index.clone()).map(|url| Index { url, names: None });
        files.locator = Locator::Pattern { template: url, span, index };
    } else if catalogue(&url) {
        let collection = server.json(&url)?;
        if files.crs.is_empty() {
            files.crs = collection["summaries"]["proj:epsg"][0].as_u64().or_else(|| collection["proj:epsg"].as_u64()).map(|c| format!("EPSG:{c}")).unwrap_or_default();
        }
        if files.cell.is_none() {
            files.cell = ["gsd", "eo:gsd"].iter().find_map(|k| collection.get(*k).and_then(Json::as_f64));
        }
        files.said = crate::sources::fetch::said(&collection);
        files.locator = Locator::Catalogue { collection: url.clone(), items: None };
    } else if !is_file(&url) {
        let root = url.trim_end_matches('/');
        let collection = server.json(&format!("{root}/collections/{}", server.layer.name))?;
        if files.crs.is_empty() {
            files.crs = collection["summaries"]["proj:epsg"][0].as_u64().map(|c| format!("EPSG:{c}")).unwrap_or_default();
        }
        if files.cell.is_none() {
            let gsd = |at: &Json| ["gsd", "eo:gsd"].iter().find_map(|k| at.get(*k).cloned());
            let asked = serde_json::to_value(&server.layer.asset).unwrap_or_default();
            files.cell = gsd(&asked).and_then(|g| g.as_f64()).or_else(|| gsd(&collection["summaries"]).and_then(|g| g.as_array().and_then(|g| g.iter().filter_map(Json::as_f64).reduce(f64::min))));
        }
        files.said = crate::sources::fetch::said(&collection);
        let items = collection["links"].as_array().into_iter().flatten().find(|l| l["rel"] == "items").and_then(|l| l["href"].as_str()).map_or_else(|| format!("{root}/collections/{}/items", server.layer.name), str::to_owned);
        files.locator = Locator::Stac { items };
    }
    if files.crs.is_empty() || files.cell.is_none() {
        if let Locator::File(url) = &files.locator {
            let cog = Cog::open(server.caller(), url)?;
            if files.crs.is_empty() {
                files.crs = cog.georef.crs.clone().unwrap_or_default();
            }
            files.cell = files.cell.or(Some(cog.georef.lattice.dx));
            files.open.insert(url.clone(), cog);
            files.order.push(url.clone());
        }
    }
    if files.crs.is_empty() {
        return Err(Fault::Failed(format!("crs · {}", tr("het bestand noemt geen stelsel; vul crs in", "the file names no CRS; fill in crs"))));
    }
    Ok(files)
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        Ok(Box::new(files(server)?))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("cog · {}", tr("levert hoogtes, geen objecten; zet delivery op heights", "delivers heights, not objects; set delivery to heights")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        if is_file(address) || patterned(address) {
            return Some((address.to_owned(), Some("file".to_owned())));
        }
        if answer.is_some_and(|a| a.text.starts_with("II*\0") || a.text.starts_with("MM\0*")) {
            return Some((address.to_owned(), Some("file".to_owned())));
        }
        let stac = answer.is_some_and(|a| a.json.get("stac_version").is_some());
        stac.then(|| {
            let root = address.split("/collections/").next().unwrap_or(address).trim_end_matches('/').to_owned();
            let collection = address.split("/collections/").nth(1).map(|c| c.split(['/', '?']).next().unwrap_or(c).to_owned());
            (root, collection)
        })
    }

    fn offer(&self, server: &Server, _: Option<&Area>) -> Result<Vec<Offered>, Fault> {
        let url = &server.form.url;
        if is_file(url) || patterned(url) {
            return Ok(vec![Offered { name: "file".into(), title: url.clone(), ..Offered::default() }]);
        }
        let root = url.trim_end_matches('/');
        let listed = server.json(&format!("{root}/collections"))?;
        Ok(listed["collections"].as_array().into_iter().flatten().filter_map(|c| {
            let name = c["id"].as_str()?.to_owned();
            let b = c["extent"]["spatial"]["bbox"][0].as_array().map(|v| v.iter().filter_map(Json::as_f64).collect::<Vec<_>>());
            Some(Offered {
                name,
                title: c["title"].as_str().unwrap_or_default().to_owned(),
                description: server.clean(c["description"].as_str().unwrap_or_default()).chars().take(400).collect(),
                extent: b.filter(|b| b.len() >= 4).map(|b| [b[0], b[1], b[2], b[3]]),
                ..Offered::default()
            })
        }).collect())
    }

    fn describe(&self, server: &Server) -> Result<Offered, Fault> {
        let files = files(server)?;
        Ok(Offered { name: server.layer.name.clone(), crs: vec![files.crs.clone()], storage: Some(files.crs.clone()), said: files.said, ..Offered::default() })
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}
