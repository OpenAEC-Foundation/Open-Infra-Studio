use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use ocs_plugin_api::host::codec::entities::Polyline3D;
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use super::afgeleid::{self, Source};
use super::api::{spelled, Args};
use super::as_profiel::{self, Alignment, Pvi, Seg, SectionView};
use super::model3d::MeshBuilder;
use super::stationing::{Stationing, Typed};
use super::terrein::{Tin, P3};
use super::{record, station, v3, Ctx, Maaiveld, Out};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::nlcs::{self, Element, LayerSpec, Status};

macro_rules! trf {
    ($nl:literal, $en:literal $(, $a:expr)* $(,)?) => {
        match $crate::lang::current() {
            $crate::lang::Lang::Nl => format!($nl $(, $a)*),
            $crate::lang::Lang::En => format!($en $(, $a)*),
        }
    };
}
pub(crate) use trf;

pub fn num(v: f64, decimals: usize) -> String {
    let t = format!("{v:.decimals$}");
    if crate::lang::current() == crate::lang::Lang::Nl { t.replace('.', ",") } else { t }
}

pub type NlcsId = u32;

pub type Link = [(f64, f64); 2];

pub type TargetLine = Vec<(XY, Option<f64>)>;

pub fn nlcs_id(group: &str, name: &str) -> NlcsId {
    nlcs::object_by_name(group, name).map(|o| o.id).unwrap_or(0)
}

pub fn nlcs_layer(ctx: &Ctx, id: NlcsId, el: Element) -> Result<LayerSpec, String> {
    match nlcs::object(id) {
        Some(o) => Ok(nlcs::layer(o, ctx.opt.nlcs.status, &ctx.opt.nlcs.discipline, el)),
        None => ctx.layer("VH", "FUNDERING", el),
    }
}

pub fn material_nlcs(material: &str) -> NlcsId {
    let m = material.to_lowercase();
    let has = |k: &str| m.contains(k);
    let asphalt = has("asfalt") || m.starts_with("ac ") || has(" ac ") || has("surf") || has(" bin") || has(" base");
    let name = if has("zoab") {
        "GESLOTENVERHARDING_ASFALT_ZOAB"
    } else if has("granulaat") || has("agrac") {
        "FUNDERING_GRANULAAT"
    } else if has("zandcement") {
        "FUNDERING_ZANDCEMENTSTABILISATIE"
    } else if asphalt {
        if has("rood") {
            "GESLOTENVERHARDING_ASFALT_ROOD"
        } else if has("deklaag") || has("surf") {
            "GESLOTENVERHARDING_ASFALT_DEKLAAG"
        } else if has("tussenlaag") || has(" bin") {
            "GESLOTENVERHARDING_ASFALT_TUSSENLAAG"
        } else if has("onderlaag") || has(" base") {
            "GESLOTENVERHARDING_ASFALT_ONDERLAAG"
        } else {
            "GESLOTENVERHARDING_ASFALT"
        }
    } else if has("grasbeton") {
        "HALFVERHARDING_GRASBETONSTEEN"
    } else if has("betonstraatsteen") || has("klinker") || has("bss") {
        "OPENVERHARDING_BETONSTRAATSTEEN"
    } else if has("straatbaksteen") || has("gebakken") {
        "OPENVERHARDING_STRAATBAKSTEEN"
    } else if has("tegel") {
        "OPENVERHARDING_TEGEL"
    } else if has("natuursteen") {
        "OPENVERHARDING_NATUURSTEEN"
    } else if has("beton") {
        "GESLOTENVERHARDING_BETON"
    } else if has("grind") {
        "HALFVERHARDING_GRIND"
    } else if has("gras") {
        return nlcs_id("GR", "GRAS_BERM");
    } else if has("zand") || has("straatlaag") {
        "FUNDERING_ZAND"
    } else {
        "FUNDERING"
    };
    nlcs_id("VH", name)
}

pub fn bound_default(material: &str) -> bool {
    let m = material.to_lowercase();
    let foundation = m.contains("granulaat") || m.contains("agrac") || m.contains("zandcement") || m.contains("fundering") || m.contains("zandbed") || m.contains("cunet");
    let sand = m.contains("zand") && !m.contains("straat") && !m.contains("breker");
    !(foundation || sand)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PartKind {
    Lane,
    Shoulder,
    Crest,
    Kerb,
    Gutter,
    Footway,
    CyclePath,
    Parking,
    Median,
    Verge,
    Ditch,
}

impl PartKind {
    pub const ALL: [PartKind; 11] = [
        PartKind::Lane,
        PartKind::Shoulder,
        PartKind::Crest,
        PartKind::Kerb,
        PartKind::Gutter,
        PartKind::Footway,
        PartKind::CyclePath,
        PartKind::Parking,
        PartKind::Median,
        PartKind::Verge,
        PartKind::Ditch,
    ];

    pub fn code(self) -> &'static str {
        match self {
            PartKind::Lane => "RS",
            PartKind::Shoulder => "BE",
            PartKind::Crest => "KR",
            PartKind::Kerb => "BA",
            PartKind::Gutter => "GO",
            PartKind::Footway => "TR",
            PartKind::CyclePath => "FP",
            PartKind::Parking => "PS",
            PartKind::Median => "MB",
            PartKind::Verge => "SB",
            PartKind::Ditch => "SL",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PartKind::Lane => "rijstrook",
            PartKind::Shoulder => "berm",
            PartKind::Crest => "kruin",
            PartKind::Kerb => "band",
            PartKind::Gutter => "goot",
            PartKind::Footway => "trottoir",
            PartKind::CyclePath => "fietspad",
            PartKind::Parking => "parkeerstrook",
            PartKind::Median => "middenberm",
            PartKind::Verge => "scheidingsberm",
            PartKind::Ditch => "sloot",
        }
    }

    pub fn label(self) -> &'static str {
        let tr = crate::lang::tr;
        match self {
            PartKind::Lane => tr("rijstrook", "lane"),
            PartKind::Shoulder => tr("berm", "shoulder"),
            PartKind::Crest => tr("kruin", "crest"),
            PartKind::Kerb => tr("band", "kerb"),
            PartKind::Gutter => tr("goot", "gutter"),
            PartKind::Footway => tr("trottoir", "footway"),
            PartKind::CyclePath => tr("fietspad", "cycle path"),
            PartKind::Parking => tr("parkeerstrook", "parking lane"),
            PartKind::Median => tr("middenberm", "central reserve"),
            PartKind::Verge => tr("scheidingsberm", "separating verge"),
            PartKind::Ditch => tr("sloot", "ditch"),
        }
    }

    pub fn parse(s: &str) -> Option<PartKind> {
        let s = s.trim().to_lowercase();
        let alias = match s.as_str() {
            "rijbaan" => "rijstrook",
            "kantopsluiting" | "trottoirband" | "opsluitband" => "band",
            "voetpad" => "trottoir",
            "parkeren" | "parkeerhaven" => "parkeerstrook",
            "watergang" | "greppel" => "sloot",
            "dijkkruin" => "kruin",
            other => other,
        };
        PartKind::ALL.into_iter().find(|k| k.name() == alias)
    }

    pub fn default_surface(self) -> NlcsId {
        let (g, n) = match self {
            PartKind::Lane => ("VH", "GESLOTENVERHARDING_ASFALT"),
            PartKind::Shoulder | PartKind::Median | PartKind::Verge => ("GR", "GRAS_BERM"),
            PartKind::Crest => ("GW", "DIJK_KRUIN"),
            PartKind::Kerb => ("VH", "KANTOPSLUITING_TROTTOIRBAND"),
            PartKind::Gutter => ("VH", "GOOT_BSS"),
            PartKind::Footway => ("VH", "OPENVERHARDING_TEGEL"),
            PartKind::CyclePath => ("VH", "GESLOTENVERHARDING_ASFALT_ROOD"),
            PartKind::Parking => ("VH", "OPENVERHARDING_BETONSTRAATSTEEN"),
            PartKind::Ditch => ("GW", "WATERGANG_SLOOT_BODEM"),
        };
        nlcs_id(g, n)
    }

    pub fn carriageway(self) -> bool {
        matches!(self, PartKind::Lane | PartKind::Gutter | PartKind::Parking)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub material: String,
    pub thickness: f64,
    pub bound: bool,
    pub nlcs: NlcsId,
}

