use ocs_plugin_api::host::codec::{CadDocument, EntityType};

use super::as_profiel::{Outlines, SectionView};
use super::{Ctx, Maaiveld};
use crate::datum::Datum;
use crate::gis::crs::XY;
use crate::lang::{tr, tr_format};
use crate::nlcs::{self, LayerSpec};
use crate::things::ground::{datum_of, Ground};
use crate::things::kinds::Kinds;
use crate::things::shape::Geometry;
use crate::things::views::section::{Nearby, Trace, Tracer, Untraced};
use crate::things::views::{Looks, Shown};

pub struct Cuttable {
    pub layer: LayerSpec,
    pub kind: Kind,
    pub pts: Vec<XY>,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Surface,
    Utility(f64),
    Survey(f64),
}

fn short_theme(thema: &str) -> &'static str {
    match thema {
        "laagspanning" => "LS",
        "middenspanning" => "MS",
        "hoogspanning" | "landelijkHoogspanningsnet" => "HS",
        "datatransport" => "D",
        "gasLageDruk" => "G-LD",
        "gasHogeDruk" => "G-HD",
        "water" => "W",
        "warmte" => "WA",
        "rioolVrijverval" | "rioolOnderOverOfOnderdruk" => "R",
        "petrochemie" | "buisleidingGevaarlijkeInhoud" => "CH",
        _ => "K",
    }
}

fn spec_of(name: &str) -> LayerSpec {
    if let Ok(p) = nlcs::parse_layer(name) {
        if let Some(obj) = nlcs::object_by_name(&p.group, &p.object) {
            let element = match p.element.as_str() {
                "A" => nlcs::Element::A,
                "S" => nlcs::Element::S,
                "T" => nlcs::Element::T,
                _ => nlcs::Element::G,
            };
            let spec = nlcs::layer(obj, p.status, &p.discipline, element);
            if spec.name == name {
                return spec;
            }
        }
    }
    LayerSpec { name: name.to_string(), color: 7, rgb: (255, 255, 255), true_color: None, lineweight: None, linetype: "Continuous".into(), object_id: 0 }
}

pub fn cuttables(doc: &CadDocument) -> Vec<Cuttable> {
    cuttables_in(doc, crate::gis::site::unit_factor_for_insunits(doc.header.insertion_units as i64))
}

pub fn cuttables_in(doc: &CadDocument, units_per_metre: f64) -> Vec<Cuttable> {
    let mut out = Vec::new();
    for e in doc.model_space_entities() {
        if let Some(p) = crate::object_data::DrawingPoint::read(e) {
            if let (true, Some(n), Some(z)) = (p.survey, p.number, p.height_m(units_per_metre)) {
                let label = match p.code {
                    Some(c) if !c.is_empty() => format!("{n} {c}"),
                    _ => n.to_string(),
                };
                out.push(Cuttable { layer: spec_of(&e.common().layer), kind: Kind::Survey(z), pts: vec![p.xy], label });
            }
            continue;
        }
        let (pts, closed): (Vec<XY>, bool) = match e {
            EntityType::LwPolyline(p) => (p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(), p.is_closed),
            EntityType::Polyline2D(p) => (p.vertices.iter().map(|v| [v.location.x, v.location.y]).collect(), p.flags.is_closed()),
            EntityType::Polyline3D(p) => (p.vertices.iter().map(|v| [v.position.x, v.position.y]).collect(), p.flags.closed),
            EntityType::Line(l) => (vec![[l.start.x, l.start.y], [l.end.x, l.end.y]], false),
            _ => continue,
        };
        if pts.len() < 2 {
            continue;
        }
        let data = crate::object_data::data(e);
        let source = data.get("bron").map(String::as_str).unwrap_or("");
        let layer = e.common().layer.clone();
        let object = nlcs::parse_layer(&layer).map(|p| nlcs::humanize(&p.object)).unwrap_or_default();
        if source.eq_ignore_ascii_case("BGT") && closed && pts.len() >= 3 {
            out.push(Cuttable { layer: spec_of(&layer), kind: Kind::Surface, pts, label: object });
        } else if source.eq_ignore_ascii_case("KLIC") && !closed && !nlcs::is_klic_detail(&layer, &data) {
            let kind = data.get("type").map(String::as_str).unwrap_or("");
            if matches!(kind, "Mantelbuis" | "Kabelbed") || layer.contains("MANTELBUIS") {
                continue;
            }
            let thema = data.get("thema").cloned().unwrap_or_default();
            let depth = data.get("diepte").and_then(|d| d.replace(',', ".").parse::<f64>().ok()).unwrap_or_else(|| super::model3d::klic_depth(&thema));
            let label = short_theme(&thema).to_string();
            out.push(Cuttable { layer: spec_of(&layer), kind: Kind::Utility(depth), pts, label });
        }
    }
    out
}

