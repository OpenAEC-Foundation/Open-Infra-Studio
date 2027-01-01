use super::{Area, Fields, Ground, Page, CLEAR_OF_THE_EDGE, PAPERS, SCALES, SCALE_BAR_TOP};
use crate::beside::Beside;
use crate::bridge;
use crate::gis::crs::XY;
use crate::gis::site::Site;
use crate::lang::{tr, tr_format};

type Rect = [f64; 4];

const LONGEST_SCALE_BAR: f64 = 120.0;
const COARSEST: f64 = 2.5;
const ROUND_A_CROSS: f64 = 1.0;

pub(super) fn around(a: Rect, b: Rect) -> Rect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

fn middle_of([w, s, e, n]: Rect) -> XY {
    [(w + e) / 2.0, (s + n) / 2.0]
}

pub(super) fn overlap(a: Rect, b: Rect) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

fn moved(rect: Rect, [x, y]: XY) -> Rect {
    [rect[0] + x, rect[1] + y, rect[2] + x, rect[3] + y]
}

impl Area {
    pub(super) fn rect(&self) -> Rect {
        [self.x0, self.y0, self.x1, self.y1]
    }

    fn holds_whole(&self, [x0, y0, x1, y1]: Rect) -> bool {
        const A_HAIR: f64 = 0.01;
        x0 > self.x0 - A_HAIR && y0 > self.y0 - A_HAIR && x1 < self.x1 + A_HAIR && y1 < self.y1 + A_HAIR
    }

    fn that_ends_before(self, [x0, y0, x1, y1]: Rect, shown: Option<Rect>, whole: &[Rect]) -> Area {
        const CLEAR: f64 = 1.0;
        if !overlap(self.rect(), [x0, y0, x1, y1]) {
            return self;
        }
        let sides = [Area { x0: x1 + CLEAR, ..self }, Area { x1: x0 - CLEAR, ..self }, Area { y0: y1 + CLEAR, ..self }, Area { y1: y0 - CLEAR, ..self }];
        let lost = |side: &Area| whole.iter().filter(|there| self.holds_whole(**there) && !side.holds_whole(**there)).count();
        let size = |side: &Area| side.width() * side.height();
        let keeps_the_map = |side: &Area| side.width() > 0.0 && side.height() > 0.0 && shown.is_none_or(|shown| side.holds_whole(shown));
        sides.into_iter().filter(keeps_the_map).min_by(|a, b| lost(a).cmp(&lost(b)).then(size(b).total_cmp(&size(a)))).unwrap_or(self)
    }
}

impl Page {
    fn is_clear(self, there: Rect) -> bool {
        self.fields().free.iter().any(|room| room.holds_whole(there)) && !self.over_the_map().iter().any(|taken| overlap(*taken, there))
    }

    pub(super) fn over_the_map(self) -> [Rect; 2] {
        let map = self.fields().map;
        let bar = self.left_of_the_scale_bar();
        [[bar, map.y0, bar + LONGEST_SCALE_BAR, map.y0 + SCALE_BAR_TOP], Self::around_the_north_arrow(&map)]
    }

    fn shows_some_of(self, there: Rect) -> bool {
        overlap(self.fields().map.rect(), there)
    }

    pub(super) fn ground(self, site: &Site, beside: &[Beside], unit: f64) -> Ground {
        let area = site.drawing_rect(unit);
        let at = |on_paper: XY, middle: XY| Ground::under(on_paper, middle, self.scale(), unit);
        let mut ground = at(self.middle_on_paper(site), middle_of(area));
        let mut held = area;
        loop {
            let shown: Vec<Rect> = beside.iter().map(|one| one.covers).filter(|there| self.shows_some_of(ground.on_paper(*there))).collect();
            let all = shown.iter().copied().fold(held, around);
            if all == held && shown.iter().all(|there| self.is_clear(ground.on_paper(*there))) {
                break;
            }
            let Some(spot) = self.clear_spot_for(&ground, all, &shown) else { break };
            let next = at(spot, middle_of(all));
            if all == held {
                return next;
            }
            (ground, held) = (next, all);
        }
        ground
    }

