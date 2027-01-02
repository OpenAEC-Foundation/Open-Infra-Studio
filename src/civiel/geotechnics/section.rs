use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde_json::{Map, Value};

use super::model::{self, Subsoil};
use super::stability::{self, Load, Method, SBand, Search, Section};
use super::{band_boundaries, band_polygons, coloured, disclaimer, hatch, num, side_text, soil, tf, SoilArgs};
use crate::civiel::as_profiel::{self, Alignment};
use crate::civiel::heights::HeightReference;
use crate::civiel::stationing::{same_up_to, Typed};
use crate::civiel::terrein::Tin;
use crate::bridge;
use crate::civiel::{api, data_value, nice_step, rerun, CivielOptions, Ctx, Maaiveld, Out};
use crate::gis::crs::XY;
use crate::gis::site::Metric;
use crate::hoogte::nap;
use crate::lang::tr;
use crate::nlcs::Element;

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Line(Option<Handle>),
    Axis { axis: Option<Handle>, station: Typed, left: f64, right: f64 },
}

#[derive(Clone, Debug)]
pub enum Phreatic {
    Auto,
    Level(f64),
    Points(Vec<(f64, f64)>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    Auto,
    Existing,
    Design,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub place: Place,
    pub extend: XY,
    pub phreatic: Phreatic,
    pub load: Option<Load>,
    pub method: Method,
    pub surface: Surface,
    pub soil: SoilArgs,
    pub estimated: Vec<String>,
    pub min_depth: f64,
    pub at: Option<XY>,
    pub name: Option<String>,
}

const OWN_KEYS: [&str; 11] = ["LIJN", "AS", "STATION", "FREATISCH", "BELASTING", "METHODE", "OPPERVLAK", "MINDIEPTE", "VERLENG", "SCHATTING", "NAAM"];

impl Request {
    pub fn of(args: &api::Args, base: &CivielOptions) -> Result<(CivielOptions, Self), String> {
        let keys: Vec<&str> = super::SOIL_KEYS.into_iter().chain(OWN_KEYS).chain(["PLAATS"]).collect();
        let o = args.apply(base, &keys)?;
        let place = match (args.handle("AS")?, args.station("STATION")?) {
            (axis, Some(station)) => Place::Axis { axis, station, left: o.left, right: o.right },
            (Some(_), None) => return Err(tr("AS= vraagt ook STATION=<m>", "AS= needs STATION=<m> too").into()),
            (None, None) => Place::Line(args.handle("LIJN")?),
        };
        let phreatic = match args.str("FREATISCH") {
            None => Phreatic::Auto,
            Some(v) if v.contains(':') => Phreatic::Points(args.pairs("FREATISCH")?.unwrap_or_default()),
            Some(_) => Phreatic::Level(args.f64("FREATISCH")?.unwrap_or(0.0)),
        };
        let load = match args.str("BELASTING") {
            None => None,
            Some(v) => match v.split(':').map(crate::civiel::grading::number).collect::<Result<Vec<_>, _>>().as_deref() {
                Ok(&[q, from, to]) if q >= 0.0 => Some(Load { q, from, to }),
                _ => return Err(tr("BELASTING: kPa:van:tot, bijv. 13:2:6", "BELASTING: kPa:from:to, e.g. 13:2:6").into()),
            },
        };
        let method = match args.str("METHODE") {
            None => Method::Bishop,
            Some(m) => Method::parse(m).ok_or(tr("METHODE: bishop of fellenius", "METHODE: bishop or fellenius"))?,
        };
        let surface = match args.str("OPPERVLAK").map(|s| s.to_ascii_uppercase()).as_deref() {
            None | Some("AUTO") => Surface::Auto,
            Some("B" | "BESTAAND") => Surface::Existing,
            Some("N" | "ONTWERP") => Surface::Design,
            Some(_) => return Err(tr("OPPERVLAK: AUTO, B (bestaand) of N (ontwerp)", "OPPERVLAK: AUTO, B (existing) or N (design)").into()),
        };
        let extend = match args.pairs("VERLENG")?.as_deref() {
            None => [0.0; 2],
            Some(&[(l, r)]) if [l, r].iter().all(|v| (0.0..=500.0).contains(v)) => [l, r],
            _ => return Err(tr("VERLENG=links:rechts in meter (0 tot 500)", "VERLENG=left:right in metres (0 to 500)").into()),
        };
        let min_depth = args.f64("MINDIEPTE")?.unwrap_or(0.5).clamp(0.05, 20.0);
        let estimated = args.str("SCHATTING").unwrap_or("").split(';').filter(|name| !name.trim().is_empty()).map(soil::code).collect();
        let request = Self { place, extend, phreatic, load, method, surface, soil: SoilArgs::of(args, 50.0)?, estimated, min_depth, at: None, name: args.str("NAAM").map(str::to_string) };
        Ok((o, request))
    }
}

const STEP: f64 = 0.25;
const ROUNDED: f64 = 0.01;

struct Plan {
    points: Vec<(f64, XY)>,
    directions: XY,
    line: Handle,
    label: String,
    place: Place,
    key: String,
    against_the_stations: bool,
}

impl Plan {
    fn new(ctx: &Ctx, doc: &CadDocument, place: &Place) -> Result<Self, String> {
        let f = ctx.f;
        let count = |length: f64| ((length / STEP).ceil() as usize).clamp(8, 2000);
        match place {
            Place::Line(h) => {
                let (al, line, _) = as_profiel::axis_or_section_line(doc, *h)?;
                let len = al.length();
                let n = count(len / f);
                let points = (0..=n).map(|i| (len / f * i as f64 / n as f64, al.at(len * i as f64 / n as f64).0)).collect();
                let directions = [al.at(0.0).1, al.at(len).1];
                let label = if al.name.is_empty() { tr("lijn", "line").into() } else { al.name };
                Ok(Self { points, directions, line, label, place: place.clone(), key: api::handle_text(line), against_the_stations: false })
            }
            Place::Axis { axis, station, left, right } => {
                let (al, line, _) = as_profiel::axis(doc, *axis)?;
                let stations = al.stationing(f);
                let along = stations.distance(*station)?;
                if !(-ROUNDED..=al.length() / f + ROUNDED).contains(&along) {
                    return Err(tf!(
                        "De as loopt van {} tot {} m, kilometrering {} m ligt daarbuiten.",
                        "The alignment runs from {} to {} m, station {} m lies outside it.",
                        num(al.start, 2), num(al.start + al.length() / f, 2), num(station.number, 2)
                    ));
                }
                let (station, key) = if stations.has_equations() {
                    (Typed::parse(&stations.typed(along))?, key_by_place(along))
                } else {
                    (Typed::from(station.number), key_by_number(stations.raw(along)))
                };
                let s = (along * f).clamp(0.0, al.length());
                let (p, dir) = al.at(s);
                let n = count(left + right);
                let points = (0..=n).map(|i| {
                    let d = -left + (left + right) * i as f64 / n as f64;
                    (d, [p[0] + dir.sin() * d * f, p[1] - dir.cos() * d * f])
                }).collect();
                let label = format!("{} {}", if al.name.is_empty() { tr("as", "axis") } else { al.name.as_str() }, stations.shown(along));
                Ok(Self {
                    points,
                    directions: [dir - std::f64::consts::FRAC_PI_2; 2],
                    line,
                    label,
                    place: Place::Axis { axis: *axis, station, left: *left, right: *right },
                    key: format!("{} {key} {left:.3} {right:.3}", api::handle_text(line)),
                    against_the_stations: stations.counts_down(along),
                })
            }
        }
    }

