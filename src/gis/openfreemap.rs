//! OpenStreetMap themes from OpenFreeMap's vector tiles (OpenMapTiles schema,
//! z14): served from a CDN, so no query queue like Overpass's.
//!
//! The tiles covering the site are decoded and every feature is clipped to its
//! own tile (tiles overlap by a buffer). Pieces of one object that a tile
//! border cut apart are joined again: lines by feature id where their ends
//! meet on the border; rings where they share a stretch of the border.
//! Buildings carry no OSM id per building (the schema groups them per tile),
//! so they are joined by geometry alone. A ring that crosses the same border
//! twice (a U shape) keeps a seam there.
//!
//! Precision: z14 tiles have 4096 units per tile, 0.6 m × cos(latitude) per
//! unit (0.37 m in the Netherlands). Against Overpass (3362 buildings south
//! of Utrecht), building vertices lie a median 0.09 m from the original
//! outline, 0.29 m at the 99th percentile; see the README.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::http;
use super::mvt::{self, Geometry};
use super::vector::{self, Feature};

pub const ATTRIBUTION: &str = "OpenFreeMap © OpenMapTiles Data from OpenStreetMap";
const TILEJSON: &str = "https://tiles.openfreemap.org/planet";
const ZOOM: u32 = 14;
/// About 40 km² in the Netherlands; Overpass struggles long before this.
const MAX_TILES: usize = 400;
const WORKERS: usize = 4;
/// Two points this close (tile units) on a tile border are the same point.
const EPS: f64 = 2.0;

/// Themes (ids of `osm::THEMES`) the tiles provide. Cables and pipelines,
/// fences and retaining walls are not in the OpenMapTiles schema.
pub fn covers(theme_id: &str) -> bool {
    matches!(theme_id, "gebouwen" | "wegen" | "spoor" | "water" | "kunstwerken" | "landgebruik" | "huisnummers")
}

const RAIL: &[&str] = &["rail", "tram", "light_rail", "subway", "narrow_gauge", "monorail"];
const ROADS: &[&str] = &["motorway", "trunk", "primary", "secondary", "tertiary", "minor", "service", "track", "path", "raceway", "busway", "bus_guideway"];
/// Classes of the `landuse` layer that come from `landuse=*`.
const LANDUSE: &[&str] = &["residential", "commercial", "industrial", "retail", "railway", "cemetery", "military", "quarry", "garages", "religious", "grass", "farmyard", "construction", "brownfield", "greenfield"];
/// Subclasses of the `landcover` layer that come from `landuse=*`.
const LANDCOVER: &[&str] = &["farmland", "farm", "orchard", "vineyard", "allotments", "meadow", "grass", "forest", "village_green", "recreation_ground", "plant_nursery", "greenhouse_horticulture", "flowerbed", "salt_pond"];

fn s<'a>(p: &'a Map<String, Value>, k: &str) -> &'a str {
    p.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The themes one tile feature belongs to, as `osm::THEMES` ids.
fn themes_of(layer: &str, p: &Map<String, Value>, polygon: bool) -> Vec<&'static str> {
    let (class, sub, brunnel) = (s(p, "class"), s(p, "subclass"), s(p, "brunnel"));
    let structure = matches!(brunnel, "bridge" | "tunnel");
    let mut t = Vec::new();
    match layer {
        "building" => t.push("gebouwen"),
        "transportation" => {
            if ROADS.contains(&class.trim_end_matches("_construction")) {
                t.push("wegen");
            }
            if !polygon && matches!(class, "rail" | "transit") && RAIL.contains(&sub) {
                t.push("spoor");
            }
            if (!polygon && structure) || (polygon && class == "bridge") {
                t.push("kunstwerken");
            }
        }
        "waterway" => {
            t.push("water");
            if structure {
                t.push("kunstwerken");
            }
        }
        "water" if matches!(class, "lake" | "river" | "pond" | "dock") => t.push("water"),
        "landuse" if LANDUSE.contains(&class) => t.push("landgebruik"),
        "landcover" if LANDCOVER.contains(&sub) => t.push("landgebruik"),
        "housenumber" => t.push("huisnummers"),
        _ => {}
    }
    t
}

