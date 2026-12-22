use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::soil::{self, Main, Params};
use crate::gis::site::Metric;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub top: f64,
    pub bottom: f64,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qc: Option<f64>,
    #[serde(default)]
    pub description: String,
}

impl Layer {
    pub fn thickness(&self) -> f64 {
        self.top - self.bottom
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Column {
    pub id: String,
    pub kind: String,
    pub station: f64,
    pub offset: f64,
    pub xy: Metric,
    pub surface: f64,
    pub end: f64,
    pub layers: Vec<Layer>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub name: String,
    pub line: Vec<Metric>,
    pub start_station: f64,
    pub columns: Vec<Column>,
    pub base: f64,
    pub units: BTreeMap<String, Params>,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub true_size: bool,
}

impl Model {
    fn at_true_size(mut self) -> Self {
        let metres = if self.true_size { 1.0 } else { crate::bridge::metres_drawn_as_one() };
        if metres != 1.0 {
            let larger = |p: &mut Metric| *p = Metric::from_metres(p.metres().map(|v| v * metres));
            self.line.iter_mut().for_each(larger);
            for c in &mut self.columns {
                larger(&mut c.xy);
                c.station *= metres;
                c.offset *= metres;
            }
            self.true_size = true;
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub top: f64,
    pub bottom: f64,
    pub code: String,
}

impl Band {
    pub fn thickness(&self) -> f64 {
        self.top - self.bottom
    }
}

fn units(c: &Column, base: f64) -> Vec<Band> {
    let mut out: Vec<Band> = Vec::new();
    for l in &c.layers {
        match out.last_mut() {
            Some(b) if b.code == l.code => b.bottom = l.bottom,
            _ => out.push(Band { top: l.top, bottom: l.bottom, code: l.code.clone() }),
        }
    }
    if let Some(b) = out.last_mut() {
        b.bottom = b.bottom.min(base);
    }
    out
}

fn main_of(code: &str) -> Option<Main> {
    soil::row(code).map(|r| r.main)
}

pub fn align(a: &[Band], b: &[Band]) -> Vec<(Option<usize>, Option<usize>)> {
    let (n, m) = (a.len(), b.len());
    let score = |i: usize, j: usize| -> Option<f64> {
        let (x, y) = (&a[i], &b[j]);
        let (mx, my) = (main_of(&x.code)?, main_of(&y.code)?);
        if mx != my {
            return None;
        }
        let t = (x.top - x.bottom).min(y.top - y.bottom).max(0.05);
        let dz = ((x.top + x.bottom) / 2.0 - (y.top + y.bottom) / 2.0).abs();
        Some(t / (1.0 + dz / 2.0) * if x.code == y.code { 1.0 } else { 0.6 })
    };
    let mut s = vec![vec![0.0f64; m + 1]; n + 1];
    for i in 0..n {
        for j in 0..m {
            let mut best = s[i][j + 1].max(s[i + 1][j]);
            if let Some(w) = score(i, j) {
                best = best.max(s[i][j] + w);
            }
            s[i + 1][j + 1] = best;
        }
    }
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        if let Some(w) = score(i - 1, j - 1) {
            if (s[i][j] - (s[i - 1][j - 1] + w)).abs() < 1e-12 && s[i][j] > s[i - 1][j].max(s[i][j - 1]) - 1e-12 {
                pairs.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
                continue;
            }
        }
        if s[i - 1][j] >= s[i][j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    pairs.reverse();
    let mut out = Vec::new();
    let (mut ai, mut bj) = (0, 0);
    let mid = |x: &Band| (x.top + x.bottom) / 2.0;
    let flush = |ai: &mut usize, bj: &mut usize, to_a: usize, to_b: usize, out: &mut Vec<(Option<usize>, Option<usize>)>| {
        let mut run: Vec<(f64, Option<usize>, Option<usize>)> = (*ai..to_a).map(|k| (mid(&a[k]), Some(k), None)).collect();
        run.extend((*bj..to_b).map(|k| (mid(&b[k]), None, Some(k))));
        run.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.2.is_some().cmp(&y.2.is_some())));
        out.extend(run.into_iter().map(|(_, p, q)| (p, q)));
        *ai = to_a;
        *bj = to_b;
    };
    for (pi, pj) in pairs {
        flush(&mut ai, &mut bj, pi, pj, &mut out);
        out.push((Some(pi), Some(pj)));
        ai = pi + 1;
        bj = pj + 1;
    }
    flush(&mut ai, &mut bj, n, m, &mut out);
    out
}

pub fn between(a: &[Band], b: &[Band], pairs: &[(Option<usize>, Option<usize>)], w: f64) -> Vec<Band> {
    let w = w.clamp(0.0, 1.0);
    let (mut za, mut zb) = (a.first().map(|x| x.top).unwrap_or(0.0), b.first().map(|x| x.top).unwrap_or(0.0));
    let mut out: Vec<Band> = Vec::new();
    for (p, q) in pairs {
        let ta = p.map(|i| a[i].top - a[i].bottom).unwrap_or(0.0);
        let tb = q.map(|j| b[j].top - b[j].bottom).unwrap_or(0.0);
        let top = (1.0 - w) * za + w * zb;
        za -= ta;
        zb -= tb;
        let bottom = (1.0 - w) * za + w * zb;
        let code = match (p, q) {
            (Some(i), Some(j)) => if w < 0.5 { &a[*i].code } else { &b[*j].code },
            (Some(i), None) => &a[*i].code,
            (None, Some(j)) => &b[*j].code,
            (None, None) => continue,
        };
        if top - bottom > 1e-6 {
            match out.last_mut() {
                Some(l) if l.code == *code => l.bottom = bottom,
                _ => out.push(Band { top, bottom, code: code.clone() }),
            }
        }
    }
    out
}

pub fn station_offset(line: &[Metric], p: Metric) -> (f64, f64) {
    let mut best = (f64::MAX, 0.0, 0.0);
    let mut run = 0.0;
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l = dx.hypot(dy);
        if l < 1e-12 {
            continue;
        }
        let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (l * l)).clamp(0.0, 1.0);
        let q = [a[0] + dx * t, a[1] + dy * t];
        let d = (p[0] - q[0]).hypot(p[1] - q[1]);
        if d < best.0 {
            let side = if dx * (p[1] - a[1]) - dy * (p[0] - a[0]) > 0.0 { -1.0 } else { 1.0 };
            best = (d, run + t * l, side * d);
        }
        run += l;
    }
    (best.1, best.2)
}

impl Model {
    pub fn length(&self) -> f64 {
        self.line.windows(2).map(|w| w[0].distance(w[1])).sum()
    }