    fn beyond(&self, side: usize, metres: f64, f: f64) -> impl Iterator<Item = (f64, XY)> {
        let (x, p) = self.points[side * (self.points.len() - 1)];
        let (sin, cos) = self.directions[side].sin_cos();
        let n = (metres / STEP).ceil() as usize;
        (1..=n).map(move |i| {
            let d = if side == 0 { -metres } else { metres } * i as f64 / n as f64;
            (x + d, [p[0] + d * f * cos, p[1] + d * f * sin])
        })
    }

    fn extended(&self, [left, right]: XY, f: f64) -> Vec<(f64, XY)> {
        let mut points: Vec<_> = self.beyond(0, left, f).collect();
        points.reverse();
        points.extend_from_slice(&self.points);
        points.extend(self.beyond(1, right, f));
        points
    }

    fn left_is(&self) -> &'static str {
        match self.place {
            Place::Line(_) => tr("links is het begin van je lijn", "left is the start of your line"),
            Place::Axis { .. } if self.against_the_stations => tr("kijk in de richting van aflopende kilometrering", "look in the direction of decreasing station"),
            Place::Axis { .. } => tr("kijk in de richting van oplopende kilometrering", "look in the direction of increasing station"),
        }
    }
}

fn key_by_place(along: f64) -> String {
    format!("{along:.3} m")
}

fn key_by_number(raw: f64) -> String {
    format!("{raw:.3}")
}

pub fn renumbered(axis: Handle, before: &Alignment, after: &Alignment, unit: f64) {
    let (was, now) = (before.stationing(unit), after.stationing(unit));
    if was.has_equations() == now.has_equations() {
        return;
    }
    let on_this_axis = format!("{} ", rerun::key("stabiliteit", &api::handle_text(axis)));
    for (run, _) in rerun::runs("stabiliteit") {
        let Some((station, rest)) = run.strip_prefix(&on_this_axis).and_then(|rest| rest.split_once(' ')) else { continue };
        let by_place = rest.strip_prefix("m ");
        let Some(written) = station.parse::<f64>().ok().filter(|_| station.contains('.') && by_place.is_some() == was.has_equations()) else { continue };
        let along = if was.has_equations() { written } else { written - was.raw(0.0) };
        let key = if now.has_equations() { key_by_place(along) } else { key_by_number(now.raw(along)) };
        let renamed = format!("{on_this_axis}{key} {}", by_place.unwrap_or(rest));
        if along >= 0.0 && same_up_to(before, after, along * unit) && rerun::drawn(&renamed).is_empty() {
            rerun::rename(&run, renamed);
        }
    }
}

struct Limits {
    ends: [bool; 2],
    base: bool,
}

impl Limits {
    fn of(crit: &stability::Trial, sec: &Section) -> Self {
        let c = crit.circle;
        let x = c.xc.clamp(crit.entry, crit.exit);
        let bottom = c.zc - (c.r * c.r - (x - c.xc).powi(2)).max(0.0).sqrt();
        let near = 2.0 * STEP;
        Self {
            ends: [crit.entry - sec.surface[0][0] <= near, sec.surface.last().unwrap()[0] - crit.exit <= near],
            base: bottom - sec.base <= near,
        }
    }

    fn warning(&self) -> String {
        let mut warning = String::new();
        if self.ends.contains(&true) {
            warning.push_str(tr("Het glijvlak komt tot aan of vlak bij het einde van de doorsnede. Maak de doorsnede langer, de factor kan lager zijn.\n",
                                "The slip reaches or nearly reaches the end of the section. Lengthen the section, the factor may be lower.\n"));
        }
        if self.base {
            warning.push_str(tr("Het glijvlak komt tot aan of vlak bij de onderkant van de laatste laag. Controleer de diepere ondergrond, de factor kan lager zijn.\n",
                                "The slip reaches or nearly reaches the base of the last layer. Check the deeper soil, the factor may be lower.\n"));
        }
        warning
    }

    fn drawn(&self) -> Option<&'static str> {
        match (self.ends.contains(&true), self.base) {
            (true, true) => Some(tr("Glijvlak tot aan of vlak bij het einde van de doorsnede en de onderkant van de laatste laag: F kan lager zijn.",
                                    "Slip reaches or nearly reaches the section end and the base of the last layer: F may be lower.")),
            (true, false) => Some(tr("Glijvlak tot aan of vlak bij het einde van de doorsnede: F kan lager zijn.", "Slip reaches or nearly reaches the section end: F may be lower.")),
            (false, true) => Some(tr("Glijvlak tot aan of vlak bij de onderkant van de laatste laag: F kan lager zijn.", "Slip reaches or nearly reaches the base of the last layer: F may be lower.")),
            (false, false) => None,
        }
    }
}

pub fn one_bank(surface: &[XY], water: &[XY], [x, z]: XY, direction: f64) -> Vec<XY> {
    let distance = |at: f64| (at - x) * direction;
    let mut bottom = z;
    let mut slope = 0.0_f64;
    for &[at, ground] in surface {
        let run = distance(at);
        if run > 1e-8 && ground < z {
            bottom = bottom.min(ground);
            slope = slope.min((ground - z) / run);
        }
    }
    let mut points: Vec<_> = water.iter().copied().filter(|p| distance(p[0]) < -1e-8).collect();
    points.push([x, z]);
    if slope < 0.0 {
        points.push([x + direction * (bottom - z) / slope, bottom]);
    }
    let end = if direction > 0.0 { surface.last() } else { surface.first() }.unwrap()[0];
    if (points.last().unwrap()[0] - end).abs() > 1e-8 {
        points.push([end, bottom]);
    }
    points.sort_by(|a, b| a[0].total_cmp(&b[0]));
    points
}

pub fn level_at(line: &[XY], x: f64) -> f64 {
    interp(line, x)
}

pub fn spelled_line(points: &[XY]) -> String {
    points.iter().map(|[a, b]| format!("{a}:{b}")).collect::<Vec<_>>().join(";")
}

impl Place {
    fn handles(&self) -> Vec<Handle> {
        match self {
            Place::Line(h) => h.iter().copied().collect(),
            Place::Axis { axis, .. } => axis.iter().copied().collect(),
        }
    }

    pub fn spelled(&self, line: Handle) -> String {
        let handle = api::handle_text(line);
        match self {
            Place::Line(_) => format!("LIJN={handle}"),
            Place::Axis { station, left, right, .. } => format!("AS={handle} STATION={station} LINKS={left} RECHTS={right}"),
        }
    }
}

