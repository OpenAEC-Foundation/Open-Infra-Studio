use std::collections::{BTreeSet, HashMap};

use serde_json::Value as Json;

use super::file;
use super::geotiff::Cog;
use crate::gis::crs::{self, Transformer};
use crate::gis::downloads;
use crate::gis::http::{self, Caller};
use crate::gis::rasterbestand;
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::heights::{self, Coarser, Coverage, Grids, Lattice, Raw};
use crate::sources::{form, sheets};

pub struct Reader;

const OPEN: usize = 24;
const ITEMS: usize = 400;

enum Locator {
    File(String),
    Pattern { template: String, span: f64, origin: [f64; 2], index: Option<Index> },
    Stac { items: String },
    Catalogue { collection: String, items: Option<Vec<Item>> },
    Sheets { asked: form::Sheets, index: sheets::Index },
}

const ASC_HEADER_LINES: usize = 6;

enum Grid {
    Cog(Box<Cog>),
    Whole(Raw),
}

impl Grid {
    fn on_disk(file: &file::GridFile) -> Result<Grid, Fault> {
        let path = &file.path;
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
        let text = || std::fs::read(path).map(http::decode_text).map_err(|e| Fault::Failed(format!("{name} · {e}")));
        if file.ending == "asc" {
            let text = text()?;
            let grid = rasterbestand::read_asc(&text).map_err(|e| Fault::Failed(format!("{name} · {e}")))?;
            let names_empty = text.lines().take(ASC_HEADER_LINES).any(|line| line.trim_start().to_ascii_lowercase().starts_with("nodata_value"));
            return Ok(Grid::Whole(Raw { at: Lattice { x0: grid.x0, y1: grid.y1, dx: grid.cell, dy: grid.cell, w: grid.w, h: grid.h }, z: grid.z, names_empty }));
        }
        if file.ending == "xyz" {
            return Ok(Grid::Whole(points_as_grid(&text()?).map_err(|e| Fault::Failed(format!("{name} · {e}")))?));
        }
        Ok(Grid::Cog(Box::new(Cog::on_disk(path)?)))
    }

    fn lattice(&self) -> Lattice {
        match self {
            Grid::Cog(cog) => cog.georef.lattice,
            Grid::Whole(raw) => raw.at,
        }
    }

    fn cell(&self) -> f64 {
        self.lattice().dx
    }

    fn extent(&self) -> [f64; 4] {
        self.lattice().bbox()
    }

    fn crs(&self) -> Option<&String> {
        match self {
            Grid::Cog(cog) => cog.georef.crs.as_ref(),
            Grid::Whole(_) => None,
        }
    }

    fn read(&mut self, b: [f64; 4], cell: f64, band: u32, nodata: &[f64]) -> Result<Raw, String> {
        match self {
            Grid::Cog(cog) => cog.read(b, cell, band, nodata),
            Grid::Whole(raw) => {
                let mut part = cut(raw, b);
                part.z.iter_mut().filter(|z| nodata.contains(&f64::from(**z))).for_each(|z| *z = f32::NAN);
                Ok(part)
            }
        }
    }
}

fn cut(raw: &Raw, b: [f64; 4]) -> Raw {
    let l = raw.at;
    let span = |from: f64, to: f64, most: usize| {
        let first = (from.floor().max(0.0) as usize).min(most);
        first..((to.floor() + 1.0).clamp(0.0, most as f64) as usize).max(first)
    };
    let columns = span((b[0] - l.x0) / l.dx, (b[2] - l.x0) / l.dx, l.w);
    let rows = span((l.y1 - b[3]) / l.dy, (l.y1 - b[1]) / l.dy, l.h);
    let at = Lattice { x0: l.x0 + columns.start as f64 * l.dx, y1: l.y1 - rows.start as f64 * l.dy, w: columns.len(), h: rows.len(), ..l };
    Raw { at, z: rows.flat_map(|r| &raw.z[r * l.w + columns.start..r * l.w + columns.end]).copied().collect(), names_empty: raw.names_empty }
}

pub(super) fn point(line: &str) -> Option<[f64; 3]> {
    let mut numbers = line.split(|c: char| c.is_whitespace() || c == ';' || c == ',').filter(|n| !n.is_empty()).map_while(|n| n.parse().ok());
    Some([numbers.next()?, numbers.next()?, numbers.next()?])
}