    pub fn station_offset(&self, p: Metric) -> (f64, f64) {
        station_offset(&self.line, p)
    }

    pub fn at_station(&self, s: f64) -> Vec<Band> {
        let cols = &self.columns;
        if cols.is_empty() {
            return Vec::new();
        }
        if s <= cols[0].station || cols.len() == 1 {
            return units(&cols[0], self.base);
        }
        if s >= cols[cols.len() - 1].station {
            return units(&cols[cols.len() - 1], self.base);
        }
        let k = cols.windows(2).position(|w| s >= w[0].station && s <= w[1].station).unwrap_or(0);
        let (a, b) = (units(&cols[k], self.base), units(&cols[k + 1], self.base));
        let span = (cols[k + 1].station - cols[k].station).max(1e-9);
        between(&a, &b, &align(&a, &b), (s - cols[k].station) / span)
    }

    pub fn at_point(&self, p: Metric) -> Vec<Band> {
        self.at_station(self.station_offset(p).0)
    }

    pub fn params(&self, code: &str) -> Params {
        self.units.get(code).cloned().or_else(|| soil::row(code).map(|r| r.params())).unwrap_or_else(|| soil::row("zand_schoon_los").unwrap().params())
    }
}

#[derive(Clone, Debug)]
pub enum Subsoil {
    Model(Model),
    Layers { tops: Vec<(f64, String)>, base: f64, units: BTreeMap<String, Params> },
    Nearest { columns: Vec<Column>, base: f64, units: BTreeMap<String, Params> },
}

impl Subsoil {
    pub fn at(&self, p: Metric) -> Vec<Band> {
        match self {
            Subsoil::Model(m) => m.at_point(p),
            Subsoil::Layers { tops, base, .. } => {
                let mut out = Vec::new();
                for (i, (top, code)) in tops.iter().enumerate() {
                    let bottom = tops.get(i + 1).map(|t| t.0).unwrap_or(*base);
                    if *top - bottom > 1e-9 {
                        out.push(Band { top: *top, bottom, code: code.clone() });
                    }
                }
                out
            }
            Subsoil::Nearest { columns, base, .. } => columns
                .iter()
                .min_by(|a, b| a.xy.distance(p).total_cmp(&b.xy.distance(p)))
                .map(|c| units(c, *base))
                .unwrap_or_default(),
        }
    }

