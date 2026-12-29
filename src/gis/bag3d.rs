use std::collections::BTreeMap;

use serde_json::Value;

use super::citygml::corners;
use super::downloads::{side_by_side, still_wanted, CONNECTIONS};

pub const API: &str = "https://api.3dbag.nl/latest/features/collections/pand/items";
pub const CREDIT: &str = "© 3DBAG by tudelft3d and 3DGI (CC BY 4.0)";
const OBJECTS_PER_PAGE: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lod {
    L12,
    L13,
    L22,
}

impl Lod {
    pub fn code(self) -> &'static str {
        match self {
            Lod::L12 => "1.2",
            Lod::L13 => "1.3",
            Lod::L22 => "2.2",
        }
    }

    pub fn parse(s: &str) -> Option<Lod> {
        match s.trim().trim_start_matches(['L', 'l']).trim_start_matches(['o', 'O', 'd', 'D']) {
            "1.2" | "12" => Some(Lod::L12),
            "1.3" | "13" => Some(Lod::L13),
            "2.2" | "22" => Some(Lod::L22),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Roof,
    Wall,
    Ground,
    Other,
}

pub type Surface = Vec<Vec<[f64; 3]>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Model {
    Detailed,
    Block,
    #[default]
    FootprintOnly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clearance {
    Measured { confidence: Option<f64> },
    Assumed,
    Unstated,
}

#[derive(Clone, Debug)]
pub struct Underpass {
    pub surface: Surface,
    pub height: Option<f64>,
    pub clearance: Clearance,
    pub passes_through: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct RoofPart {
    pub slope: f64,
    pub faces: f64,
    pub area: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Building {
    pub id: String,
    pub year: Option<i64>,
    pub ground: Option<f64>,
    pub roof: Option<f64>,
    pub model: Model,
    pub surfaces: Vec<(Kind, Surface)>,
    pub underpasses: Vec<Underpass>,
    pub roof_parts: Vec<RoofPart>,
    pub footprint: Vec<Surface>,
    pub attributes: Value,
}

impl Building {
    pub fn may_be_wrong(&self) -> bool {
        self.model != Model::FootprintOnly && self.attributes["b3_kwaliteitsindicator"] == false
    }

    pub fn changed_since_measured(&self) -> Option<bool> {
        let Some(measured) = self.attributes["b3_pw_bron"].as_str().and_then(|s| s.to_ascii_lowercase().strip_prefix("ahn")?.parse::<u32>().ok()) else { return None };
        (measured..measured + 9).filter_map(|n| self.attributes[format!("b3_mutatie_ahn{n}_ahn{}", n + 1)].as_bool()).reduce(|a, b| a || b)
    }
}

#[derive(Debug, Default)]
pub struct Page {
    pub buildings: Vec<Building>,
    pub next: bool,
    pub matched: usize,
    pub edition: Option<String>,
}

#[derive(Debug, Default)]
pub struct Found {
    pub buildings: Vec<Building>,
    pub cut: bool,
    pub edition: Option<String>,
}

fn edition_of(doc: &Value) -> Option<String> {
    doc["links"].as_array()?.iter().filter_map(|l| l["href"].as_str()).flat_map(|link| link.split('/')).find_map(|part| {
        let day = part.strip_prefix('v').filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))?;
        Some(format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..]))
    })
}

fn kind_of(t: &str) -> Kind {
    match t {
        "RoofSurface" => Kind::Roof,
        "WallSurface" | "ClosureSurface" => Kind::Wall,
        "GroundSurface" | "OuterFloorSurface" => Kind::Ground,
        _ => Kind::Other,
    }
}

pub fn area(surface: &Surface) -> f64 {
    let of = |ring: &Vec<[f64; 3]>| {
        let n = across(ring);
        (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0
    };
    surface.first().map_or(0.0, of) - surface.iter().skip(1).map(of).sum::<f64>()
}

fn across(ring: &[[f64; 3]]) -> [f64; 3] {
    let Some(o) = ring.first() else { return [0.0; 3] };
    let mut n = [0.0f64; 3];
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2] - 2.0 * o[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0] - 2.0 * o[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1] - 2.0 * o[1]);
    }
    n
}