/// Global z14 coordinates: tile × extent + position in the tile.
type P = [f64; 2];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Point,
    Line,
    Ring,
}

/// A clipped piece of a tile feature.
#[derive(Clone, Debug)]
struct Piece {
    themes: Vec<&'static str>,
    kind: Kind,
    /// Pieces that may be joined share this key (layer, id for lines, props).
    key: String,
    props: Map<String, Value>,
    pts: Vec<P>,
}

fn to_lonlat(p: P, world: f64) -> [f64; 2] {
    let lon = p[0] / world * 360.0 - 180.0;
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * p[1] / world)).sinh().atan().to_degrees();
    [lon, lat]
}

fn tile_of(lon: f64, lat: f64) -> (i64, i64) {
    let n = f64::from(1u32 << ZOOM);
    let x = (lon + 180.0) / 360.0 * n;
    let y = (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * n;
    let clamp = |v: f64| (v.floor() as i64).clamp(0, (1i64 << ZOOM) - 1);
    (clamp(x), clamp(y))
}

/// The tiles covering a lon/lat box `[w, s, e, n]`.
fn tiles_for(bbox: [f64; 4]) -> Vec<(i64, i64)> {
    let [w, s, e, n] = bbox;
    let (x0, y0) = tile_of(w, n);
    let (x1, y1) = tile_of(e, s);
    (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).collect()
}

/// Remove repeated points (a clipped ring may get a corner twice).
fn dedupe(pts: &mut Vec<P>, closed: bool) {
    pts.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
    while closed && pts.len() > 1 && pts.first() == pts.last() {
        pts.pop();
    }
}

/// Names of street segments, by their edges: `transportation` lines carry no
/// name, `transportation_name` (named roads merged per name) does, and both
/// share the vertices of the road.
fn street_names(layers: &[mvt::Layer]) -> HashMap<(mvt::Pt, mvt::Pt), String> {
    let mut names = HashMap::new();
    for f in layers.iter().filter(|l| l.name == "transportation_name").flat_map(|l| &l.features) {
        let (Geometry::Lines(lines), Some(name)) = (&f.geometry, f.props.get("name").and_then(Value::as_str)) else { continue };
        for l in lines {
            for w in l.windows(2) {
                names.insert(edge(w[0], w[1]), name.to_string());
            }
        }
    }
    names
}

fn edge(a: mvt::Pt, b: mvt::Pt) -> (mvt::Pt, mvt::Pt) {
    if a <= b { (a, b) } else { (b, a) }
}

/// A `transportation` line split where its street name changes: the tiles
/// merge consecutive ways of the same class into one line, across streets.
/// An unnamed stretch between two stretches of one name takes that name.
fn by_name<'a>(line: &[mvt::Pt], names: &'a HashMap<(mvt::Pt, mvt::Pt), String>) -> Vec<(Option<&'a str>, Vec<mvt::Pt>)> {
    let mut edge_names: Vec<Option<&str>> = line.windows(2).map(|w| names.get(&edge(w[0], w[1])).map(String::as_str)).collect();
    let mut runs: Vec<(Option<&str>, usize, usize)> = Vec::new();
    for (i, n) in edge_names.iter().enumerate() {
        match runs.last_mut() {
            Some(r) if r.0 == *n => r.2 = i + 1,
            _ => runs.push((*n, i, i + 1)),
        }
    }
    for k in 1..runs.len().saturating_sub(1) {
        if runs[k].0.is_none() && runs[k - 1].0.is_some() && runs[k - 1].0 == runs[k + 1].0 {
            for n in &mut edge_names[runs[k].1..runs[k].2] {
                *n = runs[k - 1].0;
            }
        }
    }
    let mut out: Vec<(Option<&str>, Vec<mvt::Pt>)> = Vec::new();
    for (i, n) in edge_names.iter().enumerate() {
        match out.last_mut() {
            Some((m, pts)) if m == n => pts.push(line[i + 1]),
            _ => out.push((*n, vec![line[i], line[i + 1]])),
        }
    }
    out
}