fn points_as_grid(text: &str) -> Result<Raw, String> {
    const MOST_CELLS: f64 = 1e8;
    let mut points: Vec<[f64; 3]> = Vec::new();
    for (at, line) in text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
        match point(line) {
            Some(place) => points.push(place),
            _ if at == 0 => {}
            _ => return Err(format!("{} {}: «{line}»", tr("regel", "line"), at + 1)),
        }
    }
    let side = |axis: usize| {
        let mut values: Vec<f64> = points.iter().map(|p| p[axis]).collect();
        values.sort_unstable_by(f64::total_cmp);
        let step = values.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 1e-6).fold(f64::MAX, f64::min);
        let (low, high) = values.first().zip(values.last()).map_or((0.0, 0.0), |(a, b)| (*a, *b));
        (low, high, step, ((high - low) / step).round() + 1.0)
    };
    let ((west, _, dx, w), (_, north, dy, h)) = (side(0), side(1));
    if dx == f64::MAX || dy == f64::MAX || w * h > MOST_CELLS {
        return Err(tr("deze punten vormen geen raster", "these points form no grid").into());
    }
    let at = Lattice { x0: west - dx / 2.0, y1: north + dy / 2.0, dx, dy, w: w as usize, h: h as usize };
    let mut z = vec![f32::NAN; at.w * at.h];
    for [x, y, height] in points {
        let (column, row) = ((x - west) / dx, (north - y) / dy);
        if (column - column.round()).abs() > 0.05 || (row - row.round()).abs() > 0.05 {
            return Err(tr("deze punten vormen geen raster", "these points form no grid").into());
        }
        z[row.round() as usize * at.w + column.round() as usize] = height as f32;
    }
    let leaves_out_empty = z.iter().any(|z| z.is_nan());
    Ok(Raw { at, z, names_empty: leaves_out_empty })
}

fn is_grid(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    is_file(url) || [".zip", ".asc", ".xyz", ".gz"].iter().any(|end| path.ends_with(end))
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
                let mut names: Vec<String> = text.split(|c: char| c.is_whitespace() || "\"'<>/=,;".contains(c)).filter(|n| is_grid(n)).map(str::to_owned).collect();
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
    let mut items = Vec::new();
    downloads::side_by_side(downloads::CONNECTIONS, links, |link| caller.get_json(link), |link, answer| -> Result<Vec<String>, Fault> {
        let item = answer.map_err(|e| e.told(|says| format!("{link} · {says}")))?;
        let bbox = item["bbox"].as_array().map(|b| b.iter().filter_map(Json::as_f64).collect::<Vec<_>>());
        let bbox = match bbox.as_deref() {
            Some([west, south, _, east, north, _, ..]) => Some([*west, *south, *east, *north]),
            Some([west, south, east, north]) => Some([*west, *south, *east, *north]),
            _ => None,
        };
        let href = chosen(&item, asset).and_then(|h| http::joined(&link, h)).map(|h| caller.without_key(&h));
        items.extend(bbox.zip(href).map(|(bbox, href)| Item { bbox, when: when(&item), href }));
        Ok(Vec::new())
    })?;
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
    open: HashMap<String, Vec<Grid>>,
    order: Vec<String>,
    absent: BTreeSet<String>,
    sheets: HashMap<String, sheets::Link>,
    said: String,
}

