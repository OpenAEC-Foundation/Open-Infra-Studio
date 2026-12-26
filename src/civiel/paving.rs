use ocs_plugin_api::host::codec::entities::{HatchPattern, HatchPatternLine, HatchPatternType};
use ocs_plugin_api::host::codec::{types::LineWeight, Color, EntityType, Vector2};
use ocs_plugin_api::host::ExtendedDataRecord;

use super::as_profiel::Alignment;
use super::corridor::{nlcs_layer, num, surface_colour, Assembly, NlcsId, Part, PartKind, Section};
use super::{Ctx, Out};
use crate::gis::crs::XY;
use crate::nlcs::{self, Element};

pub const SEEN_FROM_ABOVE: &str = "bovenaanzicht";

pub fn is_seen_from_above(e: &EntityType) -> bool {
    crate::object_data::value(e, "rol") == Some(SEEN_FROM_ABOVE)
}

const LABELS_APART_MM: f64 = 170.0;
const KERB_BEFORE_THE_OTHERS_MM: f64 = 68.0;
const HATCH_WEIGHT: i16 = 13;
const LETTER_MM: f64 = 1.8;
const ARROW_FROM_WIDTH_MM: f64 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    pub side: usize,
    pub part: usize,
    pub from: (f64, f64),
    pub to: (f64, f64),
    pub surface: NlcsId,
}

impl Strip {
    pub fn width(&self) -> f64 {
        (self.to.0 - self.from.0).abs()
    }

    fn rise(&self) -> f64 {
        (self.to.1 - self.from.1) / self.width().max(1e-9)
    }

    pub fn crossfall(&self) -> String {
        format!("{} %", num(self.rise().abs() * 100.0, 1))
    }

    fn middle(&self) -> f64 {
        (self.from.0 + self.to.0) / 2.0
    }
}

pub fn part_name(p: &Part) -> String {
    if p.name == p.kind.name() { p.kind.label().to_string() } else { p.name.clone() }
}

pub fn paving_name(p: &Part) -> String {
    match p.layers.first().filter(|_| p.kind != PartKind::Kerb) {
        Some(l) => l.material.clone(),
        None => nlcs::object(p.surface).map(|o| nlcs::humanize(&o.name)).unwrap_or_default(),
    }
}

fn in_plan(p: &Part, strip: &Strip) -> String {
    match p.kind {
        PartKind::Kerb => part_name(p),
        _ => format!("{} {} m · {} · {}", part_name(p), num(strip.width(), 2), paving_name(p), strip.crossfall()),
    }
}

fn hatch(ring: Vec<XY>, surface: NlcsId, along: f64, nth: usize, k: f64) -> EntityType {
    let name = nlcs::object(surface).map(|o| o.name.as_str()).unwrap_or("");
    let turned = std::f64::consts::FRAC_PI_4 * (1.0 + 2.0 * nth as f64);
    let families: Vec<(f64, f64)> = if name.contains("KANTOPSLUITING") {
        Vec::new()
    } else if name.contains("TEGEL") {
        vec![(along, 2.0), (along + std::f64::consts::FRAC_PI_2, 2.0)]
    } else if name.contains("ASFALT") {
        vec![(along + turned, 1.0)]
    } else {
        vec![(along + turned, 2.0)]
    };
    let mut drawn = crate::plannen::hatch(&[ring.clone()], false, 1.0);
    if !families.is_empty() {
        let mut pattern = HatchPattern::new("OPEN_INFRA");
        for (angle, apart) in families {
            pattern.add_line(HatchPatternLine {
                angle,
                base_point: Vector2::new(ring[0][0], ring[0][1]),
                offset: Vector2::new(-angle.sin() * apart * k, angle.cos() * apart * k),
                dash_lengths: vec![],
            });
        }
        drawn.pattern = pattern;
        drawn.pattern_type = HatchPatternType::UserDefined;
        drawn.is_solid = false;
    }
    EntityType::Hatch(Box::new(drawn))
}