/// The pieces of one tile, clipped to the tile itself.
fn tile_pieces(tile: (i64, i64), layers: &[mvt::Layer], wanted: &[&str], water_names: &mut Vec<(P, String)>) -> Vec<Piece> {
    let names = street_names(layers);
    let mut out = Vec::new();
    for layer in layers {
        let e = layer.extent as f64;
        let (ox, oy) = (tile.0 as f64 * e, tile.1 as f64 * e);
        let rect = [ox, oy, ox + e, oy + e];
        let g = |p: &mvt::Pt| [ox + p[0] as f64, oy + p[1] as f64];
        let own = |p: P| p[0] >= rect[0] && p[0] < rect[2] && p[1] >= rect[1] && p[1] < rect[3];
        if layer.name == "water_name" {
            for f in &layer.features {
                if let (Geometry::Points(ps), Some(n)) = (&f.geometry, f.props.get("name").and_then(Value::as_str)) {
                    water_names.extend(ps.iter().map(g).filter(|p| own(*p)).map(|p| (p, n.to_string())));
                }
            }
            continue;
        }
        for f in &layer.features {
            let polygon = matches!(f.geometry, Geometry::Polygons(_));
            let themes: Vec<&'static str> = themes_of(&layer.name, &f.props, polygon).into_iter().filter(|t| wanted.contains(t)).collect();
            if themes.is_empty() {
                continue;
            }
            let mut props = Map::new();
            for k in ["class", "subclass", "brunnel", "name"] {
                if let Some(v) = f.props.get(k) {
                    props.insert(k.into(), v.clone());
                }
            }
            if let Some(n) = f.props.get("housenumber") {
                props.insert("addr:housenumber".into(), n.clone());
            }
            let base = |kind: Kind, props: Map<String, Value>, id: Option<u64>| {
                let key = format!("{}|{}|{:?}|{}", layer.name, id.map(|i| i.to_string()).unwrap_or_default(), themes, Value::Object(props.clone()));
                Piece { themes: themes.clone(), kind, key, props, pts: Vec::new() }
            };
            match &f.geometry {
                Geometry::Points(ps) => {
                    // One feature per point: a multipoint groups equal numbers.
                    for p in ps.iter().map(g).filter(|p| own(*p)) {
                        out.push(Piece { pts: vec![p], ..base(Kind::Point, props.clone(), None) });
                    }
                }
                Geometry::Lines(ls) => {
                    let parts: Vec<(Option<&str>, Vec<mvt::Pt>)> = if layer.name == "transportation" { ls.iter().flat_map(|l| by_name(l, &names)).collect() } else { ls.iter().map(|l| (None, l.clone())).collect() };
                    for (name, l) in &parts {
                        let mut props = props.clone();
                        if let Some(n) = name {
                            props.insert("name".into(), (*n).into());
                        }
                        let template = base(Kind::Line, props, f.id);
                        let pts: Vec<P> = l.iter().map(g).collect();
                        for mut piece in vector::clip_line(&pts, rect) {
                            dedupe(&mut piece, false);
                            // A line along the right or bottom border belongs to the next tile.
                            let on_far_border = piece.iter().all(|p| p[0] == rect[2]) || piece.iter().all(|p| p[1] == rect[3]);
                            if piece.len() >= 2 && !on_far_border {
                                out.push(Piece { pts: piece, ..template.clone() });
                            }
                        }
                    }
                }
                Geometry::Polygons(polys) => {
                    let template = base(Kind::Ring, props, None);
                    for ring in polys.iter().flatten() {
                        let pts: Vec<P> = ring.iter().map(g).collect();
                        let mut r = if pts.iter().all(|p| vector::inside(*p, rect)) { pts } else { vector::clip_ring(&pts, rect) };
                        dedupe(&mut r, true);
                        if r.len() >= 3 && area2(&r).abs() > 1e-6 {
                            out.push(Piece { pts: r, ..template.clone() });
                        }
                    }
                }
            }
        }
    }
    out
}

