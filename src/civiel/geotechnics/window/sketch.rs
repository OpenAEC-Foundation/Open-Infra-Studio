use ocs_plugin_api::dialog::SketchItem as Mark;

use super::super::{num, soil};
use super::form::Form;
use crate::civiel::{geotechnics::section::level_at, nice_step};
use crate::gis::crs::XY;
use crate::hoogte::nap;
use crate::lang::tr;

pub(super) const SIZE: [f32; 2] = [460.0, 204.0];
pub(super) const WARNINGS: [(&str, usize); 3] = [("warnings", 2), ("many_warnings", 4), ("most_warnings", MOST_WARNINGS)];
pub(super) const WARNING_WIDTH: f32 = 920.0;
pub(super) const WARNING_HEIGHT: f32 = 16.0;
const MOST_WARNINGS: usize = 8;
const WARNING_ON_ONE_LINE: usize = 160;
const LEFT: f64 = 40.0;
const BOTTOM: f64 = 18.0;
const TOP: f64 = 8.0;

const GREY: [u8; 3] = [140, 140, 140];
const GROUND: [u8; 3] = [90, 150, 70];
const WATER: [u8; 3] = [60, 150, 230];
const LOAD: [u8; 3] = [210, 90, 180];
const SLIP: [u8; 3] = [235, 70, 60];
const ATTENTION: [u8; 3] = [200, 100, 0];

struct Scale {
    x: [f64; 2],
    z: [f64; 2],
}

impl Scale {
    fn x(&self, x: f64) -> f32 {
        let wide = f64::from(SIZE[0]) - LEFT - 8.0;
        (LEFT + (x - self.x[0]) / (self.x[1] - self.x[0]) * wide) as f32
    }

    fn z(&self, z: f64) -> f32 {
        let high = f64::from(SIZE[1]) - TOP - BOTTOM;
        (TOP + (self.z[1] - z) / (self.z[1] - self.z[0]) * high) as f32
    }

    fn at(&self, [x, z]: XY) -> [f32; 2] {
        [self.x(x), self.z(z.clamp(self.z[0], self.z[1]))]
    }

    fn metres(&self, pixel: f64) -> f64 {
        let wide = f64::from(SIZE[0]) - LEFT - 8.0;
        self.x[0] + (pixel - LEFT) / wide * (self.x[1] - self.x[0])
    }
}

fn readable_on((r, g, b): (u8, u8, u8)) -> [u8; 3] {
    let brightness = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    if brightness > 125.0 { [20, 20, 20] } else { [250, 250, 250] }
}

fn line(points: Vec<[f32; 2]>, color: [u8; 3]) -> Mark {
    Mark::Polyline { points, closed: false, color: Some(color) }
}

fn filled(columns: &[(f32, f64, f64)], between: impl Fn(f64, f64) -> [f64; 2], scale: &Scale, color: [u8; 3]) -> Vec<Mark> {
    let strokes: Vec<Option<[[f32; 2]; 2]>> = columns
        .iter()
        .map(|&(at, x, ground)| {
            let [from, to] = between(x, ground);
            (from > to).then(|| [[at, scale.z(from)], [at, scale.z(to)]])
        })
        .collect();
    strokes
        .split(Option::is_none)
        .filter(|run| !run.is_empty())
        .map(|run| line(run.iter().flatten().enumerate().flat_map(|(i, &[top, foot])| if i % 2 == 0 { [top, foot] } else { [foot, top] }).collect(), color))
        .collect()
}

fn text(at: [f32; 2], text: String, size: f32, color: [u8; 3]) -> Mark {
    Mark::Text { at, text, size, color: Some(color) }
}

fn wrapped(text: String) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut().filter(|line| line.chars().count() + 1 + word.chars().count() <= WARNING_ON_ONE_LINE) {
            Some(line) => line.extend([" ", word]),
            None => lines.push(word.into()),
        }
    }
    lines
}

pub(super) fn warnings(said: Vec<String>) -> Vec<Mark> {
    let mut lines: Vec<String> = said.into_iter().flat_map(wrapped).collect();
    if lines.len() > MOST_WARNINGS {
        let rest = lines.split_off(MOST_WARNINGS - 1).join(" ");
        lines.push(rest);
    }
    lines.into_iter().enumerate().map(|(i, line)| text([0.0, WARNING_HEIGHT * i as f32], line, 12.0, ATTENTION)).collect()
}