const PLACE_KEYS: [&str; 7] = ["ID", "LIJN", "AS", "STATION", "LINKS", "RECHTS", "PLAATS"];

fn command(opt: &CivielOptions, place: &str, replaced: &[&str], added: &str) -> String {
    let args = api::Args::of_a_line(opt.typed.as_deref().unwrap_or_default());
    let without: Vec<&str> = PLACE_KEYS.iter().chain(replaced).copied().collect();
    let options = args.spelled_without(&without);
    ["CIV_SLOPE_STABILITY", place, &options, added].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

struct Heights {
    design: Option<Tin>,
    ground: Maaiveld,
    allow_fill: bool,
}

impl Heights {
    fn design(&self, p: XY, f: f64) -> Option<f64> {
        self.design.as_ref().and_then(|t| t.height(p)).map(|z| z / f)
    }

    fn ground(&mut self, p: XY, f: f64) -> Option<f64> {
        if self.allow_fill { self.ground.height(p, f) } else { None }
    }

    fn reaches(&mut self, p: XY, f: f64) -> bool {
        if self.design(p, f).is_some() {
            return true;
        }
        match (self.ground(p, f), &self.ground) {
            (Some(_), Maaiveld::Tin(g)) => {
                let fits = |r: &HeightReference| self.design.as_ref().is_none_or(|t| !t.reference.known() || !r.known() || t.reference.agrees(r));
                g.conflict().is_ok() && g.references().resolve().is_ok_and(|r| fits(&r))
            }
            (None, Maaiveld::Bron(b)) => self.allow_fill && b.could_not_read_ground(p),
            (height, _) => height.is_some(),
        }
    }
}

pub struct Profile {
    drawn: Plan,
    asked: XY,
    points: Vec<(f64, XY)>,
    pub surface: Vec<XY>,
    on_design: usize,
    heights: Mutex<Heights>,
    notes: Map<String, Value>,
}

impl Profile {
    pub fn name(&self) -> &str {
        &self.drawn.label
    }

    pub fn line(&self) -> Handle {
        self.drawn.line
    }

    pub fn gaps(&self) -> Vec<XY> {
        let step = self.points.windows(2).map(|p| p[1].0 - p[0].0).fold(0.0, f64::max);
        self.surface.windows(2).map(|p| [p[0][0], p[1][0]]).filter(|[from, to]| to - from > 2.5 * step).collect()
    }

    pub fn gap_warning(&self) -> Option<String> {
        let gaps = self.gaps();
        let places = gaps.iter().map(|[from, to]| tf!("{} en {} m", "{} and {} m", num(*from, 1), num(*to, 1))).collect::<Vec<_>>().join(", ");
        (!gaps.is_empty()).then(|| {
            tf!(
                "Geen maaiveld tussen {places}. De doorsnede loopt daar recht overheen en de factor kan te hoog zijn.",
                "No ground between {places}. The section runs straight across it there and the factor can be too high."
            )
        })
    }

    pub fn notes(&self) -> impl Iterator<Item = &str> {
        api::notes_in(&self.notes)
    }

    pub fn ends(&self) -> XY {
        [self.surface[0][0], self.surface[self.surface.len() - 1][0]]
    }

    pub fn whole(&self) -> bool {
        self.ends() == self.asked
    }

    fn part_with_ground(&self) -> Option<String> {
        let [[from, to], [first, last]] = [self.ends(), self.asked];
        (!self.whole()).then(|| {
            tf!(
                "Alleen van {} tot {} m ligt maaiveld. De doorsnede loopt over dat deel, niet over de hele lengte van {} tot {} m.",
                "There is ground from {} to {} m only. The section covers that part, not the whole length from {} to {} m.",
                num(from, 2), num(to, 2), num(first, 2), num(last, 2)
            )
        })
    }

    fn longer(&self, side: usize, current: f64, f: f64) -> f64 {
        if self.ends()[side] != self.asked[side] {
            return current;
        }
        let furthest = ((current + 30.0).min(500.0) / STEP).floor() * STEP;
        let beyond: Vec<XY> = self.drawn.beyond(side, furthest, f).map(|(_, p)| p).collect();
        let mut heights = self.heights.lock().unwrap_or_else(|e| e.into_inner());
        let used = if let Maaiveld::Tin(g) = &heights.ground { Some(g.clone()) } else { None };
        heights.ground.load(beyond.iter().copied());
        let count = beyond.iter().take_while(|p| heights.reaches(**p, f)).count();
        if let Some(g) = used {
            heights.ground = Maaiveld::Tin(g);
        }
        current.max(count as f64 * STEP)
    }
}

pub fn sample(opt: &CivielOptions, place: &Place, source: Surface, extend: XY) -> Result<Profile, String> {
    let ctx = Ctx::new(opt)?;
    let f = ctx.f;
    let doc = crate::civiel::document(&["tin", "as"], &place.handles())?;
    let drawn = Plan::new(&ctx, &doc, place)?;
    let points = drawn.extended(extend, f);

    let design = if source == Surface::Existing { None } else { Tin::design(&doc)? };
    if source == Surface::Design && design.is_none() {
        return Err(tr("geen ontwerpoppervlak (N-…-OG-TRIANGULATIE) in de tekening", "no design surface (N-…-OG-TRIANGULATIE) in the drawing").into());
    }
    let terrains = crate::civiel::levering::Terrains::of(&doc);
    let ground = Maaiveld::find_again(&ctx, &terrains, &crate::civiel::graaf::laid_along(drawn.line)?)?;
    let allow_fill = match (&design, &ground) {
        (Some(t), Maaiveld::Bron(b)) => b.check_fill(t).is_ok(),
        _ => true,
    };
    let mut heights = Heights { design, ground, allow_fill };
    let mut surface = Vec::with_capacity(points.len());
    let mut on_design = 0usize;
    for (x, p) in &points {
        let designed = heights.design(*p, f);
        on_design += usize::from(designed.is_some());
        if let Some(z) = designed.or_else(|| heights.ground(*p, f)) {
            surface.push([*x, z]);
        }
    }
    let Heights { design, ground, .. } = &heights;
    ground.confirm()?;
    for (side, metres) in extend.into_iter().enumerate().filter(|(_, metres)| *metres > 0.0) {
        let end = drawn.points[side * (drawn.points.len() - 1)].0;
        let has_ground = |x: f64| surface.iter().any(|p| (p[0] - x).abs() < 1e-9);
        let beyond: Vec<f64> = drawn.beyond(side, metres, f).map(|(x, _)| x).collect();
        let reached = std::iter::once(&end).chain(&beyond).take_while(|x| has_ground(**x)).count();
        if reached <= beyond.len() {
            let possible = num(reached.checked_sub(2).map_or(0.0, |last| ((beyond[last] - end).abs() * 100.0 + 1e-6).floor() / 100.0), 2);
            return Err(if side == 0 {
                tf!("Verlengen aan het begin kan tot {possible} m, daarna ontbreekt maaiveld.", "The start can be lengthened by up to {possible} m, the ground stops there.")
            } else {
                tf!("Verlengen aan het einde kan tot {possible} m, daarna ontbreekt maaiveld.", "The end can be lengthened by up to {possible} m, the ground stops there.")
            });
        }
    }
    if let (Some(t), Maaiveld::Tin(_)) = (design, ground) {
        t.reference.check_against(&ground.reference())?;
    }
    if surface.len() < points.len() / 2 || surface.len() < 4 {
        return Err(ground.error().unwrap_or_else(|| match surface[..] {
            [] | [_] => tr("geen hoogtes langs de doorsnede", "no heights along the section").into(),
            [first, .., last] => tf!(
                "Minder dan de helft van de doorsnede heeft maaiveld, alleen tussen {} en {} m. Teken een kortere lijn of voeg hoogtes toe.",
                "Less than half of the section has ground, only between {} and {} m. Draw a shorter line or add heights.",
                num(first[0], 1), num(last[0], 1)
            ),
        }));
    }
    let asked = [points[0].0, points[points.len() - 1].0];
    let covered = surface[0][0]..=surface[surface.len() - 1][0];
    let points = points.into_iter().filter(|(x, _)| covered.contains(x)).collect();
    Ok(Profile { drawn, asked, points, surface, on_design, heights: Mutex::new(heights), notes: api::noted() })
}

pub struct Calculation {
    pub main: stability::Outcome,
    pub cut: stability::Cut,
    other: Option<stability::Outcome>,
    other_method: Method,
    other_same: Option<f64>,
    limits: Limits,
    pub extension: XY,
    req: Request,
    sec: Section,
    phreatic: Vec<XY>,
    profile: Arc<Profile>,
    samples: Vec<(f64, Vec<model::Band>)>,
    index: BTreeMap<String, usize>,
    sub: Subsoil,
}

impl Calculation {
    fn water_warning(&self) -> Option<String> {
        self.sec.phreatic.supporting_banks(&self.sec.surface)?;
        Some(tf!("Deze F geldt voor {}. Met water aan één kant kan F veel lager zijn.", "This F is for {}. With water on one side only it can be much lower.", outer_water(&self.sec)))
    }

    fn face_warning(&self) -> Option<&'static str> {
        let steep = |p: &[XY]| (p[1][1] - p[0][1]).abs().atan2(p[1][0] - p[0][0]).to_degrees() >= 80.0 - 1e-8;
        self.sec.surface.windows(2).any(steep).then(|| {
            tr("Bij een bijna verticale wand is de glijcirkelmethode onbetrouwbaar. Controleer de stabiliteit met een andere methode.",
               "The circular slip method is unreliable for nearly vertical faces. Check stability with another method.")
        })
    }

    pub fn warnings(&self) -> Vec<String> {
        let limits = self.limits.drawn().map(|limits| [limits].into_iter().chain(self.ends_of_the_ground()).collect::<Vec<_>>().join(" "));
        [self.profile.gap_warning(), self.face_warning().map(String::from), limits, self.water_warning()].into_iter().flatten().collect()
    }

    fn ends_of_the_ground(&self) -> impl Iterator<Item = &'static str> {
        let (limits, extension, asked) = (self.limits.ends, self.extension, self.req.extend);
        (0..2).filter(move |side| limits[*side] && extension[*side] == asked[*side] && asked[*side] < 500.0).map(|side| {
            if side == 0 {
                tr("Voor het begin van de doorsnede ligt geen aansluitend maaiveld. Voeg daar eerst hoogtes toe.", "No ground connects to the start of the section. Add heights there first.")
            } else {
                tr("Na het einde van de doorsnede ligt geen aansluitend maaiveld. Voeg daar eerst hoogtes toe.", "No ground connects to the end of the section. Add heights there first.")
            }
        })
    }

    pub fn factor_that_may_be_lower(&self) -> Option<String> {
        let too_high = self.limits.drawn().is_some() || self.profile.gap_warning().is_some();
        too_high.then(|| format!("{} ({})", self.factor(), tr("kan lager", "may be lower")))
    }

    pub fn factor(&self) -> String {
        factor(self.main.critical.f)
    }

    pub fn directions(&self) -> Option<[String; 2]> {
        let rises = |up: f64| self.sec.surface.windows(2).any(|p| (p[1][1] - p[0][1]) * up > 1e-8);
        (rises(1.0) && rises(-1.0)).then(|| [direction_factor(&self.main.left), direction_factor(&self.main.right)])
    }

    pub fn other_text(&self) -> String {
        match (self.other_same, self.other.as_ref()) {
            (Some(o), Some(m)) => {
                tf!("{} op deze cirkel {}, minimum {}", "{} on this circle {}, minimum {}", self.other_method.label(), meaningful(o), meaningful(m.critical.f))
            }
            _ => String::new(),
        }
    }
}