fn area2(r: &[P]) -> f64 {
    (0..r.len()).map(|i| {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        a[0] * b[1] - b[0] * a[1]
    }).sum()
}

fn on_border(v: f64, extent: f64) -> bool {
    (v / extent).round() * extent == v
}

/// An edge of a ring lying on a tile border: (vertical, line coordinate,
/// from, to) along the line.
type Seam = (bool, f64, f64, f64);

fn seam(r: &[P], i: usize, extent: f64) -> Option<Seam> {
    let (a, b) = (r[i], r[(i + 1) % r.len()]);
    if a[0] == b[0] && on_border(a[0], extent) && a[1] != b[1] {
        Some((true, a[0], a[1], b[1]))
    } else if a[1] == b[1] && on_border(a[1], extent) && a[0] != b[0] {
        Some((false, a[1], a[0], b[0]))
    } else {
        None
    }
}

/// Two seam edges on the same border, in opposite directions, sharing more
/// than a point: the two rings lie on either side and belong together.
fn meet(a: Seam, b: Seam) -> bool {
    let overlap = a.2.min(a.3).max(b.2.min(b.3)) < a.2.max(a.3).min(b.2.max(b.3)) - 0.5;
    a.0 == b.0 && a.1 == b.1 && (a.3 - a.2).signum() != (b.3 - b.2).signum() && overlap
}

/// Join two rings across their shared seam edges `ea` and `eb`: each ring
/// without that edge, connected along the border. This is their union also
/// when the edges overlap only partly.
fn stitch(a: &[P], ea: usize, b: &[P], eb: usize) -> Vec<P> {
    let (n, m) = (a.len(), b.len());
    let mut out: Vec<P> = (1..=n).map(|k| a[(ea + k) % n]).collect();
    let near = |p: P, q: P| (p[0] - q[0]).abs() <= EPS && (p[1] - q[1]).abs() <= EPS;
    let tail = a[ea];
    let head = a[(ea + 1) % n];
    for k in 1..=m {
        let p = b[(eb + k) % m];
        // Snap the ends that meet at the border onto ring a's points.
        if (k == 1 && near(p, tail)) || (k == m && near(p, head)) {
            continue;
        }
        out.push(p);
    }
    dedupe(&mut out, true);
    out
}

/// Drop the points a clip left on a tile border where the outline runs
/// straight through them.
fn drop_seam_points(r: &mut Vec<P>, extent: f64) {
    let mut i = 0;
    while r.len() > 3 && i < r.len() {
        let n = r.len();
        let (a, p, b) = (r[(i + n - 1) % n], r[i], r[(i + 1) % n]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let off = ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])).abs() / len.max(1e-9);
        let between = (p[0] - a[0]) * (b[0] - a[0]) + (p[1] - a[1]) * (b[1] - a[1]) > 0.0 && (p[0] - b[0]) * (a[0] - b[0]) + (p[1] - b[1]) * (a[1] - b[1]) > 0.0;
        if (on_border(p[0], extent) || on_border(p[1], extent)) && off < 0.5 && between {
            r.remove(i);
        } else {
            i += 1;
        }
    }
}

