use std::collections::BTreeMap;

use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};

use super::model::{self, Subsoil};
use crate::civiel::stationing::{same_up_to, Typed};
use super::stability::{self, Load, Method, SBand, Search, Section};
use super::{band_boundaries, band_polygons, coloured, disclaimer, hatch, num, side_text, soil, tf, SoilArgs};
use crate::civiel::as_profiel::{self, Alignment};
use crate::civiel::terrein::Tin;
use crate::civiel::{api, data_value, nice_step, record, rerun, Ctx, Maaiveld, Out};
use crate::gis::crs::XY;
use crate::gis::site::Metric;
use crate::hoogte::nap;
use crate::lang::tr;
use crate::nlcs::Element;

#[derive(Clone, Debug)]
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

pub struct Request {
    pub place: Place,
    pub extend: XY,
    pub phreatic: Phreatic,
    pub load: Option<Load>,
    pub method: Method,
    pub surface: Surface,
    pub soil: SoilArgs,
    pub min_depth: f64,
    pub at: Option<XY>,
    pub name: Option<String>,
}

const STEP: f64 = 0.25;

struct AtStation {
    key: String,
    typed: String,
    down: bool,
}

struct Plan {
    points: Vec<(f64, XY)>,
    directions: XY,
    line: Handle,
    label: String,
    station: Option<AtStation>,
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
                Ok(Self { points, directions, line, label, station: None })
            }
            Place::Axis { axis, station, left, right } => {
                let (al, line, _) = as_profiel::axis(doc, *axis)?;
                let stations = al.stationing(f);
                let along = stations.distance(*station)?;
                let again = if stations.has_equations() { stations.typed(along) } else { station.number.to_string() };
                let s = (along * f).clamp(0.0, al.length());
                let (p, dir) = al.at(s);
                let n = count(left + right);
                let points = (0..=n).map(|i| {
                    let d = -left + (left + right) * i as f64 / n as f64;
                    (d, [p[0] + dir.sin() * d * f, p[1] - dir.cos() * d * f])
                }).collect();
                let label = format!("{} {}", if al.name.is_empty() { tr("as", "axis") } else { al.name.as_str() }, stations.shown(along));
                Ok(Self { points, directions: [dir - std::f64::consts::FRAC_PI_2; 2], line, label, station: Some(AtStation { key: if stations.has_equations() { key_by_place(along) } else { key_by_number(stations.raw(along)) }, typed: again, down: stations.counts_down(along) }) })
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

fn one_bank(surface: &[XY], water: &[XY], [x, z]: XY, direction: f64) -> String {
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
    points.iter().map(|[a, b]| format!("{a}:{b}")).collect::<Vec<_>>().join(";")
}

pub fn stability_command(opt: &crate::civiel::CivielOptions, req: Request, progress: &dyn Fn(String)) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let (f, k) = (ctx.f, ctx.k);
    let extra: Vec<Handle> = match &req.place {
        Place::Line(h) => h.iter().copied().collect(),
        Place::Axis { axis, .. } => axis.iter().copied().collect(),
    };
    let doc = crate::civiel::document(&["tin", "as"], &extra)?;
    let drawn = Plan::new(&ctx, &doc, &req.place)?;
    let plan = &drawn.extended(req.extend, f);
    let (line, where_) = (drawn.line, &drawn.label);
    let handle = api::handle_text(line);
    let (mut along, place) = match (&req.place, &drawn.station) {
        (Place::Axis { left, right, .. }, Some(AtStation { key, typed, .. })) => (format!("{handle} {key} {left:.3} {right:.3}"), format!("AS={handle} STATION={typed} LINKS={left} RECHTS={right}")),
        _ => (handle.clone(), format!("LIJN={handle}")),
    };
    if req.extend != [0.0; 2] {
        along.push_str(&format!(" {:?}", req.extend));
    }
    let design = if req.surface == Surface::Existing { None } else { Tin::design(&doc)? };
    if req.surface == Surface::Design && design.is_none() {
        return Err(tr("geen ontwerpoppervlak (N-…-OG-TRIANGULATIE) in de tekening", "no design surface (N-…-OG-TRIANGULATIE) in the drawing").into());
    }
    let terrains = crate::civiel::levering::Terrains::of(&doc);
    let mut ground = Maaiveld::find_again(&ctx, &terrains, &crate::civiel::graaf::laid_along(line)?)?;
    let allow_fill = match (&design, &ground) {
        (Some(t), Maaiveld::Bron(b)) => b.check_fill(t).is_ok(),
        _ => true,
    };
    let mut surface = Vec::with_capacity(plan.len());
    let mut on_design = 0usize;
    for (x, p) in plan {
        let d = design.as_ref().and_then(|t| t.height(*p)).map(|z| z / f);
        if d.is_some() {
            on_design += 1;
        }
        if let Some(z) = d.or_else(|| if allow_fill { ground.height(*p, f) } else { None }) {
            surface.push([*x, z]);
        }
    }
    ground.confirm()?;
    for (side, metres) in req.extend.into_iter().enumerate().filter(|(_, metres)| *metres > 0.0) {
        let end = drawn.points[side * (drawn.points.len() - 1)].0;
        let from_end = |x: f64| if side == 0 { x <= end } else { x >= end };
        if surface.iter().filter(|p| from_end(p[0])).count() <= drawn.beyond(side, metres, f).count() {
            return Err(if side == 0 {
                tr("het maaiveld loopt vanaf het begin van de lijn niet zonder gat door tot de gevraagde lengte", "the ground does not run without a gap from the start of the line to the requested length")
            } else {
                tr("het maaiveld loopt vanaf het einde van de lijn niet zonder gat door tot de gevraagde lengte", "the ground does not run without a gap from the end of the line to the requested length")
            }.into());
        }
    }
    if let (Some(t), Maaiveld::Tin(_)) = (&design, &ground) {
        t.reference.check_against(&ground.reference())?;
    }
    if surface.len() < plan.len() / 2 || surface.len() < 4 {
        return Err(ground.error().unwrap_or_else(|| tr("geen hoogtes langs de doorsnede", "no heights along the section").into()));
    }
    let project: Vec<Metric> = plan.iter().map(|(_, p)| ctx.metric_at(*p)).collect();
    progress(tr("Grondopbouw van de doorsnede…", "Soil of the section…").into());
    let sub = super::subsoil(&ctx, &req.soil, &project, true, progress)?;
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut units: Vec<soil::Params> = Vec::new();
    let mut columns: Vec<(f64, Vec<SBand>)> = Vec::new();
    let mut samples: Vec<(f64, Vec<model::Band>)> = Vec::new();
    let surf_at = |x: f64| -> f64 { interp(&surface, x) };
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
    let (zmin, zmax) = surface.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p[1]), a.1.max(p[1])));
    let phreatic: Vec<[f64; 2]> = match &req.phreatic {
        Phreatic::Auto => vec![[surface[0][0], zmin], [surface[surface.len() - 1][0], zmin]],
        Phreatic::Level(z) => vec![[surface[0][0], *z], [surface[surface.len() - 1][0], *z]],
        Phreatic::Points(p) => {
            let mut v: Vec<[f64; 2]> = p.iter().map(|(x, z)| [*x, *z]).collect();
            v.sort_by(|a, b| a[0].total_cmp(&b[0]));
            v
        }
    };
    let sec = Section::new(&surface, columns, units.clone(), phreatic.clone(), req.load, sub.base());
    progress(tf!("Kritieke cirkel zoeken ({})…", "Searching the critical circle ({})…", req.method.label()));
    let search = Search { method: req.method, min_depth: req.min_depth, ..Search::default() };
    let other_method = if req.method == Method::Bishop { Method::Fellenius } else { Method::Bishop };
    let (main, other) = std::thread::scope(|scope| {
        let other = scope.spawn(|| stability::search(&sec, &Search { method: other_method, ..search }));
        (stability::search(&sec, &search), other.join().unwrap())
    });
    let main = main.ok_or_else(|| tr("geen geldige glijcirkel gevonden (doorsnede te kort of te vlak?)", "no valid slip circle found (section too short or too flat?)").to_string())?;
    let crit = main.critical.clone();
    let cut = stability::slices(&sec, &crit.circle, search.slices).ok_or("slices")?;
    let other_same = stability::factor(&cut, other_method).map(|r| r.0);
    let limits = Limits::of(&crit, &sec);
    let gap_warning = gap_warning(plan, &surface);
    let lift = 4.5 * k * (usize::from(limits.drawn().is_some()) + usize::from(gap_warning.is_some())) as f64;
    let x0 = surface[0][0];
    let x1 = surface[surface.len() - 1][0];
    let c = crit.circle;
    let levels = sec.phreatic.levels;
    let ztop = (c.zc + 1.0).max(zmax + 2.0).max(main.grid_box[3]).max(levels.map_or(zmax, |l| l[1] + 1.0));
    let zbot = sub.base().max(zmin - 2.0 * (zmax - zmin) - 8.0).min(c.zc - c.r - 1.0);
    let hstep = nice_step(((ztop - zbot) / 8.0).max(0.5));
    let (zlo, zhi) = ((zbot / hstep).floor() * hstep, (ztop / hstep).ceil() * hstep);
    let head = 24.0 * k;
    let size = [head + (x1 - x0) * f + 10.0 * k, (zhi - zlo) * f + 30.0 * k + lift];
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
        let spot = crate::bridge::layout_spot("onder", size, area, 30.0 * k);
        [spot[0] + head, spot[1]]
    });
    let gx = |x: f64| at[0] + (x - x0) * f;
    let gy = |z: f64| at[1] + (z - zlo) * f;
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let fill = ctx.layer("MO", "BODEM_BOORPROFIEL", Element::A)?;
    let bounds = ctx.layer("MO", "BODEM_BOORPROFIEL", Element::G)?;
    let circle_l = ctx.layer("MO", "BODEM", Element::G)?;
    let circle_t = ctx.layer("MO", "BODEM", Element::T)?;
    let water_l = ctx.layer("MO", "GRONDWATER", Element::G)?;
    let ground_l = ctx.layer("GW", "MAAIVELD", Element::G)?;
    let name = req.name.clone().unwrap_or_else(|| format!("{} {where_}", tr("Stabiliteit", "Stability")));
    let mut out = Out::default();
    let data = record(&[
        ("stabiliteit", name.clone()),
        ("methode", req.method.label().into()),
        ("veiligheidsfactor", format!("{:.3}", crit.f)),
        ("middelpunt_x", format!("{:.2}", c.xc)),
        ("middelpunt_z", format!("{:.2}", c.zc)),
        ("straal_m", format!("{:.2}", c.r)),
    ]);
    let (fx0, fx1, fy0, fy1) = (at[0] - head, gx(x1), at[1], gy(zhi));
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
        out.put(&frame, [coloured(vec![[gx(x), fy0], [gx(x), fy0 + 1.5 * k]], false, &frame, k, None, None)]);
        out.put(&frame_t, [ctx.text([gx(x), fy0 + 3.5 * k], &num(x, 0), 1.8, 0.0, &frame_t, None)]);
        x += xstep;
    }
    for (code, ring) in band_polygons(&samples) {
        let rgb = soil::row(&code).map(|r| r.rgb()).unwrap_or((210, 210, 210));
        let pts: Vec<XY> = ring.iter().map(|p| [gx(p[0]), gy(p[1].max(zlo))]).collect();
        out.put(&fill, [hatch(&pts, &fill, rgb, None)]);
    }
    for line in band_boundaries(&samples) {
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
    let f_text = format!("{} ({})", factor(crit.f), req.method.label());
    out.put(&circle_t, [side_text(&ctx, [ce[0] + 2.0 * k, ce[1] + 2.0 * k], &f_text, 2.5, &circle_t, false)]);
    let title = format!("{name}: {} ({})", factor(crit.f), req.method.label());
    out.put(&frame_t, [side_text(&ctx, [fx0, fy1 + 20.0 * k + lift], &title, 3.5, &frame_t, false)]);
    let water_text = match &req.phreatic {
        Phreatic::Auto => tf!("freatisch vlak op het laagste maaiveld {} (aanname)", "phreatic level at the lowest ground {} (assumed)", nap(zmin, 2)),
        Phreatic::Level(z) => tf!("freatisch vlak {}", "phreatic level {}", nap(*z, 2)),
        Phreatic::Points(_) => tr("freatische lijn opgegeven", "phreatic line given").to_string(),
    };
    let mut outer = match levels {
        Some([lo, hi]) if hi - lo < 1e-9 => tf!("buitenwater {} m", "external water {} m", nap(lo, 2)),
        Some([lo, hi]) => tf!("buitenwater {} tot {} m", "external water {} to {} m", nap(lo, 2), nap(hi, 2)),
        None => tr("geen buitenwater", "no external water").to_string(),
    };
    let mut warning = String::new();
    let banks = sec.phreatic.banks(&surface);
    if let Some([left, right]) = &banks {
        let level = |[lo, hi]: XY| if hi - lo < 1e-9 { nap(lo, 2) } else { format!("{}…{}", nap(lo, 2), nap(hi, 2)) };
        outer = tf!("buitenwater aan beide kanten, links {} m en rechts {} m", "external water on both sides, left {} m and right {} m", level(left.range), level(right.range));
    }
    if let (Phreatic::Level(_), Some([left, right])) = (&req.phreatic, banks) {
        let args = api::Args::of_a_line(opt.typed.as_deref().unwrap_or_default());
        let options = args.spelled_without(&["ID", "FREATISCH", "LIJN", "AS", "STATION", "LINKS", "RECHTS", "PLAATS"]);
        let command = |shore, direction| format!("CIV_SLOPE_STABILITY {place} {options} FREATISCH={}", one_bank(&surface, &phreatic, shore, direction));
        let origin = match req.place {
            Place::Line(_) => tr("links is het begin van je lijn", "left is the start of your line"),
            Place::Axis { .. } if drawn.station.as_ref().is_some_and(|at| at.down) => tr("kijk in de richting van aflopende kilometrering", "look in the direction of decreasing station"),
            Place::Axis { .. } => tr("kijk in de richting van oplopende kilometrering", "look in the direction of increasing station"),
        };
        warning = tf!(
            "Deze F geldt voor {}. Met water aan één kant kan F veel lager zijn. Reken dat door met een van deze regels ({origin}). Ze nemen aan dat het grondwater in een rechte lijn zakt naar het laagste maaiveld aan de andere kant. Hoger grondwater kan F verlagen.\nAlleen links\n{}\nAlleen rechts\n{}\n",
            "This F is for {}. With water on one side only it can be much lower. To calculate that, run one of these lines ({origin}). They assume groundwater falling in a straight line to the lowest ground on the other side. Higher groundwater can lower F.\nLeft only\n{}\nRight only\n{}\n",
            outer, command(left.shore, 1.0), command(right.shore, -1.0)
        );
    }
    let mut boundary = gap_warning.iter().map(|gap| format!("{gap}\n")).collect::<String>() + &limits.warning();
    let mut extend = req.extend;
    let used = if let Maaiveld::Tin(g) = &ground { Some(g.clone()) } else { None };
    for side in (0..2).filter(|side| limits.ends[*side]) {
        let whole = surface[side * (surface.len() - 1)][0] == plan[side * (plan.len() - 1)].0;
        let furthest = ((extend[side] + 30.0).min(500.0) / STEP).floor() * STEP;
        let beyond: Vec<XY> = drawn.beyond(side, furthest, f).map(|(_, p)| p).collect();
        if let Some(g) = &used {
            ground = Maaiveld::Tin(g.clone());
        }
        ground.load(beyond.iter().copied());
        let covered = |p: &&XY| {
            design.as_ref().and_then(|t| t.height(**p)).is_some()
                || allow_fill && match (ground.height(**p, f), &ground) {
                    (Some(_), Maaiveld::Tin(g)) => g.conflict().is_ok() && g.references().resolve().is_ok_and(|r| design.as_ref().is_none_or(|t| !t.reference.known() || !r.known() || t.reference.agrees(&r))),
                    (None, Maaiveld::Bron(b)) => b.could_not_read_ground(**p),
                    (height, _) => height.is_some(),
                }
        };
        let available = if whole { beyond.iter().take_while(covered).count() as f64 * STEP } else { 0.0 };
        if available > extend[side] {
            extend[side] = available;
        } else if extend[side] < 500.0 {
            boundary.push_str(if side == 0 {
                tr("Voor het begin van de doorsnede ligt geen aansluitend maaiveld. Voeg daar eerst hoogtes toe.\n", "No ground connects to the start of the section. Add heights there first.\n")
            } else {
                tr("Na het einde van de doorsnede ligt geen aansluitend maaiveld. Voeg daar eerst hoogtes toe.\n", "No ground connects to the end of the section. Add heights there first.\n")
            });
        }
    }
    if extend != req.extend {
        let args = api::Args::of_a_line(opt.typed.as_deref().unwrap_or_default());
        let options = args.spelled_without(&["ID", "VERLENG", "LIJN", "AS", "STATION", "LINKS", "RECHTS", "PLAATS"]);
        boundary.push_str(&tf!("Verleng de doorsnede met:\nCIV_SLOPE_STABILITY {place} {options} VERLENG={}:{}\n",
                               "Lengthen the section with:\nCIV_SLOPE_STABILITY {place} {options} VERLENG={}:{}\n", extend[0], extend[1]));
    }
    api::note("section_limits", serde_json::json!({"left": limits.ends[0], "right": limits.ends[1], "base": limits.base, "extension": extend}));
    let other_text = match (other_same, other.as_ref()) {
        (Some(o), Some(m)) => tf!("{} op deze cirkel {}, minimum {}", "{} on this circle {}, minimum {}", other_method.label(), meaningful(o, 2), meaningful(m.critical.f, 2)),
        _ => String::new(),
    };
    let mut notes = vec![
        format!("{} · {water_text} · {outer} · {}", sub.describe(), if on_design > 0 { tr("ontwerp- en bestaand maaiveld", "design and existing ground") } else { tr("bestaand maaiveld", "existing ground") }),
        format!("{} · {} {} · {} {}", other_text, cut.slices.len(), tr("lamellen", "slices"), main.tried, tr("cirkels", "circles")),
        disclaimer().to_string(),
    ];
    notes.splice(0..0, gap_warning.into_iter().chain(limits.drawn().map(String::from)));
    for (i, n) in notes.iter().enumerate() {
        out.put(&frame_t, [side_text(&ctx, [fx0, fy1 + (14.0 - 4.5 * i as f64) * k + lift], n, 1.8, &frame_t, false)]);
    }
    let older = unrecorded_results()?;
    let handles = rerun::replace_each(&name, vec![(own, out)])?;
    let mut codes = vec![String::new(); units.len()];
    for (c, i) in &index {
        codes[*i] = c.clone();
    }
    let unit_json: serde_json::Map<String, serde_json::Value> = index.iter().map(|(c, i)| (c.clone(), serde_json::to_value(&units[*i]).unwrap_or_default())).collect();
    api::note("method", req.method.label());
    api::note("factor_of_safety", crit.f);
    api::note("critical_circle", serde_json::json!({"xc": c.xc, "zc": c.zc, "r": c.r, "entry_x": cut.entry, "exit_x": cut.exit, "direction": crit.direction}));
    api::note("other_method", serde_json::json!({"method": other_method.label(), "on_critical_circle": other_same, "minimum": other.as_ref().map(|o| o.critical.f), "circle": other.as_ref().map(|o| o.critical.circle)}));
    api::note("slices", serde_json::to_value(&cut.slices).unwrap_or_default());
    api::note("slice_units", codes);
    api::note("units", serde_json::Value::Object(unit_json));
    api::note("surface", serde_json::to_value(&surface).unwrap_or_default());
    api::note("external_water", serde_json::json!({"levels": levels, "on_critical_circle": cut.water, "submerged": cut.submerged}));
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
    if let Subsoil::Model(m) = &sub {
        api::note("soil_model", m.name.clone());
    }
    api::note("slip_to_left", serde_json::json!(main.left));
    api::note("slip_to_right", serde_json::json!(main.right));
    let mut directions = String::new();
    if sec.surface.windows(2).any(|p| p[0][1] + 1e-8 < p[1][1]) && sec.surface.windows(2).any(|p| p[0][1] > p[1][1] + 1e-8) {
        directions = tf!(" · F naar links {}, naar rechts {}", " · F sliding left {}, sliding right {}", direction_factor(&main.left), direction_factor(&main.right));
    }
    let water_note = if warning.is_empty() { format!("{outer} · ") } else { String::new() };
    if sec.surface.windows(2).any(|p| (p[1][1] - p[0][1]).abs().atan2(p[1][0] - p[0][0]).to_degrees() >= 80.0 - 1e-8) {
        warning.push_str(tr(
            "Bij een bijna verticale wand is de glijcirkelmethode onbetrouwbaar. Controleer de stabiliteit met een andere methode.\n",
            "The circular slip method is unreliable for nearly vertical faces. Check stability with another method.\n",
        ));
    }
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

fn gap_warning(plan: &[(f64, XY)], surface: &[XY]) -> Option<String> {
    let step = plan.windows(2).map(|p| p[1].0 - p[0].0).fold(0.0, f64::max);
    let gaps: Vec<XY> = surface.windows(2).map(|p| [p[0][0], p[1][0]]).filter(|[from, to]| to - from > 2.5 * step).collect();
    if gaps.is_empty() {
        return None;
    }
    api::note("ground_gaps", serde_json::json!(gaps));
    let places = gaps.iter().map(|[from, to]| tf!("{} en {} m", "{} and {} m", num(*from, 1), num(*to, 1))).collect::<Vec<_>>().join(", ");
    Some(tf!(
        "Geen maaiveld tussen {places}. De doorsnede loopt daar recht overheen en de factor kan te hoog zijn.",
        "No ground between {places}. The section runs straight across it there and the factor can be too high."
    ))
}

const OLDER_IN_REPLY: usize = 3;

fn unrecorded_results() -> Result<String, String> {
    let recorded: std::collections::HashSet<Handle> = rerun::runs("stabiliteit").into_iter().flat_map(|(_, handles)| handles).collect();
    let frames = crate::bridge::query(serde_json::json!({"type": "LWPOLYLINE", "xdata_app": crate::bridge::XDATA_APP, "layer": "*PROFIELBALK*"}))?;
    let older: Vec<(String, String)> = frames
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
        .collect();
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
    trial.as_ref().map_or_else(|| tr("geen cirkel gevonden", "no circle found").into(), |t| meaningful(t.f, 3))
}

fn meaningful(f: f64, decimals: usize) -> String {
    if f > 10.0 { tr("boven 10", "above 10").into() } else { num(f, decimals) }
}

fn factor(f: f64) -> String {
    format!("F {}{}", if f > 10.0 { "" } else { "= " }, meaningful(f, 2))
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
