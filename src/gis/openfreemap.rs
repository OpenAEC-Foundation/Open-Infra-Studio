//! OpenStreetMap themes from OpenFreeMap's vector tiles (OpenMapTiles schema,
//! z14): served from a CDN, so no query queue like Overpass's.
//!
//! The tiles covering the site are decoded. Tiles overlap by a buffer: an
//! area that a tile holds whole, buffer included, is taken as it is (once,
//! when several tiles hold it). Every other feature is clipped to its own
//! tile and the pieces are joined again: lines by feature id where their ends
//! meet on the border; areas by dissolving the border edges the pieces share,
//! holes staying with their exterior. Buildings carry no OSM id per building
//! (the schema groups them per tile), so they are joined by geometry alone.
//!
//! The fetched tiles cut off whatever reaches beyond them. That is harmless
//! when the import is clipped to the site, which lies inside them. Otherwise
//! one more ring of tiles is fetched, and a theme with a feature that still
//! reaches the edge is reported as not whole (Overpass returns whole ways).
//! The same holds for a water area whose name label may lie beyond the
//! fetched tiles, and for an area left with a seam inside the tiles that the
//! join could not close.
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
const MAX_TILES: i64 = 400;
const WORKERS: usize = 4;
/// Two points this close (tile units) on a tile border are the same point.
const EPS: f64 = 2.0;

/// Themes (ids of `osm::THEMES`) the tiles provide. Cables and pipelines,
/// fences and retaining walls are not in the OpenMapTiles schema. Land use
/// is, but only for a fixed list of classes: `landuse=landfill` and every
/// other value outside it would silently go missing, while Overpass returns
/// every `landuse` area.
pub fn covers(theme_id: &str) -> bool {
    matches!(theme_id, "gebouwen" | "wegen" | "spoor" | "water" | "kunstwerken" | "huisnummers")
}

const RAIL: &[&str] = &["rail", "tram", "light_rail", "subway", "narrow_gauge", "monorail"];
const ROADS: &[&str] = &["motorway", "trunk", "primary", "secondary", "tertiary", "minor", "service", "track", "path", "raceway", "busway", "bus_guideway"];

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
    /// Pieces that may be joined share this key (layer, id for lines and
    /// water areas, props).
    key: String,
    props: Map<String, Value>,
    pts: Vec<P>,
    /// The holes of an area (`pts` is its exterior, positive).
    holes: Vec<Vec<P>>,
    /// A water area, named by its `water_name` label: the feature id.
    water: Option<Option<u64>>,
    /// An area its tile holds whole: no border of the tile's buffer cut it.
    whole: bool,
    /// The polygon of the tile feature a cut ring came from (a number per
    /// polygon), and the tile it was clipped to.
    poly: usize,
    rect: [f64; 4],
}

/// A `water_name` label: the id of its water area (the same feature id in
/// both layers), its points or centre line, and the name.
struct WaterName {
    id: Option<u64>,
    pts: Vec<P>,
    name: String,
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

/// A rectangle of tiles, both corners included.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Tiles {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl Tiles {
    /// The tiles covering a lon/lat box `[w, s, e, n]`.
    fn covering(bbox: [f64; 4]) -> Self {
        let [w, s, e, n] = bbox;
        let (x0, y0) = tile_of(w, n);
        let (x1, y1) = tile_of(e, s);
        Tiles { x0, y0, x1, y1 }
    }

    /// Counted, not listed: a huge site must not allocate them all first.
    fn count(&self) -> i64 {
        (self.x1 - self.x0 + 1) * (self.y1 - self.y0 + 1)
    }

    fn list(&self) -> Vec<(i64, i64)> {
        (self.y0..=self.y1).flat_map(|y| (self.x0..=self.x1).map(move |x| (x, y))).collect()
    }

    fn contains(&self, (x, y): (i64, i64)) -> bool {
        (self.x0..=self.x1).contains(&x) && (self.y0..=self.y1).contains(&y)
    }

    /// One more tile on every side, within the world.
    fn grown(&self) -> Self {
        let max = (1i64 << ZOOM) - 1;
        Tiles { x0: (self.x0 - 1).max(0), y0: (self.y0 - 1).max(0), x1: (self.x1 + 1).min(max), y1: (self.y1 + 1).min(max) }
    }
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

/// How far (in tile units) a named edge may lie from a road's edge and still
/// be the same stretch of road: both layers round their clip points to the
/// unit, and cut the road at different buffer edges.
const ALONG: f64 = 1.5;

/// The stretches of edge `a`→`b` that named edges run along, as fractions
/// of it, merged per name: none when edges carrying different names run
/// along the same stretch. One edge may span two streets in turn, where the
/// tiles simplified away the vertex at which the name changes.
fn names_along<'a>(a: mvt::Pt, b: mvt::Pt, names: &'a HashMap<(mvt::Pt, mvt::Pt), String>) -> Vec<(f64, f64, &'a str)> {
    let f = |p: mvt::Pt| [p[0] as f64, p[1] as f64];
    let (a, b) = (f(a), f(b));
    let d = [b[0] - a[0], b[1] - a[1]];
    let len = d[0].hypot(d[1]);
    if len == 0.0 {
        return Vec::new();
    }
    let (lo_x, hi_x, lo_y, hi_y) = (a[0].min(b[0]) - ALONG, a[0].max(b[0]) + ALONG, a[1].min(b[1]) - ALONG, a[1].max(b[1]) + ALONG);
    let mut found: Vec<(f64, f64, &str)> = Vec::new();
    for (&(c, e), name) in names {
        let (c, e) = (f(c), f(e));
        if c[0].max(e[0]) < lo_x || c[0].min(e[0]) > hi_x || c[1].max(e[1]) < lo_y || c[1].min(e[1]) > hi_y {
            continue;
        }
        let t = |p: [f64; 2]| ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (len * len);
        let (t0, t1) = (t(c).min(t(e)).max(0.0), t(c).max(t(e)).min(1.0));
        let q = [e[0] - c[0], e[1] - c[1]];
        let q_len = q[0].hypot(q[1]);
        if (t1 - t0) * len < ALONG || q_len == 0.0 {
            continue;
        }
        // Both ends of the overlap lie on the named edge's line.
        let off = |t: f64| ((a[0] + t * d[0] - c[0]) * q[1] - (a[1] + t * d[1] - c[1]) * q[0]).abs() / q_len;
        if off(t0) > ALONG || off(t1) > ALONG {
            continue;
        }
        found.push((t0, t1, name.as_str()));
    }
    if found.iter().any(|x| found.iter().any(|y| x.2 != y.2 && (x.1.min(y.1) - x.0.max(y.0)) * len >= ALONG)) {
        return Vec::new();
    }
    found.sort_by(|x, y| x.0.total_cmp(&y.0));
    let mut merged: Vec<(f64, f64, &str)> = Vec::new();
    for (t0, t1, name) in found {
        match merged.last_mut() {
            Some(m) if m.2 == name && (t0 - m.1) * len < ALONG => m.1 = m.1.max(t1),
            _ => merged.push((t0, t1, name)),
        }
    }
    merged
}