    fn clear_spot_for(self, ground: &Ground, all: Rect, shown: &[Rect]) -> Option<XY> {
        let Fields { map, free, .. } = self.fields();
        let whole = ground.on_paper(all);
        let from = middle_of(whole);
        let half = [(whole[2] - whole[0]) / 2.0 + CLEAR_OF_THE_EDGE, (whole[3] - whole[1]) / 2.0 + CLEAR_OF_THE_EDGE];
        let shown: Vec<Rect> = shown.iter().map(|there| ground.on_paper(*there)).collect();
        let wished = map.middle();
        let away = |at: &XY| (at[0] - wished[0]).hypot(at[1] - wished[1]);
        let above_the_scale_bar = free.iter().map(|room| Area { y0: room.y0.max(map.y0 + SCALE_BAR_TOP), ..*room });
        let rooms = free.iter().copied().chain(above_the_scale_bar).filter(|room| room.width() >= 2.0 * half[0] && room.height() >= 2.0 * half[1]);
        let spots = rooms.flat_map(|room| {
            let ([left, right], [low, high]) = ([room.x0 + half[0], room.x1 - half[0]], [room.y0 + half[1], room.y1 - half[1]]);
            [left, wished[0].clamp(left, right), right].into_iter().flat_map(move |x| [low, wished[1].clamp(low, high), high].map(|y| [x, y]))
        });
        let is_free = |at: &XY| shown.iter().all(|there| self.is_clear(moved(*there, [at[0] - from[0], at[1] - from[1]])));
        spots.filter(is_free).min_by(|a, b| away(a).total_cmp(&away(b)))
    }

    fn is_cut(self, there: Rect) -> bool {
        self.shows_some_of(there) && !self.is_clear(there)
    }