    pub fn base(&self) -> f64 {
        match self {
            Subsoil::Model(m) => m.base,
            Subsoil::Layers { base, .. } | Subsoil::Nearest { base, .. } => *base,
        }
    }

    pub fn units(&self) -> &BTreeMap<String, Params> {
        match self {
            Subsoil::Model(m) => &m.units,
            Subsoil::Layers { units, .. } | Subsoil::Nearest { units, .. } => units,
        }
    }

    pub fn units_mut(&mut self) -> &mut BTreeMap<String, Params> {
        match self {
            Subsoil::Model(m) => &mut m.units,
            Subsoil::Layers { units, .. } | Subsoil::Nearest { units, .. } => units,
        }
    }

    pub fn params(&self, code: &str) -> Params {
        self.units().get(code).cloned().or_else(|| soil::row(code).map(|r| r.params())).unwrap_or_else(|| soil::row("zand_schoon_los").unwrap().params())
    }

    pub fn describe(&self) -> String {
        match self {
            Subsoil::Model(m) => format!("{} '{}' ({} {})", crate::lang::tr("grondmodel", "soil model"), m.name, m.columns.len(), crate::lang::tr("kolommen", "columns")),
            Subsoil::Layers { tops, .. } => format!("{} ({})", crate::lang::tr("opgegeven lagen", "given layers"), tops.len()),
            Subsoil::Nearest { columns, .. } => format!("{} ({})", crate::lang::tr("dichtstbijzijnde sondering of boring", "nearest CPT or borehole"), columns.len()),
        }
    }
}

pub fn clip_to_surface(bands: &[Band], z_ground: f64) -> Vec<Band> {
    let mut out: Vec<Band> = bands.iter().filter(|b| b.bottom < z_ground).cloned().collect();
    if let Some(first) = out.first_mut() {
        first.top = z_ground;
    }
    out
}

pub fn merge_thin(mut bands: Vec<Band>, min: f64) -> Vec<Band> {
    while bands.len() > 1 {
        let Some((i, _)) = bands.iter().enumerate().filter(|(_, b)| b.thickness() < min).min_by(|a, b| a.1.thickness().total_cmp(&b.1.thickness())) else { break };
        let into = if i == 0 {
            1
        } else if i + 1 == bands.len() || bands[i - 1].thickness() >= bands[i + 1].thickness() {
            i - 1
        } else {
            i + 1
        };
        let b = bands.remove(i);
        let j = if into > i { into - 1 } else { into };
        bands[j].top = bands[j].top.max(b.top);
        bands[j].bottom = bands[j].bottom.min(b.bottom);
        let mut k = 1;
        while k < bands.len() {
            if bands[k].code == bands[k - 1].code {
                let n = bands.remove(k);
                bands[k - 1].bottom = n.bottom;
            } else {
                k += 1;
            }
        }
    }
    bands
}

pub fn parse_layers(text: &str) -> Result<Vec<(f64, String)>, String> {
    let mut out: Vec<(f64, String)> = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (z, code) = part.split_once(':').ok_or_else(|| format!("LAGEN: {} '{part}'", crate::lang::tr("verwacht bovenkant:grondsoort, kreeg", "expected top:soil unit, got")))?;
        let z: f64 = z.trim().replace(',', ".").parse().map_err(|_| format!("LAGEN: '{z}'"))?;
        let r = soil::row(code.trim()).ok_or_else(|| soil::unknown_code(code))?;
        if out.last().is_some_and(|l| l.0 <= z) {
            return Err(crate::lang::tr("LAGEN: de bovenkanten moeten van hoog naar laag lopen", "LAGEN: the tops must run from high to low").into());
        }
        out.push((z, r.code.to_string()));
    }
    if out.is_empty() {
        return Err("LAGEN: top:code;top:code".into());
    }
    Ok(out)
}