impl Layer {
    pub fn new(material: &str, thickness: f64) -> Layer {
        Layer { material: material.to_string(), thickness, bound: bound_default(material), nlcs: material_nlcs(material) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ditch {
    pub bottom: f64,
    pub depth: f64,
    pub level: Option<f64>,
    pub inner: f64,
    pub outer: f64,
}

impl Default for Ditch {
    fn default() -> Ditch {
        Ditch { bottom: 0.5, depth: 0.8, level: None, inner: 1.5, outer: 1.5 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Condition {
    pub cut: bool,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Offset(f64),
    Level(f64),
    Ground,
    Line(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: PartKind,
    pub name: String,
    pub width: f64,
    pub slope: f64,
    pub upstand: f64,
    pub height: f64,
    pub batter: f64,
    pub layers: Vec<Layer>,
    pub ditch: Option<Ditch>,
    pub condition: Option<Condition>,
    pub width_target: Option<Target>,
    pub level_target: Option<Target>,
    pub slope_min: f64,
    pub slope_max: f64,
    pub surface: NlcsId,
}

impl Part {
    pub fn new(kind: PartKind, width: f64, slope: f64) -> Part {
        Part {
            kind,
            name: kind.name().to_string(),
            width,
            slope,
            upstand: 0.0,
            height: 0.0,
            batter: 0.0,
            layers: Vec::new(),
            ditch: (kind == PartKind::Ditch).then(Ditch::default),
            condition: None,
            width_target: None,
            level_target: None,
            slope_min: -0.5,
            slope_max: 0.5,
            surface: kind.default_surface(),
        }
    }

    pub fn extent(&self) -> f64 {
        match (self.kind, self.ditch) {
            (PartKind::Ditch, Some(d)) => d.depth * (d.inner + d.outer) + d.bottom,
            _ => self.width,
        }
    }

    pub fn depth(&self) -> f64 {
        self.layers.iter().map(|l| l.thickness).sum()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Assembly {
    pub name: String,
    pub description: String,
    pub sources: Vec<String>,
    pub sides: [Vec<Part>; 2],
    pub fill: f64,
    pub cut: f64,
    pub reach: f64,
    pub superelevation: f64,
    pub runoff: f64,
}

impl Assembly {
    pub fn symmetric(name: &str, parts: Vec<Part>) -> Assembly {
        Assembly {
            name: name.to_string(),
            description: String::new(),
            sources: Vec::new(),
            sides: [parts.clone(), parts],
            fill: 3.0,
            cut: 2.0,
            reach: 60.0,
            superelevation: 0.0,
            runoff: 30.0,
        }
    }

    pub fn template(name: &str) -> Option<Assembly> {
        super::profieltype::find(name).ok()
    }

    pub fn with_args(mut self, a: &super::api::Args) -> Result<Assembly, String> {
        let (lane_w, lane_s, berm_w, berm_s, crest_w) = (a.f64("RIJSTROOK")?, a.f64("HELLING")?, a.f64("BERM")?, a.f64("BERMHELLING")?, a.f64("KRUIN")?);
        for p in self.sides.iter_mut().flatten() {
            let (w, s) = match p.kind {
                PartKind::Lane => (lane_w, lane_s),
                PartKind::Shoulder => (berm_w, berm_s),
                PartKind::Crest => (crest_w, lane_s),
                _ => (None, None),
            };
            if let Some(w) = w {
                p.width = w;
            }
            if let Some(h) = s {
                p.slope = -h / 100.0;
            }
        }
        if let Some(v) = a.f64("TALUD")? {
            self.fill = v.max(0.1);
        }
        if let Some(v) = a.f64("INGRAVING")? {
            self.cut = v.max(0.1);
        }
        if let Some(v) = a.f64("VERKANTING")? {
            self.superelevation = v / 100.0;
        }
        if let Some(v) = a.f64("REIKWIJDTE")? {
            self.reach = v.max(1.0);
        }
        Ok(self)
    }

    pub const ARGS: [&'static str; 9] = ["RIJSTROOK", "BERM", "HELLING", "BERMHELLING", "TALUD", "INGRAVING", "KRUIN", "VERKANTING", "REIKWIJDTE"];

    pub fn half_width(&self) -> f64 {
        self.sides.iter().map(|s| s.iter().filter(|p| p.condition.is_none()).map(Part::extent).sum::<f64>()).fold(0.0, f64::max)
    }

    pub fn has_layers(&self) -> bool {
        self.sides.iter().flatten().any(|p| !p.layers.is_empty())
    }

    pub fn has_conditions(&self) -> bool {
        self.sides.iter().flatten().any(|p| p.condition.is_some())
    }

    pub fn edge(&self, side: usize) -> (f64, Option<&Part>) {
        let mut o = 0.0;
        let mut started = false;
        for p in &self.sides[side] {
            if p.condition.is_some() {
                continue;
            }
            if p.kind == PartKind::Median && !started {
                o += p.width;
                continue;
            }
            if p.kind.carriageway() {
                started = true;
                o += p.width;
                continue;
            }
            return (o, (p.kind == PartKind::Kerb).then_some(p));
        }
        (o, None)
    }
}

#[derive(Clone, Debug)]
pub enum Grade {
    Profile(Vec<Pvi>),
    Level(f64),
    AboveGround(f64),
}

impl Grade {
    fn within_its_limits(&self, (lo, hi): (f64, f64)) -> (f64, f64) {
        match self {
            Grade::Profile(p) => {
                let (from, to) = (p[0].s, p[p.len() - 1].s);
                (if from > lo + SAME_STATION_M { from } else { lo }, if to < hi - SAME_STATION_M { to } else { hi })
            }
            Grade::Level(_) | Grade::AboveGround(_) => (lo, hi),
        }
    }
}

pub fn profile_of(doc: &CadDocument, axis: Handle, axis_name: &str) -> Result<Option<Vec<Pvi>>, String> {
    as_profiel::design_line(doc, axis, axis_name).map(as_profiel::design_of).transpose()
}

pub fn index_key(corridor: &str, axis: Handle) -> String {
    format!("{corridor} #{}", super::api::handle_text(axis))
}

pub fn from_index_key(key: &str) -> (&str, Option<Handle>) {
    match key.rsplit_once(" #") {
        Some((name, hex)) => match super::api::parse_handle(hex) {
            Ok(h) => (name, Some(h)),
            Err(_) => (key, None),
        },
        None => (key, None),
    }
}

const SECTIONS: &str = "SECTIONS";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct RunSections {
    run: String,
    corridor: String,
    axis: String,
    whole: bool,
    first: String,
    rows: Vec<[f64; 3]>,
    #[serde(default)]
    drawn_with: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assembly: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    numbered_from: Option<f64>,
}

fn rounded(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn standing_sections() -> Result<Vec<RunSections>, String> {
    let all: Vec<(RunSections, Handle)> = crate::bridge::json_record_read(SECTIONS)
        .and_then(|s| serde_json::from_str::<Vec<RunSections>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| super::api::parse_handle(&r.first).ok().map(|h| (r, h)))
        .collect();
    let firsts: Vec<Handle> = all.iter().map(|(_, h)| *h).collect();
    let found = if firsts.is_empty() { Vec::new() } else { crate::bridge::entities(&firsts)? };
    Ok(all.into_iter().zip(found).filter(|(_, e)| e.is_some()).map(|((r, _), _)| r).collect())
}

fn keep_sections(new: RunSections) -> Result<(), String> {
    let mut all = standing_sections()?;
    all.retain(|r| r.run != new.run);
    all.push(new);
    crate::bridge::json_record_write(SECTIONS, &serde_json::to_string(&all).map_err(|e| e.to_string())?)
}

impl RunSections {
    fn span(&self) -> (f64, f64) {
        let at = |row: Option<&[f64; 3]>| row.map_or(0.0, |r| r[0]);
        (at(self.rows.first()), at(self.rows.last()))
    }

    fn shared_with(&self, lo: f64, hi: f64) -> f64 {
        hi.min(self.span().1) - lo.max(self.span().0)
    }

    fn mostly_within(&self, lo: f64, hi: f64) -> bool {
        self.shared_with(lo, hi) >= 0.5 * (self.span().1 - self.span().0)
    }
}

#[derive(Clone, Default)]
pub struct Redraw {
    run: Option<String>,
    leaves: Vec<String>,
}

struct Neighbours {
    replaced: Vec<RunSections>,
    touching: Vec<RunSections>,
}

fn neighbours(run: &str, axis: Handle, lo: f64, hi: f64, redraw: &Redraw) -> Result<Neighbours, String> {
    let drawn_anew = |r: &RunSections| redraw.run.as_ref() == Some(&r.run);
    let (replaced, touching) = standing_sections()?
        .into_iter()
        .filter(|r| r.run != run && super::api::parse_handle(&r.axis).ok() == Some(axis))
        .filter(|r| drawn_anew(r) || r.shared_with(lo, hi) > 0.001)
        .partition(|r| drawn_anew(r) || r.mostly_within(lo, hi) && !redraw.leaves.contains(&r.run));
    Ok(Neighbours { replaced, touching })
}

fn uncovered(span: (f64, f64), by: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut by = by.to_vec();
    by.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut from = span.0;
    let mut open = Vec::new();
    for (a, b) in by.into_iter().chain([(span.1, span.1)]) {
        if a.min(span.1) - from > 0.05 {
            open.push((from, a.min(span.1)));
        }
        from = from.max(b);
    }
    open
}

fn stretch(stations: &Stationing, (lo, hi): (f64, f64)) -> String {
    format!("{} – {}", stations.shown(lo), stations.shown(hi))
}

const GRADE_ARGS: &[&str] = &["NIVEAU", "BOVEN"];
const RANGE_ARGS: &[&str] = &["VAN", "TOT"];

pub fn drawn_with(args: &Args, assembly: &str) -> BTreeMap<String, String> {
    let mut kept = args.only(&[&["DOELEN", "KLEUR", "FREQUENTIE", "DWARSPROFIELEN"], GRADE_ARGS, RANGE_ARGS, &Assembly::ARGS].concat());
    kept.retain(|_, v| !v.trim().is_empty());
    kept.insert("PROFIELTYPE".into(), assembly.into());
    if let Some(views) = kept.get_mut("DWARSPROFIELEN").filter(|v| v.contains(',')) {
        *views = "ja".into();
    }
    kept
}

fn asked_stretch(stations: &Stationing, length: f64, from: Option<Typed>, to: Option<Typed>) -> Result<(f64, f64), String> {
    let along = |typed: Option<Typed>| typed.map(|typed| stations.distance(typed)).transpose();
    Ok(within(length, along(from)?, along(to)?))
}

fn within(length: f64, from: Option<f64>, to: Option<f64>) -> (f64, f64) {
    (from.map_or(0.0, |s| s.max(0.0)), to.map_or(length, |s| s.min(length)))
}

fn with_range_from_the_start(mut kept: BTreeMap<String, String>, stations: &Stationing, asked: (f64, f64)) -> BTreeMap<String, String> {
    for (key, s) in RANGE_ARGS.iter().zip([asked.0, asked.1]) {
        if let Some(said) = kept.get_mut(*key).filter(|said| stations.has_equations() || super::api::num(said).is_err()) {
            *said = rounded(stations.raw(s)).to_string();
        }
    }
    kept
}

pub struct AsDrawn {
    pub args: Args,
    kept: BTreeMap<String, String>,
    freed: BTreeMap<String, String>,
    incomplete: bool,
    pub redraw: Redraw,
    left: Vec<String>,
}

impl AsDrawn {
    fn as_given(given: &Args) -> AsDrawn {
        AsDrawn { args: given.clone(), kept: BTreeMap::new(), freed: BTreeMap::new(), incomplete: false, redraw: Redraw::default(), left: Vec::new() }
    }

    fn missing_arguments(&self) -> &'static str {
        if !self.incomplete {
            return "";
        }
        crate::lang::tr(
            " Andere argumenten van toen staan niet in deze tekening; geef ze opnieuw als je ze gebruikt had.",
            " Other arguments of that time are not in this drawing; give them again if you had used any.",
        )
    }

    pub fn drawn(&self, message: String) -> String {
        if self.kept.is_empty() {
            return message;
        }
        super::api::note("zoals_getekend", serde_json::json!(self.kept));
        let mut said = message + &trf!(" Getekend zoals hij er lag: {}. Een ander profieltype kies je met PROFIELTYPE=.", " Drawn as it was: {}. Choose another assembly with PROFIELTYPE=.", spelled(&self.kept));
        if RANGE_ARGS.iter().any(|k| self.kept.contains_key(*k)) {
            said.push_str(crate::lang::tr(" Een ander stuk van de as kies je met VAN= en TOT=.", " Choose another stretch of the alignment with VAN= and TOT=."));
        }
        said.push_str(self.missing_arguments());
        if !self.freed.is_empty() {
            said.push_str(&trf!(" De hoogte komt nu uit het ontwerpprofiel, niet meer uit {}.", " The level now comes from the design profile, no longer from {}.", spelled(&self.freed)));
        }
        if !self.left.is_empty() {
            said.push_str(&trf!(
                " Wat hier anders getekend is, is blijven liggen zoals het was. Zo teken je het opnieuw: {}.",
                " What was drawn differently here was left as it was. Draw it again with: {}.",
                self.left.join("; ")
            ));
        }
        said
    }

    pub fn failed(&self, error: String) -> String {
        if self.kept.is_empty() {
            return error;
        }
        let mut said = trf!(
            "{}. Overgenomen van de corridor die er ligt: {}. Geef je zo'n argument zelf op, dan gaat dat voor.",
            "{}. Taken over from the corridor that lies there: {}. An argument you give yourself goes first.",
            error.trim_end_matches('.'),
            spelled(&self.kept)
        );
        if self.kept.contains_key("DOELEN") {
            said.push_str(crate::lang::tr(" Met DOELEN= zonder waarde teken je hem zonder doellijnen.", " DOELEN= without a value draws it without target lines."));
        }
        said + self.missing_arguments()
    }
}

impl RunSections {
    fn range(&self, stations: &Stationing, length: f64) -> BTreeMap<String, String> {
        let by_place = stations.has_equations() || self.numbered_from.is_some();
        let typed = |v: &String| self.place(stations, v).filter(|_| by_place).map_or_else(|| v.clone(), |s| stations.typed(s.clamp(0.0, length)));
        let kept: BTreeMap<String, String> = self.drawn_with.iter().filter(|(k, _)| RANGE_ARGS.contains(&k.as_str())).map(|(k, v)| (k.clone(), typed(v))).collect();
        if self.whole || !kept.is_empty() {
            return kept;
        }
        let (from, to) = self.span();
        [("VAN", from), ("TOT", to)].map(|(k, s)| (k.to_string(), stations.typed(s))).into()
    }

    fn place(&self, stations: &Stationing, written: &str) -> Option<f64> {
        super::api::num(written).ok().map(|raw| raw - self.numbered_from.unwrap_or(stations.raw(0.0)))
    }

    fn command(&self, stations: &Stationing, length: f64) -> String {
        let range = self.range(stations, length).into_iter().map(|(k, v)| format!(" {k}={v}")).rev().collect::<String>();
        format!("CIV_CORRIDOR AS={}{range}", self.axis)
    }

    fn is_stretch(&self, stations: &Stationing, length: f64, asked: (f64, f64)) -> bool {
        let near = |(a, b): (f64, f64)| (a - asked.0).abs() < SAME_STATION_M && (b - asked.1).abs() < SAME_STATION_M;
        let given = |key: &str| self.drawn_with.get(key).and_then(|v| self.place(stations, v));
        let by_number = !stations.has_equations() && self.numbered_from.is_none();
        near(self.span()) || (!self.drawn_with.is_empty() && (by_number || self.shared_with(asked.0, asked.1) > 0.001) && near(within(length, given("VAN"), given("TOT"))))
    }
}

const SAME_STATION_M: f64 = 0.01;

fn overlapping(on_axis: &[RunSections], asked: Option<(f64, f64)>) -> Vec<&RunSections> {
    let overlaps = |r: &&RunSections| asked.is_none_or(|(lo, hi)| {
        let (a, b) = r.span();
        hi.min(b) - lo.max(a) >= 0.5 * (hi - lo).min(b - a)
    });
    on_axis.iter().filter(overlaps).collect()
}

pub fn as_drawn(opt: &super::CivielOptions, given: &Args) -> Result<AsDrawn, String> {
    if given.str("PROFIELTYPE").or(given.str("SJABLOON")).is_some() {
        return Ok(AsDrawn::as_given(given));
    }
    let axis = given.handle("AS")?;
    let doc = super::document(&["corridor", "ontwerpprofiel"], &axis.into_iter().collect::<Vec<_>>())?;
    let (al, axis, _) = as_profiel::axis(&doc, axis)?;
    let (from, to) = (given.station("VAN")?, given.station("TOT")?);
    let f = Ctx::new(opt)?.f;
    let (length, stations) = (al.length() / f, al.stationing(f));
    let asked = (from.is_some() || to.is_some()).then(|| asked_stretch(&stations, length, from, to)).transpose()?;
    let on_axis = runs_on(axis)?;
    let again = on_axis.iter().rfind(|r| asked.map_or(r.whole, |asked| r.is_stretch(&stations, length, asked)));
    let earlier = again.map_or_else(|| overlapping(&on_axis, asked), |r| vec![r]);
    let drawn_with = |r: &RunSections| -> Result<BTreeMap<String, String>, String> {
        let mut with = r.drawn_with.clone();
        if with.is_empty() {
            let first = super::api::parse_handle(&r.first)?;
            with.extend(crate::bridge::entities(&[first])?.into_iter().flatten().next().and_then(|e| super::data_value(&e, "sjabloon")).map(|name| ("PROFIELTYPE".to_string(), name)));
        }
        with.retain(|k, _| !RANGE_ARGS.contains(&k.as_str()));
        Ok(with)
    };
    let mut incomplete = earlier.iter().any(|r| r.drawn_with.is_empty());
    let mut kept = earlier.iter().map(|r| drawn_with(r)).collect::<Result<Vec<_>, _>>()?;
    let (lo, hi) = asked.unwrap_or((0.0, length));
    let mut different: Vec<&RunSections> = Vec::new();
    if let Some(again) = again {
        for r in on_axis.iter().filter(|r| r.run != again.run && r.mostly_within(lo, hi)) {
            if drawn_with(r)? != kept[0] {
                different.push(r);
            }
        }
    }
    if on_axis.is_empty() {
        if let Some(name) = assembly_of(&doc, axis, &al.name) {
            kept.push([("PROFIELTYPE".to_string(), name)].into());
            incomplete = true;
        }
    }
    let new_grade = GRADE_ARGS.iter().any(|k| given.str(k).is_some());
    let profile = as_profiel::design_line(&doc, axis, &al.name).is_some();
    let mut freed = BTreeMap::new();
    for with in &mut kept {
        with.retain(|k, v| {
            let grade = GRADE_ARGS.contains(&k.as_str());
            if grade && profile && !new_grade {
                freed.insert(k.clone(), v.clone());
            }
            given.str(k).is_none() && !(grade && (new_grade || profile))
        });
    }
    let Some(mut with) = kept.first().cloned() else { return Ok(AsDrawn::as_given(given)) };
    if kept.iter().any(|other| *other != with) || (asked.is_none() && kept.len() > 1) {
        let each: Vec<String> = earlier
            .iter()
            .zip(&kept)
            .map(|(r, with)| format!("{} {}: {}", stretch(&stations, r.span()), spelled(with), r.command(&stations, length)))
            .collect();
        return Err(trf!(
            "op dit stuk liggen corridors die apart getekend zijn; teken ze een voor een opnieuw, of geef PROFIELTYPE= voor één corridor over het hele stuk. {}",
            "the corridors on this stretch were drawn separately; draw them again one by one, or give PROFIELTYPE= for one corridor over the whole stretch. {}",
            each.join("; ")
        ));
    }
    if let (None, Some(r)) = (asked, earlier.first()) {
        with.extend(r.range(&stations, length));
    }
    let left = different.iter().map(|r| r.command(&stations, length)).collect();
    let redraw = Redraw { run: again.map(|r| r.run.clone()), leaves: different.iter().map(|r| r.run.clone()).collect() };
    Ok(AsDrawn { args: given.clone().or(&with), kept: with, freed, incomplete, redraw, left })
}

pub(super) struct Standing {
    pub name: String,
    pub axis: Option<Handle>,
    pub first: Handle,
    pub drawn: Vec<Handle>,
}

fn stretch_name(corridor: &str, stations: Option<&Stationing>, whole: bool, span: (f64, f64)) -> String {
    match stations {
        Some(stations) if !whole => format!("{corridor} {}", stretch(stations, span)),
        _ => corridor.to_string(),
    }
}

pub(super) fn standing_axes() -> Vec<Handle> {
    standing_sections().unwrap_or_default().iter().filter_map(|r| super::api::parse_handle(&r.axis).ok()).collect()
}

pub(super) fn standing_corridors(doc: &CadDocument) -> Result<Vec<Standing>, String> {
    let mut out: Vec<Standing> = Vec::new();
    for r in standing_sections()? {
        let Ok(first) = super::api::parse_handle(&r.first) else { continue };
        let axis = super::api::parse_handle(&r.axis).ok();
        let unit = crate::bridge::target().map_or(1.0, |target| target.unit_factor);
        let stations = axis.and_then(|h| doc.get_entity(h)).and_then(Alignment::from_entity).map(|al| al.stationing(unit));
        out.push(Standing { name: stretch_name(&r.corridor, stations.as_ref(), r.whole, r.span()), axis, first, drawn: super::rerun::drawn(&r.run) });
    }
    let with_sections: HashSet<Handle> = out.iter().flat_map(|c| c.drawn.iter().copied()).collect();
    for (kind, key, handles) in crate::bridge::index_read() {
        if kind != "corridor" || handles.iter().any(|h| with_sections.contains(h)) {
            continue;
        }
        let Some((first, line)) = handles.iter().find_map(|h| doc.get_entity(*h).filter(|e| super::data_value(e, "corridor").is_some()).map(|e| (*h, e))) else { continue };
        let named = || match as_profiel::axes_named(doc, &super::data_value(line, "as")?).as_slice() {
            [(h, _, _)] => Some(*h),
            _ => None,
        };
        let axis = super::data_value(line, "as_handle").and_then(|h| super::api::parse_handle(&h).ok()).or_else(named);
        out.push(Standing { name: from_index_key(&key).0.to_string(), axis, first, drawn: handles });
    }
    Ok(out)
}

fn list_name(name: &str, axis: Option<&str>, range: Option<(String, String)>) -> String {
    let mut file = name.replace(' ', "_").to_lowercase();
    if let Some(hex) = axis {
        file.push_str(&format!("_{}", hex.to_lowercase()));
    }
    if let Some((from, to)) = range {
        file.push_str(&format!("_{from}-{to}"));
    }
    file
}

pub fn sections_of(axis: Handle) -> Result<Option<(String, Vec<[f64; 3]>)>, String> {
    counted_once(standing_sections()?.into_iter().filter(|r| super::api::parse_handle(&r.axis).ok() == Some(axis) && r.rows.len() >= 2).collect())
}

fn counted_once(mut mine: Vec<RunSections>) -> Result<Option<(String, Vec<[f64; 3]>)>, String> {
    if let Some((from, to)) = mine.iter().find(|r| r.whole).map(RunSections::span) {
        mine.retain(|r| r.whole || r.span().0 < from - 1e-6 || r.span().1 > to + 1e-6);
    }
    let Some(name) = mine.first().map(|r| r.corridor.clone()) else { return Ok(None) };
    mine.sort_by(|a, b| a.rows[0][0].total_cmp(&b.rows[0][0]));
    let span = |r: &RunSections| (r.rows[0][0], r.rows[r.rows.len() - 1][0]);
    if let Some(pair) = mine.windows(2).find(|w| span(&w[1]).0 < span(&w[0]).1 - 1e-6) {
        let ((a0, a1), (b0, b1)) = (span(&pair[0]), span(&pair[1]));
        let m = |v: f64| num(v, 2);
        return Err(trf!(
            "De corridors over een deel van deze as overlappen: {} m tot {} m en {} m tot {} m. Het grondverzet tussen {} m en {} m zou dubbel tellen, en welke corridor daar geldt is niet te weten. Teken ze opnieuw zonder overlap (VAN=, TOT=), of één corridor over de hele as.",
            "The corridors over part of this axis overlap: {} m to {} m and {} m to {} m. The earthwork between {} m and {} m would count twice, and which corridor holds there cannot be known. Draw them again without overlap (VAN=, TOT=), or one corridor over the whole axis.",
            m(a0), m(a1), m(b0), m(b1), m(b0), m(a1.min(b1))
        ));
    }
    let mut rows: Vec<[f64; 3]> = Vec::new();
    for row in mine.iter().flat_map(|r| &r.rows) {
        if rows.last().is_none_or(|last| row[0] > last[0]) {
            rows.push(*row);
        }
    }
    Ok(Some((name, rows)))
}

pub fn without_sections(axis: Handle, axis_name: &str) -> Result<Option<String>, String> {
    let lines: Vec<Handle> = crate::bridge::index_read().into_iter().filter(|(k, key, _)| k == "corridor" && from_index_key(key).1.is_none_or(|a| a == axis)).flat_map(|(_, _, hs)| hs).collect();
    for part in lines.chunks(500) {
        if let Some(e) = crate::bridge::entities(part)?.into_iter().flatten().find(|e| as_profiel::made_for(e, axis, axis_name)) {
            return Ok(super::data_value(&e, "corridor"));
        }
    }
    Ok(None)
}

#[derive(Clone, Debug)]
pub struct FoundType {
    pub assembly: Assembly,
    pub from_the_drawing: bool,
}

impl FoundType {
    pub fn on_this_computer(assembly: Assembly) -> FoundType {
        FoundType { assembly, from_the_drawing: false }
    }
}

pub fn told_from_the_drawing<'a>(types: impl IntoIterator<Item = &'a FoundType>) -> String {
    let names: BTreeSet<&str> = types.into_iter().filter(|found| found.from_the_drawing).map(|found| found.assembly.name.as_str()).collect();
    if names.is_empty() {
        return String::new();
    }
    trf!(
        " Dit profieltype staat niet op deze computer en komt uit de tekening: {}.",
        " This assembly is not on this computer and comes from the drawing: {}.",
        names.into_iter().collect::<Vec<_>>().join(", ")
    ) + &super::profieltype::told_unreadable()
}

fn runs_on(axis: Handle) -> Result<Vec<RunSections>, String> {
    Ok(standing_sections()?.into_iter().filter(|run| super::api::parse_handle(&run.axis).ok() == Some(axis)).collect())
}

impl RunSections {
    fn type_name(&self) -> Option<&str> {
        self.drawn_with.get("PROFIELTYPE").map(String::as_str).or_else(|| self.assembly.as_ref()?["naam"].as_str())
    }

    fn is_drawn_as(&self, name: &str) -> bool {
        let same = |known: &str| known.trim().to_lowercase() == name.trim().to_lowercase();
        self.type_name().is_some_and(same) || self.assembly.as_ref().and_then(|written| written["naam"].as_str()).is_some_and(same)
    }

    fn shares(&self, stretch: Option<(f64, f64)>) -> f64 {
        let (lo, hi) = stretch.unwrap_or(self.span());
        self.shared_with(lo, hi)
    }
}

fn found_type(name: &str, written: Option<&serde_json::Value>) -> Result<FoundType, String> {
    if let Some(assembly) = super::profieltype::look_up(name)? {
        return Ok(FoundType::on_this_computer(assembly));
    }
    let written = written.ok_or_else(|| super::profieltype::unknown(name))?;
    Ok(FoundType { assembly: super::profieltype::parse(&written.to_string())?, from_the_drawing: true })
}

fn named_type(axis: Handle, name: &str, stretch: Option<(f64, f64)>) -> Result<FoundType, String> {
    let on_this_axis = |run: &RunSections| super::api::parse_handle(&run.axis).ok() == Some(axis);
    let nearness = |run: &RunSections| if on_this_axis(run) { run.shares(stretch) } else { f64::NEG_INFINITY };
    let drawn = standing_sections()?.into_iter().filter(|run| run.assembly.is_some() && run.is_drawn_as(name)).max_by(|a, b| nearness(a).total_cmp(&nearness(b)));
    found_type(name, drawn.as_ref().and_then(|run| run.assembly.as_ref()))
}

pub fn type_for(opt: &super::CivielOptions, given: &Args, name: &str, redraw: &Redraw) -> Result<FoundType, String> {
    if let Some(drawn) = &redraw.run {
        let run = standing_sections()?.into_iter().find(|run| run.run == *drawn);
        return found_type(name, run.as_ref().and_then(|run| run.assembly.as_ref()));
    }
    if let Some(assembly) = super::profieltype::look_up(name)? {
        return Ok(FoundType::on_this_computer(assembly));
    }
    let axis = given.handle("AS")?;
    let doc = super::document(&["corridor", "ontwerpprofiel"], &axis.into_iter().collect::<Vec<_>>())?;
    let (al, axis, _) = as_profiel::axis(&doc, axis)?;
    let (from, to) = (given.station("VAN")?, given.station("TOT")?);
    let f = Ctx::new(opt)?.f;
    let asked = (from.is_some() || to.is_some()).then(|| asked_stretch(&al.stationing(f), al.length() / f, from, to)).transpose()?;
    named_type(axis, name, asked)
}

pub fn section_of_the_road(doc: &CadDocument, axis: Handle, axis_name: &str, given: Option<&str>, station: Option<f64>) -> Result<(Assembly, FoundType), String> {
    let place = station.map(|station| (station, station));
    let unchanged = |found: FoundType| (found.assembly.clone(), found);
    if let Some(given) = given {
        return named_type(axis, given, place).map(unchanged);
    }
    let drawn = runs_on(axis)?.into_iter().filter(|run| run.type_name().is_some()).max_by(|a, b| a.shares(place).total_cmp(&b.shares(place)));
    if let Some((run, name)) = drawn.as_ref().and_then(|run| Some((run, run.type_name()?))) {
        let found = found_type(name, run.assembly.as_ref())?;
        return Ok((found.assembly.clone().with_args(&Args::of(&[]).or(&run.drawn_with))?, found));
    }
    match assembly_of(doc, axis, axis_name) {
        Some(name) => named_type(axis, &name, None).map(unchanged),
        None => super::profieltype::find("weg").map(FoundType::on_this_computer).map(unchanged),
    }
}

pub fn assembly_of(doc: &CadDocument, axis: Handle, axis_name: &str) -> Option<String> {
    doc.model_space_entities()
        .filter(|e| super::data_value(e, "corridor").is_some() && as_profiel::made_for(e, axis, axis_name))
        .filter_map(|e| super::data_value(e, "sjabloon"))
        .last()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pt {
    pub o: f64,
    pub z: f64,
    pub code: &'static str,
    pub nlcs: NlcsId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub material: String,
    pub nlcs: NlcsId,
    pub poly: Vec<(f64, f64)>,
    pub area: f64,
    pub kerb: bool,
    pub bound: bool,
    pub key: (usize, usize, usize),
}

pub const KERB: usize = usize::MAX;

#[derive(Clone, Debug)]
pub struct Section {
    pub s: f64,
    pub z_axis: f64,
    pub pts: Vec<Pt>,
    pub fill_side: [Option<bool>; 2],
    pub cut: f64,
    pub fill: f64,
    pub cut_datum: f64,
    pub fill_datum: f64,
    pub datum: Vec<(f64, f64)>,
    pub formation: Vec<(usize, usize, Link)>,
    pub bodies: Vec<Body>,
    pub surfaces: Vec<(NlcsId, f64)>,
}

#[derive(Clone, Debug, Default)]
pub struct Targets(HashMap<String, Vec<(f64, Option<f64>)>>);

impl Targets {
    pub fn add(&mut self, name: &str, offset: f64, z: Option<f64>) {
        self.0.entry(name.to_lowercase()).or_default().push((offset, z));
    }

    fn offset(&self, name: &str, dir: f64, from: f64) -> Option<f64> {
        self.0.get(&name.to_lowercase())?.iter().map(|(t, _)| t * dir).filter(|t| *t >= from - 1e-6).min_by(f64::total_cmp)
    }

    fn level(&self, name: &str, dir: f64, at: f64) -> Option<f64> {
        self.0.get(&name.to_lowercase())?.iter().filter(|(t, z)| t * dir > 0.0 && z.is_some()).min_by(|a, b| (a.0 * dir - at).abs().total_cmp(&(b.0 * dir - at).abs())).and_then(|x| x.1)
    }
}

fn lane_slopes(asm: &Assembly, curve: Option<f64>, crown: [f64; 2]) -> [f64; 2] {
    match curve {
        Some(t) if asm.superelevation > 0.0 => {
            let share = t.abs().min(1.0);
            let inside = if t > 0.0 { 0 } else { 1 };
            let mut out = crown;
            let ei = asm.superelevation.max(-crown[inside]);
            out[inside] = crown[inside] + (-ei - crown[inside]) * share;
            let o = 1 - inside;
            let eo = asm.superelevation.max(-crown[o]);
            out[o] = crown[o] + (eo - crown[o]) * share;
            out
        }
        _ => crown,
    }
}

const BEND_JOIN_M: f64 = 0.05;

struct Bend {
    start: f64,
    full_from: f64,
    full_to: f64,
    end: f64,
    turn: f64,
    peak: f64,
    entry: f64,
    exit: f64,
}

impl Bend {
    fn along(al: &Alignment, f: f64, runoff: f64) -> Vec<Self> {
        let mut bends: Vec<Self> = Vec::new();
        let mut add = |start: f64, end: f64, k0: f64, k1: f64, arc: bool| {
            if end <= start || (k0 == 0.0 && k1 == 0.0) {
                return;
            }
            let turn = (k0 + k1).signum();
            let peak = if arc { f64::INFINITY } else { k0.abs().max(k1.abs()) };
            let full_from = if k0.abs() >= k1.abs() { start } else { end };
            let full_to = if k1.abs() >= k0.abs() { end } else { start };
            if let Some(bend) = bends.last_mut().filter(|b| b.turn == turn && start - b.end <= BEND_JOIN_M) {
                bend.end = end;
                if peak > bend.peak {
                    bend.full_from = full_from;
                }
                if peak >= bend.peak {
                    bend.full_to = full_to;
                    bend.peak = peak;
                }
            } else {
                bends.push(Self { start, full_from, full_to, end, turn, peak, entry: runoff, exit: runoff });
            }
        };
        let mut start = 0.0;
        for seg in &al.segs {
            let end = start + seg.length() / f;
            match *seg {
                Seg::Line { .. } => {}
                Seg::Arc { sweep, .. } => add(start, end, sweep, sweep, true),
                Seg::Spiral { k0, k1, .. } if k0 * k1 < 0.0 => {
                    let zero = start + (end - start) * k0 / (k0 - k1);
                    add(start, zero, k0, 0.0, false);
                    add(zero, end, 0.0, k1, false);
                }
                Seg::Spiral { k0, k1, .. } => add(start, end, k0, k1, false),
            }
            start = end;
        }
        for bend in &mut bends {
            bend.entry = runoff.max(bend.full_from - bend.start);
            bend.exit = runoff.max(bend.end - bend.full_to);
        }
        bends
    }

    fn share(&self, s: f64) -> f64 {
        let fraction = if s < self.full_from {
            (self.full_from - s) / self.entry
        } else if s > self.full_to {
            (s - self.full_to) / self.exit
        } else {
            0.0
        };
        self.turn * (1.0 - fraction).max(0.0)
    }
}

#[derive(Default)]
struct Crossfall {
    bends: Vec<Bend>,
    breaks: Vec<f64>,
    warnings: String,
}

impl Crossfall {
    fn along(al: &Alignment, f: f64, runoff: f64, stations: &Stationing, limit: (f64, f64)) -> Self {
        let mut diagram = Self { bends: Bend::along(al, f, runoff), ..Self::default() };
        let Some(first) = diagram.bends.first() else { return diagram };
        diagram.breaks.push(first.full_from - first.entry);
        for i in 0..diagram.bends.len() {
            let (before, after) = diagram.bends.split_at_mut(i + 1);
            let bend = &mut before[i];
            diagram.breaks.extend([bend.full_from, bend.full_to]);
            let Some(next) = after.first_mut() else {
                diagram.breaks.push(bend.full_to + bend.exit);
                break;
            };
            let gap = next.full_from - bend.full_to;
            let requested = bend.exit + next.entry;
            if gap + 1e-7 >= requested {
                diagram.breaks.extend([bend.full_to + bend.exit, next.full_from - next.entry]);
                continue;
            }
            let join = if bend.turn == next.turn {
                bend.full_to + gap * (bend.exit / requested)
            } else {
                let s = (bend.full_to + gap / 2.0).clamp(bend.end, next.start);
                bend.exit = s - bend.full_to;
                next.entry = next.full_from - s;
                s
            };
            diagram.breaks.push(join);
            if bend.full_to <= limit.1 && next.full_from >= limit.0 {
                diagram.warnings.push_str(&trf!(
                    " Verkanting bij {}: er is {} m voor de overgang, gevraagd is {} m.",
                    " Superelevation at {}: {} m available for the transition, {} m requested.",
                    stations.shown(join), num(gap, 2), num(requested, 2)
                ));
                if gap == 0.0 {
                    diagram.warnings.push_str(crate::lang::tr(
                        " De tegengestelde bogen raken elkaar. Een doorlopende overgang past niet. Op het raakpunt geldt de verkanting van de eerste boog en direct erna die van de tweede.",
                        " The opposite arcs touch. No continuous transition fits. The first arc’s tilt applies at the join and the second arc’s tilt immediately after it.",
                    ));
                } else if bend.turn != next.turn && bend.exit.min(next.entry) <= BEND_JOIN_M {
                    diagram.warnings.push_str(crate::lang::tr(
                        " De tegengestelde bochten raken elkaar of liggen bijna tegen elkaar. Aan één kant of beide kanten is er hooguit 5 cm voor de overgang. De verkanting verandert daar abrupt.",
                        " The opposite bends touch or nearly touch. One or both sides have at most 5 cm for the transition. The crossfall changes abruptly there.",
                    ));
                }
            }
        }
        diagram
    }

    fn at(&self, al: &Alignment, s: f64, f: f64) -> Option<f64> {
        let i = self.bends.partition_point(|b| b.full_to < s);
        let incoming = self.bends.get(i).map_or(0.0, |b| b.share(s));
        let outgoing = i.checked_sub(1).map_or(0.0, |j| self.bends[j].share(s));
        let share = if incoming.abs() > outgoing.abs() { incoming } else { outgoing };
        if share == 0.0 {
            return None;
        }
        let (index, along) = al.seg_at(s * f);
        if let seg @ Seg::Spiral { k0, k1, .. } = &al.segs[index] {
            let by_curvature = seg.curvature(along) / k0.abs().max(k1.abs());
            if (share - by_curvature).abs() <= 1e-14 {
                return Some(by_curvature);
            }
        }
        Some(share)
    }

    fn add_sections(&self, stations: &mut Vec<f64>, (lo, hi): (f64, f64)) {
        let original = stations.len();
        for &s in &self.breaks {
            if s > lo && s < hi {
                let i = stations[..original].partition_point(|x| *x < s - 1e-7);
                if i == original || stations[i] > s + 1e-7 {
                    stations.push(s);
                }
            }
        }
        if stations.len() > original {
            stations.sort_by(f64::total_cmp);
            stations.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
        }
    }
}

fn interp(pts: &[(f64, f64)], o: f64) -> Option<f64> {
    if pts.is_empty() || o < pts[0].0 - 1e-9 || o > pts[pts.len() - 1].0 + 1e-9 {
        return None;
    }
    for w in pts.windows(2) {
        if o <= w[1].0 + 1e-12 {
            let t = if (w[1].0 - w[0].0).abs() < 1e-12 { 0.0 } else { (o - w[0].0) / (w[1].0 - w[0].0) };
            return Some(w[0].1 + (w[1].1 - w[0].1) * t);
        }
    }
    pts.last().map(|p| p.1)
}

fn polygon_area(p: &[(f64, f64)]) -> f64 {
    let n = p.len();
    (0..n).map(|i| p[i].0 * p[(i + 1) % n].1 - p[(i + 1) % n].0 * p[i].1).sum::<f64>().abs() / 2.0
}

fn holds(c: &Condition, ground: Option<f64>, z: f64) -> bool {
    let Some(g) = ground else { return false };
    let d = if c.cut { g - z } else { z - g };
    d >= c.min - 1e-9 && d <= c.max + 1e-9
}

fn meet(o: f64, z: f64, dir: f64, grade: f64, reach: f64, ground: &mut dyn FnMut(f64) -> Option<f64>) -> (f64, bool) {
    let Some(g0) = ground(dir * o) else { return (0.0, false) };
    let step = 0.25;
    let mut prev = (0.0, z - g0);
    if prev.1 == 0.0 {
        return (0.0, true);
    }
    let mut t = step;
    while t <= reach + 1e-9 {
        let Some(gt) = ground(dir * (o + t)) else { break };
        let d = z + grade * t - gt;
        if d == 0.0 || d.signum() != prev.1.signum() {
            return (prev.0 + (t - prev.0) * prev.1 / (prev.1 - d), true);
        }
        prev = (t, d);
        t += step;
    }
    (prev.0, false)
}

#[derive(Default)]
struct SideOut {
    pts: Vec<Pt>,
    fill: Option<bool>,
    datum: Vec<(f64, f64)>,
    formation: Vec<(usize, Link)>,
    bodies: Vec<Body>,
    surfaces: Vec<(NlcsId, f64)>,
}

fn side(asm: &Assembly, si: usize, z0: f64, lane_slope: f64, ground: &mut dyn FnMut(f64) -> Option<f64>, targets: &Targets) -> SideOut {
    let dir = if si == 0 { -1.0 } else { 1.0 };
    let parts = &asm.sides[si];
    let mut out = SideOut::default();
    let (mut o, mut z) = (0.0f64, z0);
    let mut done = false;
    let (bottom_id, edge_id) = (nlcs_id("GW", "WATERGANG_SLOOT_BODEM"), nlcs_id("GW", "WATERGANG_SLOOT_INSTEEK"));
    for (pi, p) in parts.iter().enumerate() {
        if let Some(c) = &p.condition {
            if !holds(c, ground(dir * o), z) {
                continue;
            }
        }
        let (o0, zs) = (o, z);
        let depth = p.depth();
        match p.kind {
            PartKind::Kerb => {
                let batter = p.batter.clamp(0.0, p.width);
                let top = z + p.upstand;
                o += batter;
                z = top;
                out.pts.push(Pt { o, z, code: "BV", nlcs: p.surface });
                let w = (p.width - batter).max(0.0);
                o += w;
                z += p.slope * w;
                out.pts.push(Pt { o, z, code: "BA", nlcs: p.surface });
                let (b0, b1) = (top - p.height, z - p.height);
                let poly = vec![(o0, b0), (o0, zs.max(b0)), (o0 + batter, top), (o, z), (o, b1)];
                out.bodies.push(Body { material: p.name.clone(), nlcs: p.surface, area: polygon_area(&poly), poly, kerb: true, bound: true, key: (si, pi, KERB) });
                let mut d = 0.0;
                for (li, l) in p.layers.iter().enumerate() {
                    let poly = vec![(o0, b0 - d), (o, b1 - d), (o, b1 - d - l.thickness), (o0, b0 - d - l.thickness)];
                    out.bodies.push(Body { material: l.material.clone(), nlcs: l.nlcs, area: (o - o0) * l.thickness, poly, kerb: false, bound: l.bound, key: (si, pi, li) });
                    d += l.thickness;
                }
                out.datum.push((o0, b0 - depth));
                out.datum.push((o, b1 - depth));
            }
            PartKind::Ditch => {
                let d = p.ditch.unwrap_or_default();
                let dep = match d.level {
                    Some(l) => (z - l).max(0.05),
                    None => d.depth.max(0.05),
                };
                out.datum.push((o0, zs));
                o += dep * d.inner;
                z -= dep;
                out.pts.push(Pt { o, z, code: "SL", nlcs: bottom_id });
                out.datum.push((o, z));
                o += d.bottom;
                out.pts.push(Pt { o, z, code: "SL", nlcs: bottom_id });
                out.datum.push((o, z));
                let g0 = ground(dir * o0);
                let later = parts[pi + 1..].iter().any(|q| q.condition.as_ref().is_none_or(|c| holds(c, g0, zs)));
                let back = 1.0 / d.outer.max(0.1);
                if !later && ground(dir * o).is_some_and(|g| g > z) {
                    let (t, _) = meet(o, z, dir, back, asm.reach, ground);
                    o += t;
                    z += back * t;
                    out.pts.push(Pt { o, z, code: "TL", nlcs: 0 });
                    out.datum.push((o, z));
                    out.fill = Some(false);
                    done = true;
                } else {
                    o += (zs - z) * d.outer;
                    z = zs;
                    out.pts.push(Pt { o, z, code: "SI", nlcs: edge_id });
                    out.datum.push((o, z));
                }
            }
            _ => {
                let mut w = p.width;
                match &p.width_target {
                    Some(Target::Offset(v)) => w = (v.abs() - o).max(0.0),
                    Some(Target::Line(n)) => {
                        if let Some(t) = targets.offset(n, dir, o) {
                            w = (t - o).max(0.0);
                        }
                    }
                    _ => {}
                }
                let mut slope = if p.kind == PartKind::Lane { lane_slope } else { p.slope };
                if w > 1e-6 {
                    let zt = match &p.level_target {
                        Some(Target::Level(v)) => Some(*v),
                        Some(Target::Ground) => ground(dir * (o + w)),
                        Some(Target::Line(n)) => targets.level(n, dir, o + w),
                        _ => None,
                    };
                    if let Some(zt) = zt {
                        slope = ((zt - z) / w).clamp(p.slope_min, p.slope_max);
                    }
                }
                o += w;
                z += slope * w;
                out.pts.push(Pt { o, z, code: p.kind.code(), nlcs: p.surface });
                let mut d = 0.0;
                for (li, l) in p.layers.iter().enumerate() {
                    let poly = vec![(o0, zs - d), (o, z - d), (o, z - d - l.thickness), (o0, zs - d - l.thickness)];
                    out.bodies.push(Body { material: l.material.clone(), nlcs: l.nlcs, area: w * l.thickness, poly, kerb: false, bound: l.bound, key: (si, pi, li) });
                    d += l.thickness;
                }
                let bound: f64 = p.layers.iter().take_while(|l| l.bound).map(|l| l.thickness).sum();
                if bound > 0.0 {
                    out.formation.push((pi, [(o0, zs - bound), (o, z - bound)]));
                }
                out.surfaces.push((p.surface, w));
                out.datum.push((o0, zs - depth));
                out.datum.push((o, z - depth));
            }
        }
        if done {
            return out;
        }
    }
    out.datum.push((o, z));
    let Some(g0) = ground(dir * o) else {
        out.pts.push(Pt { o, z, code: "TL", nlcs: 0 });
        return out;
    };
    let fill = z >= g0;
    let grade = if fill { -1.0 / asm.fill.max(0.1) } else { 1.0 / asm.cut.max(0.1) };
    let (t, _) = meet(o, z, dir, grade, asm.reach, ground);
    o += t;
    z += grade * t;
    out.pts.push(Pt { o, z, code: "TL", nlcs: 0 });
    out.datum.push((o, z));
    out.fill = Some(fill);
    out
}

fn areas(design: &[(f64, f64)], ground: &mut dyn FnMut(f64) -> Option<f64>) -> (f64, f64) {
    let (a, b) = (design[0].0, design[design.len() - 1].0);
    let step = 0.1;
    let (mut cut, mut fill) = (0.0, 0.0);
    let mut o = a + step / 2.0;
    while o < b {
        if let (Some(d), Some(g)) = (interp(design, o), ground(o)) {
            let dz = d - g;
            if dz > 0.0 {
                fill += dz * step;
            } else {
                cut -= dz * step;
            }
        }
        o += step;
    }
    (cut, fill)
}

pub fn section(asm: &Assembly, s: f64, z0: f64, curve: Option<f64>, ground: &mut dyn FnMut(f64) -> Option<f64>) -> Section {
    section_with(asm, s, z0, curve, ground, &Targets::default())
}

pub fn section_with(asm: &Assembly, s: f64, z0: f64, curve: Option<f64>, ground: &mut dyn FnMut(f64) -> Option<f64>, targets: &Targets) -> Section {
    let crown = |si: usize| asm.sides[si].iter().find(|p| p.kind == PartKind::Lane).map(|p| p.slope).unwrap_or(-0.025);
    let slopes = lane_slopes(asm, curve, [crown(0), crown(1)]);
    let l = side(asm, 0, z0, slopes[0], ground, targets);
    let r = side(asm, 1, z0, slopes[1], ground, targets);
    let mut pts: Vec<Pt> = l.pts.iter().rev().map(|p| Pt { o: -p.o, ..p.clone() }).collect();
    pts.push(Pt { o: 0.0, z: z0, code: "AS", nlcs: nlcs_id("AM", "AS") });
    pts.extend(r.pts.iter().cloned());
    let mut datum: Vec<(f64, f64)> = l.datum.iter().rev().map(|(o, z)| (-o, *z)).collect();
    datum.extend(r.datum.iter().cloned());
    let line: Vec<(f64, f64)> = pts.iter().map(|p| (p.o, p.z)).collect();
    let (cut, fill) = areas(&line, ground);
    let (cut_datum, fill_datum) = if asm.has_layers() { areas(&datum, ground) } else { (cut, fill) };
    let mirror = |b: &Body| Body { poly: b.poly.iter().map(|(o, z)| (-o, *z)).collect(), ..b.clone() };
    let mut bodies: Vec<Body> = l.bodies.iter().map(mirror).collect();
    bodies.extend(r.bodies.iter().cloned());
    let mut formation: Vec<(usize, usize, Link)> = l.formation.iter().map(|(pi, [a, b])| (0, *pi, [(-a.0, a.1), (-b.0, b.1)])).collect();
    formation.extend(r.formation.iter().map(|(pi, ab)| (1, *pi, *ab)));
    let mut surfaces = l.surfaces;
    surfaces.extend(r.surfaces);
    Section { s, z_axis: z0, pts, fill_side: [l.fill, r.fill], cut, fill, cut_datum, fill_datum, datum, formation, bodies, surfaces }
}

pub fn volumes(sections: &[Section]) -> Vec<(f64, f64, f64)> {
    volumes_of(sections, |s| (s.cut, s.fill))
}

fn volumes_of(sections: &[Section], area: impl Fn(&Section) -> (f64, f64)) -> Vec<(f64, f64, f64)> {
    let mut out = vec![(0.0, 0.0, 0.0)];
    let mut balance = 0.0;
    for w in sections.windows(2) {
        let ds = w[1].s - w[0].s;
        let (a0, a1) = (area(&w[0]), area(&w[1]));
        let c = (a0.0 + a1.0) / 2.0 * ds;
        let f = (a0.1 + a1.1) / 2.0 * ds;
        balance += f - c;
        out.push((c, f, balance));
    }
    out
}

#[derive(Debug, Default)]
pub struct Quantities {
    pub layers: BTreeMap<String, (NlcsId, f64)>,
    pub surfaces: BTreeMap<NlcsId, f64>,
    pub kerbs: BTreeMap<String, (NlcsId, f64, f64)>,
}

pub fn quantities(sections: &[Section]) -> Quantities {
    let mut q = Quantities::default();
    type PerMaterial = BTreeMap<String, (NlcsId, f64, f64)>;
    let sum = |s: &Section, kerb: bool| -> PerMaterial {
        let mut m: PerMaterial = BTreeMap::new();
        for b in s.bodies.iter().filter(|b| b.kerb == kerb) {
            let e = m.entry(b.material.clone()).or_insert((b.nlcs, 0.0, 0.0));
            e.1 += b.area;
            e.2 += 1.0;
        }
        m
    };
    let widths = |s: &Section| -> BTreeMap<NlcsId, f64> {
        let mut m = BTreeMap::new();
        for (id, w) in &s.surfaces {
            *m.entry(*id).or_insert(0.0) += w;
        }
        m
    };
    for w in sections.windows(2) {
        let ds = w[1].s - w[0].s;
        for kerb in [false, true] {
            let (a, b) = (sum(&w[0], kerb), sum(&w[1], kerb));
            let keys: HashSet<&String> = a.keys().chain(b.keys()).collect();
            for k in keys {
                let (ia, aa, ca) = a.get(k).copied().unwrap_or((0, 0.0, 0.0));
                let (ib, ab, cb) = b.get(k).copied().unwrap_or((0, 0.0, 0.0));
                let id = if ia != 0 { ia } else { ib };
                let vol = (aa + ab) / 2.0 * ds;
                if kerb {
                    let e = q.kerbs.entry(k.clone()).or_insert((id, 0.0, 0.0));
                    e.1 += (ca + cb) / 2.0 * ds;
                    e.2 += vol;
                } else {
                    q.layers.entry(k.clone()).or_insert((id, 0.0)).1 += vol;
                }
            }
        }
        let (a, b) = (widths(&w[0]), widths(&w[1]));
        let keys: HashSet<&NlcsId> = a.keys().chain(b.keys()).collect();
        for k in keys {
            *q.surfaces.entry(*k).or_insert(0.0) += (a.get(k).unwrap_or(&0.0) + b.get(k).unwrap_or(&0.0)) / 2.0 * ds;
        }
    }
    q
}

pub fn stitch(a: &[(f64, P3)], b: &[(f64, P3)], mesh: &mut MeshBuilder) {
    let a: Vec<(f64, P3, NlcsId)> = a.iter().map(|p| (p.0, p.1, 0)).collect();
    let b: Vec<(f64, P3, NlcsId)> = b.iter().map(|p| (p.0, p.1, 0)).collect();
    stitch_by(&a, &b, &mut |t, _| mesh.tri(t[0], t[1], t[2]));
}

pub fn stitch_by(a: &[(f64, P3, NlcsId)], b: &[(f64, P3, NlcsId)], emit: &mut dyn FnMut([P3; 3], NlcsId)) {
    if a.is_empty() || b.is_empty() {
        return;
    }
    let part = |p: &(f64, P3, NlcsId), q: &(f64, P3, NlcsId)| if q.0 > 0.0 { q.2 } else { p.2 };
    let (mut i, mut j) = (0, 0);
    while i + 1 < a.len() || j + 1 < b.len() {
        let advance_a = if i + 1 >= a.len() {
            false
        } else if j + 1 >= b.len() {
            true
        } else {
            a[i + 1].0 <= b[j + 1].0
        };
        if advance_a {
            emit([a[i].1, a[i + 1].1, b[j].1], part(&a[i], &a[i + 1]));
            i += 1;
        } else {
            emit([a[i].1, b[j + 1].1, b[j].1], part(&b[j], &b[j + 1]));
            j += 1;
        }
    }
}

pub fn surface_colour(id: NlcsId) -> (u8, u8, u8) {
    let name = nlcs::object(id).map(|o| o.name.as_str()).unwrap_or("");
    let has = |k: &str| name.contains(k);
    if has("ASFALT_ROOD") {
        (150, 72, 62)
    } else if has("ASFALT") {
        (72, 72, 76)
    } else if has("TEGEL") {
        (192, 188, 178)
    } else if has("BETONSTRAATSTEEN") || has("STRAATBAKSTEEN") || has("GOOT") {
        (146, 136, 122)
    } else if has("KANTOPSLUITING") || has("BETON") {
        (208, 208, 200)
    } else if has("WATERGANG") {
        (64, 112, 120)
    } else if has("GRIND") || has("HALFVERHARDING") {
        (172, 160, 138)
    } else {
        (98, 148, 72)
    }
}

fn point_keys(sct: &Section) -> Vec<(u8, &'static str, u16)> {
    let axis = sct.pts.iter().position(|p| p.code == "AS").unwrap_or(0);
    let mut keys = vec![(2u8, "AS", 0u16); sct.pts.len()];
    let mut count: HashMap<(u8, &'static str), u16> = HashMap::new();
    let (left, right) = keys.split_at_mut(axis);
    for (k, p) in left.iter_mut().zip(&sct.pts[..axis]).rev() {
        let c = count.entry((0, p.code)).or_insert(0);
        *k = (0, p.code, *c);
        *c += 1;
    }
    for (k, p) in right.iter_mut().zip(&sct.pts[axis..]).skip(1) {
        let c = count.entry((1, p.code)).or_insert(0);
        *k = (1, p.code, *c);
        *c += 1;
    }
    keys
}

fn target_line(doc: &CadDocument, h: Handle, f: f64) -> Result<TargetLine, String> {
    let e = doc.get_entity(h).ok_or_else(|| trf!("doel: geen element met handle {}", "target: no entity with handle {}", super::api::handle_text(h)))?;
    match e {
        EntityType::Polyline3D(p) => Ok(p.vertices.iter().map(|v| ([v.position.x, v.position.y], Some(v.position.z / f))).collect()),
        EntityType::Line(l) => Ok(vec![([l.start.x, l.start.y], Some(l.start.z / f)), ([l.end.x, l.end.y], Some(l.end.z / f))]),
        _ => {
            let al = Alignment::from_entity(e).ok_or_else(|| trf!("doel {}: geen lijn of polylijn", "target {}: not a line or polyline", super::api::handle_text(h)))?;
            let z = match e {
                EntityType::LwPolyline(l) if l.elevation != 0.0 => Some(l.elevation / f),
                _ => None,
            };
            let len = al.length();
            let n = ((len / f).ceil() as usize).clamp(1, 20_000);
            Ok((0..=n).map(|i| (al.at(len * i as f64 / n as f64).0, z)).collect())
        }
    }
}

fn crossings(p: XY, n: XY, f: f64, line: &[(XY, Option<f64>)]) -> Vec<(f64, Option<f64>)> {
    let mut out = Vec::new();
    for w in line.windows(2) {
        let (a, b) = (w[0].0, w[1].0);
        let d = [b[0] - a[0], b[1] - a[1]];
        let den = n[0] * f * d[1] - n[1] * f * d[0];
        if den.abs() < 1e-12 {
            continue;
        }
        let q = [a[0] - p[0], a[1] - p[1]];
        let t = (q[0] * d[1] - q[1] * d[0]) / den;
        let u = (q[0] * n[1] * f - q[1] * n[0] * f) / den;
        if (-1e-9..=1.0 + 1e-9).contains(&u) {
            let z = match (w[0].1, w[1].1) {
                (Some(z0), Some(z1)) => Some(z0 + (z1 - z0) * u),
                (z0, z1) => z0.or(z1),
            };
            out.push((t, z));
        }
    }
    out
}

pub struct Bodies {
    pub solids: BTreeMap<(String, NlcsId, bool, bool), MeshBuilder>,
    pub ditches: MeshBuilder,
}

pub fn bodies(sections: &[Section], p3: &dyn Fn(&Section, f64, f64) -> P3) -> Bodies {
    let mut out = Bodies { solids: BTreeMap::new(), ditches: MeshBuilder::default() };
    let find = |s: &Section, key: (usize, usize, usize)| s.bodies.iter().find(|b| b.key == key).cloned();
    let cap = |m: &mut MeshBuilder, s: &Section, poly: &[(f64, f64)]| {
        let p: Vec<P3> = poly.iter().map(|q| p3(s, q.0, q.1)).collect();
        for i in 1..p.len().saturating_sub(1) {
            m.tri(p[0], p[i], p[i + 1]);
        }
    };
    for (i, sct) in sections.iter().enumerate() {
        let next = sections.get(i + 1);
        for b in &sct.bodies {
            let m = out.solids.entry((b.material.clone(), b.nlcs, b.kerb, b.bound)).or_default();
            m.new_group();
            let starts = i == 0 || find(&sections[i - 1], b.key).is_none_or(|q| q.poly.len() != b.poly.len());
            if starts {
                cap(m, sct, &b.poly);
            }
            match next.and_then(|n| find(n, b.key).map(|q| (n, q))) {
                Some((n, q)) if q.poly.len() == b.poly.len() => {
                    let k = b.poly.len();
                    for j in 0..k {
                        let (a0, a1) = (b.poly[j], b.poly[(j + 1) % k]);
                        let (c0, c1) = (q.poly[j], q.poly[(j + 1) % k]);
                        m.quad(p3(sct, a0.0, a0.1), p3(sct, a1.0, a1.1), p3(n, c1.0, c1.1), p3(n, c0.0, c0.1));
                    }
                }
                _ => {
                    let rev: Vec<(f64, f64)> = b.poly.iter().rev().copied().collect();
                    cap(m, sct, &rev);
                }
            }
        }
        let ditch = |s: &Section, side: usize| -> Option<Vec<(f64, f64)>> {
            let idx: Vec<usize> = s.pts.iter().enumerate().filter(|(_, p)| p.code == "SL" && (p.o > 0.0) == (side == 1)).map(|(j, _)| j).collect();
            let (lo, hi) = (*idx.first()?, *idx.last()?);
            let (a, b) = (lo.checked_sub(1)?, (hi + 1).min(s.pts.len() - 1));
            Some(s.pts[a..=b].iter().map(|p| (p.o, p.z)).collect())
        };
        if let Some(n) = next {
            for side in 0..2 {
                if let (Some(a), Some(b)) = (ditch(sct, side), ditch(n, side)) {
                    let la: Vec<(f64, P3)> = a.iter().map(|q| (q.0, p3(sct, q.0, q.1))).collect();
                    let lb: Vec<(f64, P3)> = b.iter().map(|q| (q.0, p3(n, q.0, q.1))).collect();
                    stitch(&la, &lb, &mut out.ditches);
                }
            }
        }
    }
    out
}

pub struct Request {
    pub axis: Option<Handle>,
    pub assembly: Assembly,
    pub found: FoundType,
    pub grade: Option<Grade>,
    pub every: f64,
    pub views: Option<XY>,
    pub from: Option<Typed>,
    pub to: Option<Typed>,
    pub targets: Vec<(String, Handle)>,
    pub natural: bool,
    pub drawn_with: BTreeMap<String, String>,
    pub redraw: Redraw,
}

pub fn corridor(opt: &super::CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let mut opt = opt.clone();
    opt.nlcs.status = Status::N;
    let ctx = Ctx::new(&opt)?;
    let extra: Vec<Handle> = req.axis.into_iter().chain(req.targets.iter().map(|t| t.1)).collect();
    let doc = super::document(&["tin", "ontwerpprofiel", "corridor"], &extra)?;
    let (al, axis_h, _) = as_profiel::axis(&doc, req.axis)?;
    let (f, k) = (ctx.f, ctx.k);
    let len_m = al.length() / f;
    let asm = req.assembly;
    let lines: Vec<(String, TargetLine)> = req.targets.iter().map(|(n, h)| Ok((n.clone(), target_line(&doc, *h, f)?))).collect::<Result<_, String>>()?;
    let profiled = as_profiel::design_line(&doc, axis_h, &al.name).filter(|_| req.grade.is_none()).map(as_profiel::heights_of_design);
    let grade = match req.grade {
        Some(g) => g,
        None => Grade::Profile(profile_of(&doc, axis_h, &al.name)?.ok_or_else(|| {
            trf!(
                "{} heeft geen ontwerpprofiel: maak er een (CIV_DESIGN_PROFILE) of geef NIVEAU=… of BOVEN=…",
                "{} has no design profile: make one (CIV_DESIGN_PROFILE) or give NIVEAU=… or BOVEN=…",
                if al.name.is_empty() { crate::lang::tr("de as", "the alignment") } else { &al.name }
            )
        })?),
    };
    let name = if al.name.is_empty() { "as".to_string() } else { al.name.clone() };
    let axis_hex = super::api::handle_text(axis_h);
    let corridor = format!("Corridor {name}");
    let was = super::LaidOn::of(doc.model_space_entities().filter(|e| super::data_value(e, "corridor").as_deref() == Some(corridor.as_str()) && super::data_value(e, "as_handle").is_none_or(|h| h == axis_hex)));
    let terrains = super::levering::Terrains::of(&doc);
    let mut ground = Maaiveld::find_again(&ctx, &terrains, &was.or(super::graaf::laid_along(axis_h)?))?;
    let mut stations: Vec<f64> = al.stations(req.every.max(0.5) * f, true).into_iter().map(|s| s / f).collect();
    let stationing = al.stationing(f);
    let asked = asked_stretch(&stationing, len_m, req.from, req.to)?;
    let (lo, hi) = grade.within_its_limits(asked);
    let cut_short = (lo, hi) != asked;
    let profile_runs = match &grade {
        Grade::Profile(p) if cut_short => trf!("Het ontwerpprofiel van {} loopt van {} tot {}", "The design profile of {} runs from {} to {}", name, stationing.shown(p[0].s), stationing.shown(p[p.len() - 1].s)),
        _ => String::new(),
    };
    if cut_short && hi - lo < 0.5 && asked.1 - asked.0 >= 0.5 {
        return Err(trf!("{profile_runs}: op {} is er geen ontwerphoogte", "{profile_runs}: there is no design height on {}", stretch(&stationing, asked)));
    }
    if hi - lo < 0.5 {
        return Err(trf!("VAN/TOT: geen bereik op de as ({} tot {})", "VAN/TOT: no range on the alignment ({} to {})", stationing.shown(0.0), stationing.shown(len_m)));
    }
    if req.from.is_some() || req.to.is_some() || cut_short {
        stations.retain(|s| *s > lo + 0.05 && *s < hi - 0.05);
        stations.insert(0, lo);
        stations.push(hi);
    }
    let crossfall = if asm.superelevation > 0.0 && asm.sides.iter().flatten().any(|p| p.kind == PartKind::Lane) {
        Crossfall::along(&al, f, asm.runoff, &stationing, (lo, hi))
    } else {
        Crossfall::default()
    };
    let grade_stations = stations.clone();
    crossfall.add_sections(&mut stations, (lo, hi));
    if stations.len() > 3000 {
        return Err(trf!("{} dwarsprofielen is te veel: kies een grotere afstand", "{} cross sections is too many: choose a larger distance", stations.len()));
    }
    ground.load(stations.iter().flat_map(|s| {
        let (p, dir) = al.at(s * f);
        [-asm.half_width(), 0.0, asm.half_width()].map(|o| [p[0] + dir.sin() * o * f, p[1] - dir.cos() * o * f])
    }));
    let axis_ground: Vec<Option<f64>> = grade_stations.iter().map(|s| ground.height(al.at(s * f).0, f)).collect();
    let design_at = |s: f64| -> Option<f64> {
        match &grade {
            Grade::Profile(p) => Some(as_profiel::design_z(p, s)),
            Grade::Level(z) => Some(*z),
            Grade::AboveGround(dz) => {
                let above = |at: f64| {
                    let near: Vec<f64> = grade_stations.iter().zip(&axis_ground).filter(|(t, _)| (*t - at).abs() <= 50.0).filter_map(|(_, g)| *g).collect();
                    (!near.is_empty()).then(|| near.iter().sum::<f64>() / near.len() as f64 + dz)
                };
                match grade_stations.binary_search_by(|t| t.total_cmp(&s)) {
                    Err(i) if i > 0 && i < grade_stations.len() => {
                        let (a, b) = (grade_stations[i - 1], grade_stations[i]);
                        let z = above(a)?;
                        Some(z + (above(b)? - z) * ((s - a) / (b - a)))
                    }
                    _ => above(s),
                }
            }
        }
    };
    progress(trf!("Corridor: {} dwarsprofielen ({}) …", "Corridor: {} cross sections ({}) …", stations.len(), ground.label()));
    let reach = asm.half_width() + asm.reach + 10.0;
    let mut sections = Vec::with_capacity(stations.len());
    let mut skipped = 0;
    for (i, s) in stations.iter().enumerate() {
        if i % 25 == 0 {
            progress(trf!("Corridor: dwarsprofiel {}/{}…", "Corridor: cross section {}/{}…", i + 1, stations.len()));
        }
        let Some(z0) = design_at(*s) else {
            skipped += 1;
            continue;
        };
        let (p, dir) = al.at(s * f);
        let rn = [dir.sin(), -dir.cos()];
        let mut targets = Targets::default();
        for (name, line) in &lines {
            for (t, z) in crossings(p, rn, f, line) {
                if t.abs() <= reach {
                    targets.add(name, t, z);
                }
            }
        }
        let mut g = |o: f64| ground.height([p[0] + rn[0] * o * f, p[1] + rn[1] * o * f], f);
        let curve = crossfall.at(&al, *s, f);
        sections.push(section_with(&asm, *s, z0, curve, &mut g, &targets));
    }
    ground.confirm()?;
    if let Some(Err(why)) = profiled.map(|profile| profile.check_what_is_known_against(&ground.reference())) {
        return Err(trf!(
            "het ontwerpprofiel van {name} en het maaiveld ({}) hebben niet hetzelfde peil: {why}. Afgraven en ophogen zijn zo niet te berekenen. Gebruik een maaiveld in het peil van het profiel, of herstel het peil in het bestand waar het niet klopt en lees dat opnieuw in",
            "the design profile of {name} and the ground ({}) do not have the same height datum: {why}. So cut and fill cannot be calculated. Use ground in the datum of the profile, or correct the datum in the file where it is wrong and import that again",
            ground.label()
        ));
    }
    if sections.len() < 2 {
        return Err(ground.error().unwrap_or_else(|| crate::lang::tr("te weinig dwarsprofielen met een ontwerphoogte", "too few cross sections with a design height").into()));
    }
    let vols = volumes(&sections);
    let datum_vols = volumes_of(&sections, |s| (s.cut_datum, s.fill_datum));
    let (cut, fill): (f64, f64) = vols.iter().fold((0.0, 0.0), |a, v| (a.0 + v.0, a.1 + v.1));
    let (cut_d, fill_d): (f64, f64) = datum_vols.iter().fold((0.0, 0.0), |a, v| (a.0 + v.0, a.1 + v.1));
    let qty = quantities(&sections);
    progress(crate::lang::tr("Corridor tekenen…", "Drawing the corridor…").into());

    let plan = |sct: &Section, o: f64| -> XY {
        let (p, dir) = al.at(sct.s * f);
        [p[0] + dir.sin() * o * f, p[1] - dir.cos() * o * f]
    };
    let p3 = |sct: &Section, o: f64, z: f64| -> P3 {
        let xy = plan(sct, o);
        [xy[0], xy[1], z * f]
    };
    let mut out = Out::default();
    let [ground_source, ground_place] = ground.recorded();
    let data = record(&[("corridor", corridor.clone()), ("as", al.name.clone()), ("as_handle", axis_hex.clone()), ("sjabloon", asm.name.clone()), ground_source, ground_place]);
    let faces_spec = ctx.layer("OG", "TRIANGULATIE", Element::G)?;
    let mut meshes: BTreeMap<NlcsId, MeshBuilder> = BTreeMap::new();
    let mut datum_mesh = MeshBuilder::default();
    let mut formation_mesh = MeshBuilder::default();
    for w in sections.windows(2) {
        let line = |s: &Section| -> Vec<(f64, P3, NlcsId)> { s.pts.iter().map(|q| (q.o, p3(s, q.o, q.z), q.nlcs)).collect() };
        stitch_by(&line(&w[0]), &line(&w[1]), &mut |t, id| meshes.entry(if req.natural { id } else { 0 }).or_default().tri(t[0], t[1], t[2]));
        if asm.has_layers() {
            let line = |s: &Section| -> Vec<(f64, P3)> { s.datum.iter().map(|(o, z)| (*o, p3(s, *o, *z))).collect() };
            stitch(&line(&w[0]), &line(&w[1]), &mut datum_mesh);
            for (si, pi, [a, b]) in &w[0].formation {
                if let Some((_, _, [c, d])) = w[1].formation.iter().find(|x| x.0 == *si && x.1 == *pi) {
                    formation_mesh.quad(p3(&w[0], a.0, a.1), p3(&w[0], b.0, b.1), p3(&w[1], d.0, d.1), p3(&w[1], c.0, c.1));
                }
            }
        }
    }
    let face_count: usize = meshes.values().map(MeshBuilder::faces).sum();
    let mut mesh_ents = Vec::new();
    for (id, m) in meshes {
        let colour = req.natural.then(|| {
            let (r, g, b) = surface_colour(id);
            ocs_plugin_api::host::codec::Color::Rgb { r, g, b }
        });
        mesh_ents.extend(m.finish(&faces_spec.name, colour, Some(&data)));
    }
    let mesh_count = mesh_ents.len();
    out.put(&faces_spec, mesh_ents);
    let mut other_meshes = 0;
    let (datum_faces, formation_faces) = (datum_mesh.faces(), formation_mesh.faces());
    if asm.has_layers() {
        let dspec = ctx.layer("GW", "CUNET_BODEM", Element::G)?;
        let ddata = record(&[("corridor", format!("Corridor {name}")), ("as", al.name.clone()), ("as_handle", axis_hex.clone()), ("oppervlak", "onderkant verhardingsconstructie (subgrade)".into())]);
        let e = datum_mesh.finish(&dspec.name, None, Some(&ddata));
        other_meshes += e.len();
        out.put(&dspec, e);
        if formation_faces > 0 {
            let fspec = ctx.layer("VH", "FUNDERING", Element::G)?;
            let fdata = record(&[("corridor", format!("Corridor {name}")), ("as", al.name.clone()), ("as_handle", axis_hex.clone()), ("oppervlak", "bovenkant fundering (formatie)".into())]);
            let e = formation_mesh.finish(&fspec.name, None, Some(&fdata));
            other_meshes += e.len();
            out.put(&fspec, e);
        }
    }
    let poly3 = |pts: Vec<P3>, layer: &str| {
        let mut e = EntityType::Polyline3D(Polyline3D::from_points(pts.iter().map(|p| v3([p[0], p[1]], p[2])).collect()).into());
        let c = e.common_mut();
        c.layer = layer.to_string();
        c.color = ocs_plugin_api::host::codec::Color::ByLayer;
        c.linetype_scale = k;
        e
    };
    let toe = ctx.layer("GW", "TALUD_TEEN", Element::G)?;
    let top = ctx.layer("GW", "TALUD_KRUIN", Element::G)?;
    let axis3 = ctx.layer("AM", "AS", Element::G)?;
    type Key = (u8, &'static str, u16);
    type Track = Vec<(usize, P3, NlcsId, Option<bool>)>;
    let mut tracks: BTreeMap<Key, Track> = BTreeMap::new();
    let mut order: Vec<Key> = Vec::new();
    for (si, sct) in sections.iter().enumerate() {
        for (key, q) in point_keys(sct).into_iter().zip(&sct.pts) {
            let fill = if key.0 < 2 { sct.fill_side[key.0 as usize] } else { None };
            if !tracks.contains_key(&key) {
                order.push(key);
            }
            tracks.entry(key).or_default().push((si, p3(sct, q.o, q.z), q.nlcs, fill));
        }
    }
    let mut lines_n = 0;
    let mut specs: HashMap<NlcsId, LayerSpec> = HashMap::new();
    for key in order {
        let track = &tracks[&key];
        let mut runs: Vec<Vec<(P3, NlcsId, Option<bool>)>> = Vec::new();
        let mut last: Option<(usize, Option<bool>)> = None;
        for (si, p, id, fill) in track {
            let split = match last {
                None => true,
                Some((ls, lf)) => *si != ls + 1 || (key.1 == "TL" && *fill != lf),
            };
            if split {
                if key.1 == "TL" && last.is_some_and(|(ls, _)| *si == ls + 1) {
                    if let Some(r) = runs.last_mut() {
                        r.push((*p, *id, *fill));
                    }
                }
                runs.push(Vec::new());
            }
            runs.last_mut().unwrap().push((*p, *id, *fill));
            last = Some((*si, *fill));
        }
        for run in runs.into_iter().filter(|r| r.len() > 1) {
            let pts: Vec<P3> = run.iter().map(|r| r.0).collect();
            let spec = match key.1 {
                "TL" => match run.last().and_then(|r| r.2) {
                    Some(true) => toe.clone(),
                    Some(false) => top.clone(),
                    None => continue,
                },
                "AS" => axis3.clone(),
                _ => {
                    let id = run[0].1;
                    match specs.get(&id) {
                        Some(s) => s.clone(),
                        None => {
                            let s = nlcs_layer(&ctx, id, Element::G)?;
                            specs.insert(id, s.clone());
                            s
                        }
                    }
                }
            };
            let mut e = poly3(pts, &spec.name);
            if key.1 == "AS" {
                e.common_mut().extended_data.add_record(data.clone());
            }
            out.put(&spec, [e]);
            lines_n += 1;
        }
    }
    let view_span = |sections: &[Section]| {
        let left = sections.iter().map(|s| -s.pts[0].o).fold(0.0, f64::max).ceil() + 2.0;
        let right = sections.iter().map(|s| s.pts[s.pts.len() - 1].o).fold(0.0, f64::max).ceil() + 2.0;
        (left, right)
    };
    let view_ground: Vec<Vec<(f64, Option<f64>)>> = if req.views.is_some() {
        let (left, right) = view_span(&sections);
        let step = ((left + right) / 200.0).max(0.25);
        sections
            .iter()
            .map(|sct| {
                let (p, dir) = al.at(sct.s * f);
                let rn = [dir.sin(), -dir.cos()];
                let mut o = -left;
                let mut g = Vec::new();
                while o <= right + 1e-9 {
                    g.push((o, ground.height([p[0] + rn[0] * o * f, p[1] + rn[1] * o * f], f)));
                    o += step;
                }
                g
            })
            .collect()
    } else {
        Vec::new()
    };
    ground.confirm()?;
    let solids = bodies(&sections, &p3);
    let mut bout = Out::default();
    let colour = |id: NlcsId| {
        req.natural.then(|| {
            let (r, g, b) = surface_colour(id);
            ocs_plugin_api::host::codec::Color::Rgb { r, g, b }
        })
    };
    for ((material, id, kerb, bound), m) in solids.solids {
        if m.is_empty() {
            continue;
        }
        let spec = nlcs_layer(&ctx, id, Element::G)?;
        let mut pairs = vec![("corridor", format!("Corridor {name}")), ("as", al.name.clone()), ("as_handle", axis_hex.clone()), ("naam", format!("{name}: {material}"))];
        if kerb {
            pairs.push(("band", material.clone()));
        } else {
            pairs.push(("laag", material.clone()));
            pairs.push(("rol", if bound { "verharding" } else { "fundering" }.into()));
        }
        bout.put(&spec, m.finish(&spec.name, colour(id), Some(&record(&pairs))));
    }
    let ditch_faces = solids.ditches.faces();
    if ditch_faces > 0 {
        let spec = ctx.layer("GW", "WATERGANG_SLOOT", Element::G)?;
        let d = record(&[("corridor", format!("Corridor {name}")), ("as", al.name.clone()), ("as_handle", axis_hex.clone()), ("onderdeel", "sloot".into()), ("naam", format!("{name}: sloot"))]);
        bout.put(&spec, solids.ditches.finish(&spec.name, colour(nlcs_id("GW", "WATERGANG_SLOOT_BODEM")), Some(&d)));
    }
    let whole = req.from.is_none() && req.to.is_none();
    let range = match whole {
        true => String::new(),
        false if stationing.has_equations() => format!(" {lo:.3}-{hi:.3} m"),
        false => format!(" {}-{}", station(stationing.raw(lo)), station(stationing.raw(hi))),
    };
    let run = super::rerun::key("corridor", &format!("{corridor} {axis_hex}{range}"));
    let mut earlier = super::rerun::drawn(&run);
    let Neighbours { replaced, touching } = neighbours(&run, axis_h, lo, hi, &req.redraw)?;
    let standing: Vec<(f64, f64)> = standing_sections()?
        .iter()
        .filter(|r| r.run != run && super::api::parse_handle(&r.axis).ok() == Some(axis_h) && replaced.iter().all(|x| x.run != r.run))
        .map(RunSections::span)
        .chain([(lo, hi)])
        .collect();
    let mut unknown = None;
    let mut before_runs = false;
    let mut older_whole = false;
    let namesakes = as_profiel::axes_named(&doc, &al.name).len() > 1;
    if earlier.is_empty() && !whole {
        older_whole = crate::bridge::index_read().iter().any(|(k, n, _)| k == "corridor" && *n == corridor);
    }
    if earlier.is_empty() && whole {
        let mut named = doc
            .model_space_entities()
            .filter(|e| super::data_value(e, "corridor").as_deref() == Some(corridor.as_str()) && super::data_value(e, "as_handle").is_none())
            .map(|e| e.common().handle)
            .collect::<Vec<_>>();
        named.extend(crate::bridge::index_read().into_iter().filter(|(k, n, _)| k == "corridor" && *n == corridor).flat_map(|(_, _, h)| h));
        if namesakes && !named.is_empty() {
            unknown = Some(as_profiel::axes_named(&doc, &al.name).len());
        } else {
            before_runs = !named.is_empty();
            earlier = named;
        }
    }
    let mut view_rows = 0;
    let mut vout = Out::default();
    let views_at = match req.views {
        Some(at) if at[0].is_nan() => Some(
            [earlier.clone()]
                .into_iter()
                .chain(replaced.iter().map(|r| super::rerun::drawn(&r.run)))
                .find_map(|hs| earlier_views(&hs, k))
                .unwrap_or(at),
        ),
        other => other,
    };
    if let Some(at) = views_at {
        let (left, right) = view_span(&sections);
        let mut layer_lines = Vec::new();
        let views: Vec<SectionView> = sections
            .iter()
            .zip(view_ground)
            .map(|(sct, g)| {
                let (p, dir) = al.at(sct.s * f);
                let rn = [dir.sin(), -dir.cos()];
                let plan_at = |o: f64| [p[0] + rn[0] * o * f, p[1] + rn[1] * o * f];
                let mut outlines = Vec::new();
                for b in &sct.bodies {
                    let spec = specs.get(&b.nlcs).cloned().or_else(|| nlcs_layer(&ctx, b.nlcs, Element::G).ok());
                    if let Some(spec) = spec {
                        let mut poly = b.poly.clone();
                        poly.push(b.poly[0]);
                        outlines.push((spec, poly));
                    }
                }
                layer_lines.push(outlines);
                SectionView {
                    s: sct.s * f,
                    ground: g,
                    design: sct.pts.iter().map(|q| (q.o, q.z)).collect(),
                    axis_z: Some(sct.z_axis),
                    cut: Some(sct.cut),
                    fill: Some(sct.fill),
                    plan: (plan_at(-left), plan_at(right)),
                }
            })
            .collect();
        let mut vopt = ctx.opt.clone();
        vopt.section_every = req.every;
        let vctx = Ctx { opt: vopt, ..Ctx::new(&opt)? };
        let place = (!at[0].is_nan()).then_some(at);
        as_profiel::SECTION_OUTLINES.with(|o| *o.borrow_mut() = layer_lines);
        let (rows, at, _) = as_profiel::draw_section_views(&vctx, &al, &views, left, right, place, &trf!("ontwerp {} over {}", "design {} over {}", asm.name, ground.label()), " — corridor", &mut vout)?;
        view_rows = rows;
        super::api::note("dwarsprofielen_plaats", serde_json::json!([at[0], at[1]]));
        as_profiel::SECTION_OUTLINES.with(|o| o.borrow_mut().clear());
    }
    let mut sources = vec![Source::Axis(axis_h), Source::Assembly(&asm), Source::Ground { axis: axis_h, span: (lo, hi), reach: asm.half_width() + asm.reach }];
    sources.extend(req.targets.iter().map(|(_, h)| Source::Target(*h)));
    if matches!(grade, Grade::Profile(_)) {
        sources.push(Source::Profile(axis_h));
    }
    let sources = afgeleid::sources(&terrains, &sources);
    let ((handles, body_count, view_count), _, left) = super::rerun::replace(&corridor, Some(&run), |last| {
        let mut all = if last.is_empty() { earlier } else { last };
        all.extend(replaced.iter().flat_map(|r| super::rerun::drawn(&r.run)));
        Ok(all)
    }, || {
        let handles = out.write_handles(&corridor)?;
        let body_count = if bout.is_empty() { 0 } else { bout.write(&trf!("Corridor {} in 3D", "Corridor {} in 3D", name))? };
        let view_count = if vout.is_empty() { 0 } else { vout.write(&trf!("Dwarsprofielen corridor {}", "Cross sections corridor {}", name))? };
        let first_line = (mesh_count + other_meshes).min(handles.len());
        crate::bridge::index_add("tin", "N", &handles[..mesh_count.min(handles.len())], false);
        crate::bridge::index_add("corridor", &index_key(&corridor, axis_h), &handles[first_line..(first_line + lines_n).min(handles.len())], false);
        let rows = sections.iter().zip(&vols).map(|(sct, v)| [rounded(sct.s), rounded(v.0), rounded(v.1)]).collect();
        let first = handles.first().map(|h| super::api::handle_text(*h)).unwrap_or_default();
        keep_sections(RunSections { run: run.clone(), corridor: corridor.clone(), axis: axis_hex.clone(), whole, first, rows, drawn_with: with_range_from_the_start(req.drawn_with, &stationing, asked), assembly: Some(super::profieltype::written(&req.found.assembly)), numbered_from: stationing.has_equations().then(|| stationing.raw(0.0)) })?;
        afgeleid::register(afgeleid::CORRIDOR, &stretch_name(&corridor, Some(&stationing), whole, (lo, hi)), handles.first(), &handles[..mesh_count.min(handles.len())], sources)?;
        Ok((handles, body_count, view_count))
    })?;
    super::api::note("lichamen", body_count);
    let mut csv = String::from(crate::lang::tr(
        "Station;Afstand (m);Ontwerphoogte (m);Afgraven (m2);Ophogen (m2);Afgraven (m3);Ophogen (m3);Balans (m3);Afgraven tot onderkant (m3);Ophogen tot onderkant (m3)\n",
        "Station;Distance (m);Design height (m);Cut (m2);Fill (m2);Cut (m3);Fill (m3);Balance (m3);Cut to subgrade (m3);Fill to subgrade (m3)\n",
    ));
    let dec = num;
    for ((sct, v), vd) in sections.iter().zip(&vols).zip(&datum_vols) {
        csv.push_str(&format!(
            "{};{};{};{};{};{};{};{};{};{}\n",
            stationing.shown(sct.s),
            dec(sct.s, 2),
            dec(sct.z_axis, 3),
            dec(sct.cut, 2),
            dec(sct.fill, 2),
            dec(v.0, 1),
            dec(v.1, 1),
            dec(v.2, 1),
            dec(vd.0, 1),
            dec(vd.1, 1)
        ));
    }
    let file_of = |whole: bool, (from, to): (f64, f64)| {
        let short = |v: f64| format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
        let end = |s: f64| if stationing.has_equations() { stationing.typed(s) } else { short(al.start + s) };
        list_name(&name, namesakes.then_some(axis_hex.as_str()), (!whole).then(|| (end(from), end(to))))
    };
    let file = file_of(whole, (lo, hi));
    let csv_path = crate::bridge::beside_drawing(&format!("corridor_{file}.csv"));
    let csv_path = crate::output::write(&csv_path, csv);
    let layer_name = |id: NlcsId| nlcs_layer(&ctx, id, Element::G).map(|s| s.name).unwrap_or_default();
    let mut mcsv = String::from(crate::lang::tr("Soort;Materiaal;NLCS-laag;Hoeveelheid;Eenheid\n", "Kind;Material;NLCS layer;Quantity;Unit\n"));
    let (k_layer, k_kerb, k_surface) = (crate::lang::tr("laag", "layer"), crate::lang::tr("band", "kerb"), crate::lang::tr("oppervlak", "surface"));
    let mut materials = Vec::new();
    for (m, (id, v)) in &qty.layers {
        mcsv.push_str(&format!("{k_layer};{m};{};{};m3\n", layer_name(*id), dec(*v, 2)));
        materials.push(serde_json::json!({"materiaal": m, "laag": layer_name(*id), "volume_m3": v}));
    }
    let mut kerbs = Vec::new();
    for (m, (id, l, v)) in &qty.kerbs {
        mcsv.push_str(&format!("{k_kerb};{m};{};{};m\n", layer_name(*id), dec(*l, 1)));
        mcsv.push_str(&format!("{k_kerb};{m};{};{};m3\n", layer_name(*id), dec(*v, 2)));
        kerbs.push(serde_json::json!({"naam": m, "laag": layer_name(*id), "lengte_m": l, "volume_m3": v}));
    }
    let mut surfaces = Vec::new();
    for (id, a) in &qty.surfaces {
        mcsv.push_str(&format!("{k_surface};{};{};{};m2\n", nlcs::object(*id).map(|o| nlcs::humanize(&o.name)).unwrap_or_default(), layer_name(*id), dec(*a, 1)));
        surfaces.push(serde_json::json!({"laag": layer_name(*id), "oppervlak_m2": a}));
    }
    let mcsv_path = crate::bridge::beside_drawing(&format!("corridor_{file}_materialen.csv"));
    if !qty.layers.is_empty() || !qty.kerbs.is_empty() {
        if let Ok(mcsv_path) = crate::output::write(&mcsv_path, mcsv) {
            super::api::note("materialen_csv", mcsv_path.to_string_lossy().into_owned());
        }
    }
    super::api::note("corridor", format!("Corridor {name}"));
    super::api::note("sjabloon", asm.name.clone());
    super::api::note("profieltype", asm.name.clone());
    super::api::note("lengte_m", len_m);
    super::api::note("van", al.start + sections[0].s);
    super::api::note("tot", al.start + sections[sections.len() - 1].s);
    if stationing.has_equations() {
        super::api::note("van_tekst", stationing.shown(sections[0].s));
        super::api::note("tot_tekst", stationing.shown(sections[sections.len() - 1].s));
    }
    super::api::note("dwarsprofielen", sections.len());
    super::api::note("driehoeken", face_count);
    super::api::note("driehoeken_onderkant", datum_faces);
    super::api::note("driehoeken_formatie", formation_faces);
    super::api::note("kantlijnen", lines_n);
    super::api::note("afgraven_m3", cut);
    super::api::note("ophogen_m3", fill);
    super::api::note("balans_m3", fill - cut);
    super::api::note("afgraven_onderkant_m3", cut_d);
    super::api::note("ophogen_onderkant_m3", fill_d);
    super::api::note("materialen", materials);
    super::api::note("banden", kerbs);
    super::api::note("oppervlakken", surfaces);
    if let Ok(csv_path) = &csv_path {
        super::api::note("csv", csv_path.to_string_lossy().into_owned());
    }
    super::api::note("eerste_handle", handles.first().map(|h| super::api::handle_text(*h)).unwrap_or_default());
    super::api::note(
        "profielen",
        sections
            .iter()
            .zip(&vols)
            .map(|(s, v)| {
                let one = serde_json::json!({
                    "station": al.start + s.s, "ontwerp": s.z_axis, "afgraven_m2": s.cut, "ophogen_m2": s.fill, "balans_m3": v.2,
                    "links": s.pts.first().map(|p| p.o), "rechts": s.pts.last().map(|p| p.o),
                    "codes": s.pts.iter().map(|p| p.code).collect::<Vec<_>>().join(" "),
                });
                stationing.beside(one, &[("station", s.s)])
            })
            .collect::<Vec<_>>(),
    );
    let (zlo, zhi) = sections.iter().fold((f64::MAX, f64::MIN), |a, s| (a.0.min(s.z_axis), a.1.max(s.z_axis)));
    let layer_total: f64 = qty.layers.values().map(|v| v.1).sum();
    let skipped_t = if skipped > 0 { trf!(" ({} zonder ontwerphoogte)", " ({} without a design height)", skipped) } else { String::new() };
    let layers_t = if layer_total > 0.0 {
        trf!("; verharding en fundering {} m³ in {} lagen", "; pavement and foundation {} m³ in {} layers", super::terrein::m3(layer_total), qty.layers.len())
    } else {
        String::new()
    };
    let views_t = if view_rows > 0 { trf!(", dwarsprofielen in {} rijen", ", cross sections in {} rows", view_rows) } else { String::new() };
    let balance = format!("{}{}", if fill >= cut { "+" } else { "-" }, super::terrein::m3((fill - cut).abs()));
    let ground_t = ground.label();
    super::api::note("maaiveld", ground_t.clone());
    if let Maaiveld::Tin(g) = &ground {
        super::api::note("maaiveld_leveringen", g.name_list());
    }
    let mut overlap_t = told_from_the_drawing([&req.found]);
    overlap_t.push_str(&crossfall.warnings);
    if cut_short {
        overlap_t.push_str(&trf!(" {profile_runs}; de corridor en zijn hoeveelheden gaan niet verder.", " {profile_runs}; the corridor and its quantities go no further."));
    }
    for r in &replaced {
        overlap_t.push_str(&trf!(
            " De corridor {} die hier al lag is vervangen.",
            " The corridor {} that was already here has been replaced.",
            stretch(&stationing, r.span())
        ));
        let open: Vec<String> = uncovered(r.span(), &standing).into_iter().map(|part| stretch(&stationing, part)).collect();
        if !open.is_empty() {
            overlap_t.push_str(&trf!(
                " Op {} ligt nu geen corridor meer: teken dat deel opnieuw als het erbij hoort (VAN=, TOT=).",
                " There is no corridor left on {}: draw that part again if it belongs to the road (VAN=, TOT=).",
                open.join(crate::lang::tr(" en ", " and "))
            ));
        }
        let old_list = crate::bridge::beside_drawing(&format!("corridor_{}.csv", file_of(r.whole, r.span())));
        let just_written = stationing.has_equations() && csv_path.as_ref().ok() == Some(&old_list);
        if !just_written && old_list.exists() {
            overlap_t.push_str(&trf!(" De lijst {} hoort bij de oude corridor.", " The list {} belongs to the old corridor.", old_list.display()));
        }
    }
    for r in &touching {
        overlap_t.push_str(&trf!(
            " Let op: de corridor {} ligt er ook nog en overlapt deze over {} m. Wat daar ligt telt dubbel; pas VAN= of TOT= aan.",
            " Note: the corridor {} is still there and overlaps this one over {} m. What lies there counts twice; change VAN= or TOT=.",
            stretch(&stationing, r.span()),
            num(hi.min(r.span().1) - lo.max(r.span().0), 2)
        ));
    }
    if older_whole {
        overlap_t.push_str(&trf!(
            " Er ligt ook nog een {} van vóór versie 2026.51; over welk deel van de as die loopt staat niet in de tekening. Wis hem zelf als hij niet meer geldt.",
            " A {} from before version 2026.51 is also still there; which part of the alignment it covers is not in the drawing. Erase it yourself if it no longer holds.",
            corridor
        ));
    }
    if !replaced.is_empty() {
        super::api::note("vervangen_corridors", replaced.iter().map(|r| [al.start + r.span().0, al.start + r.span().1]).collect::<Vec<_>>());
    }
    if !touching.is_empty() {
        super::api::note("overlappende_corridors", touching.iter().map(|r| [al.start + r.span().0, al.start + r.span().1]).collect::<Vec<_>>());
    }
    let unknown_t = match unknown {
        Some(n) => {
            super::api::note("niet_vervangen", corridor.clone());
            trf!(
                " {} van vóór deze versie is niet vervangen: {} assen heten '{}', en welke hij volgde staat niet in de tekening. Wis hem zelf als hij niet meer geldt.",
                " {} from before this version has not been replaced: {} alignments are called '{}', and which one it followed is not in the drawing. Erase it yourself if it no longer holds.",
                corridor,
                n,
                al.name
            )
        }
        None if before_runs => {
            super::api::note("dwarsprofielen_niet_herkend", true);
            trf!(
                " {} was getekend vóór deze versie: de oppervlakken, lijnen en lichamen zijn vervangen, maar zijn dwarsprofielaanzichten dragen zijn naam niet en blijven staan, als hij die had. Wis ze zelf.",
                " {} was drawn before this version: its surfaces, lines and bodies have been replaced, but its section views do not carry its name and remain, if it had any. Erase them yourself.",
                corridor
            )
        }
        None => String::new(),
    };
    Ok(trf!(
        "Corridor {} ({}, {:.0} m) op {}: {} dwarsprofielen{}, ontwerp {} tot {} m; afgraven {} m³, ophogen {} m³ (balans {} m³){}; {} driehoeken, {} kantlijnen{} — {} elementen. Lijst: {}{}",
        "Corridor {} ({}, {:.0} m) on {}: {} cross sections{}, design {} to {} m; cut {} m³, fill {} m³ (balance {} m³){}; {} triangles, {} feature lines{} — {} entities. List: {}{}",
        name,
        asm.name,
        sections[sections.len() - 1].s - sections[0].s,
        ground_t,
        sections.len(),
        skipped_t,
        nap(zlo, 2),
        nap(zhi, 2),
        super::terrein::m3(cut),
        super::terrein::m3(fill),
        balance,
        layers_t,
        face_count,
        lines_n,
        views_t,
        handles.len() + body_count + view_count,
        match &csv_path {
            Ok(p) => p.display().to_string(),
            Err(e) => trf!("niet geschreven ({})", "not written ({})", e),
        },
        unknown_t + &overlap_t
    ) + &was.other_ground(&ctx, &ground).unwrap_or_default()
        + &left.beside_the_kerb)
}

fn earlier_views(earlier: &[Handle], k: f64) -> Option<XY> {
    if earlier.is_empty() {
        return None;
    }
    let mut corner: Option<XY> = None;
    for e in crate::bridge::entities(earlier).ok()?.into_iter().flatten() {
        let EntityType::LwPolyline(p) = &e else { continue };
        if !nlcs::parse_layer(&e.common().layer).is_ok_and(|l| l.group == "AL" && l.object == "PROFIELBALK") {
            continue;
        }
        for v in &p.vertices {
            let c = corner.get_or_insert([v.location.x, v.location.y]);
            *c = [c[0].min(v.location.x), c[1].max(v.location.y)];
        }
    }
    corner.map(|c| [c[0] - 20.0 * k, c[1] + 12.0 * k])
}

pub fn design_surface(doc: &CadDocument) -> Result<Option<Tin>, String> {
    Tin::design(doc)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn weg() -> Assembly {
        let mut a = Assembly::symmetric("weg", vec![Part::new(PartKind::Lane, 3.25, -0.025), Part::new(PartKind::Shoulder, 1.5, -0.04)]);
        a.superelevation = 0.04;
        a
    }

    #[test]
    fn a_corridor_goes_no_further_than_its_design_profile() {
        let profile = |from: f64, to: f64| Grade::Profile(vec![Pvi { s: from, z: 10.0, l: 0.0 }, Pvi { s: to, z: 22.0, l: 0.0 }]);
        assert_eq!(profile(200.0, 800.0).within_its_limits((0.0, 1000.0)), (200.0, 800.0));
        assert_eq!(profile(200.0, 800.0).within_its_limits((300.0, 900.0)), (300.0, 800.0));
        assert_eq!(profile(0.0, 1000.0).within_its_limits((0.0, 1000.0004)), (0.0, 1000.0004));
        let run = |whole: bool, stations: &[f64]| RunSections { run: format!("{stations:?}"), corridor: "Corridor A".into(), axis: "8A".into(), whole, first: String::new(), rows: stations.iter().map(|s| [*s, 0.0, 10.0]).collect(), drawn_with: BTreeMap::new(), assembly: None, numbered_from: None };
        let counted = |runs: Vec<RunSections>| counted_once(runs).map(|found| found.unwrap().1.into_iter().map(|row| row[0]).collect::<Vec<_>>());
        assert_eq!(counted(vec![run(true, &[200.0, 500.0, 800.0]), run(false, &[0.0, 100.0, 200.0])]), Ok(vec![0.0, 100.0, 200.0, 500.0, 800.0]));
        assert_eq!(counted(vec![run(true, &[0.0, 500.0, 1000.0]), run(false, &[0.0, 250.0, 400.0])]), Ok(vec![0.0, 500.0, 1000.0]));
    }

    #[test]
    fn a_road_in_fill_and_cut() {
        let asm = weg();
        assert!((asm.half_width() - 4.75).abs() < 1e-9);
        let mut flat = |_: f64| Some(0.0);
        let s = section(&asm, 0.0, 1.0, None, &mut flat);
        let edge_z = 1.0 - 0.025 * 3.25 - 0.04 * 1.5;
        let toe = 4.75 + edge_z * 3.0;
        assert!((s.pts[0].o + toe).abs() < 0.01 && (s.pts.last().unwrap().o - toe).abs() < 0.01, "{:?}", s.pts);
        assert_eq!(s.fill_side, [Some(true), Some(true)]);
        let expected = 2.0 * ((1.0 + (1.0 - 0.025 * 3.25)) / 2.0 * 3.25 + ((1.0 - 0.025 * 3.25) + edge_z) / 2.0 * 1.5 + edge_z * edge_z * 3.0 / 2.0);
        assert!((s.fill - expected).abs() < 0.02, "{} vs {expected}", s.fill);
        assert!(s.cut < 1e-9);
        assert_eq!((s.cut_datum, s.fill_datum), (s.cut, s.fill));
        let s = section(&asm, 0.0, -1.0, None, &mut flat);
        assert_eq!(s.fill_side, [Some(false), Some(false)]);
        assert!(s.fill < 1e-9 && s.cut > 10.0);
    }

    #[test]
    fn superelevation_tilts_towards_the_inside() {
        let asm = weg();
        let sl = lane_slopes(&asm, Some(1.0), [-0.025; 2]);
        assert!((sl[0] + 0.04).abs() < 1e-12 && (sl[1] - 0.04).abs() < 1e-12);
        let sl = lane_slopes(&asm, Some(-0.5), [-0.025; 2]);
        assert!((sl[1] - (-0.025 + (-0.04 + 0.025) * 0.5)).abs() < 1e-12);
        assert!((sl[0] - (-0.025 + (0.04 + 0.025) * 0.5)).abs() < 1e-12);
        let al = Alignment::from_pis(&[[0.0, 0.0], [200.0, 0.0], [200.0, 200.0]], &[100.0]).unwrap();
        let crossfall = Crossfall::along(&al, 1.0, 30.0, &al.stationing(1.0), (0.0, al.length()));
        assert_eq!(crossfall.at(&al, 150.0, 1.0), Some(1.0));
        assert!((crossfall.at(&al, 85.0, 1.0).unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(crossfall.at(&al, 10.0, 1.0), None);
    }

    #[test]
    fn average_end_areas() {
        let mk = |s: f64, cut: f64, fill: f64| Section {
            s,
            z_axis: 0.0,
            pts: vec![],
            fill_side: [None, None],
            cut,
            fill,
            cut_datum: cut,
            fill_datum: fill,
            datum: vec![],
            formation: vec![],
            bodies: vec![],
            surfaces: vec![],
        };
        let v = volumes(&[mk(0.0, 0.0, 10.0), mk(20.0, 4.0, 6.0), mk(40.0, 8.0, 0.0)]);
        assert_eq!(v[1], (40.0, 160.0, 120.0));
        assert_eq!(v[2], (120.0, 60.0, 60.0));
    }

    fn street() -> Assembly {
        let mut lane = Part::new(PartKind::Lane, 3.0, -0.025);
        lane.layers = vec![Layer::new("AC 11 surf (deklaag)", 0.04), Layer::new("AC 16 bin (tussenlaag)", 0.06), Layer::new("menggranulaat", 0.25), Layer::new("zand (zandbed)", 0.30)];
        let mut gutter = Part::new(PartKind::Gutter, 0.30, -0.025);
        gutter.layers = vec![Layer::new("betonstraatsteen", 0.08), Layer::new("straatlaag (brekerzand)", 0.05), Layer::new("menggranulaat", 0.25)];
        let mut kerb = Part::new(PartKind::Kerb, 0.15, 0.0);
        kerb.name = "trottoirband 13/15×25".into();
        (kerb.upstand, kerb.height, kerb.batter) = (0.12, 0.25, 0.02);
        let mut footway = Part::new(PartKind::Footway, 2.0, 0.02);
        footway.layers = vec![Layer::new("betontegels 30×30×5", 0.05), Layer::new("straatlaag (straatzand)", 0.05), Layer::new("zand (zandbed)", 0.20)];
        Assembly::symmetric("straat", vec![lane, gutter, kerb, footway])
    }

    #[test]
    fn kerb_footway_and_layers() {
        let asm = street();
        let mut flat = |_: f64| Some(0.0);
        let s = section(&asm, 0.0, 1.0, None, &mut flat);
        let r: Vec<&Pt> = s.pts.iter().filter(|p| p.o > 0.0).collect();
        let codes: Vec<&str> = r.iter().map(|p| p.code).collect();
        assert_eq!(codes, ["RS", "GO", "BV", "BA", "TR", "TL"]);
        let gutter_z = 1.0 - 0.025 * 3.3;
        assert!((r[2].z - (gutter_z + 0.12)).abs() < 1e-9 && (r[2].o - 3.32).abs() < 1e-9);
        assert!((r[3].o - 3.45).abs() < 1e-9 && (r[3].z - r[2].z).abs() < 1e-9);
        assert!((r[4].z - (r[3].z + 0.04)).abs() < 1e-9 && (r[4].o - 5.45).abs() < 1e-9);
        let area = |m: &str| s.bodies.iter().filter(|b| b.material == m).map(|b| b.area).sum::<f64>();
        assert!((area("AC 11 surf (deklaag)") - 2.0 * 3.0 * 0.04).abs() < 1e-9);
        assert!((area("menggranulaat") - 2.0 * (3.0 + 0.3) * 0.25).abs() < 1e-9);
        let kerb = area("trottoirband 13/15×25") / 2.0;
        assert!((kerb - (0.15 * 0.25 - 0.02 * 0.12 / 2.0)).abs() < 1e-6, "{kerb}");
        assert!((interp(&s.datum, 0.0).unwrap() - (1.0 - 0.65)).abs() < 1e-9);
        let (_, _, [a, _]) = s.formation.iter().find(|f| f.0 == 1 && f.1 == 0).unwrap();
        assert!((a.1 - 0.90).abs() < 1e-9);
        assert!(s.fill_datum < s.fill);
        let (edge, kerb) = asm.edge(1);
        assert!((edge - 3.3).abs() < 1e-9 && kerb.is_some());
    }

    #[test]
    fn ditch_and_conditions() {
        let lane = Part::new(PartKind::Lane, 2.5, -0.025);
        let mut ditch = Part::new(PartKind::Ditch, 0.0, 0.0);
        ditch.ditch = Some(Ditch { bottom: 0.5, depth: 0.8, level: None, inner: 1.5, outer: 2.0 });
        ditch.condition = Some(Condition { cut: true, min: 0.0, max: 99.0 });
        let mut berm = Part::new(PartKind::Shoulder, 1.0, -0.04);
        berm.condition = Some(Condition { cut: false, min: 0.0, max: 99.0 });
        let asm = Assembly::symmetric("polder", vec![lane, ditch, berm]);
        let mut high = |_: f64| Some(0.5);
        let s = section(&asm, 0.0, 0.0, None, &mut high);
        let r: Vec<&Pt> = s.pts.iter().filter(|p| p.o > 0.0).collect();
        assert_eq!(r.iter().map(|p| p.code).collect::<Vec<_>>(), ["RS", "SL", "SL", "TL"]);
        let edge = -0.025 * 2.5;
        assert!((r[1].z - (edge - 0.8)).abs() < 1e-9 && (r[1].o - (2.5 + 1.2)).abs() < 1e-9);
        assert!((r[2].o - (2.5 + 1.7)).abs() < 1e-9);
        assert!((r[3].z - 0.5).abs() < 0.01 && (r[3].o - (4.2 + (0.5 - r[1].z) * 2.0)).abs() < 0.02, "{:?}", r[3]);
        assert_eq!(s.fill_side[1], Some(false));
        let mut low = |_: f64| Some(-1.0);
        let s = section(&asm, 0.0, 0.0, None, &mut low);
        let r: Vec<&str> = s.pts.iter().filter(|p| p.o > 0.0).map(|p| p.code).collect();
        assert_eq!(r, ["RS", "BE", "TL"]);
        assert_eq!(s.fill_side[1], Some(true));
        let mut asm2 = asm.clone();
        asm2.sides[1][1].condition = Some(Condition { cut: true, min: 1.0, max: 99.0 });
        let s = section(&asm2, 0.0, 0.0, None, &mut high);
        assert!(!s.pts.iter().any(|p| p.o > 0.0 && p.code == "SL"));
        let mut asm3 = asm.clone();
        asm3.sides[1][1].condition = None;
        asm3.sides[1][2].condition = None;
        let s = section(&asm3, 0.0, 0.0, None, &mut high);
        let r: Vec<&Pt> = s.pts.iter().filter(|p| p.o > 0.0).collect();
        assert_eq!(r.iter().map(|p| p.code).collect::<Vec<_>>(), ["RS", "SL", "SL", "SI", "BE", "TL"]);
        assert!((r[3].z - edge).abs() < 1e-9 && (r[3].o - (4.2 + 0.8 * 2.0)).abs() < 1e-9);
        let mut asm4 = asm3.clone();
        asm4.sides[1][1].ditch = Some(Ditch { level: Some(-1.5), ..asm4.sides[1][1].ditch.unwrap() });
        let s = section(&asm4, 0.0, 0.0, None, &mut high);
        assert!(s.pts.iter().any(|p| p.code == "SL" && (p.z + 1.5).abs() < 1e-9));
    }

    #[test]
    fn targets_for_width_and_level() {
        let mut footway = Part::new(PartKind::Footway, 2.0, 0.02);
        footway.width_target = Some(Target::Line("rooilijn".into()));
        footway.level_target = Some(Target::Ground);
        (footway.slope_min, footway.slope_max) = (-0.01, 0.04);
        let asm = Assembly::symmetric("t", vec![Part::new(PartKind::Lane, 3.0, -0.025), footway]);
        let mut t = Targets::default();
        t.add("Rooilijn", 9.0, None);
        t.add("rooilijn", -7.0, None);
        let edge = -0.075;
        let mut g = |_: f64| Some(edge + 0.1);
        let s = section_with(&asm, 0.0, 0.0, None, &mut g, &t);
        let r: Vec<&Pt> = s.pts.iter().filter(|p| p.code == "TR").collect();
        assert!((r[0].o + 7.0).abs() < 1e-9 && (r[1].o - 9.0).abs() < 1e-9);
        assert!((r[1].z - (edge + 0.1)).abs() < 1e-9);
        let mut g = |_: f64| Some(edge + 1.0);
        let s = section_with(&asm, 0.0, 0.0, None, &mut g, &t);
        let r = s.pts.iter().find(|p| p.code == "TR" && p.o > 0.0).unwrap();
        assert!((r.z - (edge + 0.04 * 6.0)).abs() < 1e-9);
        let mut asm2 = asm.clone();
        asm2.sides[1][1].width_target = Some(Target::Offset(5.0));
        let s = section_with(&asm2, 0.0, 0.0, None, &mut g, &Targets::default());
        assert!((s.pts.iter().find(|p| p.code == "TR" && p.o > 0.0).unwrap().o - 5.0).abs() < 1e-9);
        let line = vec![([5.0, -10.0], Some(1.0)), ([5.0, 10.0], Some(3.0))];
        let c = crossings([0.0, 0.0], [1.0, 0.0], 1.0, &line);
        assert_eq!(c.len(), 1);
        assert!((c[0].0 - 5.0).abs() < 1e-9 && (c[0].1.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn material_quantities() {
        let asm = street();
        let mut flat = |_: f64| Some(0.0);
        let a = section(&asm, 0.0, 1.0, None, &mut flat);
        let b = section(&asm, 10.0, 1.0, None, &mut flat);
        let q = quantities(&[a, b]);
        assert!((q.layers["AC 11 surf (deklaag)"].1 - 2.0 * 3.0 * 0.04 * 10.0).abs() < 1e-9);
        let (_, len, _) = q.kerbs["trottoirband 13/15×25"];
        assert!((len - 20.0).abs() < 1e-9, "two kerbs over 10 m: {len}");
        let tiles = q.surfaces[&nlcs_id("VH", "OPENVERHARDING_TEGEL")];
        assert!((tiles - 2.0 * 2.0 * 10.0).abs() < 1e-9);
        assert!(material_nlcs("AC 8 surf rood") == nlcs_id("VH", "GESLOTENVERHARDING_ASFALT_ROOD"));
        assert!(material_nlcs("menggranulaat") == nlcs_id("VH", "FUNDERING_GRANULAAT"));
        assert!(bound_default("straatlaag (brekerzand)") && !bound_default("zand (zandbed)"));
    }

    #[test]
    fn stitching_covers_the_strip() {
        let a: Vec<(f64, P3)> = [-5.0, -1.0, 0.0, 3.0, 5.0].iter().map(|o| (*o, [*o, 0.0, 0.0])).collect();
        let b: Vec<(f64, P3)> = [-5.0, 0.0, 2.0, 2.5, 5.0].iter().map(|o| (*o, [*o, 1.0, 0.0])).collect();
        let mut m = MeshBuilder::default();
        stitch(&a, &b, &mut m);
        assert_eq!(m.faces(), a.len() + b.len() - 2);
        let ents = m.finish("x", None, None);
        let EntityType::Mesh(mesh) = &ents[0] else { panic!() };
        let area: f64 = mesh
            .faces
            .iter()
            .map(|f| {
                let p: Vec<_> = f.vertices.iter().map(|i| mesh.vertices[*i]).collect();
                ((p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[2].x - p[0].x) * (p[1].y - p[0].y)).abs() / 2.0
            })
            .sum();
        assert!((area - 10.0).abs() < 1e-9, "{area}");
        let line = |y: f64| -> Vec<(f64, P3, NlcsId)> { [(-3.0, 1), (0.0, 9), (3.0, 2), (3.2, 3)].iter().map(|(o, id)| (*o, [*o, y, 0.0], *id)).collect() };
        let mut got = Vec::new();
        stitch_by(&line(0.0), &line(1.0), &mut |t, id| got.push(((t[0][0] + t[1][0] + t[2][0]) / 3.0, id)));
        assert!(got.iter().all(|(x, id)| (*x < 0.0 && *id == 1) || (*x > 0.0 && *x < 3.0 && *id == 2) || (*x > 3.0 && *id == 3)), "{got:?}");
    }
}