    fn cut_on<'a>(self, ground: &Ground, beside: &'a [Beside]) -> Vec<&'a str> {
        beside.iter().filter(|one| self.is_cut(ground.on_paper(one.covers))).map(|one| one.name.as_str()).collect()
    }

    pub(super) fn glass(self, ground: &Ground, project: Rect, beside: &[Beside]) -> Area {
        let map = self.fields().map;
        let shown = map.within(ground.on_paper(project)).map(|shown| shown.rect());
        let (whole, cut): (Vec<Rect>, Vec<Rect>) = beside.iter().map(|one| ground.on_paper(one.covers)).filter(|there| self.shows_some_of(*there)).partition(|there| self.is_clear(*there));
        cut.into_iter().fold(map, |glass, there| glass.that_ends_before(there, shown, &whole))
    }

    pub(super) fn cuts<'a>(self, site: &Site, beside: &'a [Beside]) -> Vec<&'a str> {
        let unit = bridge::target().map_or(1.0, |target| target.unit_factor);
        self.cut_on(&self.ground(site, beside, unit), beside)
    }

    fn larger_until(self, site: &Site, is_enough: impl Fn(Page) -> bool) -> Option<Page> {
        let scales = (self.scale..SCALES.len()).filter(|scale| SCALES[*scale] <= COARSEST * self.scale());
        let papers = scales.flat_map(|scale| (self.paper..PAPERS.len()).map(move |paper| (scale, paper)));
        let pages = papers.flat_map(|(scale, paper)| [self.upright, !self.upright].map(|upright| Page { scale, paper, upright, legend: 0 }));
        std::iter::once(self).chain(pages).find(|page| page.holds(site) && is_enough(*page))
    }

    fn that_holds_all(self, site: &Site, beside: &[Beside]) -> Option<Page> {
        self.larger_until(site, |page| page.cuts(site, beside).is_empty())
    }

    fn that_shows_all(self, site: &Site, beside: &[Beside]) -> Option<Page> {
        let unit = bridge::target().map_or(1.0, |target| target.unit_factor);
        self.larger_until(site, |page| {
            let ground = page.ground(site, beside, unit);
            beside.iter().all(|one| page.is_clear(ground.on_paper(one.covers)))
        })
    }

    pub(super) fn misses<'a>(self, site: &Site, beside: &'a [Beside]) -> Vec<&'a str> {
        let unit = bridge::target().map_or(1.0, |target| target.unit_factor);
        self.missed_on(&self.ground(site, beside, unit), beside)
    }

    fn missed_on<'a>(self, ground: &Ground, beside: &'a [Beside]) -> Vec<&'a str> {
        beside.iter().filter(|one| !self.shows_some_of(ground.on_paper(one.covers))).map(|one| one.name.as_str()).collect()
    }

    pub(crate) fn does_not_reach(self, site: &Site, beside: &[Beside]) -> Option<String> {
        let unseen = self.misses(site, beside);
        if unseen.is_empty() {
            return None;
        }
        let said = tr_format!("Niet op het blad, want het staat te ver van het gebied: {}.", "Not on the sheet, as it stands too far from the area: {}.", unseen.join(", "));
        let way_out = self.that_shows_all(site, beside).map(|page| tr_format!("Op {}, 1:{} staat alles erop.", "{}, 1:{} shows everything.", page.named(), page.scale()));
        Some(std::iter::once(said).chain(way_out).collect::<Vec<_>>().join(" "))
    }

    pub(crate) fn holding_all(self, site: &Site, beside: &[Beside]) -> Page {
        self.that_shows_all(site, beside).or_else(|| self.that_holds_all(site, beside)).unwrap_or(self)
    }

    fn way_to_hold_all(self, site: &Site, beside: &[Beside]) -> Option<String> {
        self.that_holds_all(site, beside).map(|page| tr_format!("Op {}, 1:{} past alles.", "On {}, 1:{} everything fits.", page.named(), page.scale()))
    }

    pub(crate) fn cuts_off(self, site: &Site, beside: &[Beside]) -> Option<String> {
        let unit = bridge::target().map_or(1.0, |target| target.unit_factor);
        let ground = self.ground(site, beside, unit);
        let glass = self.glass(&ground, site.drawing_rect(unit), beside).rect();
        let is_left_out = |name: &&str| beside.iter().filter(|one| one.name == *name).all(|one| !overlap(glass, ground.on_paper(one.covers)));
        let (left_out, cut): (Vec<&str>, Vec<&str>) = self.cut_on(&ground, beside).into_iter().partition(is_left_out);
        if left_out.is_empty() && cut.is_empty() {
            return None;
        }
        let way_out = self.way_to_hold_all(site, beside).unwrap_or_else(|| nothing_is_large_enough().to_owned());
        let left_out = (!left_out.is_empty()).then(|| tr_format!("Past niet heel en blijft daarom buiten de kaart: {}.", "Does not fit whole and so is kept off the map: {}.", left_out.join(", ")));
        let cut = (!cut.is_empty()).then(|| tr_format!("Niet heel op het blad: {}.", "Not whole on the sheet: {}.", cut.join(", ")));
        Some(left_out.into_iter().chain(cut).chain([way_out]).collect::<Vec<_>>().join(" "))
    }
}

pub(super) fn nothing_is_large_enough() -> &'static str {
    tr("Daar is geen papier groot genoeg voor. Verplaats het of maak het korter.", "No paper is large enough for that. Move it or make it shorter.")
}

pub(super) fn is_in_the_way(there: Rect, taken: &[Rect]) -> bool {
    let [x0, y0, x1, y1] = there;
    taken.iter().any(|taken| overlap([x0 - ROUND_A_CROSS, y0 - ROUND_A_CROSS, x1 + ROUND_A_CROSS, y1 + ROUND_A_CROSS], *taken))
}