fn outer_water(sec: &Section) -> String {
    let level = |[lo, hi]: XY| if hi - lo < 1e-9 { nap(lo, 2) } else { format!("{}…{}", nap(lo, 2), nap(hi, 2)) };
    match (sec.phreatic.banks(&sec.surface), sec.phreatic.levels) {
        (Some([left, right]), _) => {
            tf!("buitenwater aan beide kanten, links {} m en rechts {} m", "external water on both sides, left {} m and right {} m", level(left.range), level(right.range))
        }
        (_, Some([lo, hi])) if hi - lo < 1e-9 => tf!("buitenwater {} m", "external water {} m", nap(lo, 2)),
        (_, Some([lo, hi])) => tf!("buitenwater {} tot {} m", "external water {} to {} m", nap(lo, 2), nap(hi, 2)),
        _ => tr("geen buitenwater", "no external water").to_string(),
    }
}

pub fn calculate(opt: &CivielOptions, profile: Arc<Profile>, req: Request, progress: &dyn Fn(String)) -> Result<Calculation, String> {
    let ctx = Ctx::new(opt)?;
    let (plan, surface) = (&profile.points, &profile.surface);
    let [x0, x1] = profile.ends();
    if let Some(Load { from, to, .. }) = req.load.filter(|l| l.from.max(l.to).min(x1) <= l.from.min(l.to).max(x0)) {
        return Err(tf!(
            "De bovenbelasting van {} tot {} m ligt niet op de doorsnede, die loopt van {} tot {} m.",
            "The surcharge from {} to {} m does not lie on the section, which runs from {} to {} m.",
            num(from, 2), num(to, 2), num(x0, 2), num(x1, 2)
        ));
    }
    let project: Vec<Metric> = plan.iter().map(|(_, p)| ctx.metric_at(*p)).collect();
    progress(tr("Grondopbouw van de doorsnede…", "Soil of the section…").into());
    let mut sub = super::subsoil(&ctx, &req.soil, &project, true, progress)?;
    for code in &req.estimated {
        sub.units_mut().get_mut(code).ok_or_else(|| soil::unknown_code(code))?.mark_estimated();
    }
    if let Some((code, why)) = sub.units().iter().find_map(|(code, p)| Some((code, soil::unfit_for_a_slip_circle(p.strength())?))) {
        return Err(format!("{}: {why}", soil::name(code)));
    }
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut units: Vec<soil::Params> = Vec::new();
    let mut columns: Vec<(f64, Vec<SBand>)> = Vec::new();
    let mut samples: Vec<(f64, Vec<model::Band>)> = Vec::new();
    let surf_at = |x: f64| -> f64 { interp(surface, x) };
    for (i, (x, _)) in plan.iter().enumerate() {
        if i % 2 != 0 && i + 1 != plan.len() {
            continue;
        }
        let bands = model::clip_to_surface(&sub.at(project[i]), surf_at(*x));
        let mut col = Vec::new();
        for b in &bands {
            let u = *index.entry(b.code.clone()).or_insert_with(|| {
                units.push(sub.params(&b.code));
                units.len() - 1
            });
            col.push(SBand { top: b.top, bottom: b.bottom, unit: u });
        }
        columns.push((*x, col));
        samples.push((*x, bands));
    }
    if units.is_empty() {
        return Err(tr("geen grond onder de doorsnede", "no soil under the section").into());
    }
    let zmin = surface.iter().map(|p| p[1]).fold(f64::MAX, f64::min);
    let phreatic: Vec<[f64; 2]> = match &req.phreatic {
        Phreatic::Auto => vec![[surface[0][0], zmin], [surface[surface.len() - 1][0], zmin]],
        Phreatic::Level(z) => vec![[surface[0][0], *z], [surface[surface.len() - 1][0], *z]],
        Phreatic::Points(p) => {
            let mut v: Vec<[f64; 2]> = p.iter().map(|(x, z)| [*x, *z]).collect();
            v.sort_by(|a, b| a[0].total_cmp(&b[0]));
            v
        }
    };
    let sec = Section::new(surface, columns, units, phreatic.clone(), req.load, sub.base());
    progress(tf!("Kritieke cirkel zoeken ({})…", "Searching the critical circle ({})…", req.method.label()));
    let search = Search { method: req.method, min_depth: req.min_depth, ..Search::default() };
    let other_method = if req.method == Method::Bishop { Method::Fellenius } else { Method::Bishop };
    let (main, other) = std::thread::scope(|scope| {
        let other = scope.spawn(|| stability::search(&sec, &Search { method: other_method, ..search }));
        (stability::search(&sec, &search), other.join().unwrap())
    });
    let main = main.ok_or_else(|| tr("geen geldige glijcirkel gevonden (doorsnede te kort of te vlak?)", "no valid slip circle found (section too short or too flat?)").to_string())?;
    let crit = &main.critical;
    let cut = stability::slices(&sec, &crit.circle, search.slices).ok_or("slices")?;
    let other_same = stability::factor(&cut, other_method).map(|r| r.0);
    let limits = Limits::of(crit, &sec);
    let extension = std::array::from_fn(|side| if limits.ends[side] { profile.longer(side, req.extend[side], ctx.f) } else { req.extend[side] });
    Ok(Calculation { main, cut, other, other_method, other_same, limits, extension, req, sec, phreatic, profile, samples, index, sub })
}