fn cross(a: XY, b: XY, c: XY, d: XY) -> Option<f64> {
    let (r, s) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
    let den = r[0] * s[1] - r[1] * s[0];
    if den.abs() < 1e-12 {
        return None;
    }
    let (qx, qy) = (c[0] - a[0], c[1] - a[1]);
    let t = (qx * s[1] - qy * s[0]) / den;
    let u = (qx * r[1] - qy * r[0]) / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(t)
}

fn inside(p: XY, ring: &[XY]) -> bool {
    let mut c = false;
    let n = ring.len();
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            c = !c;
        }
    }
    c
}

pub fn inside_intervals(a: XY, b: XY, ring: &[XY]) -> Vec<(f64, f64)> {
    let n = ring.len();
    let mut ts = vec![0.0, 1.0];
    for i in 0..n {
        if let Some(t) = cross(a, b, ring[i], ring[(i + 1) % n]) {
            ts.push(t);
        }
    }
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|x, y| (*x - *y).abs() < 1e-9);
    ts.windows(2)
        .filter(|w| {
            let m = (w[0] + w[1]) / 2.0;
            inside([a[0] + (b[0] - a[0]) * m, a[1] + (b[1] - a[1]) * m], ring)
        })
        .map(|w| (w[0], w[1]))
        .collect()
}

pub fn crossings(a: XY, b: XY, line: &[XY]) -> Vec<f64> {
    line.windows(2).filter_map(|w| cross(a, b, w[0], w[1])).collect()
}

fn near_point(a: XY, b: XY, p: XY, near: f64) -> Option<f64> {
    let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    if len2 <= 0.0 {
        return None;
    }
    let t = (ap[0] * ab[0] + ap[1] * ab[1]) / len2;
    let off = (ap[0] * ab[1] - ap[1] * ab[0]).abs() / len2.sqrt();
    ((0.0..=1.0).contains(&t) && off <= near).then_some(t)
}

pub fn cut_by(c: &Cuttable, lines: &[(XY, XY)], near: f64) -> bool {
    lines.iter().any(|&(a, b)| match c.kind {
        Kind::Surface => !inside_intervals(a, b, &c.pts).is_empty(),
        Kind::Utility(_) => !crossings(a, b, &c.pts).is_empty(),
        Kind::Survey(_) => near_point(a, b, c.pts[0], near).is_some(),
    })
}

fn object_fingerprint(c: &Cuttable) -> String {
    let (kind, value) = match c.kind {
        Kind::Surface => ("vlak", 0.0),
        Kind::Utility(depth) => ("leiding", depth),
        Kind::Survey(z) => ("meetpunt", z),
    };
    let values: Vec<f64> = std::iter::once(value).chain(c.pts.iter().flatten().copied()).collect();
    super::labels::fingerprint(&values, &[kind.to_string(), c.layer.name.clone(), c.label.clone()])
}

pub fn cut_fingerprints<'a>(things: impl IntoIterator<Item = &'a Cuttable>, lines: &[(XY, XY)], near: f64) -> Vec<(String, String)> {
    let mut per: [Vec<String>; 3] = Default::default();
    for c in things.into_iter().filter(|c| cut_by(c, lines, near)) {
        let i = match c.kind {
            Kind::Surface => 0,
            Kind::Utility(_) => 1,
            Kind::Survey(_) => 2,
        };
        per[i].push(object_fingerprint(c));
    }
    ["bgt", "klic", "meetpunten"]
        .into_iter()
        .zip(per)
        .map(|(key, mut fps)| {
            fps.sort();
            (key.to_string(), super::labels::fingerprint(&[], &fps))
        })
        .collect()
}

