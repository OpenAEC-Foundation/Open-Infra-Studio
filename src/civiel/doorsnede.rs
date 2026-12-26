use ocs_plugin_api::host::codec::{CadDocument, EntityType};

use super::as_profiel::{Outlines, SectionView};
use super::heights::HeightReference;
use super::riool_in_profiel::{Sewers, Traced};
use super::{Ctx, Maaiveld};
use crate::datum::Datum;
use crate::gis::crs::XY;
use crate::gis::{imkl, klic};
use crate::lang::{tr, tr_format};
use crate::nlcs::{self, LayerSpec};
use crate::things::ground::{datum_of, Ground};
use crate::things::kinds::Kinds;
use crate::things::shape::Geometry;
use crate::things::views::section::{self, Nearby, Strip, Tracer, Untraced};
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
    Utility(Buried),
    Survey(f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Buried {
    pub depth: f64,
    pub known_from: DepthFrom,
    pub casing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DepthFrom {
    ObjectData,
    Assumed { delivery_gives_one: Option<bool> },
    NotBuried { height_unknown: bool },
}

impl DepthFrom {
    fn in_words(self) -> &'static str {
        match self {
            DepthFrom::ObjectData => "",
            DepthFrom::Assumed { .. } => tr(" (diepte aangenomen)", " (depth assumed)"),
            DepthFrom::NotBuried { height_unknown: false } => tr(" (op het maaiveld)", " (on the ground)"),
            DepthFrom::NotBuried { height_unknown: true } => tr(" (boven de grond, hoogte onbekend)", " (above the ground, height unknown)"),
        }
    }

    fn mark(self) -> &'static str {
        match self {
            DepthFrom::ObjectData => "leiding",
            DepthFrom::Assumed { .. } => "leiding, diepte aangenomen",
            DepthFrom::NotBuried { height_unknown: false } => "leiding, op het maaiveld",
            DepthFrom::NotBuried { height_unknown: true } => "leiding, boven de grond",
        }
    }
}

pub const AROUND_THE_CABLE: f64 = 1.6;

impl Buried {
    fn read(data: &std::collections::BTreeMap<String, String>, casing: bool) -> Buried {
        let number = |key: &str| data.get(key).and_then(|v| v.replace(',', ".").parse::<f64>().ok());
        let position = klic::Position::stated(data.get("verticalPosition").map(String::as_str));
        match number("diepte") {
            Some(depth) => Buried { depth, known_from: DepthFrom::ObjectData, casing },
            None if position != klic::Position::Underground => Buried { depth: 0.0, known_from: DepthFrom::NotBuried { height_unknown: position == klic::Position::AboveTheGround }, casing },
            None => {
                let delivery_gives_one = number(imkl::DEPTHS_OF_ITS_OWN).map(|n| n > 0.0);
                let themes = data.get(imkl::ALL_THEMES).or(data.get("thema")).map_or("", String::as_str);
                Buried { depth: super::model3d::usual_klic_depth(themes.split(", ")), known_from: DepthFrom::Assumed { delivery_gives_one }, casing }
            }
        }
    }
}

