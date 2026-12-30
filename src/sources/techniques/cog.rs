use std::collections::{BTreeSet, HashMap};

use serde_json::Value as Json;

use super::file;
use super::geotiff::Cog;
use crate::gis::crs::{self, Transformer};
use crate::gis::http;
use crate::gis::{raster, rasterbestand};
use crate::sources::image::{Asked, Note, Pictured, Pictures};
use crate::gis::site::envelope;
use crate::lang::tr;
use crate::sources::fetch::{Answer, Area, Fault, Offered, Server, Session, Technique};
use crate::sources::heights::{self, Coarser, Coverage, Grids, Lattice, Raw};
use crate::sources::find::{Finder, Found, Patience};
use crate::sources::techniques::located::{patterned, Locator};


pub struct Reader;

const OPEN: usize = 24;

const ALONE: &str = "file";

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

fn may_be_a_grid(url: &str) -> bool {
    is_grid(url) || file::reader_of(url.split('?').next().unwrap_or(url)).is_none()
}

fn is_alone(url: &str, answer: Option<&Answer>) -> bool {
    file::names_a_grid(url) || answer.is_some_and(|a| file::grid_in_words(a.text.as_bytes()) == Some("asc"))
}

fn catalogue(url: &str) -> bool {
    url.split('?').next().unwrap_or(url).to_ascii_lowercase().ends_with(".json")
}

fn is_file(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".tif") || path.ends_with(".tiff")
}

struct Files {
    locator: Locator,
    crs: String,
    cell: Option<f64>,
    band: u32,
    nodata: Vec<f64>,
    open: HashMap<String, Vec<Grid>>,
    order: Vec<String>,
    absent: BTreeSet<String>,
    found: HashMap<String, Found>,
    said: String,
}

impl Files {
    fn urls(&mut self, server: &Server, b: [f64; 4]) -> Result<Vec<String>, Fault> {
        let places = self.locator.places(server, b)?;
        if matches!(self.locator, Locator::Found(_)) {
            self.found.extend(places.iter().map(|one| (one.url.clone(), one.clone())));
        }
        Ok(places.into_iter().map(|one| one.url).collect())
    }