fn ground_at(v: &SectionView, d: f64) -> Option<f64> {
    let g: Vec<(f64, f64)> = v.ground.iter().filter_map(|(o, z)| z.map(|z| (*o, z))).collect();
    let i = g.iter().position(|p| p.0 >= d)?;
    if i == 0 {
        return Some(g[0].1);
    }
    let (p, q) = (g[i - 1], g[i]);
    Some(if (q.0 - p.0).abs() < 1e-12 { q.1 } else { p.1 + (q.1 - p.1) * (d - p.0) / (q.0 - p.0) })
}

fn meets(s: &Shown, area: [f64; 4]) -> bool {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut take = |x: f64, y: f64| b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    match &s.geometry {
        Geometry::Point(p) => take(p[0], p[1]),
        Geometry::Lines(lines) => lines.iter().flatten().for_each(|p| take(p[0], p[1])),
        Geometry::Areas(areas) => areas.iter().flatten().flatten().for_each(|p| take(p[0], p[1])),
    }
    b[0] <= area[2] && b[2] >= area[0] && b[1] <= area[3] && b[3] >= area[1]
}

pub fn things_along(doc: &CadDocument, around: &CadDocument, area: [f64; 4]) -> Vec<Shown> {
    let mut found = crate::things::views::things(doc);
    let known: std::collections::HashSet<_> = found.iter().map(|s| s.id).collect();
    found.extend(crate::things::views::things(around).into_iter().filter(|s| !known.contains(&s.id)));
    found.retain(|s| meets(s, area));
    found
}

pub fn things_fingerprint(shown: &[Shown]) -> Option<String> {
    let mut parts: Vec<String> = shown.iter().map(|s| super::labels::fingerprint(&[], &[format!("{} {:?} {:?}", s.id, s.record, s.geometry)])).collect();
    parts.sort();
    (!parts.is_empty()).then(|| super::labels::fingerprint(&[], &parts))
}

pub struct Things {
    shown: Vec<Shown>,
    kinds: Kinds,
    looks: Looks,
    ground: Option<Ground>,
    datum: Option<Datum>,
}

impl Things {
    pub fn read(ctx: &Ctx, doc: &CadDocument, around: &CadDocument, area: [f64; 4], surface: &Maaiveld) -> Things {
        let shown = things_along(doc, around, area);
        let kinds = crate::things::copies::kinds_or_shipped();
        let region = ctx.site.as_ref().map_or(crate::localisation::Region::International, |s| s.region);
        let project = ctx.site.as_ref().and_then(crate::things::place::project_datum);
        let datum = Tracer::common_datum(&shown, &kinds, datum_of(&surface.reference()), project);
        let ground = if shown.is_empty() { None } else { Ground::read(doc, ctx.f).ok().flatten() };
        Things { looks: Looks::new(region, ctx.opt.nlcs.scale, ctx.f), shown, kinds, ground, datum }
    }

    pub fn fingerprint(&self) -> Option<String> {
        things_fingerprint(&self.shown)
    }

    pub fn heights_said(&self, surface: &Maaiveld) -> String {
        let ground = surface.reference();
        match self.datum.filter(|_| !self.shown.is_empty()) {
            _ if ground.known() => tr_format!("hoogtes in {}", "heights in {}", ground.label()),
            Some(objects) => tr_format!("maaiveld zonder genoemd peil, objecten in {}", "ground without a named height datum, objects in {}", objects.name()),
            None => tr("maaiveld zonder genoemd peil", "ground without a named height datum").to_string(),
        }
    }

    pub fn trace(&self, line: &[XY], near: Nearby) -> (Vec<Trace>, Vec<Untraced>) {
        if self.shown.is_empty() {
            return Default::default();
        }
        Tracer { shown: &self.shown, kinds: &self.kinds, looks: self.looks, ground: self.ground.as_ref(), datum: self.datum }.trace(line, near)
    }
}

pub struct Label {
    pub at: XY,
    pub words: String,
}