fn faces_of(g: &Value) -> Vec<(&Value, &Value)> {
    let (boundaries, values) = (&g["boundaries"], &g["semantics"]["values"]);
    let list = |of: &'_ Value| of.as_array().map_or(0, Vec::len);
    match g["type"].as_str() {
        Some("Solid") => (0..list(boundaries)).flat_map(|shell| (0..list(&boundaries[shell])).map(move |face| (&boundaries[shell][face], &values[shell][face]))).collect(),
        Some("MultiSurface" | "CompositeSurface") => (0..list(boundaries)).map(|face| (&boundaries[face], &values[face])).collect(),
        _ => Vec::new(),
    }
}

pub fn parse_page(doc: &Value, lod: Lod) -> Result<Page, String> {
    let t = &doc["metadata"]["transform"];
    let scale: Vec<f64> = t["scale"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_else(|| vec![1.0; 3]);
    let shift: Vec<f64> = t["translate"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_else(|| vec![0.0; 3]);
    if scale.len() != 3 || shift.len() != 3 {
        return Err(crate::lang::tr("onbekende transformatie", "unknown transformation").into());
    }
    let mut buildings = Vec::new();
    for f in doc["features"].as_array().into_iter().flatten() {
        let verts: Vec<[f64; 3]> = f["vertices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let a = v.as_array()?;
                Some([a.first()?.as_f64()? * scale[0] + shift[0], a.get(1)?.as_f64()? * scale[1] + shift[1], a.get(2)?.as_f64()? * scale[2] + shift[2]])
            })
            .collect();
        let Some(objects) = f["CityObjects"].as_object() else { continue };
        let mut b = Building::default();
        if let Some((id, o)) = objects.iter().find(|(_, o)| o["type"] == "Building") {
            let a = &o["attributes"];
            b.id = a["identificatie"].as_str().unwrap_or(id).to_string();
            b.year = a["oorspronkelijkbouwjaar"].as_i64();
            b.ground = a["b3_z_maaiveld"].as_f64();
            b.roof = a["b3_z_dak_70p"].as_f64();
            b.attributes = a.clone();
        }
        let ring = |r: &Value| -> Vec<[f64; 3]> { corners(r.as_array().into_iter().flatten().filter_map(|i| verts.get(i.as_u64()? as usize).copied()).collect()) };
        for g in objects.values().flat_map(|o| o["geometry"].as_array().into_iter().flatten()) {
            let footprint = g["lod"].as_str() == Some("0");
            if !footprint && g["lod"].as_str() != Some(lod.code()) {
                continue;
            }
            for (boundary, value) in faces_of(g) {
                let surface: Surface = boundary.as_array().into_iter().flatten().map(ring).filter(|r| r.len() >= 3).collect();
                if surface.is_empty() {
                    continue;
                }
                if footprint {
                    b.footprint.push(surface);
                    continue;
                }
                let told = value.as_u64().map_or(&Value::Null, |i| &g["semantics"]["surfaces"][i as usize]);
                if told["type"] == "OuterCeilingSurface" {
                    let lowest = surface.iter().flatten().map(|p| p[2]).fold(f64::MAX, f64::min);
                    b.underpasses.push(Underpass {
                        height: b.ground.map(|ground| lowest - ground),
                        clearance: match told["b3_overbouw_hoogtebron"].as_str() {
                            Some("straatlidar") => Clearance::Measured { confidence: told["b3_overbouw_betrouwbaarheidsscore"].as_f64() },
                            Some("aanname") => Clearance::Assumed,
                            _ => Clearance::Unstated,
                        },
                        passes_through: told["b3_overbouw_is_doorgang"] == true,
                        surface,
                    });
                    continue;
                }
                if let (Some(slope), Some(faces)) = (told["b3_hellingshoek"].as_f64(), told["b3_azimut"].as_f64()) {
                    b.roof_parts.push(RoofPart { slope, faces, area: area(&surface) });
                }
                b.surfaces.push((told["type"].as_str().map_or(Kind::Other, kind_of), surface));
            }
        }
        b.model = match b.surfaces.is_empty() {
            true => Model::FootprintOnly,
            false if b.attributes["b3_extrusie"] == "lod11_fallback" => Model::Block,
            false => Model::Detailed,
        };
        if !b.surfaces.is_empty() || !b.footprint.is_empty() {
            buildings.push(b);
        }
    }
    Ok(Page {
        buildings,
        next: doc["links"].as_array().into_iter().flatten().any(|l| l["rel"] == "next"),
        matched: doc["numberMatched"].as_u64().unwrap_or(0) as usize,
        edition: edition_of(doc),
    })
}

pub fn fetch(bbox: [f64; 4], lod: Lod, max: usize, progress: &dyn Fn(String)) -> Result<Found, String> {
    let page = |index: usize| -> Result<_, String> {
        let url = format!("{API}?bbox={:.2},{:.2},{:.2},{:.2}&offset={}&limit={OBJECTS_PER_PAGE}", bbox[0], bbox[1], bbox[2], bbox[3], index * OBJECTS_PER_PAGE + 1);
        let doc = super::http::get_json(&url)?;
        parse_page(&doc, lod)
    };
    let mut pages = BTreeMap::new();
    let (mut found, mut asked, mut offered, mut edition) = (0, 1, 1, None);
    side_by_side(CONNECTIONS, vec![0], |&index| page(index), |index, answer| {
        still_wanted()?;
        let Page { buildings, next, matched: objects, edition: of_this_page } = answer?;
        edition = edition.take().or(of_this_page);
        found += buildings.len();
        pages.insert(index, buildings);
        progress(crate::lang::tr_format!("3D BAG: {found} van ongeveer {} panden…", "3D BAG: {found} of about {} buildings…", objects));
        offered = offered.max(objects.div_ceil(OBJECTS_PER_PAGE)).max(index + 1 + usize::from(next));
        let room = match index {
            _ if found >= max => 0,
            0 => CONNECTIONS,
            _ => 1,
        };
        let ask: Vec<usize> = (asked..offered).take(room).collect();
        asked += ask.len();
        Ok::<_, String>(ask)
    })?;
    let mut buildings: Vec<Building> = pages.into_values().flatten().collect();
    let cut = buildings.len() > max || asked < offered;
    buildings.truncate(max);
    Ok(Found { buildings, cut, edition })
}

fn left_out_between(ends: [usize; 2], holes: &[usize], pts: &[[f64; 3]]) -> Vec<usize> {
    const OFF_THE_LINE: f64 = 2e-3;
    let [i, j] = ends;
    let start = holes.iter().copied().filter(|h| *h <= i).max().unwrap_or(0);
    let end = holes.iter().copied().find(|h| *h > i).unwrap_or(pts.len());
    if !(start..end).contains(&j) {
        return Vec::new();
    }
    let (a, b, n) = (pts[i], pts[j], end - start);
    let way = [0, 1, 2].map(|k| b[k] - a[k]);
    let length2 = way.iter().map(|c| c * c).sum::<f64>();
    let is_between = |p: &usize| {
        let from = [0, 1, 2].map(|k| pts[*p][k] - a[k]);
        let along = (0..3).map(|k| from[k] * way[k]).sum::<f64>() / length2;
        let off = (0..3).map(|k| (from[k] - way[k] * along).powi(2)).sum::<f64>().sqrt();
        (0.0..=1.0).contains(&along) && off <= OFF_THE_LINE
    };
    let walked = |step: usize| (1..n).map(|k| start + (i - start + k * step) % n).take_while(|k| *k != j).collect::<Vec<_>>();
    let mut ways = [walked(1), walked(n - 1)];
    ways.sort_by_key(Vec::len);
    ways.into_iter().find(|path| path.iter().all(is_between)).unwrap_or_default()
}

struct Triangle {
    corners: [usize; 3],
    left_out: [Vec<usize>; 3],
}

fn with_every_corner(idx: &[usize], holes: &[usize], pts: &[[f64; 3]]) -> Vec<[usize; 3]> {
    let sides = |t: &[usize]| [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]];
    let edges: std::collections::HashSet<[usize; 2]> = idx.chunks_exact(3).flat_map(sides).collect();
    let mut left: Vec<Triangle> = idx.chunks_exact(3).map(|t| Triangle {
        corners: [t[0], t[1], t[2]],
        left_out: sides(t).map(|[a, b]| if edges.contains(&[b, a]) { Vec::new() } else { left_out_between([a, b], holes, pts) }),
    }).collect();
    let mut out = Vec::with_capacity(left.len());
    while let Some(Triangle { corners, mut left_out }) = left.pop() {
        let Some(k) = left_out.iter().position(|points| !points.is_empty()) else {
            out.push(corners);
            continue;
        };
        let [a, b, across] = [k, (k + 1) % 3, (k + 2) % 3].map(|i| corners[i]);
        let mut take = |i: usize| std::mem::take(&mut left_out[i % 3]);
        let (mut onward, to_across, from_across) = (take(k), take(k + 1), take(k + 2));
        let p = onward.remove(0);
        left.push(Triangle { corners: [a, p, across], left_out: [Vec::new(), Vec::new(), from_across] });
        left.push(Triangle { corners: [p, b, across], left_out: [onward, to_across, Vec::new()] });
    }
    out
}