fn same_paving_before(asm: &Assembly, part: &Part) -> usize {
    let mut names: Vec<String> = Vec::new();
    for p in asm.sides.iter().flatten().filter(|p| p.surface == part.surface).map(part_name) {
        if !names.contains(&p) {
            names.push(p);
        }
    }
    names.iter().position(|n| *n == part_name(part)).unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct Measured {
    pub from: f64,
    pub to: f64,
    pub name: String,
    pub width: String,
    pub crossfall: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Measures {
    pub parts: Vec<Measured>,
    pub levels: Vec<(f64, f64)>,
    pub build_up: Vec<String>,
}

pub fn measures(asm: &Assembly, sct: &Section) -> Measures {
    let mut parts: Vec<Measured> = sct
        .strips
        .iter()
        .filter(|q| q.width() > 1e-6)
        .map(|q| {
            let p = &asm.sides[q.side][q.part];
            Measured {
                from: q.from.0.min(q.to.0),
                to: q.from.0.max(q.to.0),
                name: part_name(p),
                width: num(q.width(), 2),
                crossfall: (p.kind != PartKind::Kerb).then(|| q.crossfall()),
            }
        })
        .collect();
    parts.sort_by(|a, b| a.from.total_cmp(&b.from));
    let mut levels: Vec<(f64, f64)> = sct.pts.iter().map(|q| (q.o, q.z)).collect();
    levels.dedup_by(|a, b| (a.0 - b.0).abs() < 0.005 && (a.1 - b.1).abs() < 0.005);
    Measures { parts, levels, build_up: build_up(asm) }
}

pub fn spread(wanted: &[f64], apart: f64) -> Vec<f64> {
    let mut groups: Vec<(f64, usize)> = Vec::new();
    for (i, x) in wanted.iter().enumerate() {
        groups.push((x - i as f64 * apart, 1));
        while let [.., (a, n), (b, m)] = groups[..] {
            if a <= b {
                break;
            }
            groups.truncate(groups.len() - 2);
            groups.push(((a * n as f64 + b * m as f64) / (n + m) as f64, n + m));
        }
    }
    groups.iter().flat_map(|(x, n)| std::iter::repeat_n(*x, *n)).enumerate().map(|(i, x)| x + i as f64 * apart).collect()
}

fn build_up(asm: &Assembly) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in asm.sides.iter().flatten().filter(|p| !p.layers.is_empty()) {
        let layers: Vec<String> = p.layers.iter().map(|l| format!("{} {} mm", l.material, (l.thickness * 1000.0).round())).collect();
        let said = format!("{}: {}", part_name(p), layers.join(" · "));
        if !out.contains(&said) {
            out.push(said);
        }
    }
    out
}

fn runs(sections: &[Section], side: usize, part: usize) -> Vec<Vec<(&Section, &Strip)>> {
    let strips: Vec<Option<(&Section, &Strip)>> =
        sections.iter().map(|sct| Some((sct, sct.strips.iter().find(|q| q.side == side && q.part == part && q.width() > 1e-6)?))).collect();
    strips.split(Option::is_none).map(|run| run.iter().flatten().copied().collect::<Vec<_>>()).filter(|run| run.len() > 1).collect()
}

pub fn draw(ctx: &Ctx, al: &Alignment, asm: &Assembly, sections: &[Section], data: &ExtendedDataRecord) -> Result<Out, String> {
    let (f, k) = (ctx.f, ctx.k);
    let at = |s: f64, o: f64| -> XY {
        let (p, dir) = al.at(s * f);
        [p[0] + dir.sin() * o * f, p[1] - dir.cos() * o * f]
    };
    let (mut fills, mut said) = (Out::default(), Out::default());
    for (side, parts) in asm.sides.iter().enumerate() {
        for (pi, part) in parts.iter().enumerate() {
            for run in runs(sections, side, pi) {
                let near = run.iter().map(|(sct, q)| at(sct.s, q.from.0));
                let far = run.iter().rev().map(|(sct, q)| at(sct.s, q.to.0));
                let ring: Vec<XY> = near.chain(far).collect();
                let surface = run[0].1.surface;
                let spec = nlcs_layer(ctx, surface, Element::A)?;
                let mut fill = hatch(ring, surface, al.at(run[0].0.s * f).1, same_paving_before(asm, part), k);
                let (r, g, b) = surface_colour(surface);
                let c = fill.common_mut();
                c.layer = spec.name.clone();
                c.color = Color::Rgb { r, g, b };
                c.line_weight = LineWeight::from_value(HATCH_WEIGHT);
                c.extended_data.add_record(data.clone());
                fills.put(&spec, [fill]);

                let words = nlcs_layer(ctx, surface, Element::T)?;
                let (s0, s1) = (run[0].0.s, run[run.len() - 1].0.s);
                let times = (((s1 - s0) * f / (LABELS_APART_MM * k)).round() as usize).max(1);
                for i in 0..times {
                    let middle = s0 + (s1 - s0) * (i as f64 + 0.5) / times as f64;
                    let before = middle - KERB_BEFORE_THE_OTHERS_MM * k / f;
                    let s = if part.kind == PartKind::Kerb && before > s0 { before } else { middle };
                    let strip = run.iter().min_by(|a, b| (a.0.s - s).abs().total_cmp(&(b.0.s - s).abs())).expect("a run").1;
                    let along = crate::emit::readable(al.at(s * f).1);
                    let text = in_plan(part, strip);
                    said.put(&words, [ctx.text(at(s, strip.middle()), &text, LETTER_MM, along, &words, Some(data))]);
                    let wide = strip.width() * f / k;
                    if part.kind != PartKind::Kerb && wide >= ARROW_FROM_WIDTH_MM && strip.rise().abs() > 1e-4 {
                        let past = s + (text.chars().count() as f64 * LETTER_MM * 0.45 + 3.0) * k / f;
                        if past < s1 {
                            let (high, low) = if strip.rise() < 0.0 { (0.2, 0.8) } else { (0.8, 0.2) };
                            let on = |t: f64, side: f64| at(past + side * k / f, strip.from.0 + (strip.to.0 - strip.from.0) * t);
                            let barb = low + (high - low) * 1.6 / (0.6 * wide);
                            let arrow = [vec![on(high, 0.0), on(low, 0.0)], vec![on(barb, -0.6), on(low, 0.0), on(barb, 0.6)]].map(|line| (line, false));
                            said.put(&words, crate::emit::polylines(&arrow, &words.name, k, Some(data)));
                        }
                    }
                }
            }
        }
    }
    said.keep_apart(ctx, &[&fills], &[]);
    fills.take(said);
    Ok(fills)
}