pub fn stacked(mut labels: Vec<Label>, letter: f64, line: f64) -> Vec<Label> {
    labels.sort_by(|a, b| a.at[0].total_cmp(&b.at[0]));
    let half = |l: &Label| l.words.chars().count() as f64 * letter / 2.0;
    let mut placed: Vec<Label> = Vec::new();
    for mut l in labels {
        while let Some(z) = placed.iter().filter(|p| (p.at[0] - l.at[0]).abs() < half(p) + half(&l) && (p.at[1] - l.at[1]).abs() < line * 0.999).map(|p| p.at[1]).reduce(f64::max) {
            l.at[1] = z + line;
        }
        placed.push(l);
    }
    placed
}

const MOST_NAMED: usize = 30;

pub fn not_drawn(untraced: &[Untraced]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let once: Vec<&Untraced> = untraced.iter().filter(|u| seen.insert((u.thing, &u.reason))).collect();
    if once.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!("{} {}", tr("Niet getekend:", "Not drawn:"), once.len())];
    out.extend(once.iter().take(MOST_NAMED).map(|u| format!("{}: {}", u.name, u.reason)));
    if once.len() > MOST_NAMED {
        out.push(tr_format!("en nog {} meer", "and {} more", once.len() - MOST_NAMED));
    }
    out
}

pub fn told(traced: usize, not_drawn: &[String]) -> String {
    let drawn = if traced > 0 { tr_format!(" {} objecten uit bronnen getekend.", " {} objects from sources drawn.", traced) } else { String::new() };
    let missing = match not_drawn {
        [] => String::new(),
        [head, rest @ ..] => format!(" {head} ({}{})", rest.iter().take(3).cloned().collect::<Vec<_>>().join("; "), if rest.len() > 3 { "; …" } else { "" }),
    };
    format!("{drawn}{missing}")
}

pub type Counts = (usize, usize, usize);

pub type Labels = Vec<Vec<(f64, f64, String, bool)>>;