    fn grids(&mut self, server: &Server, url: &str) -> Result<Option<&mut Vec<Grid>>, Fault> {
        if self.absent.contains(url) {
            return Ok(None);
        }
        if !self.open.contains_key(url) {
            let grids = if is_file(url) {
                let mut patience = Patience::for_the_file(server.form);
                let cog = loop {
                    let opened = server.unless_silent(|| match Cog::open(server.caller(), url) {
                        Err(e) if e.is_missing() => Ok(None),
                        cog => Ok(Some(cog?)),
                    });
                    let goes_on = match (&opened, &mut patience) {
                        (Ok(None), Some(patience)) => patience.waits(server, None)?,
                        _ => false,
                    };
                    if !goes_on {
                        break opened;
                    }
                };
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
        match self.read_what_is_found(server, b, cell) {
            Err(fault) if !matches!(fault, Fault::Cancelled) && self.links_may_have_expired() => self.read_what_is_found(server, b, cell),
            read => read,
        }
    }
}

impl Files {
    fn links_may_have_expired(&mut self) -> bool {
        let forgotten = match &mut self.locator {
            Locator::Found(finder) => finder.forget_what_may_have_expired(),
            _ => false,
        };
        if forgotten {
            self.open.clear();
            self.order.clear();
            self.absent.clear();
            self.found.clear();
        }
        forgotten
    }

    fn read_what_is_found(&mut self, server: &Server, b: [f64; 4], cell: f64) -> Result<Vec<Raw>, Fault> {
        let mut pieces = Vec::new();
        let mut elsewhere: Option<Turned> = None;
        let (band, nodata, own) = (self.band, self.nodata.clone(), crs::normalize(&self.crs));
        let metres_per_height = heights::metres_per_height(server.form, server.layer).unwrap_or(1.0);
        let urls = self.urls(server, b)?;
        for (n, url) in urls.iter().enumerate() {
            let url = url.clone();
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let found = self.found.get(&url).cloned();
            let lies = found.as_ref().and_then(|found| found.extent).and_then(|extent| file::overlap(extent, b));
            if lies.is_some_and(|lies| is_filled(lies, cell, &pieces, elsewhere.as_ref())) {
                continue;
            }
            if urls.len() > 1 && !is_file(&url) && !self.open.contains_key(&url) {
                server.tell(crate::lang::tr_format!("{}: bestand {}/{}, {}…", "{}: file {}/{}, {}…", server.form.called(crate::sources::draft::language()), n + 1, urls.len(), file::file_name(&url)));
            }
            for grid in self.grids(server, &url)?.into_iter().flatten() {
                let its = found.as_ref().and_then(|found| found.crs.as_ref().or(grid.crs())).map(|c| crs::normalize(c)).filter(|c| *c != own);
                if its.is_none() && found.as_ref().and_then(|found| found.extent).is_some_and(|extent| !file::meets(Some(extent), grid.extent())) {
                    return Err(Fault::Failed(format!("{url} · {}", tr("dit bestand ligt niet waar de index het aanwijst; noem het stelsel van de bestanden in find[].link_crs", "this file does not lie where the index points; name the system of the files in find[].link_crs"))));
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

fn is_filled(b: [f64; 4], cell: f64, pieces: &[Raw], elsewhere: Option<&Turned>) -> bool {
    let along = |from: f64, to: f64| {
        let steps = ((to - from) / cell).ceil().max(1.0) as usize;
        (0..steps).map(move |n| from + (n as f64 + 0.5) * (to - from) / steps as f64)
    };
    let has_height = |x: f64, y: f64| pieces.iter().any(|raw| raw.nearest(x, y).is_some())
        || elsewhere.is_some_and(|turned| turned.to_sheet.apply([x, y]).is_ok_and(|[x, y]| turned.raws.iter().any(|raw| raw.nearest(x, y).is_some())));
    b[0] < b[2] && b[1] < b[3] && along(b[1], b[3]).all(|y| along(b[0], b[2]).all(|x| has_height(x, y)))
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
    let mut files = Files { locator: Locator::File(url.clone()), crs: form.crs.clone().unwrap_or_default(), cell: form.cell, band: heights::band(form, server.layer), nodata: heights::nodata(form), open: HashMap::new(), order: Vec::new(), absent: BTreeSet::new(), found: HashMap::new(), said: String::new() };
    if let Some(locator) = Locator::stated(form, &files.crs, is_grid)? {
        files.locator = locator;
    } else if catalogue(&url) {
        let collection = server.json(&url)?;
        if files.crs.is_empty() {
            files.crs = collection["summaries"]["proj:epsg"][0].as_u64().or_else(|| collection["proj:epsg"].as_u64()).map(|c| format!("EPSG:{c}")).unwrap_or_default();
        }
        if files.cell.is_none() {
            metres_per_cell = ["gsd", "eo:gsd"].iter().find_map(|k| collection.get(*k).and_then(Json::as_f64));
        }
        files.said = crate::sources::fetch::said(&collection);
        files.locator = Locator::Found(Finder::of_a_catalogue(&asset, &files.crs));
    } else if !is_grid(&url) && server.layer.name != ALONE {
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
        files.locator = Locator::Found(Finder::of_items(&items, &asset, &files.crs));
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
        return Err(Fault::Failed(format!("crs · {}", tr("het bestand noemt geen stelsel. Zoek het bij de leverancier en vul crs in, of geef bij >GIS_FORM_DRAFT CRS=EPSG:<code>", "the file names no system. Look it up at the supplier and fill in crs, or give CRS=EPSG:<code> with GIS_FORM_DRAFT"))));
    }
    let per_unit = crs::metres_per_unit(&files.crs).unwrap_or(1.0);
    files.cell = heights::stated_cell(form, &files.crs).or(metres_per_cell.map(|cell: f64| cell / per_unit)).or(files.cell);
    Ok(files)
}

impl Pictures for Reader {
    fn pictures(&self, server: &Server, asked: &Asked) -> Result<Pictured, Fault> {
        let mut files = files(server)?;
        let site = asked.site;
        let bbox = site.bbox();
        let [w, h] = raster::raster_size([site.width, site.height], asked.resolution);
        let mut canvas = image::RgbaImage::new(w, h);
        let within = envelope(bbox, &asked.placement.transformer(&site.crs, &files.crs)?)?;
        let own = files.crs.clone();
        for url in files.urls(server, within)?.into_iter().rev() {
            if server.cancelled() {
                return Err(Fault::Cancelled);
            }
            let found = files.found.get(&url).cloned();
            for grid in files.grids(server, &url)?.into_iter().flatten() {
                let Grid::Cog(cog) = grid else { return Err("GeoTIFF".into()) };
                let crs = found.as_ref().and_then(|f| f.crs.as_ref()).or(cog.georef.crs.as_ref()).unwrap_or(&own);
                let transform = asked.placement.transformer(&site.crs, crs)?;
                let b = envelope(bbox, &transform)?;
                let cell = ((b[2] - b[0]) / f64::from(w)).min((b[3] - b[1]) / f64::from(h));
                let (at, pixels) = cog.picture(b, cell)?;
                if at.w == 0 || at.h == 0 {
                    continue;
                }
                let laid = raster::warp(&pixels, &transform, at.bbox(), bbox, w, h)?;
                image::imageops::overlay(&mut canvas, &laid, 0, 0);
            }
        }
        let missing = canvas.pixels().filter(|p| p[3] == 0).count();
        if missing == (w * h) as usize {
            return Ok(Pictured::default());
        }
        let path = raster::save_unless_there(&canvas, asked.out_dir, "geotiff", false)?;
        let notes = (missing > 0).then(|| Note::Gaps { share: missing as f64 / f64::from(w * h) }).into_iter().collect();
        Ok(Pictured { images: vec![raster::PlacedImage::of(&canvas, path, bbox)], notes, ..Pictured::default() })
    }
}

impl Grids for Reader {
    fn coverage(&self, server: &Server) -> Result<Box<dyn Coverage>, Fault> {
        Ok(Box::new(files(server)?))
    }
}

impl Technique for Reader {
    fn open<'a>(&self, _: &'a Server<'a>) -> Result<Box<dyn Session + 'a>, Fault> {
        Err(format!("cog · {}", tr("levert hoogtes of beelden, geen objecten; zet delivery op heights of image", "delivers heights or images, not objects; set delivery to heights or image")).into())
    }

    fn recognise(&self, address: &str, answer: Option<&Answer>) -> Option<(String, Option<String>)> {
        if is_alone(address, answer) || patterned(address) && may_be_a_grid(address) {
            return Some((address.to_owned(), Some(ALONE.to_owned())));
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
        if is_alone(url, None) || patterned(url) {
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
        let mut files = files(server)?;
        let mut pixels = None;
        let sheet = match &files.locator {
            Locator::File(url) => {
                let url = url.clone();
                let mut grids = files.grids(server, &url)?;
                if let Some(Grid::Cog(cog)) = grids.as_deref_mut().and_then(|grids| grids.first_mut()) {
                    if cog.georef.pixels.colour() {
                        let at = cog.georef.lattice;
                        let x = at.x0 + at.w as f64 * at.dx / 2.0;
                        let y = at.y1 - at.h as f64 * at.dy / 2.0;
                        cog.picture([x - 16.0 * at.dx, y - 16.0 * at.dy, x + 16.0 * at.dx, y + 16.0 * at.dy], at.dx)?;
                    }
                    pixels = Some(cog.georef.pixels.clone());
                }
                grids.and_then(|grids| grids.iter().map(Grid::extent).reduce(file::around_both))
            }
            _ => None,
        };
        let extent = sheet.and_then(|sheet| envelope(sheet, &Transformer::new(&files.crs, "EPSG:4326").ok()?).ok());
        Ok(Offered { sheet, pixels, extent, cell: files.cell, title: if sheet.is_some() { file::file_name(&server.form.url) } else { String::new() }, name: server.layer.name.clone(), crs: vec![files.crs.clone()], storage: Some(files.crs.clone()), said: files.said, ..Offered::default() })
    }

    fn pictures(&self) -> Option<&dyn Pictures> {
        Some(self)
    }

    fn grids(&self) -> Option<&dyn Grids> {
        Some(self)
    }
}