pub(super) fn spec_of(name: &str) -> LayerSpec {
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
            let casing = imkl::is_container(kind) || layer.contains("MANTELBUIS");
            let theme = klic::abbreviation(data.get("thema").map_or("", String::as_str));
            let label = if casing { format!("{} {theme}", klic::kind_label(if kind.is_empty() { "Mantelbuis" } else { kind })) } else { theme.to_string() };
            out.push(Cuttable { layer: spec_of(&layer), kind: Kind::Utility(Buried::read(&data, casing)), pts, label });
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
        Kind::Utility(buried) => (buried.known_from.mark(), buried.depth),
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

fn ground_nearby(v: &SectionView, d: f64) -> Option<f64> {
    let g: Vec<(f64, f64)> = v.ground.iter().filter_map(|(o, z)| z.map(|z| (*o, z))).collect();
    let i = g.partition_point(|p| p.0 < d);
    if i == 0 || i == g.len() {
        return g.get(i.saturating_sub(1)).map(|beside| beside.1);
    }
    let (p, q) = (g[i - 1], g[i]);
    Some(if (q.0 - p.0).abs() < 1e-12 { q.1 } else { p.1 + (q.1 - p.1) * (d - p.0) / (q.0 - p.0) })
}

fn ground_within_the_measured(v: &SectionView, d: f64) -> Option<f64> {
    const SAME: f64 = 1e-9;
    let mut measured = v.ground.iter().filter(|(_, z)| z.is_some()).map(|(o, _)| *o);
    let first = measured.next()?;
    let last = measured.next_back().unwrap_or(first);
    (first - SAME..=last + SAME).contains(&d).then(|| ground_nearby(v, d)).flatten()
}

fn is_ground_measured_at(v: &SectionView, d: f64) -> bool {
    let from = v.ground.partition_point(|(o, _)| *o <= d).saturating_sub(1);
    let to = v.ground.partition_point(|(o, _)| *o < d);
    v.ground.get(from..=to).is_some_and(|around| around.iter().all(|(_, z)| z.is_some()))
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

pub fn objects_fingerprint(shown: &[Shown], sewers: &Sewers) -> Option<String> {
    let things = shown.iter().map(|s| super::labels::fingerprint(&[], &[format!("{} {:?} {:?}", s.id, s.record, s.geometry)]));
    let mut parts: Vec<String> = things.chain(sewers.fingerprints()).collect();
    parts.sort();
    (!parts.is_empty()).then(|| super::labels::fingerprint(&[], &parts))
}

pub struct Things {
    shown: Vec<Shown>,
    sewers: Sewers,
    ground_reference: HeightReference,
    sewers_reference: HeightReference,
    kinds: Kinds,
    looks: Looks,
    ground: Option<Ground>,
    datum: Option<Datum>,
}

impl Things {
    pub fn read(ctx: &Ctx, doc: &CadDocument, around: &CadDocument, area: [f64; 4], surface: &Maaiveld, lines: &[Vec<XY>], strip: Option<Strip>) -> Result<Things, String> {
        let shown = things_along(doc, around, area);
        let sewers = Sewers::read(doc, around, area, ctx.f)?;
        let kinds = crate::things::copies::kinds_or_shipped();
        let region = ctx.site.as_ref().map_or(crate::localisation::Region::International, |s| s.region);
        let project = ctx.site.as_ref().and_then(crate::things::place::project_datum);
        let datum = Tracer::common_datum(&shown, &kinds, datum_of(&surface.reference()), project);
        let ground = if shown.is_empty() { None } else { Ground::read(doc, ctx.f).ok().flatten() };
        let sewers_reference = sewers.reference(&surface.reference(), lines, strip, ctx.f);
        Ok(Things { looks: Looks::new(region, ctx.opt.nlcs.scale, ctx.f), shown, sewers, ground_reference: surface.reference(), sewers_reference, kinds, ground, datum })
    }

    pub fn fingerprint(&self) -> Option<String> {
        objects_fingerprint(&self.shown, &self.sewers)
    }

    pub fn heights_said(&self, surface: &Maaiveld) -> String {
        let ground = surface.reference();
        let of_the_objects = self.datum.filter(|_| !self.shown.is_empty()).map(Datum::name).or_else(|| self.sewers_reference.known().then(|| self.sewers_reference.label()));
        match of_the_objects {
            _ if ground.known() => tr_format!("hoogtes in {}", "heights in {}", ground.label()),
            Some(objects) => tr_format!("maaiveld zonder genoemd peil, objecten in {}", "ground without a named height datum, objects in {}", objects),
            None => tr("maaiveld zonder genoemd peil", "ground without a named height datum").to_string(),
        }
    }

    pub fn trace_sewers(&self, line: &[XY], strip: Option<Strip>) -> Traced {
        self.sewers.trace(line, strip, &self.sewers_reference, self.looks.unit_factor)
    }

    pub fn trace(&self, line: &[XY], near: Nearby) -> section::Traced {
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

pub const LABEL_LETTER_MM: f64 = 1.45;

pub fn stacked(mut labels: Vec<Label>, letter: f64, line: f64, (left, right): (f64, f64)) -> Vec<Label> {
    let half = |l: &Label| l.words.chars().count() as f64 * letter / 2.0;
    for l in &mut labels {
        let half = half(l).min((right - left) / 2.0);
        l.at[0] = l.at[0].min(right - half).max(left + half);
    }
    labels.sort_by(|a, b| a.at[0].total_cmp(&b.at[0]));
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

pub fn told(traced: usize, surfaces: usize, not_drawn: &[String]) -> String {
    let drawn = if traced > 0 { tr_format!(" {} objecten uit bronnen getekend.", " {} objects from sources drawn.", traced) } else { String::new() };
    let missing = match not_drawn {
        [] => String::new(),
        [head, rest @ ..] => format!(" {head} ({}{})", rest.iter().take(3).cloned().collect::<Vec<_>>().join("; "), if rest.len() > 3 { "; …" } else { "" }),
    };
    let flat = if surfaces > 0 { tr_format!(" {surfaces} keer raakt het profiel een vlak zonder hoogte op het maaiveld (verharding, groen, perceel): dat staat er niet in.", " The profile meets a surface without a height on the ground (paving, green, parcel) {surfaces} times: those are not in it.") } else { String::new() };
    format!("{drawn}{flat}{missing}")
}

#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub surfaces: usize,
    pub crossings: usize,
    pub at_an_assumed_depth: usize,
    pub with_a_depth_in_the_delivery: usize,
    pub without_a_record_of_depths: usize,
    pub not_buried: usize,
    pub on_ground_nearby: usize,
    pub without_ground: usize,
    pub survey_points: usize,
}

impl Counts {
    pub fn told(&self) -> String {
        let mut told = String::new();
        if self.surfaces + self.crossings + self.survey_points > 0 {
            told.push_str(&tr_format!(
                " Gesneden: {} BGT-vlakdelen, {} kruisingen met kabels, leidingen en mantelbuizen (KLIC), {} meetpunten binnen 1 m.",
                " Cut: {} BGT surfaces, {} crossings with cables, pipes and casings (KLIC), {} survey points within 1 m.",
                self.surfaces,
                self.crossings,
                self.survey_points
            ));
        }
        if self.at_an_assumed_depth > 0 {
            told.push_str(&tr_format!(
                " LET OP, op een AANGENOMEN diepte (de gebruikelijke dekking per thema, bij meer thema's de diepste): {} van de {} kruisingen.",
                " NOTE, at an ASSUMED depth (the usual cover per theme, the deepest where there are several): {} of the {} crossings.",
                self.at_an_assumed_depth,
                self.crossings
            ));
            if self.with_a_depth_in_the_delivery > 0 {
                told.push_str(&tr_format!(
                    " Daarvan met een eigen diepte in de levering, die hier nog niet is gebruikt: {}.",
                    " Of those with a depth of their own in the delivery, not used here yet: {}.",
                    self.with_a_depth_in_the_delivery
                ));
            } else if self.without_a_record_of_depths == 0 {
                told.push_str(tr(" Voor geen daarvan staat een eigen diepte in de levering.", " For none of those is there a depth of its own in the delivery."));
            }
            if self.without_a_record_of_depths > 0 {
                told.push_str(&tr_format!(
                    " Niet vastgelegd of de levering een eigen diepte geeft: {}; importeer de KLIC-levering opnieuw om dat te weten.",
                    " Not recorded whether the delivery gives a depth of its own: {}; import the KLIC delivery again to know.",
                    self.without_a_record_of_depths
                ));
            }
        }
        if self.not_buried > 0 {
            told.push_str(&tr_format!(
                " Volgens de levering op of boven de grond, en op het maaiveld getekend: {} van de {} kruisingen.",
                " On or above the ground according to the delivery, and drawn on the ground: {} of the {} crossings.",
                self.not_buried,
                self.crossings
            ));
        }
        if self.on_ground_nearby > 0 {
            told.push_str(&tr_format!(
                " LET OP: maaiveld daar niet gemeten, bijvoorbeeld onder een gebouw, en een gemeten hoogte in de buurt gebruikt: {} van de {} kruisingen.",
                " NOTE: ground not measured there, under a building for example, and a measured height nearby used: {} of the {} crossings.",
                self.on_ground_nearby,
                self.crossings
            ));
        }
        if self.without_ground > 0 {
            told.push_str(&tr_format!(
                " NIET getekend, want in dat profiel is geen enkele maaiveldhoogte: {}× een kruising met een kabel, leiding of mantelbuis.",
                " NOT drawn, because there is no ground height at all in that section: {}× a crossing with a cable, pipe or casing.",
                self.without_ground
            ));
        }
        told
    }
}

struct Named {
    at: f64,
    top: f64,
    label: String,
    level: &'static str,
}

fn named_together(mut rings: Vec<Named>, gap: f64) -> Vec<Label> {
    rings.sort_by(|a, b| a.level.cmp(b.level).then(a.at.total_cmp(&b.at)));
    rings
        .chunk_by(|a, b| a.level == b.level && b.at - a.at < gap)
        .map(|together| {
            let mut names: Vec<(&str, usize)> = Vec::new();
            for ring in together {
                match names.iter_mut().find(|(name, _)| *name == ring.label) {
                    Some((_, n)) => *n += 1,
                    None => names.push((&ring.label, 1)),
                }
            }
            let words = names.iter().map(|(name, n)| if *n > 1 { format!("{n}× {name}") } else { name.to_string() }).collect::<Vec<_>>().join(" + ");
            let middle = (together[0].at + together[together.len() - 1].at) / 2.0;
            Label { at: [middle, together.iter().map(|ring| ring.top).fold(f64::MIN, f64::max)], words: words + together[0].level }
        })
        .collect()
}

pub struct Labels {
    pub crossings: Vec<Label>,
    pub survey_points: Vec<Label>,
}

pub fn section_cuts(things: &[Cuttable], views: &[SectionView], left: f64, right: f64, radius: f64, near: f64, label_gap: f64) -> (Outlines, Vec<Labels>, Counts) {
    let mut outlines = Vec::with_capacity(views.len());
    let mut labels = Vec::with_capacity(views.len());
    let mut counts = Counts::default();
    for v in views {
        let (a, b) = v.plan;
        let d_of = |t: f64| -left + t * (left + right);
        let mut lines = Vec::new();
        let mut rings = Vec::new();
        let mut survey_points = Vec::new();
        for c in things {
            match c.kind {
                Kind::Surface => {
                    for (t0, t1) in inside_intervals(a, b, &c.pts) {
                        let (d0, d1) = (d_of(t0), d_of(t1));
                        let mut pts: Vec<(f64, f64)> = std::iter::once(d0)
                            .chain(v.ground.iter().map(|g| g.0).filter(|d| *d > d0 && *d < d1))
                            .chain(std::iter::once(d1))
                            .filter_map(|d| ground_within_the_measured(v, d).map(|z| (d, z + 0.05)))
                            .collect();
                        pts.dedup_by(|x, y| (x.0 - y.0).abs() < 1e-9);
                        if pts.len() >= 2 {
                            lines.push((c.layer.clone(), pts));
                            counts.surfaces += 1;
                        }
                    }
                }
                Kind::Utility(buried) => {
                    let radius = if buried.casing { radius * AROUND_THE_CABLE } else { radius };
                    for t in crossings(a, b, &c.pts) {
                        let d = d_of(t);
                        let above = if matches!(buried.known_from, DepthFrom::NotBuried { .. }) { radius } else { -buried.depth };
                        let Some(z) = ground_nearby(v, d).map(|z| z + above) else {
                            counts.without_ground += 1;
                            continue;
                        };
                        let ring: Vec<(f64, f64)> = (0..=16).map(|k| {
                            let w = k as f64 / 16.0 * std::f64::consts::TAU;
                            (d + radius * w.cos(), z + radius * w.sin())
                        }).collect();
                        lines.push((c.layer.clone(), ring));
                        rings.push(Named { at: d, top: z + radius * 1.5, label: c.label.clone(), level: buried.known_from.in_words() });
                        counts.crossings += 1;
                        counts.on_ground_nearby += !is_ground_measured_at(v, d) as usize;
                        counts.not_buried += matches!(buried.known_from, DepthFrom::NotBuried { .. }) as usize;
                        if let DepthFrom::Assumed { delivery_gives_one } = buried.known_from {
                            counts.at_an_assumed_depth += 1;
                            counts.with_a_depth_in_the_delivery += (delivery_gives_one == Some(true)) as usize;
                            counts.without_a_record_of_depths += delivery_gives_one.is_none() as usize;
                        }
                    }
                }
                Kind::Survey(z) => {
                    let Some(t) = near_point(a, b, c.pts[0], near) else { continue };
                    let d = d_of(t);
                    let r = radius * 1.4;
                    lines.push((c.layer.clone(), vec![(d - r, z - r), (d + r, z + r)]));
                    lines.push((c.layer.clone(), vec![(d - r, z + r), (d + r, z - r)]));
                    survey_points.push(Label { at: [d, z - r * 1.5], words: c.label.clone() });
                    counts.survey_points += 1;
                }
            }
        }
        outlines.push(lines);
        labels.push(Labels { crossings: named_together(rings, label_gap), survey_points });
    }
    (outlines, labels, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(plan: (XY, XY)) -> SectionView {
        SectionView { s: 0.0, ground: (0..=20).map(|i| (-10.0 + i as f64, Some(2.0))).collect(), design: Vec::new(), axis_z: Some(2.0), cut: None, fill: None, plan, measures: None, pipes: Vec::new() }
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
        let cable = Cuttable { layer: spec_of("B-OI-KL-ET_LS-G"), kind: Kind::Utility(Buried { depth: 0.6, known_from: DepthFrom::Assumed { delivery_gives_one: Some(true) }, casing: false }), pts: vec![[5.0, -50.0], [5.0, 50.0]], label: "Laagspanning".into() };
        let v = view(([-10.0, 0.0], [10.0, 0.0]));
        let found = Cuttable { layer: spec_of("N-XX-MEETPUNT-S"), kind: Kind::Survey(1.25), pts: vec![[5.1, 0.4]], label: "12 KABEL".into() };
        let far = Cuttable { layer: spec_of("N-XX-MEETPUNT-S"), kind: Kind::Survey(1.0), pts: vec![[5.0, 3.0]], label: "13".into() };
        let (o, l, n) = section_cuts(&[road, cable, found, far], &[v], 10.0, 10.0, 0.15, 1.0, 0.7);
        assert_eq!(n, Counts { surfaces: 1, crossings: 1, at_an_assumed_depth: 1, with_a_depth_in_the_delivery: 1, survey_points: 1, ..Counts::default() });
        assert_eq!(o[0].len(), 4, "band, ring and the cross of the point within 1 m");
        assert_eq!(l[0].survey_points.len(), 1);
        assert_eq!(l[0].survey_points[0].words, "12 KABEL");
        assert!((l[0].survey_points[0].at[0] - 5.1).abs() < 1e-9);
        let band = &o[0][0].1;
        assert!((band[0].0 + 3.0).abs() < 1e-9 && (band.last().unwrap().0 - 3.0).abs() < 1e-9, "{band:?}");
        assert!(band.iter().all(|p| (p.1 - 2.05).abs() < 1e-9));
        let ring = &o[0][1].1;
        assert!((ring[0].0 - 5.15).abs() < 1e-9 && (ring[4].1 - (2.0 - 0.6 + 0.15)).abs() < 1e-9, "{ring:?}");
        assert_eq!(l[0].crossings[0].words, tr("Laagspanning (diepte aangenomen)", "Laagspanning (depth assumed)"));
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