const TABLE_WIDTH: f64 = 190.0;

fn described(calculation: &Calculation, ctx: &Ctx) -> Vec<Vec<(f64, String)>> {
    let Calculation { main, cut, limits, req, sec, phreatic, profile, index, sub, .. } = calculation;
    let water = match &req.phreatic {
        Phreatic::Auto => tf!("freatisch vlak op het laagste maaiveld {} (aanname)", "phreatic level at the lowest ground {} (assumed)", nap(phreatic[0][1], 2)),
        Phreatic::Level(z) => tf!("freatisch vlak {}", "phreatic level {}", nap(*z, 2)),
        Phreatic::Points(_) => tr("freatische lijn opgegeven", "phreatic line given").to_string(),
    };
    let ground = if profile.on_design > 0 { tr("ontwerp- en bestaand maaiveld", "design and existing ground") } else { tr("bestaand maaiveld", "existing ground") };
    let load = match req.load {
        Some(l) => tf!("bovenbelasting {} kPa van {} tot {} m", "surcharge {} kPa from {} to {} m", num(l.q, 1), num(l.from, 2), num(l.to, 2)),
        None => tr("geen bovenbelasting", "no surcharge").into(),
    };
    let [from, to] = [profile.points.first(), profile.points.last()].map(|p| {
        let at = ctx.metric_at(p.unwrap().1);
        let [x, y] = ctx.coordinates(at);
        format!("{}, {}", num(x, 2), num(y, 2))
    });
    let length = sec.surface[sec.surface.len() - 1][0] - sec.surface[0][0];
    let mut section = tf!("doorsnede van {from} naar {to} ({} m)", "section from {from} to {to} ({} m)", num(length, 2));
    if req.extend != [0.0; 2] {
        section.push_str(&tf!(", verlengd links {} m en rechts {} m", ", lengthened left {} m and right {} m", num(req.extend[0], 2), num(req.extend[1], 2)));
    }
    let mut lines: Vec<String> = [profile.gap_warning(), limits.drawn().map(String::from), profile.part_with_ground()].into_iter().flatten().collect();
    lines.push(format!("{} · {water} · {} · {ground}", sub.describe(), outer_water(sec)));
    lines.push(format!("{} · {} {} · {} {}", calculation.other_text(), cut.slices.len(), tr("lamellen", "slices"), main.tried, tr("cirkels", "circles")));
    lines.extend(calculation.directions().map(|[left, right]| tf!("F naar links {left} · naar rechts {right}", "F sliding left {left} · sliding right {right}")));
    lines.push(format!("{} {} m · {load} · {section}", tr("minimale diepte", "minimum depth"), num(req.min_depth, 2)));
    if let Phreatic::Points(_) = &req.phreatic {
        for (i, part) in phreatic.chunks(12).enumerate() {
            let points = part.iter().map(|[x, z]| format!("{} m: {}", num(*x, 2), nap(*z, 2))).collect::<Vec<_>>().join(" · ");
            lines.push(if i == 0 { format!("{} {points}", tr("waterlijn", "water line")) } else { points });
        }
    }
    let layers: Vec<(String, &String)> = match sub {
        Subsoil::Layers { tops, .. } => tops.iter().enumerate().map(|(i, (top, code))| (if i == 0 { tr("maaiveld", "ground").into() } else { nap(*top, 2) }, code)).collect(),
        Subsoil::Model(_) | Subsoil::Nearest { .. } => index.keys().map(|code| (tr("grondmodel", "soil model").into(), code)).collect(),
    };
    let row = |cells: [String; 7]| cells.into_iter().zip([0.0, 55.0, 80.0, 102.0, 124.0, 142.0, 156.0]).map(|(text, x)| (x, text)).collect::<Vec<_>>();
    let mut out: Vec<Vec<(f64, String)>> = lines.into_iter().map(|line| vec![(0.0, line)]).collect();
    out.push(row([tr("laag", "layer"), tr("bovenkant", "top"), "γ kN/m³", "γsat kN/m³", "c' kPa", "φ' °", tr("waarden", "values")].map(String::from)));
    for (top, code) in layers {
        let p = sub.params(code);
        let origin = if p.assumed() { tr("schatting, controleren", "estimate, check") } else { tr("opgegeven", "given") };
        out.push(row([soil::name(code).into(), top, num(p.gamma, 2), num(p.gamma_sat, 2), num(p.c, 2), num(p.phi, 2), origin.into()]));
    }
    out.push(row([tr("onderkant", "base").into(), nap(sub.base(), 2), String::new(), String::new(), String::new(), String::new(), String::new()]).into_iter().filter(|(_, text)| !text.is_empty()).collect());
    out.push(vec![(0.0, disclaimer().to_string())]);
    out
}

