use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::views::plan::Placed;
use crate::gis::globe;
use crate::gis::crs::{self, Transformer};
use crate::gis::site::Site;
use crate::gis::vector::{self, Rect};
use crate::sources::fetch::Area;

type XY = [f64; 2];

const SEEN_M: f64 = 0.001;
const HALVINGS: u32 = 16;

pub(crate) struct Border {
    outline: Outline,
    seen: f64,
}

enum Outline {
    Straight(Rect),
    Bent(Box<Bent>),
}

struct Bent {
    rect: Rect,
    on_the_globe: bool,
    to_area: Transformer,
    to_site: Transformer,
    site: Site,
    unit: f64,
    surely_inside: Option<Rect>,
}

#[derive(Clone, Copy)]
struct Stop {
    share: f64,
    drawn: XY,
    there: XY,
}

fn middle(a: XY, b: XY) -> XY {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}

fn apart(a: XY, b: XY) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn length(line: &[XY]) -> f64 {
    line.windows(2).map(|w| apart(w[0], w[1])).sum()
}

fn mean_width(ring: &[XY]) -> f64 {
    let around = length(ring) + apart(ring[0], ring[ring.len() - 1]);
    if around > 0.0 { 2.0 * vector::signed_area(ring).abs() / around } else { 0.0 }
}

impl Bent {
    fn there(&self, drawn: XY) -> Result<XY, String> {
        let there = self.to_area.probe(self.site.from_drawing(drawn, self.unit))?;
        Ok(if self.on_the_globe { globe::turned_to(self.rect, there) } else { there })
    }

    fn drawn(&self, there: XY) -> Result<XY, String> {
        Ok(self.site.to_drawing(self.to_site.probe(there)?, self.unit))
    }

    fn is_surely_inside(&self, p: XY) -> bool {
        self.surely_inside.is_some_and(|r| vector::inside(p, r))
    }

    fn holds(&self, p: XY) -> Result<bool, String> {
        Ok(self.is_surely_inside(p) || vector::inside(self.there(p)?, self.rect))
    }

    fn stops(&self, a: XY, b: XY, seen: f64) -> Result<Vec<Stop>, String> {
        let mut stops = vec![Stop { share: 0.0, drawn: a, there: self.there(a)? }];
        let end = Stop { share: 1.0, drawn: b, there: self.there(b)? };
        self.follow_drawn(stops[0], end, seen, HALVINGS, &mut stops)?;
        Ok(stops)
    }

    fn follow_drawn(&self, a: Stop, b: Stop, seen: f64, halvings: u32, out: &mut Vec<Stop>) -> Result<(), String> {
        let drawn = middle(a.drawn, b.drawn);
        if halvings == 0 || apart(self.drawn(middle(a.there, b.there))?, drawn) <= seen {
            out.push(b);
            return Ok(());
        }
        let half = Stop { share: (a.share + b.share) / 2.0, drawn, there: self.there(drawn)? };
        self.follow_drawn(a, half, seen, halvings - 1, out)?;
        self.follow_drawn(half, b, seen, halvings - 1, out)
    }

    fn follow_outline(&self, a: (XY, XY), b: (XY, XY), seen: f64, halvings: u32, out: &mut Vec<XY>) -> Result<(), String> {
        let there = middle(a.0, b.0);
        let drawn = self.drawn(there)?;
        if halvings == 0 || apart(drawn, middle(a.1, b.1)) <= seen {
            return Ok(());
        }
        self.follow_outline(a, (there, drawn), seen, halvings - 1, out)?;
        out.push(drawn);
        self.follow_outline((there, drawn), b, seen, halvings - 1, out)
    }

    fn inner_rect(&self, seen: f64) -> Result<Option<Rect>, String> {
        let [x0, y0, x1, y1] = self.rect;
        let side = |a: XY, b: XY| -> Result<Vec<XY>, String> {
            let (from, to) = (self.drawn(a)?, self.drawn(b)?);
            let mut points = vec![from];
            self.follow_outline((a, from), (b, to), seen, HALVINGS, &mut points)?;
            points.push(to);
            Ok(points)
        };
        let furthest = |points: Vec<XY>, axis: usize| points.iter().map(|p| p[axis]).fold(f64::NEG_INFINITY, f64::max);
        let nearest = |points: Vec<XY>, axis: usize| points.iter().map(|p| p[axis]).fold(f64::INFINITY, f64::min);
        let inner = [
            furthest(side([x0, y0], [x0, y1])?, 0) + seen,
            furthest(side([x0, y0], [x1, y0])?, 1) + seen,
            nearest(side([x1, y0], [x1, y1])?, 0) - seen,
            nearest(side([x0, y1], [x1, y1])?, 1) - seen,
        ];
        let centre = middle([inner[0], inner[1]], [inner[2], inner[3]]);
        Ok((inner[0] < inner[2] && inner[1] < inner[3] && vector::inside(self.there(centre)?, self.rect)).then_some(inner))
    }