pub fn section_cuts(things: &[Cuttable], views: &[SectionView], left: f64, right: f64, radius: f64, near: f64, label_gap: f64) -> (Outlines, Labels, Counts) {
    let mut outlines = Vec::with_capacity(views.len());
    let mut labels = Vec::with_capacity(views.len());
    let mut counts: Counts = (0, 0, 0);
    for v in views {
        let (a, b) = v.plan;
        let d_of = |t: f64| -left + t * (left + right);
        let mut lines = Vec::new();
        let mut texts = Vec::new();
        let mut found = Vec::new();
        for c in things {
            match c.kind {
                Kind::Surface => {
                    for (t0, t1) in inside_intervals(a, b, &c.pts) {
                        let (d0, d1) = (d_of(t0), d_of(t1));
                        let mut pts: Vec<(f64, f64)> = std::iter::once(d0)
                            .chain(v.ground.iter().map(|g| g.0).filter(|d| *d > d0 && *d < d1))
                            .chain(std::iter::once(d1))
                            .filter_map(|d| ground_at(v, d).map(|z| (d, z + 0.05)))
                            .collect();
                        pts.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
                        if pts.len() >= 2 {
                            lines.push((c.layer.clone(), pts));
                            counts.0 += 1;
                        }
                    }
                }
                Kind::Utility(depth) => {
                    for t in crossings(a, b, &c.pts) {
                        let d = d_of(t);
                        let Some(z) = ground_at(v, d).map(|z| z - depth) else { continue };
                        let ring: Vec<(f64, f64)> = (0..=16).map(|k| {
                            let w = k as f64 / 16.0 * std::f64::consts::TAU;
                            (d + radius * w.cos(), z + radius * w.sin())
                        }).collect();
                        lines.push((c.layer.clone(), ring));
                        texts.push((d, z + radius * 1.5, c.label.clone(), true));
                        counts.1 += 1;
                    }
                }
                Kind::Survey(z) => {
                    let Some(t) = near_point(a, b, c.pts[0], near) else { continue };
                    let d = d_of(t);
                    let r = radius * 1.4;
                    lines.push((c.layer.clone(), vec![(d - r, z - r), (d + r, z + r)]));
                    lines.push((c.layer.clone(), vec![(d - r, z + r), (d + r, z - r)]));
                    found.push((d, z - r * 1.5, c.label.clone(), false));
                    counts.2 += 1;
                }
            }
        }
        texts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut kept: Vec<(f64, f64, String, bool)> = Vec::new();
        for t in texts {
            if kept.last().is_none_or(|k| t.0 - k.0 >= label_gap) {
                kept.push(t);
            }
        }
        kept.extend(found);
        outlines.push(lines);
        labels.push(kept);
    }
    (outlines, labels, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(plan: (XY, XY)) -> SectionView {
        SectionView { s: 0.0, ground: (0..=20).map(|i| (-10.0 + i as f64, Some(2.0))).collect(), design: Vec::new(), axis_z: Some(2.0), cut: None, fill: None, plan }
    }

    #[test]
    fn a_klic_detail_line_is_no_utility() {
        let mut doc = CadDocument::new();
        for (layer, pairs) in [("B-OI-KL-ET_LS-G", vec![("bron", "KLIC")]), ("B-XX-ZZ-DETAIL1-G", vec![("bron", "KLIC"), ("soort", "extra_detailinfo")])] {
            let mut l = ocs_plugin_api::host::codec::Line::from_points(ocs_plugin_api::host::codec::Vector3::new(0.0, 0.0, 0.0), ocs_plugin_api::host::codec::Vector3::new(10.0, 0.0, 0.0));
            l.common.layer = layer.into();
            l.common.extended_data.add_record(crate::bridge::object_data(pairs.into_iter().map(|(k, v)| (k, v.to_string()))));
            let _ = doc.add_entity(EntityType::Line(l));
        }
        let found: Vec<String> = cuttables(&doc).into_iter().map(|c| c.layer.name).collect();
        assert_eq!(found, ["B-OI-KL-ET_LS-G"]);
    }

    #[test]
    fn a_section_through_a_surface_and_across_a_cable() {
        let spec = spec_of("B-XX-VH-GESLOTENVERHARDING_ASFALT-G");
        let road = Cuttable { layer: spec.clone(), kind: Kind::Surface, pts: vec![[-3.0, -50.0], [3.0, -50.0], [3.0, 50.0], [-3.0, 50.0]], label: "Asfalt".into() };
        let cable = Cuttable { layer: spec_of("B-OI-KL-ET_LS-G"), kind: Kind::Utility(0.6), pts: vec![[5.0, -50.0], [5.0, 50.0]], label: "Laagspanning".into() };
        let v = view(([-10.0, 0.0], [10.0, 0.0]));
        let found = Cuttable { layer: spec_of("N-XX-MEETPUNT-S"), kind: Kind::Survey(1.25), pts: vec![[5.1, 0.4]], label: "12 KABEL".into() };
        let far = Cuttable { layer: spec_of("N-XX-MEETPUNT-S"), kind: Kind::Survey(1.0), pts: vec![[5.0, 3.0]], label: "13".into() };
        let (o, l, n) = section_cuts(&[road, cable, found, far], &[v], 10.0, 10.0, 0.15, 1.0, 0.7);
        assert_eq!(n, (1, 1, 1));
        assert_eq!(o[0].len(), 4, "band, ring and the cross of the point within 1 m");
        assert_eq!(l[0].len(), 2);
        assert_eq!(l[0][1].2, "12 KABEL");
        assert!((l[0][1].0 - 5.1).abs() < 1e-9);
        let band = &o[0][0].1;
        assert!((band[0].0 + 3.0).abs() < 1e-9 && (band.last().unwrap().0 - 3.0).abs() < 1e-9, "{band:?}");
        assert!(band.iter().all(|p| (p.1 - 2.05).abs() < 1e-9));
        let ring = &o[0][1].1;
        assert!((ring[0].0 - 5.15).abs() < 1e-9 && (ring[4].1 - (2.0 - 0.6 + 0.15)).abs() < 1e-9, "{ring:?}");
        assert_eq!(l[0][0].2, "Laagspanning");
        assert_eq!(o[0][0].0.name, "B-XX-VH-GESLOTENVERHARDING_ASFALT-G");
    }

    #[test]
    fn intervals_of_a_concave_surface() {
        let u = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [7.0, 10.0], [7.0, 3.0], [3.0, 3.0], [3.0, 10.0], [0.0, 10.0]];
        let iv = inside_intervals([-1.0, 5.0], [11.0, 5.0], &u);
        assert_eq!(iv.len(), 2, "{iv:?}");
        assert!((iv[0].0 * 12.0 - 1.0).abs() < 1e-9 && (iv[0].1 * 12.0 - 4.0).abs() < 1e-9);
    }
}