impl Files {
    fn urls(&mut self, server: &Server, b: [f64; 4]) -> Result<Vec<String>, Fault> {
        match &mut self.locator {
            Locator::File(url) => Ok(vec![url.clone()]),
            Locator::Sheets { asked, index } => {
                let links = index.touching(server, asked, b)?;
                self.sheets.extend(links.iter().map(|link| (link.url.clone(), link.clone())));
                Ok(links.into_iter().map(|link| link.url).collect())
            }
            Locator::Pattern { template, span, origin, index } => {
                let (span, [x0, y0]) = (*span, *origin);
                let b = [b[0] - x0, b[1] - y0, b[2] - x0, b[3] - y0];
                let (i0, i1) = ((b[0] / span).floor() as i64, ((b[2] / span).ceil() as i64 - 1).max((b[0] / span).floor() as i64));
                let (j0, j1) = ((b[1] / span).floor() as i64, ((b[3] / span).ceil() as i64 - 1).max((b[1] / span).floor() as i64));
                if (i1 - i0 + 1) * (j1 - j0 + 1) > ITEMS as i64 {
                    return Err(Fault::Failed(format!("{} {}", (i1 - i0 + 1) * (j1 - j0 + 1), tr("bestanden is te veel voor één keer", "files is too many at once"))));
                }
                let mut urls = Vec::new();
                for j in j0..=j1 {
                    for i in i0..=i1 {
                        let url = fill(template, x0 + i as f64 * span, y0 + j as f64 * span, span);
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

    fn grids(&mut self, server: &Server, url: &str) -> Result<Option<&mut Vec<Grid>>, Fault> {
        if self.absent.contains(url) {
            return Ok(None);
        }
        if !self.open.contains_key(url) {
            let grids = if is_file(url) {
                let cog = server.unless_silent(|| match Cog::open(server.caller(), url) {
                    Err(e) if e.is_missing() => Ok(None),
                    cog => Ok(Some(cog?)),
                });
                cog.map_err(Some).and_then(|cog| cog.ok_or(None)).map(|cog| vec![Grid::Cog(Box::new(cog))])
            } else {
                let kept = file::grids(server, url).and_then(|files| {
                    let grids = files.iter().map(Grid::on_disk).collect::<Result<Vec<_>, _>>()?;
                    beside_each_other(&files, &grids).map(|()| grids)
                });
                kept.map_err(|e| Some(e).filter(|e| !matches!(e, Fault::Answered { status: 404 | 410, .. })))
            };
            match grids {
                Ok(grids) => {
                    if self.order.len() >= OPEN {
                        let old = self.order.remove(0);
                        self.open.remove(&old);
                    }
                    self.order.push(url.to_owned());
                    self.open.insert(url.to_owned(), grids);
                }
                Err(None) => {
                    self.absent.insert(url.to_owned());
                    return Ok(None);
                }
                Err(Some(fault)) => return Err(fault),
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

    fn coarser(&self) -> Coarser {
        Coarser::Picked
    }

    fn missing(&self) -> usize {
        self.absent.len()
    }

    fn said(&self) -> String {
        self.said.clone()
    }

    fn read(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let mut pieces = Vec::new();
        let mut elsewhere: Option<Turned> = None;
        let (band, nodata, own) = (self.band, self.nodata.clone(), crs::normalize(&self.crs));
        let metres_per_height = heights::metres_per_height(server.form, server.layer).unwrap_or(1.0);
        for url in self.urls(server, b)? {
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let sheet = self.sheets.get(&url).cloned();
            for grid in self.grids(server, &url)?.into_iter().flatten() {
                let its = sheet.as_ref().and_then(|sheet| sheet.crs.as_ref().or(grid.crs())).map(|c| crs::normalize(c)).filter(|c| *c != own);
                if its.is_none() && sheet.as_ref().is_some_and(|sheet| !file::meets(Some(sheet.extent), grid.extent())) {
                    return Err(Fault::Failed(format!("{url} · {}", tr("dit blad ligt niet waar de index het aanwijst; noem het stelsel van de bladen in sheets.sheet_crs", "this sheet does not lie where the index points; name the system of the sheets in sheets.sheet_crs"))));
                }
                if let Some(before) = elsewhere.take_if(|turned| its.as_ref() != Some(&turned.its)) {
                    pieces.extend(before.back(b, cell, metres_per_height)?);
                }
                let (into, b, cell) = match its {
                    None => (&mut pieces, b, cell),
                    Some(its) => {
                        let turned = match &mut elsewhere {
                            Some(going_on) => going_on,
                            none => none.insert(Turned::between(&own, its, b, cell)?),
                        };
                        (&mut turned.raws, turned.b, turned.cell)
                    }
                };
                let raw = grid.read(b, cell, band, &nodata).map_err(|e| Fault::Failed(format!("{url} · {e}")))?;
                if raw.at.w > 0 && raw.at.h > 0 {
                    into.push(raw);
                }
            }
        }
        if let Some(last) = elsewhere {
            pieces.extend(last.back(b, cell, metres_per_height)?);
        }
        Ok(pieces)
    }
}

fn beside_each_other(files: &[file::GridFile], grids: &[Grid]) -> Result<(), Fault> {
    let size = |b: [f64; 4]| (b[2] - b[0]) * (b[3] - b[1]);
    for (n, one) in grids.iter().enumerate() {
        for (m, other) in grids.iter().enumerate().skip(n + 1) {
            let (a, b) = (one.extent(), other.extent());
            if file::overlap(a, b).is_some_and(|shared| size(shared) > size(a).min(size(b)) / 2.0) {
                return Err(Fault::Failed(format!("{}, {} · {}", files[n].name, files[m].name,
                    tr("deze hoogtes liggen op dezelfde plek; zeg in layers[].name welk bestand het is, zoals *_dtm.tif", "these heights lie on the same place; say in layers[].name which file it is, such as *_dtm.tif"))));
            }
        }
    }
    Ok(())
}

struct Turned {
    its: String,
    to_sheet: Transformer,
    from_sheet: Transformer,
    b: [f64; 4],
    cell: f64,
    raws: Vec<Raw>,
}

impl Turned {
    fn between(own: &str, its: String, b: [f64; 4], cell: f64) -> Result<Turned, Fault> {
        crs::ensure(own)?;
        crs::ensure(&its)?;
        let (to_sheet, from_sheet) = (Transformer::new(own, &its)?, Transformer::new(&its, own)?);
        let around = envelope(b, &to_sheet)?;
        let [x, y] = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
        let (at, east, north) = (to_sheet.apply([x, y])?, to_sheet.apply([x + cell, y])?, to_sheet.apply([x, y + cell])?);
        let cell = (east[0] - at[0]).hypot(east[1] - at[1]).min((north[0] - at[0]).hypot(north[1] - at[1])) * 1.001;
        let margin = 2.0 * cell;
        Ok(Turned { its, to_sheet, from_sheet, b: [around[0] - margin, around[1] - margin, around[2] + margin, around[3] + margin], cell, raws: Vec::new() })
    }

    fn back(self, b: [f64; 4], cell: f64, metres_per_height: f64) -> Result<Option<Raw>, Fault> {
        let metres_per_unit = crs::metres_per_unit(&self.its).unwrap_or(f64::INFINITY);
        let raws: Vec<Raw> = self.raws.into_iter().map(|raw| raw.without_voids(metres_per_height, metres_per_unit)).collect();
        let mut filled = Vec::new();
        for raw in &raws {
            let [w, s, e, n] = envelope(raw.at.bbox(), &self.from_sheet)?;
            filled.push([w - cell, s - cell, e + cell, n + cell]);
        }
        let Some(b) = filled.into_iter().reduce(file::around_both).and_then(|filled| file::overlap(filled, b)) else { return Ok(None) };
        let (x0, y1) = ((b[0] / cell).floor() * cell, (b[3] / cell).ceil() * cell);
        let at = Lattice { x0, y1, dx: cell, dy: cell, w: ((b[2] - x0) / cell).ceil() as usize, h: ((y1 - b[1]) / cell).ceil() as usize };
        let centre = |i: usize| [x0 + ((i % at.w) as f64 + 0.5) * cell, y1 - ((i / at.w) as f64 + 0.5) * cell];
        let height = |i: usize| self.to_sheet.apply(centre(i)).ok().and_then(|[x, y]| heights::height_in(&raws, x, y, true));
        Ok(Some(Raw { at, z: (0..at.w * at.h).map(|i| height(i).map_or(f32::NAN, |z| z as f32)).collect(), names_empty: raws.iter().all(|raw| raw.names_empty) }))
    }
}

fn files(server: &Server) -> Result<Files, Fault> {
    let form = server.form;
    let url = form.url.clone();
    let asset = server.layer.asset.clone();
    let mut metres_per_cell = None;
    let mut files = Files { locator: Locator::File(url.clone()), crs: form.crs.clone().unwrap_or_default(), cell: form.cell, band: heights::band(form, server.layer), nodata: heights::nodata(form), asset, open: HashMap::new(), order: Vec::new(), absent: BTreeSet::new(), sheets: HashMap::new(), said: String::new() };
    if let Some(asked) = form.sheets.clone() {
        if files.crs.is_empty() {
            return Err(Fault::Failed(format!("crs · {}", tr("het stelsel van de bladen", "the CRS of the sheets"))));
        }
        files.locator = Locator::Sheets { asked, index: sheets::Index::seen_in(&files.crs) };
    } else if patterned(&url) {
        let span = form.tiles.as_ref().and_then(|t| t.span).filter(|s| *s > 0.0).ok_or_else(|| Fault::Failed(format!("tiles.span · {}", tr("de breedte van één bestand in het stelsel van crs, bij een adres met {west}/{south}", "the width of one file in the CRS of crs, with an address holding {west}/{south}"))))?;
        if form.crs.is_none() {
            return Err(Fault::Failed(format!("crs · {}", tr("het stelsel waarin {west} en {south} staan", "the CRS {west} and {south} are given in"))));
        }
        if let Some((_, unknown)) = fill(&url, 0.0, 0.0, span).split_once('{') {
            return Err(Fault::Failed(format!("url · «{{{unknown}» · {}", tr("ken ik niet; geef {west}, {south}, {east} of {north}, zo nodig als {west:/1000}", "is not known; give {west}, {south}, {east} or {north}, if need be as {west:/1000}"))));
        }
        let index = form.tiles.as_ref().and_then(|t| t.index.clone()).map(|url| Index { url, names: None });
        let origin = form.tiles.as_ref().and_then(|t| t.origin).unwrap_or_default();
        files.locator = Locator::Pattern { template: url, span, origin, index };
    } else if catalogue(&url) {
        let collection = server.json(&url)?;
        if files.crs.is_empty() {
            files.crs = collection["summaries"]["proj:epsg"][0].as_u64().or_else(|| collection["proj:epsg"].as_u64()).map(|c| format!("EPSG:{c}")).unwrap_or_default();
        }
        if files.cell.is_none() {
            metres_per_cell = ["gsd", "eo:gsd"].iter().find_map(|k| collection.get(*k).and_then(Json::as_f64));
        }
        files.said = crate::sources::fetch::said(&collection);
        files.locator = Locator::Catalogue { collection: url.clone(), items: None };
    } else if !is_grid(&url) {
        let root = url.trim_end_matches('/');
        let collection = server.json(&format!("{root}/collections/{}", server.layer.name))?;
        if files.crs.is_empty() {
            files.crs = collection["summaries"]["proj:epsg"][0].as_u64().map(|c| format!("EPSG:{c}")).unwrap_or_default();
        }
        if files.cell.is_none() {
            let gsd = |at: &Json| ["gsd", "eo:gsd"].iter().find_map(|k| at.get(*k).cloned());
            let asked = serde_json::to_value(&server.layer.asset).unwrap_or_default();
            metres_per_cell = gsd(&asked).and_then(|g| g.as_f64()).or_else(|| gsd(&collection["summaries"]).and_then(|g| g.as_array().and_then(|g| g.iter().filter_map(Json::as_f64).reduce(f64::min))));
        }
        files.said = crate::sources::fetch::said(&collection);
        let items = collection["links"].as_array().into_iter().flatten().find(|l| l["rel"] == "items").and_then(|l| l["href"].as_str()).map_or_else(|| format!("{root}/collections/{}/items", server.layer.name), str::to_owned);
        files.locator = Locator::Stac { items };
    }
    if files.crs.is_empty() || files.cell.is_none() {
        if let Locator::File(url) = &files.locator {
            let url = url.clone();
            let first = files.grids(server, &url)?.and_then(|grids| grids.first()).map(|grid| (grid.crs().cloned(), grid.cell()));
            let (crs, cell) = first.ok_or_else(|| Fault::Failed(format!("{url} · {}", tr("er is hier geen bestand", "there is no file here"))))?;
            if files.crs.is_empty() {
                files.crs = crs.unwrap_or_default();
            }
            files.cell = files.cell.or(Some(cell));
        }
    }
    if files.crs.is_empty() {
        return Err(Fault::Failed(format!("crs · {}", tr("het bestand noemt geen stelsel; vul crs in", "the file names no CRS; fill in crs"))));
    }
    let per_unit = crs::metres_per_unit(&files.crs).unwrap_or(1.0);
    files.cell = heights::stated_cell(form, &files.crs).or(metres_per_cell.map(|cell: f64| cell / per_unit)).or(files.cell);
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
