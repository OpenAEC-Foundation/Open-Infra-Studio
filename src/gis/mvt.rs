//! Mapbox Vector Tile (MVT 2.1) decoder: the protobuf of a vector tile turned
//! into layers of features in tile coordinates. Only reading, only what the
//! specification defines; unknown fields are skipped.

use serde_json::{Map, Value};

/// Tile coordinates: x right, y down, `0..extent` inside the tile (features
/// may reach into a buffer outside it).
pub type Pt = [i64; 2];

#[derive(Debug, Clone, PartialEq)]
pub enum Geometry {
    Points(Vec<Pt>),
    Lines(Vec<Vec<Pt>>),
    /// Polygons, each an exterior ring followed by its holes; rings are open
    /// (the first point is not repeated).
    Polygons(Vec<Vec<Vec<Pt>>>),
}

#[derive(Debug, Clone)]
pub struct Feature {
    pub id: Option<u64>,
    pub props: Map<String, Value>,
    pub geometry: Geometry,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub name: String,
    pub extent: i64,
    pub features: Vec<Feature>,
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

const TRUNCATED: &str = "vector tile: unexpected end of data";

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn done(&self) -> bool {
        self.pos >= self.buf.len()
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = *self.buf.get(self.pos).ok_or(TRUNCATED)?;
            self.pos += 1;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("vector tile: varint too long".into())
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|e| *e <= self.buf.len()).ok_or(TRUNCATED)?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    /// The next field: number, wire type.
    fn key(&mut self) -> Result<(u64, u8), String> {
        let k = self.varint()?;
        Ok((k >> 3, (k & 7) as u8))
    }

    fn len_delimited(&mut self) -> Result<&'a [u8], String> {
        let n = self.varint()? as usize;
        self.bytes(n)
    }

    fn skip(&mut self, wire: u8) -> Result<(), String> {
        match wire {
            0 => self.varint().map(drop),
            1 => self.bytes(8).map(drop),
            2 => self.len_delimited().map(drop),
            5 => self.bytes(4).map(drop),
            w => Err(format!("vector tile: unsupported wire type {w}")),
        }
    }

    /// A packed repeated varint field.
    fn packed(&mut self) -> Result<Vec<u64>, String> {
        let mut r = Reader::new(self.len_delimited()?);
        let mut out = Vec::new();
        while !r.done() {
            out.push(r.varint()?);
        }
        Ok(out)
    }
}

fn zigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn value(buf: &[u8]) -> Result<Value, String> {
    let mut r = Reader::new(buf);
    let mut v = Value::Null;
    while !r.done() {
        let (field, wire) = r.key()?;
        v = match (field, wire) {
            (1, 2) => Value::String(String::from_utf8_lossy(r.len_delimited()?).into_owned()),
            (2, 5) => {
                let b = r.bytes(4)?;
                serde_json::json!(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64)
            }
            (3, 1) => {
                let b = r.bytes(8)?;
                serde_json::json!(f64::from_le_bytes(b.try_into().map_err(|_| TRUNCATED)?))
            }
            (4, 0) => serde_json::json!(r.varint()? as i64),
            (5, 0) => serde_json::json!(r.varint()?),
            (6, 0) => serde_json::json!(zigzag(r.varint()?)),
            (7, 0) => Value::Bool(r.varint()? != 0),
            (_, w) => {
                r.skip(w)?;
                continue;
            }
        };
    }
    Ok(v)
}

/// Twice the signed area of a ring (shoelace). With y down, an exterior ring
/// is positive (MVT 2.1, 4.3.4.4).
pub fn ring_area2(ring: &[Pt]) -> i128 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            i128::from(a[0]) * i128::from(b[1]) - i128::from(b[0]) * i128::from(a[1])
        })
        .sum()
}

/// Decode the command stream of one feature (MVT 2.1, 4.3).
fn geometry(kind: u64, cmds: &[u64]) -> Result<Option<Geometry>, String> {
    let mut parts: Vec<(Vec<Pt>, bool)> = Vec::new();
    let (mut x, mut y) = (0i64, 0i64);
    let mut i = 0;
    while i < cmds.len() {
        let (id, count) = (cmds[i] & 7, (cmds[i] >> 3) as usize);
        i += 1;
        match id {
            1 | 2 => {
                for k in 0..count {
                    let (dx, dy) = (*cmds.get(i).ok_or(TRUNCATED)?, *cmds.get(i + 1).ok_or(TRUNCATED)?);
                    i += 2;
                    x += zigzag(dx);
                    y += zigzag(dy);
                    if id == 1 && k == 0 {
                        parts.push((Vec::new(), false));
                    }
                    parts.last_mut().ok_or("vector tile: LineTo before MoveTo")?.0.push([x, y]);
                }
            }
            7 => {
                if let Some(p) = parts.last_mut() {
                    p.1 = true;
                }
            }
            c => return Err(format!("vector tile: unknown command {c}")),
        }
    }
    Ok(match kind {
        1 => Some(Geometry::Points(parts.into_iter().flat_map(|p| p.0).collect())),
        2 => Some(Geometry::Lines(parts.into_iter().map(|p| p.0).filter(|l| l.len() >= 2).collect())),
        3 => {
            let mut polys: Vec<Vec<Vec<Pt>>> = Vec::new();
            for (ring, _) in parts {
                if ring.len() < 3 {
                    continue;
                }
                match ring_area2(&ring) {
                    a if a > 0 => polys.push(vec![ring]),
                    a if a < 0 => {
                        if let Some(p) = polys.last_mut() {
                            p.push(ring);
                        }
                    }
                    _ => {}
                }
            }
            Some(Geometry::Polygons(polys))
        }
        _ => None,
    })
}

