use super::site::envelope;
use super::crs::Transformer;

const ROUND: f64 = 360.0;
const LINE: f64 = 180.0;

pub fn unrolled([w, s, e, n]: [f64; 4]) -> [f64; 4] {
    if w > e { [w, s, e + ROUND, n] } else { [w, s, e, n] }
}

pub fn rolled(b: [f64; 4]) -> [f64; 4] {
    match halves(b)[..] {
        [[w, s, ..], [_, _, e, n]] => [w, s, e, n],
        [one] => one,
        _ => b,
    }
}

pub fn halves(b: [f64; 4]) -> Vec<[f64; 4]> {
    let [w, s, e, n] = unrolled(b);
    if e - w >= ROUND {
        return vec![[-LINE, s, LINE, n]];
    }
    let turns = ((w + LINE) / ROUND).floor() * ROUND;
    let (w, e) = (w - turns, e - turns);
    if e > LINE { vec![[w, s, LINE, n], [-LINE, s, e - ROUND, n]] } else { vec![[w, s, e, n]] }
}

pub fn span(b: [f64; 4]) -> [f64; 4] {
    match halves(b)[..] {
        [one] => one,
        _ => [-LINE, b[1], LINE, b[3]],
    }
}

pub fn shared(a: [f64; 4], b: [f64; 4]) -> Vec<[f64; 4]> {
    let both = halves(b);
    halves(a).into_iter().flat_map(|a| both.iter().map(move |b| [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]))
        .filter(|[w, s, e, n]| w <= e && s <= n)
        .collect()
}

pub fn meet(a: [f64; 4], b: [f64; 4]) -> bool {
    !shared(a, b).is_empty()
}

pub fn every_turn(b: [f64; 4]) -> Vec<[f64; 4]> {
    halves(b).into_iter().flat_map(|[w, s, e, n]| [0.0, ROUND, -ROUND].map(|turn| [w + turn, s, e + turn, n])).collect()
}

pub fn beside([at, _]: [f64; 2], [x, y]: [f64; 2]) -> [f64; 2] {
    [x + ROUND * ((at - x) / ROUND).round(), y]
}

pub fn turned_to([w, s, e, n]: [f64; 4], there: [f64; 2]) -> [f64; 2] {
    if halves([w, s, e, n]).len() > 1 { beside([(w + e) / 2.0, s], there) } else { there }
}

pub fn holds(outer: [f64; 4], inner: [f64; 4]) -> bool {
    let outer = halves(outer);
    halves(inner).iter().all(|i| outer.iter().any(|o| o[0] <= i[0] && o[1] <= i[1] && o[2] >= i[2] && o[3] >= i[3]))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Around(Option<([f64; 4], [f64; 2])>);

impl Around {
    pub fn point(&mut self, [x, y]: [f64; 2]) {
        let east_of_greenwich = if x < 0.0 { x + ROUND } else { x };
        self.take([x, y, x, y], [east_of_greenwich; 2]);
    }

    fn area(&mut self, b: [f64; 4]) {
        let [w, s, e, n] = unrolled(b);
        self.take([w, s, e, n], match (w < 0.0, e > 0.0) {
            (true, true) => [0.0, ROUND],
            (true, false) => [w + ROUND, e + ROUND],
            _ => [w, e],
        });
    }

    fn take(&mut self, [w, s, e, n]: [f64; 4], [from, to]: [f64; 2]) {
        let (plain, turned) = self.0.get_or_insert(([w, s, e, n], [from, to]));
        *plain = [plain[0].min(w), plain[1].min(s), plain[2].max(e), plain[3].max(n)];
        *turned = [turned[0].min(from), turned[1].max(to)];
    }

    pub fn tightest(self) -> Option<[f64; 4]> {
        let ([w, s, e, n], [from, to]) = self.0?;
        Some(if e - w > LINE && to - from <= LINE { [from, s, to, n] } else { [w, s, e, n] })
    }
}

pub fn around(boxes: impl IntoIterator<Item = [f64; 4]>) -> Option<[f64; 4]> {
    let mut all = Around::default();
    boxes.into_iter().for_each(|b| all.area(b));
    all.tightest()
}

pub fn lonlat(b: [f64; 4], t: &Transformer) -> Result<[f64; 4], String> {
    let plain = envelope(b, t)?;
    if plain[2] - plain[0] <= LINE {
        return Ok(plain);
    }
    let [w, s, e, n] = b;
    const STEPS: u32 = 8;
    let along = |from: f64, to: f64, step: u32| from + (to - from) * f64::from(step) / f64::from(STEPS);
    let mut all = Around::default();
    for p in (0..=STEPS).flat_map(|i| [[along(w, e, i), s], [along(w, e, i), n], [w, along(s, n, i)], [e, along(s, n, i)]]) {
        all.point(t.probe(p)?);
    }
    Ok(all.tightest().unwrap_or(plain))
}