    fn passes(&self, path: &[XY], seen: f64) -> Result<bool, String> {
        for w in path.windows(2) {
            if self.is_surely_inside(w[0]) && self.is_surely_inside(w[1]) {
                continue;
            }
            if self.stops(w[0], w[1], seen)?.iter().any(|s| !vector::inside(s.there, self.rect)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn cut_line(&self, line: &[XY], seen: f64) -> Result<Vec<Vec<XY>>, String> {
        let mut out = Vec::new();
        let mut piece: Vec<XY> = Vec::new();
        for w in line.windows(2) {
            let at = |share: f64| match share {
                0.0 => w[0],
                1.0 => w[1],
                _ => [w[0][0] + (w[1][0] - w[0][0]) * share, w[0][1] + (w[1][1] - w[0][1]) * share],
            };
            let mut halfway = false;
            for s in self.stops(w[0], w[1], seen)?.windows(2) {
                let span = vector::span_inside(s[0].there, s[1].there, self.rect);
                let (enters, leaves) = span.unwrap_or((0.0, 0.0));
                let share = |t: f64| s[0].share + (s[1].share - s[0].share) * t;
                if span.is_some() {
                    if piece.is_empty() {
                        piece.push(at(share(enters)));
                    } else if halfway {
                        piece.pop();
                    }
                    piece.push(at(share(leaves)));
                    halfway = s[1].share < 1.0;
                }
                if span.is_none() || leaves < 1.0 {
                    out.push(std::mem::take(&mut piece));
                    halfway = false;
                }
            }
        }
        out.push(piece);
        Ok(out)
    }

    fn cut_area(&self, rings: &[Vec<XY>], seen: f64) -> Result<Vec<Vec<XY>>, String> {
        let bits = |p: XY| (p[0].to_bits(), p[1].to_bits());
        let mut corners: HashMap<(u64, u64), XY> = HashMap::new();
        let mut between: HashMap<(u64, u64), XY> = HashMap::new();
        let mut there: Vec<Vec<XY>> = Vec::with_capacity(rings.len());
        for ring in rings {
            let mut path = Vec::with_capacity(ring.len());
            for (i, a) in ring.iter().enumerate() {
                let stops = self.stops(*a, ring[(i + 1) % ring.len()], seen)?;
                corners.insert(bits(stops[0].there), *a);
                between.extend(stops[1..stops.len() - 1].iter().map(|s| (bits(s.there), s.drawn)));
                path.extend(stops[..stops.len() - 1].iter().map(|s| s.there));
            }
            there.push(path);
        }
        let mut out = Vec::new();
        for ring in vector::clip_area(&there, self.rect) {
            let drawn: Vec<XY> = ring.iter().map(|p| corners.get(&bits(*p)).or_else(|| between.get(&bits(*p))).map_or_else(|| self.drawn(*p), |d| Ok(*d))).collect::<Result<_, _>>()?;
            let mut path = Vec::with_capacity(ring.len());
            for i in 0..ring.len() {
                let next = (i + 1) % ring.len();
                if corners.contains_key(&bits(ring[i])) || !between.contains_key(&bits(ring[i])) {
                    path.push(drawn[i]);
                }
                self.follow_outline((ring[i], drawn[i]), (ring[next], drawn[next]), seen, HALVINGS, &mut path)?;
            }
            out.push(path);
        }
        Ok(out)
    }
}

impl Border {
    pub(crate) fn new(area: &Area, site: &Site, unit: f64, transformer: &dyn Fn(&str, &str) -> Result<Transformer, String>) -> Result<Border, String> {
        let seen = SEEN_M * unit;
        let [x0, y0, x1, y1] = area.bbox;
        if crs::normalize(&area.crs) == crs::normalize(&site.crs) {
            let (a, b) = (site.to_drawing([x0, y0], unit), site.to_drawing([x1, y1], unit));
            return Ok(Border { outline: Outline::Straight([a[0].min(b[0]), a[1].min(b[1]), a[0].max(b[0]), a[1].max(b[1])]), seen });
        }
        let mut bent = Bent { rect: area.bbox, on_the_globe: crs::is_geographic(&area.crs), to_area: transformer(&site.crs, &area.crs)?, to_site: transformer(&area.crs, &site.crs)?, site: site.clone(), unit, surely_inside: None };
        bent.surely_inside = bent.inner_rect(seen)?;
        Ok(Border { outline: Outline::Bent(Box::new(bent)), seen })
    }

    pub(crate) fn runs_through(&self, p: XY) -> bool {
        let onto_the_sides = |[x, y]: XY, [x0, y0, x1, y1]: Rect| [[x0, y], [x1, y], [x, y0], [x, y1]];
        let close = |q: XY| apart(p, q) <= 2.0 * self.seen;
        match &self.outline {
            Outline::Straight(r) => onto_the_sides(p, *r).into_iter().any(close),
            Outline::Bent(b) => !b.is_surely_inside(p) && b.there(p).is_ok_and(|there| onto_the_sides(there, b.rect).into_iter().any(|q| b.drawn(q).is_ok_and(close))),
        }
    }

    pub(crate) fn holds(&self, placed: &Placed) -> Result<bool, String> {
        let holds_path = |path: &[XY], closed: bool| -> Result<bool, String> {
            match &self.outline {
                Outline::Straight(r) => Ok(path.iter().all(|p| vector::inside(*p, *r))),
                Outline::Bent(b) => Ok(!b.passes(path, self.seen)? && !(closed && b.passes(&[path[path.len() - 1], path[0]], self.seen)?)),
            }
        };
        match placed {
            Placed::Point { at, .. } => match &self.outline {
                Outline::Straight(r) => Ok(vector::inside(*at, *r)),
                Outline::Bent(b) => b.holds(*at),
            },
            Placed::Lines(lines) => lines.iter().try_fold(true, |all, l| Ok(all && holds_path(l, false)?)),
            Placed::Areas(polygons) => polygons.iter().flatten().try_fold(true, |all, r| Ok(all && holds_path(r, true)?)),
        }
    }

    pub(crate) fn cut_lines(&self, lines: &[Vec<XY>]) -> Result<Vec<Vec<XY>>, String> {
        let mut out = Vec::new();
        for line in lines {
            out.extend(match &self.outline {
                Outline::Straight(r) => vector::clip_line(line, *r),
                Outline::Bent(b) => b.cut_line(line, self.seen)?,
            });
        }
        out.retain(|l| length(l) > self.seen);
        Ok(out)
    }

    pub(crate) fn cut_areas(&self, polygons: &[Vec<Vec<XY>>]) -> Result<Vec<Vec<Vec<XY>>>, String> {
        let mut out = Vec::new();
        for rings in polygons {
            let rings = vector::oriented(rings);
            let mut cut = match &self.outline {
                Outline::Straight(r) => vector::clip_area(&rings, *r),
                Outline::Bent(b) => b.cut_area(&rings, self.seen)?,
            };
            cut.retain(|r| r.len() > 2 && mean_width(r) > self.seen);
            out.extend(vector::polygons_of(cut));
        }
        Ok(out)
    }

    pub(crate) fn outline_within(&self, polygons: &[Vec<Vec<XY>>]) -> Result<Vec<Vec<XY>>, String> {
        let mut out = Vec::new();
        for ring in polygons.iter().flat_map(|rings| vector::oriented(rings)) {
            let closed: Vec<XY> = ring.iter().chain(ring.first()).copied().collect();
            let mut pieces = self.cut_lines(&[closed])?;
            if pieces.len() > 1 && pieces[0].first() == pieces[pieces.len() - 1].last() {
                let onwards = pieces.remove(0);
                pieces.last_mut().into_iter().for_each(|piece| piece.extend(&onwards[1..]));
            }
            out.append(&mut pieces);
        }
        Ok(out)
    }

    pub(crate) fn meets(&self, placed: &Placed) -> Result<bool, String> {
        match placed {
            Placed::Point { .. } => self.holds(placed),
            Placed::Lines(lines) => Ok(!self.cut_lines(lines)?.is_empty()),
            Placed::Areas(polygons) => Ok(!self.cut_areas(polygons)?.is_empty()),
        }
    }
}

pub(crate) struct Borders<'a> {
    pub(crate) site: &'a Site,
    pub(crate) unit: f64,
    known: RefCell<Vec<(Area, Rc<Border>)>>,
}

impl<'a> Borders<'a> {
    pub(crate) fn new(site: &'a Site, unit: f64) -> Self {
        Borders { site, unit, known: RefCell::new(Vec::new()) }
    }

    pub(crate) fn of(&self, area: &Area) -> Result<Rc<Border>, String> {
        if let Some((_, border)) = self.known.borrow().iter().find(|(a, _)| a == area) {
            return Ok(border.clone());
        }
        let border = Rc::new(Border::new(area, self.site, self.unit, &Transformer::new)?);
        self.known.borrow_mut().push((area.clone(), border.clone()));
        Ok(border)
    }

    pub(crate) fn meets_any(&self, areas: &[Area], placed: &Placed) -> Result<bool, String> {
        areas.iter().try_fold(false, |met, a| Ok(met || self.of(a)?.meets(placed)?))
    }

    pub(crate) fn around(&self, areas: &[Area], placed: &Placed) -> Result<Option<Rc<Border>>, String> {
        let [first, _, ..] = areas else { return areas.first().map(|a| self.of(a)).transpose() };
        let mut together: Option<Area> = None;
        for area in areas {
            if !self.of(area)?.meets(placed)? {
                continue;
            }
            together = Some(match together {
                None => area.clone(),
                Some(sofar) => {
                    let [x0, y0, x1, y1] = area.bbox;
                    let to = Transformer::new(&area.crs, &sofar.crs)?;
                    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|p| to.apply(p));
                    let mut bbox = sofar.bbox;
                    for corner in corners {
                        let [x, y] = corner?;
                        bbox = [bbox[0].min(x), bbox[1].min(y), bbox[2].max(x), bbox[3].max(y)];
                    }
                    Area { crs: sofar.crs, bbox }
                }
            });
        }
        self.of(together.as_ref().unwrap_or(first)).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::things::kinds::Kinds;
    use crate::things::place;

    #[test]
    fn no_drawn_boundary_lies_on_the_edge_of_the_project_area() {
        let site = Site { crs: "EPSG:28992".into(), origin_e: 203_000.0, origin_n: 503_000.0, ..Site::default() };
        let kinds = Kinds::shipped().unwrap();
        let boundary = kinds.get("boundary").unwrap();
        let rd = Area { crs: "EPSG:28992".into(), bbox: [202_900.0, 502_900.0, 203_100.0, 503_100.0] };
        let degrees = Area { crs: "EPSG:4326".into(), bbox: [6.09, 52.51, 6.093, 52.512] };
        for area in [rd, degrees] {
            let border = Border::new(&area, &site, 1.0, &Transformer::new).unwrap();
            let to = Transformer::new(&area.crs, &site.crs).unwrap();
            let [x0, y0, x1, y1] = area.bbox;
            let at = |x: f64, y: f64| site.to_drawing(to.apply([x0 + (x1 - x0) * x, y0 + (y1 - y0) * y]).unwrap(), 1.0);
            let placed = |ring: &[XY]| place::fitted(Placed::Areas(vec![vec![ring.iter().map(|p| at(p[0], p[1])).collect()]]), Some(&border), boundary).unwrap().1;

            let around = placed(&[[-9.0, -9.0], [9.0, -9.0], [9.0, 9.0], [-9.0, 9.0]]);
            assert!(matches!(around, Placed::Point { at, .. } if border.holds(&Placed::Point { at, radius: 0.0 }).unwrap()), "{}", area.crs);

            let Placed::Lines(lines) = placed(&[[0.5, 0.5], [0.4, 9.0], [-9.0, 9.0], [-9.0, -9.0], [0.6, -9.0]]) else { panic!("{}", area.crs) };
            assert_eq!(lines.len(), 1, "{}", area.crs);
            let length: f64 = length(&lines[0]);
            let real = apart(at(0.5, 0.5), at(0.5 - 0.1 * 0.5 / 8.5, 1.0)) + apart(at(0.5, 0.5), at(0.5 + 0.1 * 0.5 / 9.5, 0.0));
            assert!((length - real).abs() < 0.1, "{} {length} {real}", area.crs);
            assert!(lines[0].windows(2).all(|w| !border.runs_through(middle(w[0], w[1]))), "{}", area.crs);
        }
    }
}