pub fn stability_command(opt: &CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let profile = sample(opt, &req.place, req.surface, req.extend)?;
    draw(opt, &calculate(opt, profile.into(), req, progress)?)
}

pub fn draw(opt: &CivielOptions, calculation: &Calculation) -> Result<String, String> {
    calculation.profile.notes.iter().for_each(|(key, said)| api::note(key, said.clone()));
    let ctx = Ctx::new(opt)?;
    let (f, k) = (ctx.f, ctx.k);
    let Calculation { main, cut, other, other_method, other_same, limits, extension, req, sec, phreatic, profile, samples, index, sub } = calculation;
    let (plan, surface, line, where_, on_design) = (&profile.points, &profile.surface, profile.drawn.line, &profile.drawn.label, profile.on_design);
    let crit = &main.critical;
    let surf_at = |x: f64| interp(surface, x);
    let (zmin, zmax) = surface.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
    let place = profile.drawn.place.spelled(line);
    let mut along = profile.drawn.key.clone();
    if req.extend != [0.0; 2] {
        along.push_str(&format!(" {:?}", req.extend));
    }
    let asked = command(opt, &place, &[], "");
    let described = described(calculation, &ctx);
    let lift = 4.5 * (described.len() as f64 - 3.0) * k;
    let x0 = surface[0][0];
    let x1 = surface[surface.len() - 1][0];
    let c = crit.circle;
    let levels = sec.phreatic.levels;
    let ztop = (c.zc + 1.0).max(zmax + 2.0).max(main.grid_box[3]).max(levels.map_or(zmax, |l| l[1] + 1.0));
    let zbot = sub.base().max(zmin - 2.0 * (zmax - zmin) - 8.0).min(c.zc - c.r - 1.0);
    let hstep = nice_step(((ztop - zbot) / 8.0).max(0.5));
    let (zlo, zhi) = ((zbot / hstep).floor() * hstep, (ztop / hstep).ceil() * hstep);
    let (head, foot, top) = (24.0 * k, 6.0 * k, 3.0 * k);
    let size = [(head + (x1 - x0) * f + 10.0 * k).max(TABLE_WIDTH * k), foot + (zhi - zlo) * f + top + 30.0 * k + lift];
    let area = {
        let b = plan.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, (_, p)| [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]);
        match &ctx.site {
            Some(s) => {
                let r = s.drawing_rect(f);
                [b[0].min(r[0]), b[1].min(r[1]), b[2].max(r[2]), b[3].max(r[3])]
            }
            None => b,
        }
    };
    let frame = ctx.layer("AL", "PROFIELBALK", Element::G)?;
    let own = rerun::key("stabiliteit", &format!("{along} {}", rerun::question((&req.name, &req.phreatic, &req.load, req.method, req.surface, &req.soil, req.min_depth))));
    let at = req.at.or(rerun::place_of(&own, &frame.name, head)?).unwrap_or_else(|| {
        let spot = bridge::layout_spot("onder", size, area, 30.0 * k);
        [spot[0] + head, spot[1]]
    });
    let gx = |x: f64| at[0] + (x - x0) * f;
    let gy = |z: f64| at[1] + foot + (z - zlo) * f;
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let fill = ctx.layer("MO", "BODEM_BOORPROFIEL", Element::A)?;
    let bounds = ctx.layer("MO", "BODEM_BOORPROFIEL", Element::G)?;
    let circle_l = ctx.layer("MO", "BODEM", Element::G)?;
    let circle_t = ctx.layer("MO", "BODEM", Element::T)?;
    let water_l = ctx.layer("MO", "GRONDWATER", Element::G)?;
    let ground_l = ctx.layer("GW", "MAAIVELD", Element::G)?;
    let name = req.name.clone().unwrap_or_else(|| format!("{} {where_}", tr("Stabiliteit", "Stability")));
    let mut out = Out::default();
    let values = [
        ("stabiliteit", name.clone()),
        ("methode", req.method.label().into()),
        ("veiligheidsfactor", format!("{:.3}", rounded_down(crit.f))),
        ("middelpunt_x", format!("{:.2}", c.xc)),
        ("middelpunt_z", format!("{:.2}", c.zc)),
        ("straal_m", format!("{:.2}", c.r)),
        ("opdracht", asked.clone()),
    ];
    let data = bridge::whole_object_data(values)?;
    let (fx0, fx1, fy0, fy1) = (at[0] - head, gx(x1), at[1], gy(zhi) + top);
    out.put(&frame, [coloured(vec![[fx0, fy0], [fx1, fy0], [fx1, fy1], [fx0, fy1]], true, &frame, k, None, Some(&data))]);
    let mut z = zlo;
    while z <= zhi + 1e-9 {
        out.put(&frame, [coloured(vec![[at[0] - 1.5 * k, gy(z)], [at[0], gy(z)]], false, &frame, k, None, None)]);
        out.put(&frame_t, [side_text(&ctx, [at[0] - 2.5 * k, gy(z)], &nap(z, 1), 1.8, &frame_t, true)]);
        z += hstep;
    }
    let xstep = nice_step(((x1 - x0) / 10.0).max(0.5));
    let mut x = (x0 / xstep).ceil() * xstep;
    while x <= x1 + 1e-9 {
        out.put(&frame, [coloured(vec![[gx(x), gy(zlo)], [gx(x), gy(zlo) - 1.5 * k]], false, &frame, k, None, None)]);
        out.put(&frame_t, [ctx.text([gx(x), fy0 + 2.5 * k], &num(x, 0), 1.8, 0.0, &frame_t, None)]);
        x += xstep;
    }
    let colours = match sub {
        Subsoil::Layers { tops, .. } => soil::colours(tops.iter().map(|(_, code)| code)),
        Subsoil::Model(_) | Subsoil::Nearest { .. } => soil::colours(index.keys()),
    };
    for (code, ring) in band_polygons(samples) {
        let rgb = colours[code.as_str()];
        let pts: Vec<XY> = ring.iter().map(|p| [gx(p[0]), gy(p[1].max(zlo))]).collect();
        out.put(&fill, [hatch(&pts, &fill, rgb, None)]);
    }
    for line in band_boundaries(samples) {
        out.put(&bounds, [coloured(line.iter().map(|p| [gx(p[0]), gy(p[1].max(zlo))]).collect(), false, &bounds, k, Some((70, 70, 70)), None)]);
    }
    out.put(&ground_l, [coloured(surface.iter().map(|p| [gx(p[0]), gy(p[1])]).collect(), false, &ground_l, k, None, None)]);
    let mut water_line = vec![[gx(x0), gy(sec.water(x0))]];
    water_line.extend(phreatic.iter().filter(|p| x0 < p[0] && p[0] < x1).map(|p| [gx(p[0]), gy(p[1])]));
    water_line.push([gx(x1), gy(sec.water(x1))]);
    out.put(&water_l, [coloured(water_line, false, &water_l, k, Some((30, 110, 220)), None)]);
    if let Some(l) = req.load {
        let (a, b) = (l.from.min(l.to).max(x0), l.from.max(l.to).min(x1));
        let hq = 4.0 * k;
        let top: Vec<XY> = [a, b].iter().map(|x| [gx(*x), gy(surf_at(*x)) + hq]).collect();
        out.put(&circle_l, [coloured(vec![[gx(a), gy(surf_at(a))], top[0], top[1], [gx(b), gy(surf_at(b))]], false, &circle_l, k, Some((200, 60, 160)), None)]);
        let n = ((b - a) / 1.0).ceil().max(1.0) as usize;
        for i in 0..=n {
            let xx = a + (b - a) * i as f64 / n as f64;
            let (yg, xg) = (gy(surf_at(xx)), gx(xx));
            out.put(&circle_l, [coloured(vec![[xg, yg + hq], [xg, yg], [xg - 0.6 * k, yg + 1.2 * k], [xg + 0.6 * k, yg + 1.2 * k], [xg, yg]], false, &circle_l, k, Some((200, 60, 160)), None)]);
        }
        out.put(&circle_t, [ctx.text([gx((a + b) / 2.0), gy(surf_at((a + b) / 2.0)) + hq + 2.5 * k], &format!("q = {} kPa", num(l.q, 1)), 1.8, 0.0, &circle_t, None)]);
    }
    let red = Some((220, 30, 30));
    let arc: Vec<XY> = (0..=120)
        .map(|i| {
            let xx = cut.entry + (cut.exit - cut.entry) * i as f64 / 120.0;
            [gx(xx), gy(c.zc - (c.r * c.r - (xx - c.xc).powi(2)).max(0.0).sqrt())]
        })
        .collect();
    out.put(&circle_l, [coloured(arc, false, &circle_l, k, red, Some(&data))]);
    for s in cut.slices.iter().skip(1) {
        let xx = s.x - s.b / 2.0;
        let zb = c.zc - (c.r * c.r - (xx - c.xc).powi(2)).max(0.0).sqrt();
        out.put(&circle_l, [coloured(vec![[gx(xx), gy(zb)], [gx(xx), gy(surf_at(xx))]], false, &circle_l, k, Some((150, 40, 40)), None)]);
    }
    let ce = [gx(c.xc), gy(c.zc)];
    out.put(&circle_l, [coloured(vec![[ce[0] - k, ce[1]], [ce[0] + k, ce[1]]], false, &circle_l, k, red, None), coloured(vec![[ce[0], ce[1] - k], [ce[0], ce[1] + k]], false, &circle_l, k, red, None)]);
    for xx in [cut.entry, cut.exit] {
        out.put(&circle_l, [coloured(vec![ce, [gx(xx), gy(surf_at(xx))]], false, &circle_l, k, Some((230, 150, 150)), None)]);
    }
    let gb = main.grid_box;
    out.put(&circle_l, [coloured(vec![[gx(gb[0]), gy(gb[1])], [gx(gb[2]), gy(gb[1])], [gx(gb[2]), gy(gb[3])], [gx(gb[0]), gy(gb[3])]], true, &circle_l, k, Some((150, 150, 150)), None)]);
    for g in &main.grid {
        out.put(&circle_l, [coloured(vec![[gx(g[0]) - 0.2 * k, gy(g[1])], [gx(g[0]) + 0.2 * k, gy(g[1])]], false, &circle_l, k, Some((150, 150, 150)), None)]);
    }
    let may_be_lower = calculation.factor_that_may_be_lower();
    let f_and_method = format!("{} ({})", factor(crit.f), req.method.label());
    let title = format!("{name}: {}", may_be_lower.as_ref().map_or_else(|| f_and_method.clone(), |f| format!("{f} · {}", req.method.label())));
    let f_text = may_be_lower.unwrap_or(f_and_method);
    let beside_the_frame = ce[0] + 30.0 * k > fx1;
    let f_side = if beside_the_frame { -2.0 * k } else { 2.0 * k };
    out.put(&circle_t, [side_text(&ctx, [ce[0] + f_side, ce[1] + 2.0 * k], &f_text, 2.5, &circle_t, beside_the_frame)]);
    out.put(&frame_t, [side_text(&ctx, [fx0, fy1 + 20.0 * k + lift], &title, 3.5, &frame_t, false)]);
    let outer = outer_water(sec);
    let mut boundary: String = [profile.part_with_ground(), profile.gap_warning()].into_iter().flatten().map(|line| line + "\n").collect();
    boundary.push_str(&limits.warning());
    for end in calculation.ends_of_the_ground() {
        boundary.push_str(end);
        boundary.push('\n');
    }
    if *extension != req.extend {
        let longer = command(opt, &place, &["VERLENG"], &format!("VERLENG={}:{}", extension[0], extension[1]));
        boundary.push_str(&tf!("Verleng de doorsnede met:\n{longer}\n", "Lengthen the section with:\n{longer}\n"));
    }
    let mut warning = calculation.water_warning().unwrap_or_default();
    if let (Phreatic::Level(_), Some([left, right])) = (&req.phreatic, sec.phreatic.supporting_banks(surface)) {
        let one_side = |shore, direction| command(opt, &place, &["FREATISCH"], &format!("FREATISCH={}", spelled_line(&one_bank(surface, phreatic, shore, direction))));
        warning.push_str(&tf!(
            " Reken dat door met een van deze regels ({}). Ze nemen aan dat het grondwater in een rechte lijn zakt naar het laagste maaiveld aan de andere kant. Hoger grondwater kan F verlagen.\nAlleen links\n{}\nAlleen rechts\n{}",
            " To calculate that, run one of these lines ({}). They assume groundwater falling in a straight line to the lowest ground on the other side. Higher groundwater can lower F.\nLeft only\n{}\nRight only\n{}",
            profile.drawn.left_is(), one_side(left.shore, 1.0), one_side(right.shore, -1.0)
        ));
    }
    if !warning.is_empty() {
        warning.push('\n');
    }
    let gaps = profile.gaps();
    if !gaps.is_empty() {
        api::note("ground_gaps", serde_json::json!(gaps));
    }
    api::note("section_limits", serde_json::json!({"left": limits.ends[0], "right": limits.ends[1], "base": limits.base, "extension": extension}));
    let other_text = calculation.other_text();
    for (i, cells) in described.iter().enumerate() {
        for (x, text) in cells {
            out.put(&frame_t, [side_text(&ctx, [fx0 + x * k, fy1 + (14.0 - 4.5 * i as f64) * k + lift], text, 1.8, &frame_t, false)]);
        }
    }
    let older = unrecorded_results()?;
    let handles = rerun::replace_each(&name, vec![(own, out)])?;
    let mut codes = vec![String::new(); sec.units.len()];
    for (c, i) in index {
        codes[*i] = c.clone();
    }
    let unit_json: serde_json::Map<String, serde_json::Value> = index.iter().map(|(c, i)| (c.clone(), serde_json::to_value(&sec.units[*i]).unwrap_or_default())).collect();
    api::note("method", req.method.label());
    api::note("factor_of_safety", crit.f);
    api::note("critical_circle", serde_json::json!({"xc": c.xc, "zc": c.zc, "r": c.r, "entry_x": cut.entry, "exit_x": cut.exit, "direction": crit.direction}));
    api::note("other_method", serde_json::json!({"method": other_method.label(), "on_critical_circle": other_same, "minimum": other.as_ref().map(|o| o.critical.f), "circle": other.as_ref().map(|o| o.critical.circle)}));
    api::note("slices", serde_json::to_value(&cut.slices).unwrap_or_default());
    api::note("slice_units", codes);
    api::note("units", serde_json::Value::Object(unit_json));
    api::note("surface", serde_json::to_value(&surface).unwrap_or_default());
    api::note("external_water", serde_json::json!({"levels": sec.phreatic.levels, "on_critical_circle": cut.water, "submerged": cut.submerged}));
    api::note("phreatic", serde_json::to_value(&phreatic).unwrap_or_default());
    api::note("load", serde_json::to_value(req.load).unwrap_or_default());
    api::note("soil", sub.describe());
    api::note("grid", serde_json::to_value(&main.grid).unwrap_or_default());
    api::note("grid_box", serde_json::to_value(main.grid_box).unwrap_or_default());
    api::note("circles_tried", main.tried);
    api::note("on_design_surface", on_design);
    api::note("place", serde_json::json!([at[0], at[1]]));
    api::note("extent", serde_json::json!([fx0, fy0, fx1, fy1 + 24.0 * k + lift]));
    api::note("handles", handles.iter().map(|h| api::handle_text(*h)).collect::<Vec<_>>());
    api::note("disclaimer", disclaimer());
    if let Subsoil::Model(m) = sub {
        api::note("soil_model", m.name.clone());
    }
    api::note("slip_to_left", serde_json::json!(main.left));
    api::note("slip_to_right", serde_json::json!(main.right));
    let directions = calculation.directions().map(|[left, right]| tf!(" · F naar links {left}, naar rechts {right}", " · F sliding left {left}, sliding right {right}")).unwrap_or_default();
    let water_note = if warning.is_empty() { format!("{outer} · ") } else { String::new() };
    if let Some(steep) = calculation.face_warning() {
        warning.push_str(steep);
        warning.push('\n');
    }
    api::note("command", asked);
    Ok(format!(
        "{boundary}{warning}{title}{directions} — {} {} {}, {} {} {}; {water_note}{} · {} {}. {}{}",
        tr("cirkel middelpunt", "circle centre"),
        num(c.xc, 1),
        nap(c.zc, 1),
        tr("straal", "radius"),
        num(c.r, 1),
        "m",
        other_text,
        handles.len(),
        tr("elementen", "entities"),
        disclaimer(),
        older
    ))
}