fn feature(buf: &[u8], keys: &[String], values: &[Value]) -> Result<Option<Feature>, String> {
    let mut r = Reader::new(buf);
    let (mut id, mut tags, mut kind, mut cmds) = (None, Vec::new(), 0, Vec::new());
    while !r.done() {
        match r.key()? {
            (1, 0) => id = Some(r.varint()?),
            (2, 2) => tags = r.packed()?,
            (3, 0) => kind = r.varint()?,
            (4, 2) => cmds = r.packed()?,
            (_, w) => r.skip(w)?,
        }
    }
    let Some(geometry) = geometry(kind, &cmds)? else { return Ok(None) };
    let mut props = Map::new();
    for kv in tags.chunks_exact(2) {
        if let (Some(k), Some(v)) = (keys.get(kv[0] as usize), values.get(kv[1] as usize)) {
            props.insert(k.clone(), v.clone());
        }
    }
    Ok(Some(Feature { id, props, geometry }))
}

fn layer(buf: &[u8]) -> Result<Layer, String> {
    let mut r = Reader::new(buf);
    let (mut name, mut extent) = (String::new(), 4096);
    let (mut keys, mut values, mut raw) = (Vec::new(), Vec::new(), Vec::new());
    while !r.done() {
        match r.key()? {
            (1, 2) => name = String::from_utf8_lossy(r.len_delimited()?).into_owned(),
            (2, 2) => raw.push(r.len_delimited()?),
            (3, 2) => keys.push(String::from_utf8_lossy(r.len_delimited()?).into_owned()),
            (4, 2) => values.push(value(r.len_delimited()?)?),
            (5, 0) => extent = r.varint()? as i64,
            (_, w) => r.skip(w)?,
        }
    }
    let mut features = Vec::with_capacity(raw.len());
    for f in raw {
        features.extend(feature(f, &keys, &values)?);
    }
    Ok(Layer { name, extent, features })
}

/// All layers of a vector tile (uncompressed protobuf).
pub fn decode(data: &[u8]) -> Result<Vec<Layer>, String> {
    let mut r = Reader::new(data);
    let mut layers = Vec::new();
    while !r.done() {
        match r.key()? {
            (3, 2) => layers.push(layer(r.len_delimited()?)?),
            (_, w) => r.skip(w)?,
        }
    }
    Ok(layers)
}

/// A minimal encoder, only for tests elsewhere in the crate.
#[cfg(test)]
pub mod encode {
    use super::Pt;