impl Form {
    pub fn sketch(&self) -> Vec<Mark> {
        let Some(surface) = self.surface() else {
            let waiting = if self.sampling { tr("Het maaiveld wordt gelezen…", "Reading the ground…") } else { tr("Hier verschijnt de doorsnede.", "The section appears here.") };
            return vec![text([LEFT as f32, 90.0], waiting.into(), 12.0, GREY)];
        };
        let tops = self.tops();
        let base = self.base();
        let water = self.water_line().ok();
        let calculation = self.result.as_ref().map(|(_, c)| c);
        let [low, high] = surface.iter().fold([f64::MAX, f64::MIN], |r, p| [r[0].min(p[1]), r[1].max(p[1])]);
        let rise = (high - low).max(1.0);
        let level = water.iter().flatten().map(|p| p[1]).fold(high, f64::max);
        let centre = calculation.map_or(high, |c| c.main.critical.circle.zc).min(high + 1.5 * rise);
        let below = tops.iter().flatten().copied().chain(base).fold(low - 0.6 * rise, f64::min).max(low - 6.0 * rise);
        let scale = Scale { x: [surface[0][0], surface[surface.len() - 1][0]], z: [below, level.max(centre) + 0.15 * rise] };
        let mut marks = Vec::new();
        self.soil_columns(&scale, surface, &tops, base, water.as_deref(), &mut marks);
        self.axes(&scale, &mut marks);
        marks.push(line(surface.iter().map(|p| scale.at(*p)).collect(), GROUND));
        if let Some(water) = &water {
            let inside = water.iter().filter(|p| scale.x[0] < p[0] && p[0] < scale.x[1]).copied();
            let ends = scale.x.map(|x| [x, level_at(water, x)]);
            let all = std::iter::once(ends[0]).chain(inside).chain([ends[1]]);
            marks.push(line(all.map(|p| scale.at(p)).collect(), WATER));
            for (side, [x, z]) in ends.into_iter().enumerate() {
                let outside = z > surface[side * (surface.len() - 1)][1] + 1e-8;
                if outside {
                    let at = [if side == 0 { scale.x(x) + 4.0 } else { scale.x(x) - 48.0 }, scale.z(z) - 14.0];
                    marks.push(text(at, format!("{} m", nap(z, 2)), 10.0, WATER));
                }
            }
        }
        if let [Some(from), Some(to)] = self.load_extent() {
            let top = |x: f64| scale.z(level_at(surface, x)) - 12.0;
            marks.push(line(vec![[scale.x(from), top(from)], [scale.x(to), top(to)]], LOAD));
            for i in 0..=4 {
                let x = from + (to - from) * f64::from(i) / 4.0;
                let foot = scale.at([x, level_at(surface, x)]);
                marks.push(line(vec![[foot[0], top(x)], foot, [foot[0] - 2.0, foot[1] - 4.0], foot, [foot[0] + 2.0, foot[1] - 4.0]], LOAD));
            }
        }
        if let Some(calculation) = calculation {
            let (c, cut) = (calculation.main.critical.circle, &calculation.cut);
            let arc = (0..=80).map(|i| {
                let x = cut.entry + (cut.exit - cut.entry) * f64::from(i) / 80.0;
                scale.at([x, c.zc - (c.r * c.r - (x - c.xc).powi(2)).max(0.0).sqrt()])
            });
            let arc: Vec<[f32; 2]> = arc.collect();
            for thicker in [0.0, 1.0] {
                marks.push(line(arc.iter().map(|p| [p[0], p[1] + thicker]).collect(), SLIP));
            }
            let (factor, wide) = calculation.factor_that_may_be_lower().map_or_else(|| (calculation.factor(), 130.0), |factor| (factor, 212.0));
            marks.push(text([SIZE[0] - wide, 6.0], factor, 18.0, SLIP));
        }
        marks
    }

    fn soil_columns(&self, scale: &Scale, surface: &[XY], tops: &[Option<f64>], base: Option<f64>, water: Option<&[XY]>, marks: &mut Vec<Mark>) {
        let known: Vec<(f64, usize)> = tops.iter().enumerate().filter_map(|(i, top)| Some(((*top)?, i))).collect();
        let columns: Vec<(f32, f64, f64)> = (LEFT as usize..SIZE[0] as usize - 8)
            .map(|pixel| {
                let at = pixel as f64 + 0.5;
                let x = scale.metres(at);
                (at as f32, x, level_at(surface, x))
            })
            .collect();
        let bottom = base.unwrap_or(scale.z[0]).max(scale.z[0]);
        let names: Vec<String> = self.inputs.layers.iter().map(|l| soil::code(&l.fields[0])).collect();
        let colours = soil::colours(&names);
        if let Some(water) = water {
            marks.extend(filled(&columns, |x, ground| [level_at(water, x), ground], scale, WATER.map(|c| c / 2)));
        }
        for (i, (top, layer)) in known.iter().enumerate() {
            let under = known.get(i + 1).map_or(bottom, |next| next.0).max(bottom);
            let (r, g, b) = colours[names[*layer].as_str()];
            let between = |_: f64, ground: f64| [if i == 0 { ground } else { top.min(ground) }, under];
            marks.extend(filled(&columns, between, scale, [r, g, b]));
        }
        for (i, (top, layer)) in known.iter().enumerate() {
            let next = known.get(i + 1).map_or(bottom, |next| next.0);
            let ground = level_at(surface, scale.x[0]);
            let middle = (top.min(ground) + next) / 2.0;
            let name = self.inputs.layers[*layer].fields[0].trim();
            if scale.z(next) - scale.z(top.min(ground)) > 12.0 && !name.is_empty() {
                let mark = if self.inputs.layers[*layer].is_estimated() { " ≈" } else { "" };
                let short: String = name.chars().take(28).collect();
                marks.push(text([LEFT as f32 + 6.0, scale.z(middle) - 6.0], format!("{short}{mark}"), 11.0, readable_on(colours[names[*layer].as_str()])));
            }
        }
    }

    fn axes(&self, scale: &Scale, marks: &mut Vec<Mark>) {
        let ticks = |[from, to]: [f64; 2], n: f64| {
            let step = nice_step((to - from) / n);
            let first = (from / step).ceil() as i64;
            (first..).map(move |i| i as f64 * step).take_while(move |v| *v <= to + 1e-9)
        };
        for z in ticks(scale.z, 5.0) {
            let y = scale.z(z);
            marks.push(Mark::Line { from: [LEFT as f32 - 4.0, y], to: [LEFT as f32, y], color: Some(GREY) });
            marks.push(text([4.0, y - 6.0], nap(z, 0), 10.0, GREY));
        }
        let floor = SIZE[1] - BOTTOM as f32;
        for x in ticks(scale.x, 8.0) {
            marks.push(Mark::Line { from: [scale.x(x), floor], to: [scale.x(x), floor + 4.0], color: Some(GREY) });
            marks.push(text([scale.x(x) - 6.0, floor + 5.0], num(x, 0), 10.0, GREY));
        }
    }
}