const OLDER_IN_REPLY: usize = 3;

fn results_without_a_record() -> Result<Vec<(String, String)>, String> {
    let recorded: std::collections::HashSet<Handle> = rerun::runs("stabiliteit").into_iter().flat_map(|(_, handles)| handles).collect();
    let frames = crate::bridge::query(serde_json::json!({"type": "LWPOLYLINE", "xdata_app": crate::bridge::XDATA_APP, "layer": "*PROFIELBALK*"}))?;
    Ok(frames
        .iter()
        .filter(|e| !recorded.contains(&e.common().handle))
        .filter_map(|e| {
            let EntityType::LwPolyline(frame) = e else { return None };
            let name = data_value(e, "stabiliteit")?;
            let [x0, y0, x1, y1] = frame.vertices.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, v| {
                [b[0].min(v.location.x), b[1].min(v.location.y), b[2].max(v.location.x), b[3].max(v.location.y)]
            });
            let f = data_value(e, "veiligheidsfactor").and_then(|f| f.parse().ok()).map_or_else(|| "F ?".into(), factor);
            Some((format!("{name}: {f}"), format!("ZOOM W {x0:.0},{y0:.0} {x1:.0},{:.0}", y1 + (y1 - y0) / 4.0)))
        })
        .collect())
}

pub fn older_results() -> Vec<String> {
    results_without_a_record().unwrap_or_default().into_iter().map(|(result, _)| result).collect()
}