pub fn triangulate(surface: &Surface) -> Vec<[[f64; 3]; 3]> {
    let outer = &surface[0];
    let n = across(outer);
    let drop = if n[2].abs() >= n[0].abs() && n[2].abs() >= n[1].abs() {
        2
    } else if n[0].abs() >= n[1].abs() {
        0
    } else {
        1
    };
    let (u, v) = match drop {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    };
    let mut pts: Vec<[f64; 3]> = Vec::new();
    let mut flat: Vec<f64> = Vec::new();
    let mut holes = Vec::new();
    for (i, ring) in surface.iter().enumerate() {
        let mut r: &[[f64; 3]] = ring;
        if r.len() > 3 && r.first() == r.last() {
            r = &r[..r.len() - 1];
        }
        if i > 0 {
            holes.push(pts.len());
        }
        for p in r {
            pts.push(*p);
            flat.push(p[u]);
            flat.push(p[v]);
        }
    }
    let (ou, ov) = (flat[0], flat[1]);
    for (i, c) in flat.iter_mut().enumerate() {
        *c -= if i % 2 == 0 { ou } else { ov };
    }
    match earcutr::earcut(&flat, &holes, 2) {
        Ok(idx) => {
            let turned = |corners: &mut dyn Iterator<Item = usize>| {
                let c: Vec<usize> = corners.collect();
                (0..c.len()).map(|k| (c[k], c[(k + 1) % c.len()])).map(|(p, q)| flat[2 * p] * flat[2 * q + 1] - flat[2 * q] * flat[2 * p + 1]).sum::<f64>()
            };
            let outside = turned(&mut (0..holes.first().copied().unwrap_or(pts.len())));
            let inside: f64 = idx.chunks_exact(3).map(|t| turned(&mut t.iter().copied())).sum();
            let is_turned = (outside < 0.0) != (inside < 0.0);
            with_every_corner(&idx, &holes, &pts).into_iter().map(|[a, b, c]| if is_turned { [a, c, b] } else { [a, b, c] }.map(|i| pts[i])).collect()
        }
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_cityjson() {
        let doc: Value = serde_json::from_str(
            r#"{"type":"FeatureCollection","numberMatched":7,"metadata":{"transform":{"scale":[0.001,0.001,0.001],"translate":[100000,400000,0]}},
            "links":[{"rel":"next","href":"https://api.3dbag.nl/next"}],
            "features":[{"type":"CityJSONFeature","id":"p1","vertices":[[0,0,0],[10000,0,0],[10000,10000,0],[0,10000,0],[0,0,6000],[10000,0,6000],[10000,10000,6000],[0,10000,6000]],
            "CityObjects":{"p1":{"type":"Building","attributes":{"identificatie":"NL.IMBAG.Pand.1","oorspronkelijkbouwjaar":1930,"status":"Pand in gebruik","b3_z_maaiveld":0.5,"b3_z_dak_70p":6.0},"children":["p1-0"]},
            "p1-0":{"type":"BuildingPart","geometry":[{"type":"Solid","lod":"1.2","boundaries":[[[[0,3,2,1]],[[4,5,6,7]],[[0,1,5,4]]]],"semantics":{"surfaces":[{"type":"GroundSurface"},{"type":"RoofSurface"},{"type":"WallSurface"}],"values":[[0,1,2]]}},
            {"type":"Solid","lod":"2.2","boundaries":[[[[0,1,2]]]]}]}}}]}"#,
        )
        .unwrap();
        let Page { buildings: b, next, matched, .. } = parse_page(&doc, Lod::L12).unwrap();
        assert_eq!((b.len(), matched, next), (1, 7, true));
        assert_eq!(b[0].id, "NL.IMBAG.Pand.1");
        assert_eq!(b[0].year, Some(1930));
        assert_eq!((b[0].ground, b[0].roof), (Some(0.5), Some(6.0)));
        let kinds: Vec<Kind> = b[0].surfaces.iter().map(|s| s.0).collect();
        assert_eq!(kinds, [Kind::Ground, Kind::Roof, Kind::Wall]);
        assert_eq!(b[0].surfaces[1].1[0][0], [100000.0, 400000.0, 6.0]);
        let tris = triangulate(&b[0].surfaces[2].1);
        assert_eq!(tris.len(), 2);
        let roof: Surface = vec![
            vec![[0.0, 0.0, 6.0], [10.0, 0.0, 6.0], [10.0, 10.0, 6.0], [0.0, 10.0, 6.0]],
            vec![[4.0, 4.0, 6.0], [4.0, 6.0, 6.0], [6.0, 6.0, 6.0], [6.0, 4.0, 6.0]],
        ];
        let tris = triangulate(&roof);
        let filled: f64 = tris.iter().map(|t| ((t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1])).abs() / 2.0).sum();
        assert!((filled - 96.0).abs() < 1e-9, "{filled}");
        let doubled: Surface = vec![vec![[0.0, 0.0, 6.0], [10.0, 0.0, 6.0], [10.0, 0.0, 6.0], [10.0, 5.0, 6.0], [10.0, 10.0, 6.0], [0.0, 10.0, 6.0], [0.0, 0.0, 6.0], [0.0, 0.0, 6.0]]];
        let filled: f64 = triangulate(&doubled).iter().map(|t| area(&vec![t.to_vec()])).sum();
        assert!((filled - 100.0).abs() < 1e-9, "{filled}");
        let doc: Value = serde_json::from_str(
            r#"{"numberMatched":2,"metadata":{"transform":{"scale":[1,1,1],"translate":[0,0,0]}},"links":[{"rel":"self","href":"https://api.3dbag.nl/v20261215/features"}],
            "features":[{"vertices":[[0,0,1],[4,0,1],[4,3,1]],"CityObjects":{"a":{"type":"Building","attributes":{"b3_extrusie":"skip","b3_z_maaiveld":1.0},"geometry":[{"type":"MultiSurface","lod":"0","boundaries":[[[0,1,2]]]}]}}},
            {"vertices":[[0,0,3],[4,0,3],[4,3,3]],"CityObjects":{"b":{"type":"Building","attributes":{"b3_extrusie":"standard","b3_z_maaiveld":1.0}},
            "b-0":{"type":"BuildingPart","geometry":[{"type":"Solid","lod":"2.2","boundaries":[[[[0,1,2]],[[0,2,1]]]],"semantics":{"surfaces":[{"type":"RoofSurface"},{"type":"OuterCeilingSurface","b3_overbouw_hoogtebron":"aanname"}],"values":[[0,1]]}}]}}}]}"#,
        )
        .unwrap();
        let Page { buildings: b, edition, .. } = parse_page(&doc, Lod::L22).unwrap();
        assert_eq!(b.iter().map(|b| b.model).collect::<Vec<_>>(), [Model::FootprintOnly, Model::Detailed]);
        assert_eq!((area(&b[0].footprint[0]), edition.as_deref()), (6.0, Some("2026-12-15")));
        assert_eq!((b[1].surfaces.len(), b[1].underpasses[0].height, b[1].underpasses[0].clearance), (1, Some(2.0), Clearance::Assumed));
        assert_eq!(Lod::parse("lod2.2"), Some(Lod::L22));
        assert_eq!(Lod::parse("13"), Some(Lod::L13));
    }
}