fn join_rings(all: &mut Vec<Piece>, extent: f64) {
    // Only rings touching a tile border take part.
    let (mut rings, rest): (Vec<Piece>, Vec<Piece>) = std::mem::take(all).into_iter().partition(|r| (0..r.pts.len()).any(|k| seam(&r.pts, k, extent).is_some()));
    *all = rest;
    loop {
        let mut index: HashMap<(bool, u64), Vec<(usize, usize, Seam)>> = HashMap::new();
        for (i, r) in rings.iter().enumerate() {
            for k in 0..r.pts.len() {
                if let Some(s) = seam(&r.pts, k, extent) {
                    index.entry((s.0, s.1.to_bits())).or_default().push((i, k, s));
                }
            }
        }
        let found = index.values().find_map(|edges| {
            edges.iter().enumerate().find_map(|(x, &(i, ei, si))| {
                edges[x + 1..].iter().find(|&&(j, _, sj)| {
                    j != i && rings[i].key == rings[j].key && (area2(&rings[i].pts) > 0.0) == (area2(&rings[j].pts) > 0.0) && meet(si, sj)
                }).map(|&(j, ej, _)| (i, ei, j, ej))
            })
        });
        let Some((i, ei, j, ej)) = found else { break };
        let mut joined = stitch(&rings[i].pts, ei, &rings[j].pts, ej);
        drop_seam_points(&mut joined, extent);
        rings[i].pts = joined;
        rings.swap_remove(j);
    }
    all.append(&mut rings);
}

/// Join line pieces of one feature (same key, so same id) whose end meets
/// the next one's start on a tile border.
fn join_lines(all: &mut Vec<Piece>, extent: f64) {
    let near = |p: P, q: P| (p[0] - q[0]).abs() <= EPS && (p[1] - q[1]).abs() <= EPS;
    let border = |p: P| on_border(p[0].round(), extent) || on_border(p[1].round(), extent);
    let mut groups: HashMap<String, Vec<Piece>> = HashMap::new();
    let mut order = Vec::new();
    for p in all.drain(..) {
        if !groups.contains_key(&p.key) {
            order.push(p.key.clone());
        }
        groups.entry(p.key.clone()).or_default().push(p);
    }
    for key in order {
        let mut g = groups.remove(&key).unwrap_or_default();
        while let Some((i, j)) = (0..g.len()).find_map(|i| {
            let end = *g[i].pts.last()?;
            (0..g.len()).find(|&j| j != i && border(end) && near(g[j].pts[0], end)).map(|j| (i, j))
        }) {
            let tail = g[j].pts[1..].to_vec();
            g[i].pts.extend(tail);
            g.remove(j);
        }
        all.extend(g);
    }
}

fn point_in_ring(p: P, r: &[P]) -> bool {
    let mut inside = false;
    for i in 0..r.len() {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            inside = !inside;
        }
    }
    inside
}