pub type RawLayer = (f64, f64, Option<&'static str>, Option<f64>, String);

pub fn simplify(layers: Vec<RawLayer>, min: f64) -> Vec<Layer> {
    let n = layers.len();
    let codes: Vec<Option<&'static str>> = (0..n).map(|i| layers[i].2.or_else(|| layers[i + 1..].iter().find_map(|l| l.2)).or_else(|| layers[..i].iter().rev().find_map(|l| l.2))).collect();
    let mut out: Vec<Layer> = Vec::new();
    for (l, code) in layers.into_iter().zip(codes) {
        let Some(code) = code else { continue };
        match out.last_mut() {
            Some(prev) if prev.code == code => {
                let (t0, t1) = (prev.thickness(), l.0 - l.1);
                prev.qc = match (prev.qc, l.3) {
                    (Some(a), Some(b)) => Some((a * t0 + b * t1) / (t0 + t1).max(1e-9)),
                    (a, b) => a.or(b),
                };
                prev.bottom = l.1;
            }
            _ => out.push(Layer { top: l.0, bottom: l.1, code: code.to_string(), qc: l.3, description: l.4 }),
        }
    }
    while out.len() > 1 {
        let Some((i, _)) = out.iter().enumerate().filter(|(_, l)| l.thickness() < min).min_by(|a, b| a.1.thickness().total_cmp(&b.1.thickness())) else { break };
        let into = if i == 0 {
            1
        } else if i + 1 == out.len() || out[i - 1].thickness() >= out[i + 1].thickness() {
            i - 1
        } else {
            i + 1
        };
        let l = out.remove(i);
        let j = if into > i { into - 1 } else { into };
        let t = &mut out[j];
        t.top = t.top.max(l.top);
        t.bottom = t.bottom.min(l.bottom);
        let mut k = 1;
        while k < out.len() {
            if out[k].code == out[k - 1].code {
                let b = out.remove(k);
                out[k - 1].bottom = b.bottom;
            } else {
                k += 1;
            }
        }
    }
    out
}

pub const RECORD: &str = "GRONDMODEL";

pub fn load_all() -> BTreeMap<String, Model> {
    let all: BTreeMap<String, Model> = crate::bridge::json_record_read(RECORD).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    all.into_iter().map(|(name, model)| (name, model.at_true_size())).collect()
}

pub fn save(model: &Model) -> Result<(), String> {
    let mut all = load_all();
    all.insert(model.name.clone(), Model { true_size: crate::bridge::metres_drawn_as_one() != 1.0, ..model.clone() });
    crate::bridge::json_record_write(RECORD, &serde_json::to_string(&all).map_err(|e| e.to_string())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(station: f64, layers: &[(f64, f64, &str)]) -> Column {
        Column {
            id: format!("C{station}"),
            kind: "input".into(),
            station,
            offset: 0.0,
            xy: Metric::from_metres([station, 0.0]),
            surface: layers[0].0,
            end: layers[layers.len() - 1].1,
            layers: layers.iter().map(|(t, b, c)| Layer { top: *t, bottom: *b, code: c.to_string(), qc: None, description: String::new() }).collect(),
        }
    }

    fn model(cols: Vec<Column>) -> Model {
        let base = cols.iter().map(|c| c.end).fold(f64::MAX, f64::min);
        Model { name: "t".into(), line: vec![Metric::default(), Metric::from_metres([100.0, 0.0])], start_station: 0.0, columns: cols, base, units: BTreeMap::new(), source: String::new(), true_size: false }
    }

    #[test]
    fn matched_layers_interpolate_linearly() {
        let m = model(vec![
            col(0.0, &[(0.0, -2.0, "klei_schoon_slap"), (-2.0, -6.0, "veen_slap"), (-6.0, -12.0, "zand_schoon_vast")]),
            col(40.0, &[(-1.0, -4.0, "klei_schoon_slap"), (-4.0, -6.0, "veen_slap"), (-6.0, -14.0, "zand_schoon_vast")]),
        ]);
        let mid = m.at_station(20.0);
        let codes: Vec<&str> = mid.iter().map(|b| b.code.as_str()).collect();
        assert_eq!(codes, ["klei_schoon_slap", "veen_slap", "zand_schoon_vast"]);
        assert!((mid[0].top + 0.5).abs() < 1e-9 && (mid[0].bottom + 3.0).abs() < 1e-9 && (mid[1].bottom + 6.0).abs() < 1e-9);
        let at_a = m.at_station(0.0);
        assert_eq!(at_a.last().unwrap().bottom, -14.0);
        assert_eq!(m.at_station(-5.0), at_a);
    }

    #[test]
    fn an_unmatched_layer_wedges_out() {
        let a = col(0.0, &[(0.0, -1.0, "klei_schoon_slap"), (-1.0, -3.0, "veen_slap"), (-3.0, -10.0, "zand_schoon_vast")]);
        let b = col(10.0, &[(0.0, -1.0, "klei_schoon_slap"), (-1.0, -10.0, "zand_schoon_vast")]);
        let m = model(vec![a, b]);
        let quarter = m.at_station(2.5);
        let peat = quarter.iter().find(|b| b.code == "veen_slap").unwrap();
        assert!(((peat.top - peat.bottom) - 1.5).abs() < 1e-9, "{quarter:?}");
        assert!(m.at_station(10.0).iter().all(|b| b.code != "veen_slap"));
        for s in [0.0, 3.0, 7.0, 10.0] {
            let bands = m.at_station(s);
            assert!((bands[0].top - 0.0).abs() < 1e-9 && (bands.last().unwrap().bottom + 10.0).abs() < 1e-9);
            assert!(bands.windows(2).all(|w| (w[0].bottom - w[1].top).abs() < 1e-9));
        }
    }

    #[test]
    fn layers_join_and_thin_ones_merge() {
        let l = simplify(
            vec![
                (0.0, -0.5, None, None, "geen meting".into()),
                (-0.5, -2.0, Some("klei_schoon_slap"), Some(0.4), String::new()),
                (-2.0, -2.1, Some("zand_schoon_los"), Some(4.0), String::new()),
                (-2.1, -3.0, Some("klei_schoon_slap"), Some(0.6), String::new()),
                (-3.0, -8.0, Some("veen_slap"), Some(0.1), String::new()),
            ],
            0.3,
        );
        assert_eq!(l.len(), 2);
        assert_eq!((l[0].top, l[0].bottom, l[0].code.as_str()), (0.0, -3.0, "klei_schoon_slap"));
        let lt = parse_layers("0:klei_schoon_slap;-2.5:veen_slap;-6:zand_schoon_vast").unwrap();
        assert_eq!(lt[1], (-2.5, "veen_slap".to_string()));
        assert!(parse_layers("0:klei_schoon_slap;1:veen_slap").is_err());
        let s = Subsoil::Layers { tops: lt, base: -20.0, units: BTreeMap::new() };
        let b = clip_to_surface(&s.at(Metric::default()), 1.2);
        assert_eq!((b[0].top, b.len(), b[2].bottom), (1.2, 3, -20.0));
        assert_eq!(clip_to_surface(&s.at(Metric::default()), -3.0)[0].code, "veen_slap");
        let b = |t: f64, m: f64, c: &str| Band { top: t, bottom: m, code: c.into() };
        let m = merge_thin(vec![b(6.0, 5.94, "veen_slap"), b(5.94, -3.0, "zand_schoon_matig"), b(-3.0, -3.1, "klei_schoon_slap"), b(-3.1, -9.0, "zand_schoon_matig")], 0.2);
        assert_eq!(m, vec![b(6.0, -9.0, "zand_schoon_matig")]);
    }
}
