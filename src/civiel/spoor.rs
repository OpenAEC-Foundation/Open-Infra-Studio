use std::collections::BTreeMap;
use std::f64::consts::PI;

use ocs_plugin_api::host::codec::entities::{TextHorizontalAlignment, TextVerticalAlignment};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, Handle};
use serde::Deserialize;

use super::as_profiel::{self, Along, Alignment, AxisInput, Kind, Seg};
use super::ontwerpcriteria::Value;
use super::stationing::Spot;
use super::{record, Ctx, Out};
use crate::lang::DecimalMark;
use crate::gis::crs::XY;
use crate::nlcs::{Element, LayerSpec};
use crate::object_data::pieces;

const TABLE: &str = include_str!("../../assets/criteria/spoor.json");

#[derive(Clone, Debug, Deserialize)]
pub struct CantRules {
    pub factor: Value,
    pub d_max: Value,
    pub i_max: Value,
    #[serde(default)]
    pub e_max: Option<Value>,
    pub helling_max: Value,
    #[serde(default)]
    pub dddt_max: Option<Value>,
    #[serde(default)]
    pub didt_max: Option<Value>,
    #[serde(default = "five")]
    pub afronding: f64,
}

fn five() -> f64 {
    5.0
}

#[derive(Clone, Debug, Deserialize)]
pub struct Turnout {
    pub id: String,
    pub n: f64,
    pub r: Value,
    #[serde(default)]
    pub a: Option<Value>,
    #[serde(default)]
    pub b: Option<Value>,
    #[serde(default)]
    pub v_afbuigend: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RailTable {
    pub naam: String,
    pub verkanting: CantRules,
    pub spoorafstand: Value,
    pub wissels: Vec<Turnout>,
    pub bronnen: BTreeMap<String, String>,
}

impl RailTable {
    pub fn load() -> RailTable {
        serde_json::from_str(TABLE).expect("assets/criteria/spoor.json")
    }

    pub fn cite(&self, v: &Value) -> String {
        let src = self.bronnen.get(&v.bron).cloned().unwrap_or_else(|| v.bron.clone());
        if v.schatting { format!("{src} ({})", crate::lang::tr("schatting", "estimate")) } else { src }
    }