    fn varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn field_bytes(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
        varint(out, field << 3 | 2);
        varint(out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }

    fn zz(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    pub enum G {
        Points(Vec<Pt>),
        Lines(Vec<Vec<Pt>>),
        /// Rings in the orientation given.
        Rings(Vec<Vec<Pt>>),
    }

    pub struct F {
        pub id: u64,
        pub props: Vec<(&'static str, String)>,
        pub geom: G,
    }

    fn commands(g: &G) -> (u64, Vec<u64>) {
        let mut c = Vec::new();
        let mut cur = [0i64, 0i64];
        let moveto = |c: &mut Vec<u64>, cur: &mut Pt, pts: &[Pt]| {
            c.push(1 | (1 << 3));
            c.push(zz(pts[0][0] - cur[0]));
            c.push(zz(pts[0][1] - cur[1]));
            *cur = pts[0];
            if pts.len() > 1 {
                c.push(2 | ((pts.len() as u64 - 1) << 3));
                for p in &pts[1..] {
                    c.push(zz(p[0] - cur[0]));
                    c.push(zz(p[1] - cur[1]));
                    *cur = *p;
                }
            }
        };
        match g {
            G::Points(ps) => {
                c.push(1 | ((ps.len() as u64) << 3));
                for p in ps {
                    c.push(zz(p[0] - cur[0]));
                    c.push(zz(p[1] - cur[1]));
                    cur = *p;
                }
                (1, c)
            }
            G::Lines(ls) => {
                for l in ls {
                    moveto(&mut c, &mut cur, l);
                }
                (2, c)
            }
            G::Rings(rs) => {
                for r in rs {
                    moveto(&mut c, &mut cur, r);
                    c.push(7 | (1 << 3));
                }
                (3, c)
            }
        }
    }

    /// One tile with the given layers (`extent` 4096).
    pub fn tile(layers: &[(&str, Vec<F>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, feats) in layers {
            let mut l = Vec::new();
            varint(&mut l, 15 << 3);
            varint(&mut l, 2);
            field_bytes(&mut l, 1, name.as_bytes());
            let mut keys: Vec<&str> = Vec::new();
            let mut vals: Vec<String> = Vec::new();
            for f in feats {
                let mut fb = Vec::new();
                varint(&mut fb, 1 << 3);
                varint(&mut fb, f.id);
                let mut tags = Vec::new();
                for (k, v) in &f.props {
                    let ki = keys.iter().position(|x| x == k).unwrap_or_else(|| {
                        keys.push(k);
                        keys.len() - 1
                    });
                    let vi = vals.iter().position(|x| x == v).unwrap_or_else(|| {
                        vals.push(v.clone());
                        vals.len() - 1
                    });
                    varint(&mut tags, ki as u64);
                    varint(&mut tags, vi as u64);
                }
                field_bytes(&mut fb, 2, &tags);
                let (kind, cmds) = commands(&f.geom);
                varint(&mut fb, 3 << 3);
                varint(&mut fb, kind);
                let mut cb = Vec::new();
                for c in cmds {
                    varint(&mut cb, c);
                }
                field_bytes(&mut fb, 4, &cb);
                field_bytes(&mut l, 2, &fb);
            }
            for k in &keys {
                field_bytes(&mut l, 3, k.as_bytes());
            }
            for v in &vals {
                let mut vb = Vec::new();
                field_bytes(&mut vb, 1, v.as_bytes());
                field_bytes(&mut l, 4, &vb);
            }
            varint(&mut l, 5 << 3);
            varint(&mut l, 4096);
            field_bytes(&mut out, 3, &l);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::encode::{tile, F, G};
    use super::*;

    #[test]
    fn round_trip_of_points_lines_and_polygons_with_holes() {
        let outer = vec![[0, 0], [10, 0], [10, 10], [0, 10]]; // positive with y down
        let hole = vec![[2, 2], [2, 4], [4, 4], [4, 2]];
        let data = tile(&[
            ("a", vec![F { id: 7, props: vec![("name", "Dorpsstraat".into())], geom: G::Lines(vec![vec![[1, 2], [3, -4], [5, 6]]]) }]),
            ("b", vec![F { id: 8, props: vec![], geom: G::Rings(vec![outer.clone(), hole.clone()]) }, F { id: 9, props: vec![("housenumber", "12".into())], geom: G::Points(vec![[5, 5], [6, 7]]) }]),
        ]);
        let layers = decode(&data).unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].name, "a");
        assert_eq!(layers[0].extent, 4096);
        let f = &layers[0].features[0];
        assert_eq!(f.id, Some(7));
        assert_eq!(f.props["name"], "Dorpsstraat");
        assert_eq!(f.geometry, Geometry::Lines(vec![vec![[1, 2], [3, -4], [5, 6]]]));
        assert_eq!(layers[1].features[0].geometry, Geometry::Polygons(vec![vec![outer, hole]]));
        assert_eq!(layers[1].features[1].geometry, Geometry::Points(vec![[5, 5], [6, 7]]));
    }

    #[test]
    fn truncated_data_is_an_error_not_a_panic() {
        let data = tile(&[("a", vec![F { id: 1, props: vec![], geom: G::Lines(vec![vec![[1, 2], [3, 4]]]) }])]);
        for n in 1..data.len() {
            let _ = decode(&data[..n]);
        }
        assert!(decode(&data[..data.len() - 1]).is_err());
    }

    /// A real OpenFreeMap tile (z14, 8421/5408, south of Utrecht); counts
    /// checked against the Python `mapbox-vector-tile` decoder.
    #[test]
    fn real_openfreemap_tile() {
        let layers = decode(include_bytes!("../../tests/fixtures/mvt/openfreemap-14-8421-5408.pbf")).unwrap();
        let count = |name: &str| layers.iter().find(|l| l.name == name).map(|l| l.features.len());
        assert_eq!(count("housenumber"), Some(HOUSENUMBERS));
        assert_eq!(count("transportation"), Some(TRANSPORTATION));
        assert_eq!(count("building"), Some(1));
        let b = &layers.iter().find(|l| l.name == "building").unwrap().features[0];
        let Geometry::Polygons(p) = &b.geometry else { panic!("building is not a polygon") };
        assert_eq!(p.len(), BUILDING_POLYGONS);
        assert!(layers.iter().all(|l| l.extent == 4096));
    }

    const HOUSENUMBERS: usize = 51;
    const TRANSPORTATION: usize = 21;
    const BUILDING_POLYGONS: usize = 173;
}