fn unrecorded_results() -> Result<String, String> {
    let older = results_without_a_record()?;
    if older.is_empty() {
        return Ok(String::new());
    }
    api::note("eerdere_niet_herkend", older.iter().map(|(result, view)| serde_json::json!({"resultaat": result, "zoom": view})).collect::<Vec<_>>());
    let mut lines = vec![tr(
        "Nog in de tekening en niet vervangen, want getekend met versie 2026.52.3 of ouder of gekopieerd. Kijk of dit bij deze berekening hoort en wis het dan zelf:",
        "Still in the drawing and not replaced, because it was drawn with version 2026.52.3 or older or copied. See whether it belongs to this calculation, and erase it yourself if so:",
    ).to_string()];
    lines.extend(older.iter().take(OLDER_IN_REPLY).map(|(result, view)| format!("{result}\n{view}")));
    if older.len() > OLDER_IN_REPLY {
        lines.push(tf!("En nog {}.", "And {} more.", older.len() - OLDER_IN_REPLY));
    }
    Ok(format!("\n{}", lines.join("\n")))
}

fn direction_factor(trial: &Option<stability::Trial>) -> String {
    trial.as_ref().map_or_else(|| tr("geen cirkel gevonden", "no circle found").into(), |t| {
        tf!("{} van {} tot {} m", "{} at {} to {} m", meaningful(t.f), num(t.entry, 1), num(t.exit, 1))
    })
}

fn rounded_down(f: f64) -> f64 {
    (f * 1000.0 + 1e-6).floor() / 1000.0
}

fn meaningful(f: f64) -> String {
    if f > 10.0 { tr("boven 10", "above 10").into() } else { num(rounded_down(f), 3) }
}

fn factor(f: f64) -> String {
    format!("F {}{}", if f > 10.0 { "" } else { "= " }, meaningful(f))
}

fn interp(line: &[[f64; 2]], x: f64) -> f64 {
    if x <= line[0][0] {
        return line[0][1];
    }
    if x >= line[line.len() - 1][0] {
        return line[line.len() - 1][1];
    }
    line.windows(2)
        .find(|w| x >= w[0][0] && x <= w[1][0])
        .map(|w| {
            let d = w[1][0] - w[0][0];
            if d.abs() < 1e-12 { w[1][1] } else { w[0][1] + (w[1][1] - w[0][1]) * (x - w[0][0]) / d }
        })
        .unwrap_or(line[0][1])
}