    pub fn turnout(&self, id: &str) -> Option<&Turnout> {
        let id = id.trim().replace(' ', "");
        self.wissels.iter().find(|t| t.id.eq_ignore_ascii_case(&id) || t.id.trim_start_matches("1:") == id)
    }
}

pub fn equilibrium_cant(factor: f64, v: f64, r: f64) -> f64 {
    if r <= 0.0 { 0.0 } else { factor * v * v / r }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CurveCant {
    pub s0: f64,
    pub s1: f64,
    pub r: f64,
    pub left: bool,
    pub d_eq: f64,
    pub d: f64,
    pub i: f64,
    pub e: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ramp {
    pub s0: f64,
    pub s1: f64,
    pub d0: f64,
    pub d1: f64,
    pub gradient: f64,
    pub dddt: f64,
    pub didt: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Breach {
    pub s0: f64,
    pub s1: f64,
    pub check: &'static str,
    pub value: f64,
    pub limit: f64,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CantSeg {
    pub s0: f64,
    pub len: f64,
    pub d0: f64,
    pub d1: f64,
    pub side: f64,
}

pub const RAIL_HEAD_DISTANCE: f64 = 1.5;

#[derive(Clone, Debug, Default)]
pub struct CantPlan {
    pub curves: Vec<CurveCant>,
    pub ramps: Vec<Ramp>,
    pub segments: Vec<CantSeg>,
    pub line: Vec<(f64, f64, f64)>,
    pub breaches: Vec<Breach>,
}

pub fn cant_plan(al: &Alignment, f: f64, v: f64, vmin: Option<f64>, given: &[f64], t: &RailTable) -> CantPlan {
    let rules = &t.verkanting;
    let c = rules.factor.v;
    let starts = al.seg_starts();
    let mut plan = CantPlan::default();
    let mut seg_cant: Vec<Option<f64>> = vec![None; al.segs.len()];
    let mut n_curve = 0;
    for (i, seg) in al.segs.iter().enumerate() {
        let Seg::Arc { r, sweep, .. } = seg else { continue };
        let r_m = r / f;
        let d_eq = equilibrium_cant(c, v, r_m);
        let d = match given.get(n_curve).or(given.last()) {
            Some(d) => *d,
            None => {
                let mut d = d_eq.min(rules.d_max.v);
                if let (Some(vm), Some(e)) = (vmin, &rules.e_max) {
                    d = d.min(equilibrium_cant(c, vm, r_m) + e.v);
                }
                let step = rules.afronding.max(1.0);
                ((d / step).round() * step).clamp(0.0, rules.d_max.v)
            }
        };
        n_curve += 1;
        seg_cant[i] = Some(d);
        let (s0, s1) = (starts[i] / f, (starts[i] + seg.length()) / f);
        let e = vmin.map(|vm| d - equilibrium_cant(c, vm, r_m));
        let cc = CurveCant { s0, s1, r: r_m, left: *sweep > 0.0, d_eq, d, i: d_eq - d, e };
        let mut breach = |check, value: f64, lim: &Value| {
            if value > lim.v + 1e-9 {
                plan.breaches.push(Breach { s0, s1, check, value, limit: lim.v, source: t.cite(lim) });
            }
        };
        breach("verkanting", d, &rules.d_max);
        breach("tekort", cc.i, &rules.i_max);
        if let (Some(e), Some(lim)) = (cc.e, &rules.e_max) {
            breach("overschot", e, lim);
        }
        let straight = |j: Option<usize>| j.and_then(|j| al.segs.get(j)).is_some_and(|s| matches!(s, Seg::Line { .. }));
        if d > 0.0 && (straight(i.checked_sub(1)) || straight(Some(i + 1)) || i == 0 || i + 1 == al.segs.len()) {
            plan.breaches.push(Breach { s0, s1, check: "geen_overgangsboog", value: d, limit: 0.0, source: t.cite(&rules.helling_max) });
        }
        plan.curves.push(cc);
    }
    let cant_end = |i: usize, at_start: bool| -> f64 {
        match &al.segs[i] {
            Seg::Arc { .. } => seg_cant[i].unwrap_or(0.0),
            Seg::Line { .. } => 0.0,
            Seg::Spiral { k0, k1, .. } => {
                let (k, j) = if at_start { (*k0, i.checked_sub(1)) } else { (*k1, Some(i + 1)) };
                if k.abs() < 1e-12 {
                    return 0.0;
                }
                match j.and_then(|j| seg_cant.get(j).copied().flatten()) {
                    Some(d) => d,
                    None => equilibrium_cant(c, v, 1.0 / (k.abs() * f)).min(rules.d_max.v),
                }
            }
        }
    };
    for (i, seg) in al.segs.iter().enumerate() {
        let (s0, len) = (starts[i] / f, seg.length() / f);
        let (d0, d1) = (cant_end(i, true), cant_end(i, false));
        let (ka, kb) = (seg.curvature(0.0), seg.curvature(seg.length()));
        let side = if ka.abs() > kb.abs() { ka.signum() } else if kb != 0.0 { kb.signum() } else { 0.0 };
        plan.segments.push(CantSeg { s0, len, d0, d1, side });
        let eq = |s_local: f64| equilibrium_cant(c, v, 1.0 / seg.curvature(s_local * f).abs().max(1e-300) / f);
        let n = if matches!(seg, Seg::Spiral { .. }) { 8 } else { 1 };
        for j in 0..=n {
            let u = j as f64 / n as f64;
            plan.line.push((s0 + u * len, d0 + (d1 - d0) * u, eq(u * len)));
        }
        if let Seg::Spiral { .. } = seg {
            if (d1 - d0).abs() < 1e-9 || len <= 0.0 {
                continue;
            }
            let gradient = (d1 - d0).abs() / len;
            let (i0, i1) = (eq(0.0) - d0, eq(len) - d1);
            let ramp = Ramp { s0, s1: s0 + len, d0, d1, gradient, dddt: gradient * v / 3.6, didt: (i1 - i0).abs() / len * v / 3.6 };
            let mut breach = |check, value: f64, lim: &Option<Value>| {
                if let Some(lim) = lim {
                    if value > lim.v + 1e-9 {
                        plan.breaches.push(Breach { s0, s1: s0 + len, check, value, limit: lim.v, source: t.cite(lim) });
                    }
                }
            };
            breach("helling", ramp.gradient, &Some(rules.helling_max.clone()));
            breach("dddt", ramp.dddt, &rules.dddt_max);
            breach("didt", ramp.didt, &rules.didt_max);
            plan.ramps.push(ramp);
        }
    }
    plan.line.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    plan.breaches.sort_by(|a, b| a.s0.total_cmp(&b.s0));
    plan
}

pub fn cant_segments(al: &Alignment, f: f64, speed_kmh: f64, cant: &str) -> Vec<CantSeg> {
    let given = millimetres(cant);
    let segments = cant_plan(al, f, speed_kmh, None, &given, &RailTable::load()).segments;
    if given.is_empty() && segments.iter().all(|s| s.d0 == 0.0 && s.d1 == 0.0) {
        return Vec::new();
    }
    segments
}

pub fn turnout_track(main: &Alignment, s: f64, t: &Turnout, left: bool, forward: bool, extra: f64, f: f64) -> Result<(Alignment, [XY; 3]), String> {
    if t.n <= 0.0 || t.r.v <= 0.0 {
        return Err(crate::lang::tr_format!("wissel {}: geen geldige geometrie", "turnout {}: no valid geometry", t.id));
    }
    let (p0, mut dir) = main.at(s);
    if !forward {
        dir += PI;
    }
    let side = if left { 1.0 } else { -1.0 };
    let alpha = (1.0 / t.n).atan();
    let r = t.r.v * f;
    let tangent = r * (alpha / 2.0).tan();
    let a = t.a.as_ref().map(|a| a.v * f).unwrap_or(tangent).max(tangent);
    let b = t.b.as_ref().map(|b| b.v * f).unwrap_or(tangent).max(tangent);
    let u = [dir.cos(), dir.sin()];
    let lead = a - tangent;
    let mut segs = Vec::new();
    let mut at = p0;
    if lead > 1e-9 {
        at = [p0[0] + u[0] * lead, p0[1] + u[1] * lead];
        segs.push(Seg::Line { a: p0, b: at });
    }
    let c = [at[0] - dir.sin() * r * side, at[1] + dir.cos() * r * side];
    let arc = Seg::Arc { c, r, a0: (at[1] - c[1]).atan2(at[0] - c[0]), sweep: side * alpha };
    let (arc_end, out_dir) = arc.at(arc.length());
    segs.push(arc);
    let ms = [p0[0] + u[0] * a, p0[1] + u[1] * a];
    let we = [ms[0] + out_dir.cos() * b, ms[1] + out_dir.sin() * b];
    let tail = b - tangent + extra.max(0.0);
    if tail > 1e-9 {
        segs.push(Seg::Line { a: arc_end, b: [arc_end[0] + out_dir.cos() * tail, arc_end[1] + out_dir.sin() * tail] });
    }
    Ok((Alignment { name: String::new(), start: 0.0, segs, equations: Default::default() }, [p0, ms, we]))
}

fn nl() -> bool {
    crate::lang::current() == crate::lang::Lang::Nl
}

fn tx(nl_text: String, en_text: String) -> String {
    if nl() { nl_text } else { en_text }
}

fn comma(v: f64, d: usize) -> String {
    format!("{v:.d$}").with_decimal_mark()
}

fn aligned(mut t: EntityType, h: TextHorizontalAlignment, v: TextVerticalAlignment) -> EntityType {
    if let EntityType::Text(tx) = &mut t {
        tx.horizontal_alignment = h;
        tx.vertical_alignment = v;
    }
    t
}

fn breach_text(b: &Breach) -> String {
    let (v, l) = (comma(b.value, 0), comma(b.limit, 0));
    let (vd, ld) = (comma(b.value, 2), comma(b.limit, 2));
    match b.check {
        "verkanting" => tx(format!("verkanting {v} mm > {l} mm"), format!("cant {v} mm > {l} mm")),
        "tekort" => tx(format!("tekort aan verkanting {v} mm > {l} mm"), format!("cant deficiency {v} mm > {l} mm")),
        "overschot" => tx(format!("overschot aan verkanting {v} mm > {l} mm"), format!("cant excess {v} mm > {l} mm")),
        "helling" => tx(format!("verkantingshelling {vd} mm/m > {ld} mm/m"), format!("cant gradient {vd} mm/m > {ld} mm/m")),
        "dddt" => tx(format!("verkantingsverandering {v} mm/s > {l} mm/s"), format!("rate of cant change {v} mm/s > {l} mm/s")),
        "didt" => tx(format!("verandering tekort {v} mm/s > {l} mm/s"), format!("rate of cant deficiency change {v} mm/s > {l} mm/s")),
        _ => tx(format!("verkanting {v} mm zonder overgangsboog"), format!("cant {v} mm without a transition curve")),
    }
}

pub struct RailRequest {
    pub input: AxisInput,
    pub name: Option<String>,
    pub start: Option<f64>,
    pub v: Option<f64>,
    pub vmin: Option<f64>,
    pub cant: Option<Vec<f64>>,
    pub status: Option<crate::nlcs::Status>,
    pub tracks: Option<usize>,
    pub distance: Option<f64>,
    pub diagram: Option<XY>,
}

#[derive(Default)]
struct CantBefore {
    applied: String,
    given: Option<Vec<f64>>,
    given_in_part: bool,
    vmin: Option<f64>,
}

pub const CANT_GIVEN: &str = "verkanting_invoer";
pub const CANT_APPLIED: &str = "verkanting_mm";

fn lost_a_part(track: &EntityType, key: &str) -> bool {
    pieces::pieces_left_of(track, key) > 0 || super::data_value(track, key).is_some_and(|text| pieces::cut_by_an_older_version(key, &text))
}

pub fn why_its_cant_is_left_out(track: &EntityType) -> Option<String> {
    lost_a_part(track, CANT_APPLIED).then(|| crate::lang::tr_format!(
        "De verkanting van spoor {} ({}) is weggelaten: er kunnen waarden ontbreken, want een oudere versie bewaarde er hooguit 255 tekens van. Maak het spoor opnieuw met CIV_TRACK, met VERKANTING= als je de verkanting zelf had gegeven",
        "The cant of track {} ({}) was left out: values can be missing, because an older version kept at most 255 characters of them. Make the track again with CIV_TRACK, with VERKANTING= if you had given the cant yourself",
        super::data_value(track, "as").unwrap_or_default(), super::api::handle_text(track.common().handle)
    ))
}

impl CantBefore {
    fn of(track: &EntityType) -> CantBefore {
        let given_in_part = lost_a_part(track, CANT_GIVEN);
        CantBefore {
            applied: super::data_value(track, CANT_APPLIED).unwrap_or_default(),
            given: super::data_value(track, CANT_GIVEN).map(|given| if given_in_part { Vec::new() } else { millimetres(&given) }),
            given_in_part,
            vmin: super::data_value(track, "vmin_kmh").and_then(|v| v.parse().ok()),
        }
    }

    fn given_for(&self, curves: usize) -> Vec<f64> {
        let given = self.given.clone().unwrap_or_default();
        let fits = given.len() == 1 || given.len() == curves || curves == 0 || curves == millimetres(&self.applied).len();
        if fits { given } else { Vec::new() }
    }

    fn told(&self, applied: &str, curves: usize) -> String {
        let shown = |cant: &str| cant.trim_end_matches(';').replace(';', "; ").with_decimal_mark();
        match &self.given {
            _ if curves == 0 => String::new(),
            _ if self.given_in_part => crate::lang::tr_format!(
                " De verkanting die je eerder gaf is niet gebruikt: er kunnen waarden ontbreken, want een oudere versie bewaarde er hooguit 255 tekens van. Hij is nu berekend: {} mm. Geef hem opnieuw met VERKANTING=.",
                " The cant you gave earlier was not used: values can be missing, because an older version kept at most 255 characters of them. It is now calculated: {} mm. Give it again with VERKANTING=.",
                shown(applied)
            ),
            None if self.applied.is_empty() || self.applied == applied => String::new(),
            None => crate::lang::tr_format!(
                " De verkanting was {} mm en is nu {} mm, berekend uit snelheid en straal. Had je hem zelf gegeven, geef dan opnieuw VERKANTING={}.",
                " The cant was {} mm and is now {} mm, calculated from speed and radius. If you had given it yourself, give VERKANTING={} again.",
                shown(&self.applied), shown(applied), self.applied
            ),
            Some(given) if given.is_empty() => String::new(),
            Some(given) if self.given_for(curves).is_empty() => crate::lang::tr_format!(
                " De verkanting die je eerder gaf ({} mm) past niet op {curves} bogen en is nu berekend: {} mm. Met VERKANTING= geef je hem per boog.",
                " The cant you gave earlier ({} mm) does not fit {curves} curves and is now calculated: {} mm. VERKANTING= sets it per curve.",
                shown(&joined(given)), shown(applied)
            ),
            Some(given) => crate::lang::tr_format!(
                " De verkanting die je eerder gaf ({} mm) blijft; met VERKANTING=AUTO wordt hij berekend.",
                " The cant you gave earlier ({} mm) is kept; VERKANTING=AUTO calculates it.",
                shown(&joined(given))
            ),
        }
    }
}

fn millimetres(cant: &str) -> Vec<f64> {
    cant.split(';').filter_map(|t| t.trim().replace(',', ".").parse().ok()).collect()
}

fn joined(cant: &[f64]) -> String {
    cant.iter().map(f64::to_string).collect::<Vec<_>>().join(";")
}

pub fn track(opt: &super::CivielOptions, req: RailRequest) -> Result<String, String> {
    let table = RailTable::load();
    let doc = super::document(&["as"], &req.input.line.into_iter().collect::<Vec<_>>())?;
    let (mut al, from) = req.input.read(&doc, Kind::Track, req.name.as_deref(), req.status)?;
    let mut opt = opt.clone();
    if let Some(track) = from.existing() {
        opt.nlcs.status = Kind::Track.status_kept(track, req.status)?.unwrap_or(opt.nlcs.status);
    }
    let ctx = Ctx::new(&opt)?;
    let line = from.drawn_line().map(|line| line.common().handle);
    let along = from.kept_as_drawn().map(|track| track.common().handle);
    let name_given = req.name.is_some();
    if let Some(n) = req.name {
        al.name = n;
    }
    let (f, k) = (ctx.f, ctx.k);
    let axis = ctx.layer("AM", "AS_SPOOR_TREIN", Element::G)?;
    let axis_t = ctx.layer("AM", "AS_SPOOR_TREIN", Element::T)?;
    let track_name = |e: &EntityType| super::data_value(e, "spoor").filter(|_| super::data_value(e, "verschuiving_m").is_none());
    let numbers = |e: &EntityType| track_name(e).and_then(|name| ["Spoor ", "Track "].iter().find_map(|word| name.strip_prefix(word)?.parse::<usize>().ok()));
    let mut tracks = rail_axes(&doc, &axis);
    let next = tracks.iter().filter_map(|(_, e)| numbers(e)).max().unwrap_or(0) + 1;
    let earlier = match from.existing() {
        Some(track) => {
            let h = track.common().handle;
            let taken = tracks.iter().find(|((other, _), e)| name_given && *other != h && track_name(track).as_ref() != Some(&al.name) && track_name(e).as_ref() == Some(&al.name));
            if let Some(((other, _), _)) = taken {
                return Err(as_profiel::name_taken(&al.name, *other));
            }
            Alignment::from_entity(track).map(|before| ((h, before), track.clone()))
        }
        None => {
            let numbered = |(_, e): &Drawn| numbers(e).is_some();
            let may_be = |track: &Drawn| if al.name.is_empty() { numbered(track) } else { track_name(&track.1).as_ref() == Some(&al.name) };
            let same_place = |((_, before), _): &Drawn| before.same_line(&al, SAME_PLACE_M * f);
            let from_this_line = line.map(|h| drawn_from("spoor", h)).unwrap_or_default();
            let the_only_one = name_given && tracks.iter().filter(|track| may_be(track)).count() == 1;
            let same = tracks.iter().position(|track| may_be(track) && from_this_line.contains(&track.0.0))
                .or_else(|| tracks.iter().position(|track| may_be(track) && same_place(track)))
                .or_else(|| tracks.iter().position(|track| the_only_one && may_be(track)))
                .or_else(|| tracks.iter().position(|track| numbered(track) && same_place(track)));
            same.map(|at| tracks.swap_remove(at))
        }
    };
    if al.name.is_empty() {
        al.name = earlier.as_ref().and_then(|(_, e)| track_name(e)).unwrap_or_else(|| format!("{} {next}", crate::lang::tr("Spoor", "Track")));
    }
    al.start = as_profiel::start_station(req.start, &al, earlier.as_ref().map(|((_, before), _)| before));
    let dropped = super::stationing::settle(&mut al, earlier.as_ref().map(|((_, before), _)| before).or(from.before()), f);
    let stations = al.stationing(f);
    let name_before = earlier.as_ref().and_then(|(_, e)| track_name(e));
    let speed_before = earlier.as_ref().and_then(|(_, e)| super::data_value(e, "snelheid_kmh")?.parse::<f64>().ok());
    let speed = req.v.or(speed_before).unwrap_or(100.0);
    let cant_before = earlier.as_ref().map(|(_, e)| CantBefore::of(e)).unwrap_or_default();
    let curves = al.segs.iter().filter(|seg| matches!(seg, Seg::Arc { .. })).count();
    let vmin = req.vmin.or(cant_before.vmin);
    let cant_given = req.cant.clone().unwrap_or_else(|| cant_before.given_for(curves));
    let plan = cant_plan(&al, f, speed, vmin, &cant_given, &table);
    let beside: Vec<EntityType> = match &earlier {
        Some(((h, _), _)) => crate::bridge::entities(&super::rerun::drawn(&as_profiel::axis_run(*h)))?.into_iter().flatten().filter(|e| super::data_value(e, "verschuiving_m").is_some()).collect(),
        None => Vec::new(),
    };
    let tracks = req.tracks.unwrap_or(1 + beside.len());
    let distance_before = beside.iter().filter_map(|e| super::data_value(e, "verschuiving_m")?.parse::<f64>().ok()).min_by(|a, b| a.abs().total_cmp(&b.abs()));
    let distance = req.distance.or(distance_before).unwrap_or(table.spoorafstand.v);
    let mut out = Out::default();
    let cant_text = pieces::complete(CANT_APPLIED, plan.curves.iter().map(|c| format!("{:.0}", c.d)).collect::<Vec<_>>().join(";"));
    let about_cant = if req.cant.is_none() { cant_before.told(&cant_text, curves) } else { String::new() };
    let data = vec![
        ("spoor".to_string(), al.name.clone()),
        ("snelheid_kmh".to_string(), format!("{speed}")),
        (CANT_APPLIED.to_string(), cant_text),
        (CANT_GIVEN.to_string(), if cant_given.is_empty() { "berekend".to_string() } else { pieces::complete(CANT_GIVEN, joined(&cant_given)) }),
        ("vmin_kmh".to_string(), vmin.map(|v| v.to_string()).unwrap_or_default()),
        ("spoorafstand_m".to_string(), format!("{distance:.3}")),
    ];
    let in_its_pieces = al.clone().in_the_pieces_of(earlier.as_ref().map(|(_, line)| line));
    as_profiel::draw_axis(&ctx, &in_its_pieces, &axis, &axis_t, along.is_none(), &data, &mut out)?;
    for c in &plan.curves {
        let (p, dir) = al.at((c.s0 + c.s1) / 2.0 * f);
        let side = if c.left { -1.0 } else { 1.0 };
        let at = [p[0] - dir.sin() * side * 6.0 * k, p[1] + dir.cos() * side * 6.0 * k];
        let mut label = format!("D = {} mm · Deq = {} · I = {}", comma(c.d, 0), comma(c.d_eq, 0), comma(c.i, 0));
        if let Some(e) = c.e {
            label.push_str(&format!(" · E = {}", comma(e, 0)));
        }
        out.put(&axis_t, [ctx.text(at, &label, 1.8, crate::emit::readable(dir), &axis_t, None)]);
    }
    let mut parallel = 0;
    for n in 1..tracks {
        let d = distance * n as f64;
        let Some(lw) = al.offset_polyline(d * f) else { continue };
        let pd = record(&[("spoor", format!("{} {}", al.name, n + 1)), ("as", al.name.clone()), ("verschuiving_m", format!("{d:.3}"))]);
        let mut e = EntityType::LwPolyline(lw);
        let cm = e.common_mut();
        cm.layer = axis.name.clone();
        cm.color = ocs_plugin_api::host::codec::Color::ByLayer;
        cm.linetype_scale = k;
        cm.extended_data.add_record(pd);
        out.put(&axis, [e]);
        let (p, dir) = al.at(0.0);
        let at = [p[0] + dir.sin() * d * f - dir.cos() * 2.0 * k, p[1] - dir.cos() * d * f - dir.sin() * 2.0 * k];
        let label = tx(format!("spoor {} ({} m)", n + 1, comma(d.abs(), 2)), format!("track {} ({} m)", n + 1, comma(d.abs(), 2)));
        let t = ctx.text(at, &label, 1.8, crate::emit::readable(dir), &axis_t, None);
        out.put(&axis_t, [aligned(t, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        parallel += 1;
    }
    let named = earlier.as_ref().filter(|_| along.is_some()).map(|(_, line)| as_profiel::with_name_and_start(line, &al, &data)).transpose()?.flatten();
    let diagram_run = |axis: Option<Handle>| super::rerun::key("verkantingsdiagram", &axis.map(super::api::handle_text).unwrap_or_default());
    let diagram = |run: &str, at: Option<XY>| {
        let mut band = Out::default();
        let at = cant_diagram(&ctx, &al, &plan, speed, &table, at, run, &mut band)?;
        Ok::<_, String>((at, band))
    };
    let (laid, at, band_handles) = crate::bridge::with_import_undo(&al.name, || {
        const ANYWHERE: XY = [0.0, 0.0];
        let standing = earlier.as_ref().map(|((h, _), _)| [super::rerun::drawn(&as_profiel::axis_run(*h)), super::rerun::drawn(&diagram_run(Some(*h)))].concat()).unwrap_or_default();
        let (_, band) = diagram(&diagram_run(along), Some(ANYWHERE))?;
        let drawn_on = out.counts().into_iter().chain(band.counts()).filter(|(_, count)| *count > 0).map(|(layer, _)| layer);
        let changed = crate::bridge::entities(&standing)?.into_iter().flatten().chain(named.clone()).map(|e| e.common().layer.clone());
        crate::bridge::refuse_locked(&al.name, &drawn_on.chain(changed).collect::<Vec<_>>())?;
        let was_track = |((h, _), line): &Drawn| along.is_none() || !super::rerun::drawn(&as_profiel::axis_run(*h)).is_empty() || line.common().layer == axis.name && track_name(line).is_some();
        let (revised, old) = earlier.filter(was_track).map(|(revised, old)| (Some(revised), Some(old))).unwrap_or_default();
        let laid = as_profiel::lay(&ctx, &al.name, (&axis, &axis_t), revised.as_ref(), old.as_ref(), along.map(|line| Along { line, changed: None }), out)?;
        if let (Some(line), Some(h)) = (from.drawn_line(), laid.axis) {
            as_profiel::remember_line(line, h);
        }
        let run = diagram_run(laid.axis);
        let (at, band) = diagram(&run, req.diagram)?;
        let handles = super::rerun::replace_each(&format!("{} {}", crate::lang::tr("Verkantingsdiagram", "Cant diagram"), al.name), vec![(run, band)])?;
        crate::bridge::update_drawn(&al.name, named.into_iter().collect())?;
        Ok((laid, at, handles))
    })?;
    if let Some(h) = laid.axis {
        super::api::note("as", super::api::handle_text(h));
    }
    if let Some(h) = band_handles.first() {
        super::api::note("diagram", super::api::handle_text(*h));
    }
    let len = al.length() / f;
    super::api::note("naam", al.name.clone());
    super::api::note("lengte_m", len);
    super::api::note("snelheid_kmh", speed);
    super::api::note("spoorafstand_m", distance);
    super::api::note("sporen", 1 + parallel);
    super::api::note("diagram_plaats", serde_json::json!([at[0], at[1]]));
    super::api::note(
        "bogen",
        plan.curves
            .iter()
            .map(|c| stations.beside(serde_json::json!({"station": al.start + c.s0, "eindstation": al.start + c.s1, "r_m": c.r, "deq_mm": c.d_eq, "d_mm": c.d, "tekort_mm": c.i, "overschot_mm": c.e}), &[("station", c.s0), ("eindstation", c.s1)]))
            .collect::<Vec<_>>(),
    );
    super::api::note(
        "overgangen",
        plan.ramps
            .iter()
            .map(|r| stations.beside(serde_json::json!({"station": al.start + r.s0, "eindstation": al.start + r.s1, "van_mm": r.d0, "tot_mm": r.d1, "helling_mm_per_m": r.gradient, "dddt_mm_per_s": r.dddt, "didt_mm_per_s": r.didt}), &[("station", r.s0), ("eindstation", r.s1)]))
            .collect::<Vec<_>>(),
    );
    super::api::note(
        "overtredingen",
        plan.breaches
            .iter()
            .map(|b| stations.beside(serde_json::json!({"station": al.start + b.s0, "eindstation": al.start + b.s1, "toets": b.check, "waarde": b.value, "grens": b.limit, "tekst": breach_text(b), "bron": b.source}), &[("station", b.s0), ("eindstation", b.s1)]))
            .collect::<Vec<_>>(),
    );
    let problems = if plan.breaches.is_empty() {
        crate::lang::tr("binnen de grenzen", "within the limits").to_string()
    } else {
        plan.breaches.iter().take(6).map(|b| format!("{} {}", stations.shown(b.s0), breach_text(b))).collect::<Vec<_>>().join("; ")
    };
    let n = laid.handles.len() + band_handles.len();
    let revised = laid.axis.filter(|_| laid.changed).map(|h| as_profiel::revised_note(h, &al.name, name_before.as_deref(), true, None, laid.unmatched)).unwrap_or_default();
    let after = format!("{revised}{dropped}{about_cant}");
    Ok(tx(
        format!("{}: {} m, V = {} km/h, {} bogen ({problems}), {} spo(o)r(en) — {n} elementen.{after}", al.name, comma(len, 2), speed, plan.curves.len(), 1 + parallel),
        format!("{}: {} m, V = {} km/h, {} curves ({problems}), {} track(s) — {n} entities.{after}", al.name, comma(len, 2), speed, plan.curves.len(), 1 + parallel),
    ))
}

type Drawn = ((Handle, Alignment), EntityType);

const SAME_PLACE_M: f64 = 0.01;

fn rail_axes(doc: &CadDocument, axis: &LayerSpec) -> Vec<Drawn> {
    doc.model_space_entities()
        .filter(|e| e.common().layer == axis.name)
        .filter_map(|e| Some(((e.common().handle, Alignment::from_entity(e)?), e.clone())))
        .collect()
}

fn made_from(tool: &str, line: Handle, name: &str) -> String {
    super::rerun::key(tool, &format!("{} {name}", super::api::handle_text(line)))
}

fn drawn_from(tool: &str, line: Handle) -> Vec<Handle> {
    let own = made_from(tool, line, "");
    super::rerun::runs(tool).into_iter().filter(|(run, _)| run.starts_with(&own)).flat_map(|(_, handles)| handles).collect()
}

#[allow(clippy::too_many_arguments)]
fn cant_diagram(ctx: &Ctx, al: &Alignment, plan: &CantPlan, v: f64, t: &RailTable, at: Option<XY>, run: &str, out: &mut Out) -> Result<XY, String> {
    let (f, k) = (ctx.f, ctx.k);
    let len = al.length();
    let top_mm = plan.line.iter().map(|p| p.1.max(p.2)).fold(t.verkanting.d_max.v, f64::max);
    let step_mm = super::nice_step(top_mm / 4.0);
    let top_mm = (top_mm / step_mm).ceil() * step_mm;
    let scale = 0.25 * k;
    let row = 10.0 * k;
    let head = 30.0 * k;
    let height = row + top_mm * scale;
    let frame = ctx.layer("AL", "PROFIELBALK", Element::G)?;
    let at = at.or(super::rerun::place_of(run, &frame.name, head)?).unwrap_or_else(|| {
        let spot = crate::bridge::layout_spot("onder", [head + len + 10.0 * k, height + 16.0 * k], as_profiel::clear_area(ctx, al), 30.0 * k);
        [spot[0] + head, spot[1]]
    });
    let frame_t = ctx.layer("AL", "PROFIELBALK", Element::T)?;
    let cant = ctx.layer("VH", "VERKANTING", Element::G)?;
    let tp = ctx.layer("AM", "TANGENTPUNT", Element::G)?;
    let pl = |pts: Vec<XY>, spec: &LayerSpec| crate::emit::polylines(&[(pts, false)], &spec.name, k, None);
    let gx = |s_m: f64| at[0] + s_m * f;
    let gy = |d: f64| at[1] + row + d * scale;
    let (x0, x1, y0, y1) = (at[0] - head, gx(len / f), at[1], gy(top_mm));
    let data = record(&[("verkantingsdiagram", al.name.clone()), ("as", al.name.clone()), ("schaal_mm", format!("{scale}"))]);
    out.put(&frame, crate::emit::polylines(&[(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], true)], &frame.name, k, Some(&data)));
    out.put(&frame, pl(vec![[x0, y0 + row], [x1, y0 + row]], &frame));
    out.put(&frame, pl(vec![[at[0], y0], [at[0], y1]], &frame));
    let mut d = 0.0;
    while d <= top_mm + 1e-9 {
        if d > 1e-9 {
            out.put(&frame, pl(vec![[at[0], gy(d)], [x1, gy(d)]], &frame));
        }
        let tt = ctx.text([at[0] - 2.0 * k, gy(d)], &format!("{d:.0}"), 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Right, TextVerticalAlignment::Middle)]);
        d += step_mm;
    }
    let tt = ctx.text([x0 + 2.0 * k, y0 + row / 2.0], crate::lang::tr("Stationering", "Stationing"), 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let tt = ctx.text([x0 + 2.0 * k, (gy(0.0) + y1) / 2.0], crate::lang::tr("Verkanting (mm)", "Cant (mm)"), 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    out.put(&frame, pl(plan.line.iter().map(|p| [gx(p.0), gy(p.2.min(top_mm))]).collect(), &frame));
    out.put(&cant, pl(plan.line.iter().map(|p| [gx(p.0), gy(p.1)]).collect(), &cant));
    let stations = al.stationing(f);
    for m in al.marks() {
        let x = gx(m.s / f);
        out.put(&tp, pl(vec![[x, y0], [x, y1]], &tp));
        let tt = ctx.text([x - 1.0 * k, y0 + row / 2.0], &stations.shown(m.s / f), 1.8, PI / 2.0, &frame_t, None);
        out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Center, TextVerticalAlignment::Bottom)]);
    }
    for c in &plan.curves {
        let tt = ctx.text([gx((c.s0 + c.s1) / 2.0), gy(c.d) + 2.0 * k], &format!("D {} · Deq {} · I {}", comma(c.d, 0), comma(c.d_eq, 0), comma(c.i, 0)), 1.8, 0.0, &frame_t, None);
        out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Center, TextVerticalAlignment::Bottom)]);
    }
    let title = tx(format!("Verkantingsdiagram {} — V = {} km/h", al.name, v), format!("Cant diagram {} — V = {} km/h", al.name, v));
    let tt = ctx.text([x0, y1 + 8.0 * k], &title, 3.5, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    let sub = tx(
        format!("Deq = {} · V² / R (dunne lijn); toegepaste verkanting (dikke lijn), lineair over de overgangsbogen", comma(t.verkanting.factor.v, 1)),
        format!("Deq = {} · V² / R (thin line); applied cant (thick line), linear along the transition curves", comma(t.verkanting.factor.v, 1)),
    );
    let tt = ctx.text([x0, y1 + 3.5 * k], &sub, 1.8, 0.0, &frame_t, None);
    out.put(&frame_t, [aligned(tt, TextHorizontalAlignment::Left, TextVerticalAlignment::Middle)]);
    Ok(at)
}

#[allow(clippy::too_many_arguments)]
pub fn turnout(opt: &super::CivielOptions, main_h: Option<Handle>, at: Spot, kind: &str, left: bool, forward: bool, extra: f64, name: Option<String>) -> Result<String, String> {
    let ctx = Ctx::new(opt)?;
    let table = RailTable::load();
    let t = table.turnout(kind).ok_or_else(|| {
        let ids = table.wissels.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", ");
        tx(format!("onbekend wisseltype {kind}; kies {ids}"), format!("unknown turnout type {kind}; choose {ids}"))
    })?;
    let doc = super::document(&["as"], &main_h.into_iter().collect::<Vec<_>>())?;
    let (main, main_h, _) = as_profiel::axis(&doc, main_h)?;
    let f = ctx.f;
    let stations = main.stationing(f);
    let along = stations.distance_to(at)?;
    let (s, at_station) = (along * f, stations.raw(along));
    let shown = stations.shown(along);
    if s < -1e-6 || s > main.length() + 1e-6 {
        return Err(tx(
            format!("station {} ligt niet op {} ({} – {})", shown, main.name, stations.shown(0.0), stations.shown(main.length() / f)),
            format!("station {} is not on {} ({} – {})", shown, main.name, stations.shown(0.0), stations.shown(main.length() / f)),
        ));
    }
    let (mut track, [wb, ms, we]) = turnout_track(&main, s, t, left, forward, extra * f, f)?;
    let k = ctx.k;
    let axis = ctx.layer("AM", "AS_SPOOR_TREIN", Element::G)?;
    let axis_t = ctx.layer("AM", "AS_SPOOR_TREIN", Element::T)?;
    let zijde = if left { "links" } else { "rechts" };
    let (_, main_dir) = main.at(s);
    let has = |e: &EntityType, key: &str, value: &str| super::data_value(e, key).as_deref() == Some(value);
    let number = |e: &EntityType| super::data_value(e, "wissel").and_then(|name| name.strip_prefix('W')?.parse::<usize>().ok());
    let mut turnouts = rail_axes(&doc, &axis);
    let next = turnouts.iter().filter_map(|(_, e)| number(e)).max().unwrap_or(0) + 1;
    let numbered = |(_, e): &Drawn| number(e).is_some();
    let may_be = |turnout: &Drawn| name.as_deref().map_or_else(|| numbered(turnout), |name| has(&turnout.1, "wissel", name));
    let on_this_track = drawn_from("wissel", main_h);
    let same_number = |e: &EntityType| match super::data_value(e, "wisselbegin_m") {
        Some(distance) => distance == format!("{along:.3}"),
        None => !stations.has_equations() && has(e, "wisselbegin_station", &format!("{at_station:.3}")),
    };
    let same_choice = |((_, al), e): &Drawn| name.is_some()
        || same_number(e) && has(e, "zijde", zijde) && ((al.at(0.0).1 - main_dir).cos() > 0.0) == forward;
    let same_place = |((_, al), e): &Drawn| {
        let ((was, was_dir), (now, dir)) = (al.at(0.0), track.at(0.0));
        has(e, "zijde", zijde) && (was[0] - now[0]).hypot(was[1] - now[1]) <= SAME_PLACE_M * f && (was_dir - dir).cos() > 0.0
    };
    let same = turnouts.iter().position(|turnout| may_be(turnout) && on_this_track.contains(&turnout.0.0) && same_choice(turnout))
        .or_else(|| turnouts.iter().position(|turnout| may_be(turnout) && same_place(turnout)))
        .or_else(|| turnouts.iter().position(|turnout| numbered(turnout) && same_place(turnout)));
    let earlier = same.map(|at| turnouts.swap_remove(at));
    let wname = name.or_else(|| super::data_value(&earlier.as_ref()?.1, "wissel")).unwrap_or_else(|| format!("W{next}"));
    track.name = format!("{wname} {}", crate::lang::tr("afbuigend", "diverging"));
    track.start = stations.number(along);
    let tp = ctx.layer("AM", "TANGENTPUNT", Element::G)?;
    let tp_t = ctx.layer("AM", "TANGENTPUNT", Element::T)?;
    let side = if left { crate::lang::tr("links", "left") } else { crate::lang::tr("rechts", "right") };
    let mut data = vec![
        ("wissel".to_string(), wname.clone()),
        ("type".to_string(), t.id.clone()),
        ("hoofdspoor".to_string(), main.name.clone()),
        ("wisselbegin_station".to_string(), format!("{at_station:.3}")),
        ("zijde".to_string(), zijde.to_string()),
    ];
    if stations.has_equations() {
        data.push(("wisselbegin_m".to_string(), format!("{along:.3}")));
    }
    let mut out = Out::default();
    as_profiel::draw_axis(&ctx, &track, &axis, &axis_t, true, &data, &mut out)?;
    let (_, dir) = main.at(s);
    for (p, code) in [(wb, "WB"), (ms, "MS"), (we, "WE")] {
        let nrm = [-dir.sin(), dir.cos()];
        let half = 3.0 * k;
        out.put(&tp, crate::emit::polylines(&[(vec![[p[0] - nrm[0] * half, p[1] - nrm[1] * half], [p[0] + nrm[0] * half, p[1] + nrm[1] * half]], false)], &tp.name, k, None));
        let label = match (code, nl()) {
            (c, true) => c,
            ("WB", false) => "ST",
            ("MS", false) => "IP",
            _ => "END",
        };
        let tt = ctx.text([p[0] + nrm[0] * 4.0 * k, p[1] + nrm[1] * 4.0 * k], label, 1.8, crate::emit::readable(dir), &tp_t, None);
        out.put(&tp_t, [tt]);
    }
    let speed = t.v_afbuigend.as_ref().map(|v| format!(" · V {} km/h", comma(v.v, 0))).unwrap_or_default();
    let label = format!("{wname} {} R{} {side}{speed}", t.id, comma(t.r.v, 0));
    let mid = [(wb[0] + we[0]) / 2.0, (wb[1] + we[1]) / 2.0];
    let lside = if left { 1.0 } else { -1.0 };
    let tt = ctx.text([mid[0] - dir.sin() * lside * 9.0 * k, mid[1] + dir.cos() * lside * 9.0 * k], &label, 2.5, crate::emit::readable(dir), &axis_t, None);
    out.put(&axis_t, [tt]);
    let laid = crate::bridge::with_import_undo(&format!("{} {wname}", crate::lang::tr("Wissel", "Turnout")), || {
        let (revised, old) = earlier.map(|(revised, old)| (Some(revised), Some(old))).unwrap_or_default();
        let laid = as_profiel::lay(&ctx, &track.name, (&axis, &axis_t), revised.as_ref(), old.as_ref(), None, out)?;
        if let Some(h) = laid.axis {
            crate::bridge::index_add("wissel", &wname, &[h], true);
            super::rerun::keep(&made_from("wissel", main_h, &wname), &[h]);
        }
        Ok(laid)
    })?;
    if let Some(h) = laid.axis {
        super::api::note("as", super::api::handle_text(h));
    }
    let to_site = |p: XY| ctx.from_drawing(p);
    super::api::note("wissel", wname.clone());
    super::api::note("type", t.id.clone());
    super::api::note("r_m", t.r.v);
    super::api::note("hoek_graden", (1.0 / t.n).atan().to_degrees());
    super::api::note("wisselbegin", serde_json::json!(to_site(wb)));
    super::api::note("mathematisch_snijpunt", serde_json::json!(to_site(ms)));
    super::api::note("wisseleinde", serde_json::json!(to_site(we)));
    super::api::note("afbuigend_lengte_m", track.length() / f);
    super::api::note("bron", table.cite(&t.r));
    let n_ent = laid.handles.len();
    Ok(tx(
        format!("{label}: wisselbegin {} op {}, afbuigend spoor {} m — {n_ent} elementen.", shown, main.name, comma(track.length() / f, 2)),
        format!("{label}: turnout start {} on {}, diverging track {} m — {n_ent} entities.", shown, main.name, comma(track.length() / f, 2)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equilibrium_cant_for_standard_gauge() {
        let t = RailTable::load();
        assert!((t.verkanting.factor.v - 11.8).abs() < 1e-12);
        assert!((equilibrium_cant(11.8, 120.0, 1000.0) - 169.92).abs() < 1e-9);
        assert!((equilibrium_cant(11.8, 80.0, 500.0) - 151.04).abs() < 1e-9);
        let v = 120.0 / 3.6;
        assert!((1500.0 * v * v / (9.81 * 1000.0) - equilibrium_cant(11.8, 120.0, 1000.0)).abs() < 0.2);
        for w in &t.wissels {
            assert!(t.bronnen.contains_key(&w.r.bron), "{}", w.id);
        }
    }

    #[test]
    fn cant_ramps_along_the_clothoids() {
        let t = RailTable::load();
        let pi2 = [600.0 + 600.0 * 40f64.to_radians().cos(), 600.0 * 40f64.to_radians().sin()];
        let al = Alignment::from_layout(&[[0.0, 0.0], [600.0, 0.0], pi2], &[1000.0], &[as_profiel::Transition::Length(120.0)]).unwrap();
        let plan = cant_plan(&al, 1.0, 120.0, None, &[], &t);
        assert_eq!(plan.curves.len(), 1);
        let c = &plan.curves[0];
        let dmax = t.verkanting.d_max.v;
        assert!((c.d_eq - 169.92).abs() < 1e-9);
        assert!((c.d - (169.92f64.min(dmax) / 5.0).round() * 5.0).abs() < 1e-9 && (c.i - (c.d_eq - c.d)).abs() < 1e-12);
        assert_eq!(plan.ramps.len(), 2);
        let r = &plan.ramps[0];
        assert!((r.s1 - r.s0 - 120.0).abs() < 1e-9 && r.d0 == 0.0 && (r.d1 - c.d).abs() < 1e-12);
        assert!((r.gradient - c.d / 120.0).abs() < 1e-12 && (r.dddt - c.d / 120.0 * 120.0 / 3.6).abs() < 1e-9);
        let mid = r.s0 + 60.0;
        let near = plan.line.iter().min_by(|a, b| (a.0 - mid).abs().total_cmp(&(b.0 - mid).abs())).unwrap();
        assert!((near.0 - mid).abs() < 1e-9 && (near.1 - c.d / 2.0).abs() < 1e-9);
        let segs: Vec<(f64, f64, f64)> = plan.segments.iter().map(|g| (g.d0, g.d1, g.side)).collect();
        assert_eq!(segs, vec![(0.0, 0.0, 0.0), (0.0, c.d, 1.0), (c.d, c.d, 1.0), (c.d, 0.0, 1.0), (0.0, 0.0, 0.0)]);
        assert_eq!(cant_segments(&al, 1.0, 0.0, "160").iter().map(|g| g.d1).collect::<Vec<_>>(), [0.0, 160.0, 160.0, 0.0, 0.0]);
        let plan = cant_plan(&al, 1.0, 120.0, Some(60.0), &[200.0], &t);
        let checks: Vec<&str> = plan.breaches.iter().map(|b| b.check).collect();
        assert!(checks.contains(&"verkanting"), "{checks:?}");
        let bare = Alignment::from_pis(&[[0.0, 0.0], [600.0, 0.0], pi2], &[1000.0]).unwrap();
        let plan = cant_plan(&bare, 1.0, 120.0, None, &[], &t);
        assert!(plan.breaches.iter().any(|b| b.check == "geen_overgangsboog"));
    }

    #[test]
    fn a_turnout_diverges_at_its_angle() {
        let t = RailTable::load();
        let w = t.turnout("1:9").unwrap();
        let main = Alignment::from_pis(&[[0.0, 0.0], [500.0, 0.0]], &[]).unwrap();
        let (track, [wb, ms, we]) = turnout_track(&main, 100.0, w, true, true, 50.0, 1.0).unwrap();
        assert_eq!(wb, [100.0, 0.0]);
        let (end, dir) = track.at(track.length());
        assert!((dir - (1.0f64 / 9.0).atan()).abs() < 1e-12 && end[1] > 0.0);
        assert!(ms[1].abs() < 1e-12 && ms[0] > 100.0);
        let along = [(we[0] - ms[0]), (we[1] - ms[1])];
        assert!((along[1] / along[0] - 1.0 / 9.0).abs() < 1e-9);
        let (_, off) = track.station_offset(we);
        assert!(off.abs() < 1e-9);
        let (track, _) = turnout_track(&main, 300.0, w, false, false, 0.0, 1.0).unwrap();
        let (end, _) = track.at(track.length());
        assert!(end[0] < 300.0 && end[1] > 0.0, "{end:?}");
    }
}