/// A `transportation` line split where its street name changes: the tiles
/// merge consecutive ways of the same class into one line, across streets.
/// An unnamed stretch between two stretches of one name takes that name.
fn by_name<'a>(line: &[mvt::Pt], names: &'a HashMap<(mvt::Pt, mvt::Pt), String>) -> Vec<(Option<&'a str>, Vec<mvt::Pt>)> {
    // An edge takes the name of the named edge with the same ends; failing
    // that, the name of the named edges that run along it, over that part
    // only. Both layers cut a road at the edge of their tile buffer, and
    // their buffers differ; and a road whose vertices `transportation`
    // simplified otherwise than `transportation_name` keeps none of its ends.
    let Some(&first) = line.first() else { return Vec::new() };
    let mut pts = vec![first];
    let mut edge_names: Vec<Option<&str>> = Vec::new();
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        if let Some(n) = names.get(&edge(a, b)) {
            pts.push(b);
            edge_names.push(Some(n.as_str()));
            continue;
        }
        let d = [(b[0] - a[0]) as f64, (b[1] - a[1]) as f64];
        let len = d[0].hypot(d[1]);
        let at = |t: f64| [(a[0] as f64 + t * d[0]).round() as i64, (a[1] as f64 + t * d[1]).round() as i64];
        let mut done = 0.0;
        for (t0, t1, name) in names_along(a, b, names) {
            if (t0 - done) * len >= ALONG {
                pts.push(at(t0));
                edge_names.push(None);
            }
            let end = (1.0 - t1) * len < ALONG;
            pts.push(if end { b } else { at(t1) });
            edge_names.push(Some(name));
            done = if end { 1.0 } else { t1 };
        }
        if done < 1.0 {
            pts.push(b);
            edge_names.push(None);
        }
    }
    let line = pts;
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
fn tile_pieces(tile: (i64, i64), layers: &[mvt::Layer], wanted: &[&str], water_names: &mut Vec<WaterName>, polys: &mut usize) -> Vec<Piece> {
    let names = street_names(layers);
    let mut out = Vec::new();
    for layer in layers {
        let e = layer.extent as f64;
        let (ox, oy) = (tile.0 as f64 * e, tile.1 as f64 * e);
        let rect = [ox, oy, ox + e, oy + e];
        let g = |p: &mvt::Pt| [ox + p[0] as f64, oy + p[1] as f64];
        let own = |p: P| p[0] >= rect[0] && p[0] < rect[2] && p[1] >= rect[1] && p[1] < rect[3];
        if layer.name == "water_name" {
            // Labels reach a whole tile beyond their own (a buffer of 256
            // pixels), so a tile may carry the label of a lake it does not
            // show; a large lake has a centre line instead of a point.
            for f in &layer.features {
                let Some(name) = f.props.get("name").and_then(Value::as_str) else { continue };
                let pts = match &f.geometry {
                    Geometry::Points(ps) => ps.iter().map(g).collect(),
                    Geometry::Lines(ls) => ls.iter().flatten().map(g).collect(),
                    Geometry::Polygons(_) => continue,
                };
                water_names.push(WaterName { id: f.id, pts, name: name.to_string() });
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
            let water = (layer.name == "water" && polygon).then_some(f.id);
            let base = |kind: Kind, props: Map<String, Value>, id: Option<u64>| {
                let key = format!("{}|{}|{:?}|{}", layer.name, id.map(|i| i.to_string()).unwrap_or_default(), themes, Value::Object(props.clone()));
                Piece { themes: themes.clone(), kind, key, props, pts: Vec::new(), holes: Vec::new(), water, whole: false, poly: 0, rect }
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
                Geometry::Polygons(ps) => {
                    // Pieces of one lake share its id; buildings have none of their own.
                    let template = base(Kind::Ring, props, water.flatten());
                    for poly in ps {
                        let rings: Vec<Vec<P>> = poly.iter().map(|r| r.iter().map(g).collect()).collect();
                        let Some(exterior) = rings.first() else { continue };
                        let mut own = vector::clip_ring(exterior, rect);
                        dedupe(&mut own, true);
                        if own.len() < 3 || area2(&own).abs() <= 1e-6 {
                            // In the buffer only: it belongs to another tile.
                            continue;
                        }
                        if !poly.iter().any(|r| buffer_cut(r, layer.extent)) {
                            // Whole, also where it reaches into the buffer:
                            // no need to cut it at the tile border and join it again.
                            let mut rings = rings;
                            for r in &mut rings {
                                dedupe(r, true);
                            }
                            let pts = rings.remove(0);
                            out.push(Piece { pts, holes: rings, whole: true, ..template.clone() });
                            continue;
                        }
                        *polys += 1;
                        for r in &rings {
                            let mut r = if r.iter().all(|p| vector::inside(*p, rect)) { r.clone() } else { vector::clip_ring(r, rect) };
                            dedupe(&mut r, true);
                            if r.len() >= 3 && area2(&r).abs() > 1e-6 {
                                out.push(Piece { pts: r, poly: *polys, ..template.clone() });
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Whether the edge of a tile's buffer cut a ring (tile units): a cut leaves
/// an edge along it, outside the tile. An edge on the tile border itself
/// counts as well, so a tile without a buffer is never taken as whole.
fn buffer_cut(r: &[mvt::Pt], extent: i64) -> bool {
    let out = |v: i64| v <= 0 || v >= extent;
    (0..r.len()).any(|i| {
        let (a, b) = (r[i], r[(i + 1) % r.len()]);
        (a[0] == b[0] && a[1] != b[1] && out(a[0])) || (a[1] == b[1] && a[0] != b[0] && out(a[1]))
    })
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

/// Dissolve the rings of one key along the tile borders: border edges in
/// opposite directions cancel where they overlap, and the edges left are
/// traced into rings again. This joins any number of pieces, also those of
/// an outline that crosses one border several times (a U shape, whose clip
/// in one tile is a single ring with a bridge along the border), and keeps
/// holes apart from their exterior. Edges that do not lie on a border never
/// cancel: two buildings sharing a wall stay two.
fn dissolve(rings: &[Vec<P>], extent: f64) -> Vec<Vec<P>> {
    type K = (u64, u64);
    let key = |p: P| (p[0].to_bits(), p[1].to_bits());
    // Positions along each border line, clustered: two tiles compute the
    // same crossing a little apart. A cluster is (from, to, its position).
    let mut along: HashMap<(bool, u64), Vec<f64>> = HashMap::new();
    for p in rings.iter().flatten() {
        if on_border(p[0], extent) {
            along.entry((true, p[0].to_bits())).or_default().push(p[1]);
        }
        if on_border(p[1], extent) {
            along.entry((false, p[1].to_bits())).or_default().push(p[0]);
        }
    }
    let stops: HashMap<(bool, u64), Vec<(f64, f64, f64)>> = along
        .into_iter()
        .map(|(line, mut vs)| {
            vs.sort_by(f64::total_cmp);
            let mut groups: Vec<Vec<f64>> = Vec::new();
            for v in vs {
                match groups.last_mut() {
                    Some(g) if v - g[g.len() - 1] <= EPS => g.push(v),
                    _ => groups.push(vec![v]),
                }
            }
            // A tile corner stays where it is.
            let clusters = groups.into_iter().map(|g| (g[0], g[g.len() - 1], g.iter().copied().find(|v| on_border(*v, extent)).unwrap_or(g[0]))).collect();
            (line, clusters)
        })
        .collect();
    let at = |line: (bool, u64), v: f64| stops.get(&line).and_then(|cs| cs.iter().find(|c| v >= c.0 && v <= c.1)).map_or(v, |c| c.2);
    let snap = |p: P| match (on_border(p[0], extent), on_border(p[1], extent)) {
        (true, false) => [p[0], at((true, p[0].to_bits()), p[1])],
        (false, true) => [at((false, p[1].to_bits()), p[0]), p[1]],
        _ => p,
    };
    // Every edge; border edges split at every position on their line, so
    // that overlapping ones consist of the same pieces.
    let mut edges: Vec<(P, P, bool)> = Vec::new();
    for r in rings {
        let mut r: Vec<P> = r.iter().map(|p| snap(*p)).collect();
        dedupe(&mut r, true);
        for i in 0..r.len() {
            let (a, b) = (r[i], r[(i + 1) % r.len()]);
            let Some(s) = seam(&[a, b], 0, extent) else {
                edges.push((a, b, false));
                continue;
            };
            let (lo, hi) = (s.2.min(s.3), s.2.max(s.3));
            let mut cuts: Vec<f64> = stops.get(&(s.0, s.1.to_bits())).into_iter().flatten().map(|c| c.2).filter(|v| *v > lo && *v < hi).collect();
            cuts.sort_by(f64::total_cmp);
            if s.3 < s.2 {
                cuts.reverse();
            }
            let mut prev = a;
            for v in cuts {
                let p = if s.0 { [s.1, v] } else { [v, s.1] };
                edges.push((prev, p, true));
                prev = p;
            }
            edges.push((prev, b, true));
        }
    }
    let mut used = vec![false; edges.len()];
    let mut open: HashMap<(K, K), Vec<usize>> = HashMap::new();
    for i in 0..edges.len() {
        let (a, b, on_seam) = edges[i];
        if !on_seam {
            continue;
        }
        if let Some(j) = open.get_mut(&(key(b), key(a))).and_then(Vec::pop) {
            used[i] = true;
            used[j] = true;
        } else {
            open.entry((key(a), key(b))).or_default().push(i);
        }
    }
    let mut from: HashMap<K, Vec<usize>> = HashMap::new();
    for i in (0..edges.len()).filter(|i| !used[*i]) {
        from.entry(key(edges[i].0)).or_default().push(i);
    }
    // Where several edges leave one point, take the sharpest turn towards
    // the inside (left of an exterior, which is positive): rings that touch
    // there stay apart. Turning back comes last.
    let turn = |d: P, j: usize| {
        let (a, b, _) = edges[j];
        let e = [b[0] - a[0], b[1] - a[1]];
        let t = (d[0] * e[1] - d[1] * e[0]).atan2(d[0] * e[0] + d[1] * e[1]);
        if t > std::f64::consts::PI - 1e-9 { -std::f64::consts::PI } else { t }
    };
    let mut out = Vec::new();
    for s in 0..edges.len() {
        if used[s] {
            continue;
        }
        let start = key(edges[s].0);
        let mut ring = Vec::new();
        let mut cur = s;
        loop {
            used[cur] = true;
            let (a, b, _) = edges[cur];
            ring.push(a);
            if key(b) == start {
                break;
            }
            let d = [b[0] - a[0], b[1] - a[1]];
            let next = from.get(&key(b)).into_iter().flatten().copied().filter(|j| !used[*j]).max_by(|i, j| turn(d, *i).total_cmp(&turn(d, *j)));
            let Some(n) = next else { break };
            cur = n;
        }
        dedupe(&mut ring, true);
        drop_seam_points(&mut ring, extent);
        if ring.len() >= 3 && area2(&ring).abs() > 1e-6 {
            out.push(ring);
        }
    }
    out
}

/// Two outlines the same up to the rounding of their crossings with a tile
/// border: every point of each lies near a point of the other.
fn same_outline(a: &[P], b: &[P]) -> bool {
    let near = |p: &P, q: &P| (p[0] - q[0]).abs() <= EPS && (p[1] - q[1]).abs() <= EPS;
    !a.is_empty() && !b.is_empty() && a.iter().all(|p| b.iter().any(|q| near(p, q))) && b.iter().all(|q| a.iter().any(|p| near(p, q)))
}

fn bounds(r: &[P]) -> [f64; 4] {
    r.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])])
}

/// The areas, whole and with their holes: from the copies a tile holds whole
/// in its buffer where there is one, otherwise from the pieces of every tile
/// joined along the borders.
fn areas(rings: Vec<Piece>, extent: f64) -> Vec<Piece> {
    let (complete, cut): (Vec<Piece>, Vec<Piece>) = rings.into_iter().partition(|r| r.whole);
    // An area that crosses a tile border may be whole in both tiles.
    let mut whole: Vec<Piece> = Vec::new();
    for w in complete {
        let crosses = !w.pts.iter().all(|p| vector::inside(*p, w.rect));
        let twin = crosses && whole.iter().any(|v| v.key == w.key && !v.pts.iter().all(|p| vector::inside(*p, v.rect)) && same_outline(&v.pts, &w.pts));
        if !twin {
            whole.push(w);
        }
    }
    // The pieces of an area that another tile holds whole are left out: the
    // piece is that whole outline clipped to the piece's tile.
    let crossing: Vec<&Piece> = whole.iter().filter(|v| !v.pts.iter().all(|p| vector::inside(*p, v.rect))).collect();
    let covered: std::collections::HashSet<usize> = cut
        .iter()
        .filter(|c| area2(&c.pts) > 0.0)
        .filter(|c| {
            crossing.iter().any(|w| {
                let b = bounds(&w.pts);
                if w.key != c.key || b[0] > c.rect[2] || b[2] < c.rect[0] || b[1] > c.rect[3] || b[3] < c.rect[1] {
                    return false;
                }
                let mut own = vector::clip_ring(&w.pts, c.rect);
                dedupe(&mut own, true);
                same_outline(&own, &c.pts)
            })
        })
        .map(|c| c.poly)
        .collect();
    // The rest, per key: joined along the borders, holes given to the
    // smallest exterior that holds the whole hole (not just its label point:
    // a separate building may stand inside a courtyard).
    let mut groups: Vec<(String, Vec<Piece>)> = Vec::new();
    for c in cut.into_iter().filter(|c| !covered.contains(&c.poly)) {
        match groups.iter_mut().find(|g| g.0 == c.key) {
            Some(g) => g.1.push(c),
            None => groups.push((c.key.clone(), vec![c])),
        }
    }
    let mut out = whole;
    for (_, g) in groups {
        let (on_border, inside): (Vec<Piece>, Vec<Piece>) = g.into_iter().partition(|r| (0..r.pts.len()).any(|k| seam(&r.pts, k, extent).is_some()));
        let mut rings: Vec<Piece> = inside;
        if let Some(first) = on_border.first() {
            let template = first.clone();
            let joined = dissolve(&on_border.iter().map(|r| r.pts.clone()).collect::<Vec<_>>(), extent);
            rings.extend(joined.into_iter().map(|pts| Piece { pts, ..template.clone() }));
        }
        let (mut exteriors, holes): (Vec<Piece>, Vec<Piece>) = rings.into_iter().partition(|r| area2(&r.pts) > 0.0);
        for h in holes {
            let Some(at) = vector::label_point(&h.pts) else { continue };
            let around = exteriors.iter_mut().filter(|e| point_in_ring(at, &e.pts) && holds(&e.pts, &h.pts)).min_by(|a, b| area2(&a.pts).total_cmp(&area2(&b.pts)));
            if let Some(e) = around {
                e.holes.push(h.pts);
            }
        }
        out.extend(exteriors);
    }
    out
}

/// Join line pieces of one feature (same key, so same id) whose ends meet on
/// a tile border. Each tile may store its piece in either direction, so any
/// end may meet any end; the pieces are turned to run on before joining.
fn join_lines(all: &mut Vec<Piece>, extent: f64) {
    let near = |p: P, q: P| (p[0] - q[0]).abs() <= EPS && (p[1] - q[1]).abs() <= EPS;
    let border = |p: P| on_border(p[0].round(), extent) || on_border(p[1].round(), extent);
    // The end of a piece, or its start when it is to be reversed.
    let end = |pts: &[P], reversed: bool| if reversed { pts[0] } else { pts[pts.len() - 1] };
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
        loop {
            let found = (0..g.len()).flat_map(|i| [(i, false), (i, true)]).find_map(|(i, ri)| {
                let at = end(&g[i].pts, ri);
                // Piece j starts where i ends: its start, or its end when reversed.
                (0..g.len()).flat_map(|j| [(j, false), (j, true)]).find(|&(j, rj)| j != i && border(at) && near(end(&g[j].pts, !rj), at)).map(|(j, rj)| (i, ri, j, rj))
            });
            let Some((i, ri, j, rj)) = found else { break };
            let mut next = g.remove(j).pts;
            let i = if j < i { i - 1 } else { i };
            if ri {
                g[i].pts.reverse();
            }
            if rj {
                next.reverse();
            }
            g[i].pts.extend_from_slice(&next[1..]);
        }
        all.extend(g);
    }
}

/// Whether ring `outer` holds ring `inner`: every point of `inner` lies
/// inside it or on its outline (a hole may touch its exterior).
fn holds(outer: &[P], inner: &[P]) -> bool {
    let on_outline = |p: P| {
        (0..outer.len()).any(|i| {
            let (a, b) = (outer[i], outer[(i + 1) % outer.len()]);
            let (d, w) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
            let len2 = d[0] * d[0] + d[1] * d[1];
            let t = if len2 > 0.0 { ((w[0] * d[0] + w[1] * d[1]) / len2).clamp(0.0, 1.0) } else { 0.0 };
            (w[0] - t * d[0]).hypot(w[1] - t * d[1]) < 1e-6
        })
    };
    inner.iter().all(|p| point_in_ring(*p, outer) || on_outline(*p))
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

/// Whether a piece reaches into the rectangle `r` (global units): its
/// geometry, not just its bounding box.
fn reaches(p: &Piece, r: [f64; 4]) -> bool {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for q in &p.pts {
        lo = [lo[0].min(q[0]), lo[1].min(q[1])];
        hi = [hi[0].max(q[0]), hi[1].max(q[1])];
    }
    if lo[0] > r[2] || hi[0] < r[0] || lo[1] > r[3] || hi[1] < r[1] {
        return false;
    }
    match p.kind {
        Kind::Point => p.pts.iter().any(|q| vector::inside(*q, r)),
        Kind::Line => !vector::clip_line(&p.pts, r).is_empty(),
        Kind::Ring => {
            // An outline crossing it, or the area around it (not a hole).
            let crosses = |ring: &Vec<P>| {
                let closed: Vec<P> = ring.iter().chain(ring.first()).copied().collect();
                !vector::clip_line(&closed, r).is_empty()
            };
            let corner = [r[0], r[1]];
            std::iter::once(&p.pts).chain(&p.holes).any(crosses) || (point_in_ring(corner, &p.pts) && !p.holes.iter().any(|h| point_in_ring(corner, h)))
        }
    }
}

/// What the tiles gave per wanted theme.
pub struct Tiled {
    /// Same order as the themes asked for.
    pub per_theme: Vec<Vec<Feature>>,
    /// Themes the tiles could not give whole: a feature reaching beyond the
    /// fetched tiles (when the import is not clipped), or a water area whose
    /// name label may lie beyond them.
    pub unsure: Vec<&'static str>,
    /// Why the ring of tiles around them, which might have completed the
    /// unsure themes, could not be fetched.
    pub padding_error: Option<String>,
}

/// The features per wanted theme (same order as `wanted`) from decoded
/// tiles, which form a rectangle; with `bbox` (lon/lat `[w, s, e, n]`) only
/// those reaching into it, as Overpass would return them. `whole`: the
/// features are placed as they are, not clipped to the site.
fn build(tiles: &[((i64, i64), Vec<mvt::Layer>)], wanted: &[&str], bbox: Option<[f64; 4]>, whole: bool) -> Tiled {
    let extent = tiles.iter().flat_map(|(_, ls)| ls.first()).map(|l| l.extent as f64).next().unwrap_or(4096.0);
    let world = f64::from(1u32 << ZOOM) * extent;
    let mut water_names = Vec::new();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut polys = 0;
    for (tile, layers) in tiles {
        pieces.extend(tile_pieces(*tile, layers, wanted, &mut water_names, &mut polys));
    }
    let (rings, rest): (Vec<Piece>, Vec<Piece>) = pieces.into_iter().partition(|p| p.kind == Kind::Ring);
    let (mut lines, points): (Vec<Piece>, Vec<Piece>) = rest.into_iter().partition(|p| p.kind == Kind::Line);
    let mut rings = areas(rings, extent);
    join_lines(&mut lines, extent);
    // Lakes and rivers are named by their label: the same feature id, or
    // (without ids) a label point inside them.
    for r in rings.iter_mut().filter(|r| r.water.is_some() && !r.props.contains_key("name") && area2(&r.pts) > 0.0) {
        let id = r.water.flatten();
        let label = water_names.iter().find(|l| match (id, l.id) {
            (Some(a), Some(b)) => a == b,
            _ => l.pts.iter().any(|p| point_in_ring(*p, &r.pts)),
        });
        if let Some(l) = label {
            r.props.insert("name".into(), l.name.clone().into());
        }
    }
    // The edge of the fetched tiles, where features were cut off.
    let (x0, y0) = tiles.iter().fold((i64::MAX, i64::MAX), |m, ((x, y), _)| (m.0.min(*x), m.1.min(*y)));
    let (x1, y1) = tiles.iter().fold((i64::MIN, i64::MIN), |m, ((x, y), _)| (m.0.max(*x + 1), m.1.max(*y + 1)));
    let edge = [x0, y0, x1, y1].map(|v| v as f64 * extent);
    let cut_off = |p: &Piece| !p.whole && std::iter::once(&p.pts).chain(&p.holes).flatten().any(|q| [q[0], q[1], q[0], q[1]].iter().zip(edge).any(|(v, e)| (v - e).abs() < 1e-6));
    let site = bbox.map(|[w, s, e, n]| {
        let ([x0, y0], [x1, y1]) = (to_global(w, n, world), to_global(e, s, world));
        [x0, y0, x1, y1]
    });
    // A seam inside the fetched tiles that the join could not close: an
    // artificial wall, in the import unless the site clips it away.
    let open_seam = |p: &Piece| {
        p.kind == Kind::Ring
            && std::iter::once(&p.pts).chain(&p.holes).any(|r| {
                (0..r.len()).any(|k| {
                    let Some(s) = seam(r, k, extent) else { return false };
                    let on_edge = if s.0 { s.1 == edge[0] || s.1 == edge[2] } else { s.1 == edge[1] || s.1 == edge[3] };
                    !on_edge && (whole || site.is_none_or(|rect| !vector::clip_line(&[r[k], r[(k + 1) % r.len()]], rect).is_empty()))
                })
            })
    };
    let mut out = Tiled { per_theme: wanted.iter().map(|_| Vec::new()).collect(), unsure: Vec::new(), padding_error: None };
    let mut kept = Vec::new();
    for p in rings.into_iter().chain(lines).chain(points).filter(|p| site.is_none_or(|r| reaches(p, r))) {
        if open_seam(&p) || (p.kind != Kind::Point && (whole || (p.water.is_some() && !p.props.contains_key("name"))) && cut_off(&p)) {
            for t in &p.themes {
                if !out.unsure.contains(t) {
                    out.unsure.push(t);
                }
            }
        }
        kept.push(p);
    }
    for p in kept {
        let pts: Vec<[f64; 2]> = p.pts.iter().map(|q| to_lonlat(*q, world)).collect();
        let mut f = Feature { props: p.props, ..Default::default() };
        match p.kind {
            Kind::Point => f.points = pts,
            Kind::Line => f.lines.push((pts, false)),
            Kind::Ring => f.push_area(std::iter::once(pts).chain(p.holes.iter().map(|h| h.iter().map(|q| to_lonlat(*q, world)).collect()))),
        }
        for t in &p.themes {
            if let Some(i) = wanted.iter().position(|w| w == t) {
                out.per_theme[i].push(f.clone());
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

/// Fetch tiles, four at a time.
fn get_tiles(template: &str, tiles: &[(i64, i64)], progress: &dyn Fn(String)) -> Result<Vec<((i64, i64), Vec<mvt::Layer>)>, String> {
    use crate::lang::{current, Lang};
    let total = tiles.len();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut done: Vec<((i64, i64), Vec<mvt::Layer>)> = Vec::with_capacity(total);
    std::thread::scope(|scope| -> Result<(), String> {
        for _ in 0..WORKERS.min(total) {
            let (tx, next) = (tx.clone(), &next);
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
    Ok(done)
}

/// Fetch the wanted themes for a lon/lat box `[w, s, e, n]`. `whole`: the
/// import is not clipped to the site, so features must not be cut off at
/// the edge of the tiles.
pub fn fetch(bbox: [f64; 4], wanted: &[&str], whole: bool, progress: &dyn Fn(String)) -> Result<Tiled, String> {
    let area = Tiles::covering(bbox);
    if area.count() > MAX_TILES {
        return Err(format!("OpenFreeMap: {} tiles > {MAX_TILES}", area.count()));
    }
    let template = template()?;
    let mut tiles = get_tiles(&template, &area.list(), progress)?;
    tiles.sort_by_key(|(t, _)| (t.1, t.0));
    let mut built = build(&tiles, wanted, Some(bbox), whole);
    let wider = area.grown();
    if !built.unsure.is_empty() && wider.count() <= MAX_TILES {
        // One more ring of tiles completes most of what was cut off; what
        // still reaches the edge is left to Overpass.
        let ring: Vec<(i64, i64)> = wider.list().into_iter().filter(|t| !area.contains(*t)).collect();
        match get_tiles(&template, &ring, progress) {
            Ok(more) => {
                tiles.extend(more);
                tiles.sort_by_key(|(t, _)| (t.1, t.0));
                built = build(&tiles, wanted, Some(bbox), whole);
            }
            Err(e) => built.padding_error = Some(e),
        }
    }
    Ok(built)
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
        let area = Tiles::covering([5.0453, 52.0323, 5.0747, 52.0477]);
        assert_eq!(area.list(), vec![(8421, 5408), (8422, 5408), (8421, 5409), (8422, 5409)]);
        assert_eq!(area.count(), 4);
        assert_eq!(area.grown().count(), 16);
        assert!(area.grown().contains((8420, 5407)) && !area.contains((8420, 5407)));
    }

    #[test]
    fn a_huge_site_is_counted_not_listed() {
        // Nearly the whole world: 2^28 tiles, counted without listing them.
        let area = Tiles::covering([-179.0, -84.0, 179.0, 84.0]);
        assert!(area.count() > 200_000_000);
    }

    /// Tile units of tile `t` to a lon/lat box `[w, s, e, n]` from (x0, y0) to (x1, y1).
    fn site(t: (i64, i64), [x0, y0, x1, y1]: [f64; 4]) -> [f64; 4] {
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let (ox, oy) = (t.0 as f64 * 4096.0, t.1 as f64 * 4096.0);
        let [w, n] = to_lonlat([ox + x0, oy + y0], world);
        let [e, s] = to_lonlat([ox + x1, oy + y1], world);
        [w, s, e, n]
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
        let out = build(&[((0, 0), a), ((1, 0), b)], &["gebouwen", "wegen"], None, false).per_theme;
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
    fn a_name_along_part_of_an_edge_names_that_part() {
        let mut names = HashMap::new();
        // Along the first half of the edge, a unit off: rounded otherwise.
        names.insert(edge([0, 1], [30, 1]), "A".to_string());
        assert_eq!(by_name(&[[0, 0], [60, 0]], &names), vec![(Some("A"), vec![[0, 0], [30, 0]]), (None, vec![[30, 0], [60, 0]])]);
        // A street that only meets it is not along it.
        names.insert(edge([60, 0], [60, 40]), "C".to_string());
        assert_eq!(by_name(&[[0, 0], [60, 0]], &names)[0].0, Some("A"));
        // Two streets in turn along one edge: each names its part.
        names.insert(edge([40, 0], [60, 0]), "B".to_string());
        assert_eq!(by_name(&[[0, 0], [60, 0]], &names), vec![(Some("A"), vec![[0, 0], [30, 0]]), (None, vec![[30, 0], [40, 0]]), (Some("B"), vec![[40, 0], [60, 0]])]);
        // Two names along the same stretch: neither.
        names.insert(edge([20, 0], [50, 0]), "D".to_string());
        assert_eq!(by_name(&[[0, 0], [60, 0]], &names), vec![(None, vec![[0, 0], [60, 0]])]);
    }

    #[test]
    fn themes_names_and_points() {
        let lake = vec![[100, 100], [900, 100], [900, 900], [100, 900]];
        let pool = vec![[1000, 1000], [1100, 1000], [1100, 1100], [1000, 1100]];
        let layers = decode(&[
            ("water", vec![f(1, &[("class", "lake")], G::Rings(vec![lake])), f(2, &[("class", "swimming_pool")], G::Rings(vec![pool]))]),
            ("water_name", vec![f(1, &[("name", "Plas")], G::Points(vec![[500, 500]]))]),
            ("waterway", vec![f(4, &[("class", "ditch"), ("brunnel", "tunnel")], G::Lines(vec![vec![[0, 2000], [500, 2000]]]))]),
            ("transportation", vec![f(5, &[("class", "transit"), ("subclass", "light_rail"), ("brunnel", "bridge")], G::Lines(vec![vec![[0, 3000], [500, 3000]]]))]),
            // Equal numbers come as one multipoint; the one in the buffer belongs to the neighbour.
            ("housenumber", vec![f(6, &[("housenumber", "12")], G::Points(vec![[10, 10], [20, 20], [-30, 20]]))]),
        ]);
        let out = build(&[((0, 0), layers)], &["water", "kunstwerken", "spoor", "huisnummers", "wegen"], None, false).per_theme;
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
        let all = build(&[((8421, 5408), layers.clone())], &["gebouwen"], None, false).per_theme[0].len();
        // The east half of the tile (it spans 5.0317..5.0537 E).
        let half = build(&[((8421, 5408), layers)], &["gebouwen"], Some([5.0427, 52.03, 5.06, 52.06]), false).per_theme[0].len();
        assert!(half > 0 && half < all, "{half} of {all}");
    }

    #[test]
    fn a_line_passing_the_site_by_is_left_out() {
        // Its bounding box overlaps the site; the line itself does not.
        let road = vec![[100, 100], [200, 200]];
        let layers = decode(&[("transportation", vec![f(1, &[("class", "minor")], G::Lines(vec![road]))])]);
        let near = site((0, 0), [110.0, 175.0, 125.0, 190.0]);
        assert!(build(&[((0, 0), layers.clone())], &["wegen"], Some(near), false).per_theme[0].is_empty());
        let across = site((0, 0), [140.0, 140.0, 160.0, 160.0]);
        assert_eq!(build(&[((0, 0), layers)], &["wegen"], Some(across), false).per_theme[0].len(), 1);
    }

    #[test]
    fn an_area_around_the_site_is_kept() {
        let lake = vec![[100, 100], [900, 100], [900, 900], [100, 900]];
        let layers = decode(&[("water", vec![f(12, &[("class", "lake")], G::Rings(vec![lake]))])]);
        let inner = site((0, 0), [400.0, 400.0, 500.0, 500.0]);
        assert_eq!(build(&[((0, 0), layers)], &["water"], Some(inner), false).per_theme[0].len(), 1);
    }

    #[test]
    fn lines_join_whichever_way_each_tile_stores_them() {
        // West piece runs east to the border; the east piece runs west to it.
        let a = decode(&[("transportation", vec![f(9, &[("class", "minor")], G::Lines(vec![vec![[4000, 500], [4160, 500]]]))])]);
        let b = decode(&[("transportation", vec![f(9, &[("class", "minor")], G::Lines(vec![vec![[104, 500], [-64, 500]]]))])]);
        let out = build(&[((0, 0), a.clone()), ((1, 0), b.clone())], &["wegen"], None, false).per_theme;
        assert_eq!(out[0].len(), 1, "one road: {:?}", out[0]);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let xs: Vec<f64> = out[0][0].lines[0].0.iter().map(|p| ((p[0] + 180.0) / 360.0 * world).round()).collect();
        assert_eq!(xs, vec![4000.0, 4096.0, 4200.0]);
        // Both pieces running away from the border join as well.
        let a = decode(&[("transportation", vec![f(9, &[("class", "minor")], G::Lines(vec![vec![[4160, 500], [4000, 500]]]))])]);
        assert_eq!(build(&[((0, 0), a), ((1, 0), b)], &["wegen"], None, false).per_theme[0].len(), 1);
    }

    /// The building of the bundled tile from x = 4076 to 4137 crosses its
    /// east border; the tile holds all of it in its buffer.
    #[test]
    fn an_unclipped_import_gets_whole_buildings_or_none() {
        let a = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let area = site((8421, 5408), [4050.0, 2450.0, 4090.0, 2560.0]);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let ox = 8421.0 * 4096.0;
        let xs = |t: &Tiled| -> Vec<Vec<f64>> { t.per_theme[0].iter().map(|f| f.lines[0].0.iter().map(|p| ((p[0] + 180.0) / 360.0 * world - ox).round()).collect()).collect() };
        // The tile holds it whole: no need for the next tile.
        for clip in [false, true] {
            let out = build(&[((8421, 5408), a.clone())], &["gebouwen"], Some(area), !clip);
            assert!(out.unsure.is_empty(), "{:?}", out.unsure);
            let rings = xs(&out);
            let whole = rings.iter().find(|xs| xs.contains(&4076.0)).expect("the building");
            assert_eq!(whole.len(), 4, "{whole:?}");
            assert_eq!(whole.iter().cloned().fold(f64::MIN, f64::max), 4137.0);
        }
        // The next tile holds it whole as well: it comes once.
        let b = decode(&[("building", vec![f(1, &[], G::Rings(vec![vec![[-20, 2513], [7, 2437], [41, 2449], [14, 2525]]]))])]);
        let out = build(&[((8421, 5408), a), ((8422, 5408), b)], &["gebouwen"], Some(area), true);
        assert!(out.unsure.is_empty(), "{:?}", out.unsure);
        assert_eq!(xs(&out).iter().filter(|xs| xs.contains(&4076.0)).count(), 1);
    }

    /// A U-shaped building, its back in tile A and both arms crossing into
    /// tile B: two separate crossings of one tile border. Neither tile holds
    /// it whole (buffers of 64 units).
    #[test]
    fn a_building_crossing_one_border_twice_is_joined_without_seams() {
        let a = decode(&[("building", vec![f(1, &[], G::Rings(vec![vec![[3800, 100], [4160, 100], [4160, 200], [3900, 200], [3900, 300], [4160, 300], [4160, 400], [3800, 400]]]))])]);
        let arm = |y: i64| vec![[-64, y], [304, y], [304, y + 100], [-64, y + 100]];
        let b = decode(&[("building", vec![f(2, &[], G::Rings(vec![arm(100), arm(300)]))])]);
        let everything = site((0, 0), [3000.0, 0.0, 4096.0 + 1000.0, 1000.0]);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        for whole in [false, true] {
            let out = build(&[((0, 0), a.clone()), ((1, 0), b.clone())], &["gebouwen"], Some(everything), whole);
            assert!(out.unsure.is_empty(), "{:?}", out.unsure);
            assert_eq!(out.per_theme[0].len(), 1, "one building: {:?}", out.per_theme[0]);
            let ring: Vec<[f64; 2]> = out.per_theme[0][0].lines[0].0.iter().map(|p| to_global(p[0], p[1], world)).map(|q| [q[0].round(), q[1].round()]).collect();
            assert_eq!(ring.len(), 8, "no seam left: {ring:?}");
            assert!(ring.iter().all(|q| q[0] != 4096.0), "{ring:?}");
            assert_eq!(out.per_theme[0][0].lines.len(), 1);
        }
        // Without its second arm in tile B, one seam cannot be closed: an
        // unclipped import, or a site across that seam, takes the theme from
        // Overpass; a site away from it does not need to.
        let b1 = decode(&[("building", vec![f(2, &[], G::Rings(vec![arm(100)]))])]);
        let tiles = [((0, 0), a), ((1, 0), b1)];
        assert_eq!(build(&tiles, &["gebouwen"], Some(everything), true).unsure, vec!["gebouwen"]);
        assert_eq!(build(&tiles, &["gebouwen"], Some(everything), false).unsure, vec!["gebouwen"]);
        let back = site((0, 0), [3810.0, 110.0, 3890.0, 390.0]);
        assert!(build(&tiles, &["gebouwen"], Some(back), false).unsure.is_empty());
    }

    /// A lake across the border of two tiles with an island across it too.
    #[test]
    fn a_site_on_an_island_gets_no_water() {
        let a = decode(&[("water", vec![f(5, &[("class", "lake"), ("name", "Plas")], G::Rings(vec![vec![[3600, 100], [4160, 100], [4160, 900], [3600, 900]], vec![[3900, 300], [3900, 700], [4160, 700], [4160, 300]]]))])]);
        let b = decode(&[("water", vec![f(5, &[("class", "lake"), ("name", "Plas")], G::Rings(vec![vec![[-64, 100], [504, 100], [504, 900], [-64, 900]], vec![[-64, 300], [-64, 700], [104, 700], [104, 300]]]))])]);
        let tiles = [((0, 0), a), ((1, 0), b)];
        // A site on the island, on either side of the border: no water there.
        for x in [3950.0, 4120.0] {
            let island = site((0, 0), [x, 400.0, x + 10.0, 410.0]);
            let out = build(&tiles, &["water"], Some(island), false);
            assert!(out.per_theme[0].is_empty(), "{:?}", out.per_theme[0]);
        }
        // A site on the water: one lake, its exterior and its island, whole.
        let water = site((0, 0), [3700.0, 400.0, 3710.0, 410.0]);
        let out = build(&tiles, &["water"], Some(water), true);
        assert!(out.unsure.is_empty(), "{:?}", out.unsure);
        assert_eq!(out.per_theme[0].len(), 1);
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let rings: Vec<usize> = out.per_theme[0][0].lines.iter().map(|l| l.0.len()).collect();
        assert_eq!(rings, vec![4, 4], "{:?}", out.per_theme[0][0].lines);
        let hole_xs: Vec<f64> = out.per_theme[0][0].lines[1].0.iter().map(|p| to_global(p[0], p[1], world)[0].round()).collect();
        assert_eq!(hole_xs.iter().cloned().fold(f64::MIN, f64::max), 4200.0);
    }

    /// A courtyard building and a separate building inside its courtyard,
    /// both across the border of two tiles: the courtyard's label point lies
    /// inside both, but only the courtyard building holds the courtyard.
    #[test]
    fn a_courtyard_stays_with_the_building_around_it() {
        // Exterior x 3500..4700, courtyard 3700..4500, separate building 3950..4250.
        let rect = |x0: i64, y0: i64, x1: i64, y1: i64| vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let hole = |x0: i64, y0: i64, x1: i64, y1: i64| vec![[x0, y0], [x0, y1], [x1, y1], [x1, y0]];
        let a = decode(&[("building", vec![f(1, &[], G::Rings(vec![rect(3500, 100, 4160, 900), hole(3700, 300, 4160, 700)])), f(2, &[], G::Rings(vec![rect(3950, 450, 4160, 550)]))])]);
        let b = decode(&[("building", vec![f(3, &[], G::Rings(vec![rect(-64, 100, 604, 900), hole(-64, 300, 404, 700)])), f(4, &[], G::Rings(vec![rect(-64, 450, 154, 550)]))])]);
        let tiles = [((0, 0), a), ((1, 0), b)];
        // A site in the empty courtyard, across the tile border: no building.
        let courtyard = site((0, 0), [3800.0, 380.0, 4200.0, 420.0]);
        let out = build(&tiles, &["gebouwen"], Some(courtyard), false);
        assert!(out.per_theme[0].is_empty(), "{:?}", out.per_theme[0]);
        // Everything: the courtyard building with its hole, the other without.
        let everything = site((0, 0), [3000.0, 0.0, 5000.0, 1000.0]);
        let out = build(&tiles, &["gebouwen"], Some(everything), false);
        assert!(out.unsure.is_empty(), "{:?}", out.unsure);
        let mut rings: Vec<usize> = out.per_theme[0].iter().map(|f| f.lines.len()).collect();
        rings.sort_unstable();
        assert_eq!(rings, vec![1, 2], "{:?}", out.per_theme[0]);
    }

    /// Water area 168758963 of the bundled tile has a hole; the site lies in it.
    #[test]
    fn a_site_in_the_hole_of_a_real_lake_gets_no_water() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let island = site((8421, 5408), [1564.0, 3863.0, 1574.0, 3873.0]);
        let out = build(&[((8421, 5408), layers)], &["water"], Some(island), false);
        assert!(out.per_theme[0].is_empty(), "{:?}", out.per_theme[0]);
    }

    /// A Web Mercator site across the shore of the island in water area
    /// 168758963 of the bundled tile: water on the west, island on the east.
    /// Placed, the lake is one outline around the water in the site; the
    /// island's shore is not drawn twice and no line runs over the island.
    #[test]
    fn a_site_across_an_island_shore_gets_one_water_outline() {
        use super::super::site::Site;
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let (x0, y0, x1, y1) = (1540.0, 3863.0, 1574.0, 3873.0);
        let bbox = site((8421, 5408), [x0, y0, x1, y1]);
        let out = build(&[((8421, 5408), layers)], &["water"], Some(bbox), false);
        let lake: Vec<&Feature> = out.per_theme[0].iter().filter(|f| f.lines.len() > 1).collect();
        assert_eq!(lake.len(), 1, "{:?}", out.per_theme[0]);
        // Tile units to Web Mercator metres.
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let half = std::f64::consts::PI * 6_378_137.0;
        let merc = |x: f64, y: f64| [((8421.0 * 4096.0 + x) / world * 2.0 - 1.0) * half, (1.0 - (5408.0 * 4096.0 + y) / world * 2.0) * half];
        let ([w, s], [e, n]) = (merc(x0, y1), merc(x1, y0));
        let place = Site { crs: "EPSG:3857".into(), origin_e: (w + e) / 2.0, origin_n: (s + n) / 2.0, width: e - w, height: n - s, absolute: true, ..Site::default() };
        let to_site = vector::data_to_site(&place, "EPSG:4326", &out.per_theme[0]).unwrap();
        let (lines, _) = vector::feature_to_drawing(&place, lake[0], &*to_site, 1.0, true);
        assert!(lines.iter().all(|l| l.1));
        let rect = place.drawing_rect(1.0);
        let side_len = |l: &Vec<[f64; 2]>, x: f64| (0..l.len()).map(|i| (l[i], l[(i + 1) % l.len()])).filter(|(a, b)| a[0] == x && b[0] == x).map(|(a, b)| (b[1] - a[1]).abs()).sum::<f64>();
        let height = rect[3] - rect[1];
        // The west side is water, the east side partly island.
        let west: f64 = lines.iter().map(|l| side_len(&l.0, rect[0])).sum();
        let east: f64 = lines.iter().map(|l| side_len(&l.0, rect[2])).sum();
        assert!((west - height).abs() < 1e-6, "west {west} of {height}: {lines:?}");
        assert!(east < height - 1e-3, "east {east} of {height}: {lines:?}");
        // One outline, no edge of it drawn twice.
        assert_eq!(lines.len(), 1, "{lines:?}");
        let edges: Vec<([f64; 2], [f64; 2])> = lines.iter().flat_map(|(l, _)| (0..l.len()).map(move |i| (l[i], l[(i + 1) % l.len()]))).collect();
        for (i, a) in edges.iter().enumerate() {
            for b in &edges[i + 1..] {
                let same = |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9;
                assert!(!(same(a.0, b.1) && same(a.1, b.0)) && !(same(a.0, b.0) && same(a.1, b.1)), "{a:?} twice");
            }
        }
    }

    /// A KML placemark of two separate polygons, a footprint and a roof
    /// outline inside it, both around the site: each is clipped on its own,
    /// the smaller is no hole of the larger.
    #[test]
    fn separate_polygons_of_one_placemark_are_not_holes_of_each_other() {
        use super::super::{files, site::Site};
        let square = |a: i32, b: i32| format!("<Polygon><outerBoundaryIs><LinearRing><coordinates>{a},{a} {b},{a} {b},{b} {a},{b} {a},{a}</coordinates></LinearRing></outerBoundaryIs></Polygon>");
        let k = files::kml(&format!(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><MultiGeometry>{}{}</MultiGeometry></Placemark></kml>"#, square(-5, 15), square(-2, 12))).unwrap();
        assert_eq!(k.features[0].areas, vec![0..1, 1..2]);
        let place = Site { origin_e: 5.0, origin_n: 5.0, width: 10.0, height: 10.0, absolute: true, ..Site::default() };
        assert_eq!(place.drawing_rect(1.0), [0.0, 0.0, 10.0, 10.0]);
        let (lines, _) = vector::feature_to_drawing(&place, &k.features[0], &|p: [f64; 2]| Some(p), 1.0, true);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (ring, closed) in &lines {
            assert!(*closed);
            let mut corners: Vec<(i64, i64)> = ring.iter().map(|p| (p[0] as i64, p[1] as i64)).collect();
            corners.sort_unstable();
            corners.dedup();
            assert_eq!(corners, vec![(0, 0), (0, 10), (10, 0), (10, 10)], "{ring:?}");
        }
        // A hole of one polygon, listed before its outer boundary, still is one.
        let holed = files::kml(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><Polygon><innerBoundaryIs><LinearRing><coordinates>3,3 3,7 12,7 12,3 3,3</coordinates></LinearRing></innerBoundaryIs><outerBoundaryIs><LinearRing><coordinates>-5,-5 15,-5 15,15 -5,15 -5,-5</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark></kml>"#).unwrap();
        let (lines, _) = vector::feature_to_drawing(&place, &holed.features[0], &|p: [f64; 2]| Some(p), 1.0, true);
        assert_eq!(lines.len(), 1, "one outline around the area outside the hole: {lines:?}");
    }

    /// Transportation line 15255584452 of the bundled tile is Nedereindseweg.
    /// Its `transportation_name` counterpart is cut at other buffer edges:
    /// west it runs from [744, 897] to [-128, -87] where the line runs to
    /// [-64, -15], east it starts at [4224, 2432] where the line starts at
    /// [4160, 2391]. Sites on either end stretch inside the tile get the name.
    #[test]
    fn a_road_cut_at_another_buffer_edge_keeps_its_name() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        for area in [[490.0, 605.0, 510.0, 640.0], [4040.0, 2310.0, 4060.0, 2335.0]] {
            let out = build(&[((8421, 5408), layers.clone())], &["wegen"], Some(site((8421, 5408), area)), false);
            let roads: Vec<&Feature> = out.per_theme[0].iter().filter(|f| f.props.get("class").and_then(Value::as_str) == Some("tertiary")).collect();
            assert!(!roads.is_empty(), "{area:?}: {:?}", out.per_theme[0]);
            for r in roads {
                assert_eq!(r.props.get("name").and_then(Value::as_str), Some("Nedereindseweg"), "{area:?}: {r:?}");
            }
        }
    }

    /// Service road 70654960 of the bundled tile runs from [2578, 1743] to
    /// [2595, 1674]; its `transportation_name` counterpart, Nedereindseweg,
    /// runs from [2578, 1743] to [2600, 1657], simplified otherwise. Both ends
    /// lie inside the tile, and the unnamed edge ends the line. A site that
    /// holds only this edge still gets the name.
    #[test]
    fn a_road_simplified_otherwise_inside_the_tile_keeps_its_name() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let out = build(&[((8421, 5408), layers)], &["wegen"], Some(site((8421, 5408), [2585.0, 1695.0, 2592.0, 1710.0])), false);
        let roads = &out.per_theme[0];
        assert!(!roads.is_empty());
        for r in roads {
            assert_eq!(r.props.get("name").and_then(Value::as_str), Some("Nedereindseweg"), "{r:?}");
        }
    }

    /// Land use comes from Overpass: the tiles hold only some classes, so a
    /// landfill would be missing.
    #[test]
    fn land_use_is_not_taken_from_the_tiles() {
        assert!(!covers("landgebruik"));
        let layers = decode(&[("landuse", vec![f(1, &[("class", "landfill")], G::Rings(vec![vec![[100, 100], [900, 100], [900, 900], [100, 900]]]))])]);
        assert!(build(&[((0, 0), layers)], &["landgebruik"], None, false).per_theme[0].is_empty());
    }

    /// A lake on the east border of tile A, its label point well inside tile
    /// B, carried by both tiles (labels have a buffer of a whole tile).
    #[test]
    fn a_lake_is_named_by_its_label_in_another_tile() {
        let label = || ("water_name", vec![f(70, &[("name", "De Plas")], G::Points(vec![[5000, 500]]))]);
        let a = decode(&[("water", vec![f(70, &[("class", "lake")], G::Rings(vec![vec![[3900, 100], [4160, 100], [4160, 900], [3900, 900]]]))]), label()]);
        let b = decode(&[("water", vec![f(70, &[("class", "lake")], G::Rings(vec![vec![[-64, 100], [1500, 100], [1500, 900], [-64, 900]]]))]), ("water_name", vec![f(70, &[("name", "De Plas")], G::Points(vec![[904, 500]]))])]);
        // A site on the west shore, in tile A only.
        let shore = site((0, 0), [3800.0, 400.0, 3950.0, 500.0]);
        let named = |t: &Tiled| t.per_theme[0].iter().all(|f| f.props.get("name").and_then(Value::as_str) == Some("De Plas"));
        let one = build(&[((0, 0), a.clone())], &["water"], Some(shore), false);
        assert!(one.unsure.is_empty() && one.per_theme[0].len() == 1 && named(&one));
        let two = build(&[((0, 0), a), ((1, 0), b)], &["water"], Some(shore), false);
        assert!(two.unsure.is_empty() && two.per_theme[0].len() == 1 && named(&two));
        // Without a label anywhere, a lake cut off by the tile edge may still
        // have a name: the tiles cannot tell, so water is not whole.
        let bare = decode(&[("water", vec![f(71, &[("class", "lake")], G::Rings(vec![vec![[3900, 100], [4160, 100], [4160, 900], [3900, 900]]]))])]);
        assert_eq!(build(&[((0, 0), bare.clone())], &["water"], Some(shore), false).unsure, vec!["water"]);
        // Inside the tiles it is simply unnamed.
        let small = decode(&[("water", vec![f(72, &[("class", "lake")], G::Rings(vec![vec![[3700, 100], [4000, 100], [4000, 900], [3700, 900]]]))])]);
        assert!(build(&[((0, 0), small)], &["water"], Some(shore), false).unsure.is_empty());
    }

    /// Lines and points are clipped to the tile; areas are too, unless the
    /// tile holds them whole, buffer included.
    #[test]
    fn real_tile_is_clipped_to_itself_and_its_buffer() {
        let layers = mvt::decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let out = build(&[((8421, 5408), layers)], &["gebouwen", "wegen", "water", "huisnummers"], None, false).per_theme;
        let world = f64::from(1u32 << ZOOM) * 4096.0;
        let within = |p: &[f64; 2], margin: f64| {
            let q = to_global(p[0], p[1], world);
            let (x, y) = (q[0] - 8421.0 * 4096.0, q[1] - 5408.0 * 4096.0);
            x >= -margin - 1e-6 && x <= 4096.0 + margin + 1e-6 && y >= -margin - 1e-6 && y <= 4096.0 + margin + 1e-6
        };
        for f in out.iter().flatten() {
            let areas = f.lines.iter().all(|l| l.1);
            let margin = if areas { 64.0 } else { 0.0 };
            assert!(f.lines.iter().flat_map(|l| &l.0).chain(&f.points).all(|p| within(p, margin)), "{f:?}");
        }
        assert!(out[0].len() > 150, "buildings: {}", out[0].len());
        assert!(!out[1].is_empty() && !out[2].is_empty() && !out[3].is_empty());
        // Water area 168758963 keeps its hole.
        assert!(out[2].iter().any(|f| f.lines.len() > 1));
    }
}