fn to_global(lon: f64, lat: f64, world: f64) -> P {
    [(lon + 180.0) / 360.0 * world, (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * world]
}

/// The features per wanted theme (same order as `wanted`) from decoded
/// tiles; with `bbox` (lon/lat `[w, s, e, n]`) only those reaching into it,
/// as Overpass would return them.
fn build(tiles: &[((i64, i64), Vec<mvt::Layer>)], wanted: &[&str], bbox: Option<[f64; 4]>) -> Vec<Vec<Feature>> {
    let extent = tiles.iter().flat_map(|(_, ls)| ls.first()).map(|l| l.extent as f64).next().unwrap_or(4096.0);
    let world = f64::from(1u32 << ZOOM) * extent;
    let mut water_names = Vec::new();
    let mut pieces: Vec<Piece> = Vec::new();
    for (tile, layers) in tiles {
        pieces.extend(tile_pieces(*tile, layers, wanted, &mut water_names));
    }
    let (mut rings, rest): (Vec<Piece>, Vec<Piece>) = pieces.into_iter().partition(|p| p.kind == Kind::Ring);
    let (mut lines, points): (Vec<Piece>, Vec<Piece>) = rest.into_iter().partition(|p| p.kind == Kind::Line);
    join_rings(&mut rings, extent);
    join_lines(&mut lines, extent);
    // Lakes and rivers are named by a label point inside them.
    for r in rings.iter_mut().filter(|r| r.themes.contains(&"water") && !r.props.contains_key("name") && area2(&r.pts) > 0.0) {
        if let Some((_, n)) = water_names.iter().find(|(p, _)| point_in_ring(*p, &r.pts)) {
            r.props.insert("name".into(), n.clone().into());
        }
    }
    let keep = |p: &Piece| {
        let Some([w, s, e, n]) = bbox else { return true };
        let ([x0, y0], [x1, y1]) = (to_global(w, n, world), to_global(e, s, world));
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for q in &p.pts {
            lo = [lo[0].min(q[0]), lo[1].min(q[1])];
            hi = [hi[0].max(q[0]), hi[1].max(q[1])];
        }
        lo[0] <= x1 && hi[0] >= x0 && lo[1] <= y1 && hi[1] >= y0
    };
    let mut out: Vec<Vec<Feature>> = wanted.iter().map(|_| Vec::new()).collect();
    for p in rings.into_iter().chain(lines).chain(points).filter(keep) {
        let pts: Vec<[f64; 2]> = p.pts.iter().map(|q| to_lonlat(*q, world)).collect();
        let mut f = Feature { props: p.props, ..Default::default() };
        match p.kind {
            Kind::Point => f.points = pts,
            Kind::Line => f.lines.push((pts, false)),
            Kind::Ring => f.lines.push((pts, true)),
        }
        for t in &p.themes {
            if let Some(i) = wanted.iter().position(|w| w == t) {
                out[i].push(f.clone());
            }
        }
    }
    out
}

/// The tile URL template of the current planet build, from the TileJSON.
fn template() -> Result<String, String> {
    let tj = http::get_json(TILEJSON)?;
    if tj["maxzoom"].as_u64().is_some_and(|z| z < u64::from(ZOOM)) {
        return Err(format!("OpenFreeMap: maxzoom {} < {ZOOM}", tj["maxzoom"]));
    }
    tj["tiles"][0].as_str().filter(|t| t.contains("{z}") && t.contains("{x}") && t.contains("{y}")).map(str::to_string).ok_or_else(|| "OpenFreeMap: TileJSON without a tile URL".into())
}

fn get_tile(url: &str) -> Result<Vec<mvt::Layer>, String> {
    let mut last = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        match http::get(url) {
            Ok(f) if f.body.starts_with(&[0x1f, 0x8b]) => return Err(format!("{url}: gzip-compressed tile")),
            Ok(f) => return mvt::decode(&f.body).map_err(|e| format!("{url}: {e}")),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Fetch the wanted themes for a lon/lat box `[w, s, e, n]`.
pub fn fetch(bbox: [f64; 4], wanted: &[&str], progress: &dyn Fn(String)) -> Result<Vec<Vec<Feature>>, String> {
    use crate::lang::{current, Lang};
    let tiles = tiles_for(bbox);
    if tiles.len() > MAX_TILES {
        return Err(format!("OpenFreeMap: {} tiles > {MAX_TILES}", tiles.len()));
    }
    let template = template()?;
    let total = tiles.len();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut done: Vec<((i64, i64), Vec<mvt::Layer>)> = Vec::with_capacity(total);
    std::thread::scope(|scope| -> Result<(), String> {
        for _ in 0..WORKERS.min(total) {
            let (tx, next, tiles, template) = (tx.clone(), &next, &tiles, &template);
            scope.spawn(move || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(&(x, y)) = tiles.get(i) else { break };
                let url = template.replace("{z}", &ZOOM.to_string()).replace("{x}", &x.to_string()).replace("{y}", &y.to_string());
                if tx.send(get_tile(&url).map(|l| ((x, y), l))).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for r in rx {
            match r {
                Ok(t) => done.push(t),
                Err(e) => {
                    // Stop the workers: no new tiles after this one.
                    next.store(usize::MAX / 2, std::sync::atomic::Ordering::Relaxed);
                    return Err(e);
                }
            }
            progress(match current() {
                Lang::Nl => format!("OpenFreeMap-tegels {}/{total}…", done.len()),
                Lang::En => format!("OpenFreeMap tiles {}/{total}…", done.len()),
            });
        }
        Ok(())
    })?;
    done.sort_by_key(|(t, _)| (t.1, t.0));
    Ok(build(&done, wanted, Some(bbox)))
}

#[cfg(test)]
mod tests {
    use super::mvt::encode::{tile, F, G};
    use super::*;

    fn f(id: u64, props: &[(&'static str, &str)], geom: G) -> F {
        F { id, props: props.iter().map(|(k, v)| (*k, v.to_string())).collect(), geom }
    }

    fn decode(layers: &[(&str, Vec<F>)]) -> Vec<mvt::Layer> {
        mvt::decode(&tile(layers)).unwrap()
    }

    #[test]
    fn tile_corner_to_lonlat() {
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let [lon, lat] = to_lonlat([8422.0 * 4096.0, 5408.0 * 4096.0], world);
        assert!((lon - 5.053_710_937_5).abs() < 1e-9, "{lon}");
        assert!((lat - 52.052_490_476).abs() < 1e-8, "{lat}");
        assert_eq!(tile_of(5.06, 52.04), (8422, 5408));
        assert_eq!(tiles_for([5.0453, 52.0323, 5.0747, 52.0477]), vec![(8421, 5408), (8422, 5408), (8421, 5409), (8422, 5409)]);
    }

    /// A building, a road and a ditch crossing the border between two tiles,
    /// each tile holding its part plus the buffer, as planetiler writes them.
    #[test]
    fn pieces_split_by_a_tile_border_are_joined() {
        // Building from x = 4000 to 4200 (tile A) = -96 to 104 (tile B), y 100..200.
        let bld_a = vec![[4000, 100], [4160, 100], [4160, 200], [4000, 200]];
        let bld_b = vec![[-64, 100], [104, 100], [104, 200], [-64, 200]];
        let road_a = vec![[3000, 500], [4000, 520], [4160, 520]];
        let road_b = vec![[-64, 520], [500, 520], [900, 600]];
        let (name_a, name_b) = (road_a.clone(), road_b.clone());
        let a = decode(&[
            ("building", vec![f(1, &[], G::Rings(vec![bld_a]))]),
            ("transportation", vec![f(70, &[("class", "tertiary")], G::Lines(vec![road_a]))]),
            ("transportation_name", vec![f(71, &[("name", "Dorpsstraat")], G::Lines(vec![name_a]))]),
        ]);
        let b = decode(&[
            ("building", vec![f(2, &[], G::Rings(vec![bld_b]))]),
            ("transportation", vec![f(70, &[("class", "tertiary")], G::Lines(vec![road_b]))]),
            ("transportation_name", vec![f(72, &[("name", "Dorpsstraat")], G::Lines(vec![name_b]))]),
        ]);
        let out = build(&[((0, 0), a), ((1, 0), b)], &["gebouwen", "wegen"], None);
        assert_eq!(out[0].len(), 1, "one building");
        let ring = &out[0][0].lines[0];
        assert!(ring.1);
        assert_eq!(ring.0.len(), 4, "the seam is gone: {:?}", ring.0);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let xs: Vec<f64> = ring.0.iter().map(|p| (p[0] + 180.0) / 360.0 * world).collect();
        assert!((xs.iter().cloned().fold(f64::MAX, f64::min) - 4000.0).abs() < 1e-6);
        assert!((xs.iter().cloned().fold(f64::MIN, f64::max) - 4200.0).abs() < 1e-6);
        assert_eq!(out[1].len(), 1, "one road");
        assert_eq!(out[1][0].props["name"], "Dorpsstraat");
        assert_eq!(out[1][0].lines[0].0.len(), 5);
    }

    #[test]
    fn a_merged_line_is_split_per_street_name() {
        let mut names = HashMap::new();
        names.insert(edge([0, 0], [10, 0]), "A".to_string());
        names.insert(edge([10, 0], [20, 0]), "A".to_string());
        names.insert(edge([30, 0], [40, 0]), "A".to_string());
        names.insert(edge([40, 0], [50, 0]), "B".to_string());
        let line = [[0, 0], [10, 0], [20, 0], [30, 0], [40, 0], [50, 0], [60, 0]];
        let runs = by_name(&line, &names);
        // 20..30 lies between two stretches of A and is A as well.
        assert_eq!(runs, vec![(Some("A"), vec![[0, 0], [10, 0], [20, 0], [30, 0], [40, 0]]), (Some("B"), vec![[40, 0], [50, 0]]), (None, vec![[50, 0], [60, 0]])]);
    }

    #[test]
    fn themes_names_and_points() {
        let lake = vec![[100, 100], [900, 100], [900, 900], [100, 900]];
        let pool = vec![[1000, 1000], [1100, 1000], [1100, 1100], [1000, 1100]];
        let layers = decode(&[
            ("water", vec![f(1, &[("class", "lake")], G::Rings(vec![lake])), f(2, &[("class", "swimming_pool")], G::Rings(vec![pool]))]),
            ("water_name", vec![f(3, &[("name", "Plas")], G::Points(vec![[500, 500]]))]),
            ("waterway", vec![f(4, &[("class", "ditch"), ("brunnel", "tunnel")], G::Lines(vec![vec![[0, 2000], [500, 2000]]]))]),
            ("transportation", vec![f(5, &[("class", "transit"), ("subclass", "light_rail"), ("brunnel", "bridge")], G::Lines(vec![vec![[0, 3000], [500, 3000]]]))]),
            // Equal numbers come as one multipoint; the one in the buffer belongs to the neighbour.
            ("housenumber", vec![f(6, &[("housenumber", "12")], G::Points(vec![[10, 10], [20, 20], [-30, 20]]))]),
        ]);
        let out = build(&[((0, 0), layers)], &["water", "kunstwerken", "spoor", "huisnummers", "wegen"], None);
        assert_eq!(out[0].len(), 2, "lake and ditch, no pool");
        assert!(out[0].iter().any(|f| f.props.get("name").and_then(Value::as_str) == Some("Plas")));
        assert_eq!(out[1].len(), 2, "culvert and rail bridge");
        assert_eq!(out[2].len(), 1);
        assert_eq!(out[3].len(), 2);
        assert!(out[3].iter().all(|f| f.props["addr:housenumber"] == "12" && f.points.len() == 1));
        assert!(out[4].is_empty(), "rail is not a road");
    }

    #[test]
    fn only_features_reaching_into_the_site_are_kept() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let all = build(&[((8421, 5408), layers.clone())], &["gebouwen"], None)[0].len();
        // The east half of the tile (it spans 5.0317..5.0537 E).
        let half = build(&[((8421, 5408), layers)], &["gebouwen"], Some([5.0427, 52.03, 5.06, 52.06]))[0].len();
        assert!(half > 0 && half < all, "{half} of {all}");
    }

    #[test]
    fn real_tile_is_clipped_to_itself() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let out = build(&[((8421, 5408), layers)], &["gebouwen", "wegen", "water", "huisnummers"], None);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let [w, n] = to_lonlat([8421.0 * 4096.0, 5408.0 * 4096.0], world);
        let [e, s] = to_lonlat([8422.0 * 4096.0, 5409.0 * 4096.0], world);
        let all = out.iter().flatten().flat_map(|f| f.lines.iter().flat_map(|l| &l.0).chain(&f.points));
        assert!(all.into_iter().all(|p| p[0] >= w - 1e-9 && p[0] <= e + 1e-9 && p[1] >= s - 1e-9 && p[1] <= n + 1e-9));
        assert!(out[0].len() > 150, "buildings: {}", out[0].len());
        assert!(!out[1].is_empty() && !out[2].is_empty() && !out[3].is_empty());
    }
}
