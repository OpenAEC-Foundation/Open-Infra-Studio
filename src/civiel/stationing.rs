use super::as_profiel::{self, Alignment, Seg};
use super::{api, station, XY};
use crate::lang::{tr, tr_format, DecimalMark};
use ocs_plugin_api::host::codec::{CadDocument, EntityType, LwPolyline};
use serde_json::Value;

pub const EQUATIONS: &str = "oi.stations.v1.equations";
pub const LINE: &str = "oi.stations.v1.line";
pub const KEYS: [&str; 2] = [EQUATIONS, LINE];
pub const NOT_USED: &str = "stationssprongen_melding";

const SAME_LENGTH: f64 = 1e-3;
const SAME_TURN: f64 = 1e-5;
const SHOWN_TO: f64 = 0.005;
const SAME_PLACE: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Equation {
    pub s: f64,
    pub ahead: f64,
    pub down: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Equations {
    pub list: Vec<Equation>,
    pub of_another_line: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Typed {
    pub number: f64,
    pub region: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Stationing {
    name: String,
    start: f64,
    drawn_length: f64,
    unit: f64,
    equations: Vec<Equation>,
    of_another_line: bool,
}

#[derive(Clone, Copy, Debug)]
struct Region {
    s0: f64,
    s1: f64,
    number: f64,
    down: bool,
}

impl Region {
    fn at(&self, s: f64) -> f64 {
        if self.down { self.number - (s - self.s0) } else { self.number + (s - self.s0) }
    }

    fn distance_of(&self, number: f64) -> Option<f64> {
        let along = if self.down { self.number - number } else { number - self.number };
        (along >= -SHOWN_TO - 1e-9 && along <= self.s1 - self.s0 + SHOWN_TO + 1e-9).then(|| self.s0 + along.clamp(0.0, self.s1 - self.s0))
    }

    fn ends(&self) -> [f64; 2] {
        [self.number, self.at(self.s1)]
    }
}

impl Typed {
    pub fn parse(text: &str) -> Result<Typed, String> {
        let wrong = || tr_format!("geen station: '{}'", "not a station: '{}'", text.trim());
        let (number, region) = match text.trim().rsplit_once(['R', 'r']) {
            Some((number, region)) => (number.trim(), Some(region.parse::<usize>().ok().filter(|region| *region > 0).ok_or_else(wrong)?)),
            None => (text.trim(), None),
        };
        let plain = |text: &str| api::num(text).ok().filter(|number| number.is_finite());
        let number = plain(number).or_else(|| {
            let (negative, unsigned) = number.strip_prefix('-').map_or((false, number), |rest| (true, rest));
            let (kilometres, metres) = unsigned.split_once('+')?;
            let whole = kilometres.parse::<u32>().ok()?;
            let metres = plain(metres).filter(|_| metres.starts_with(|first: char| first.is_ascii_digit()))?;
            let along = f64::from(whole) * 1000.0 + metres;
            Some(if negative { -along } else { along })
        });
        Ok(Typed { number: number.ok_or_else(wrong)?, region })
    }
}

impl std::fmt::Display for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.region {
            Some(region) => write!(f, "{}R{region}", self.number),
            None => write!(f, "{}", self.number),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Spot {
    Typed(Typed),
    FromStart(f64),
}

impl From<f64> for Typed {
    fn from(number: f64) -> Typed {
        Typed { number, region: None }
    }
}

impl Stationing {
    pub fn without_equations(start: f64) -> Stationing {
        Stationing { name: String::new(), start, drawn_length: 0.0, unit: 1.0, equations: Vec::new(), of_another_line: false }
    }

    pub fn of_file(name: &str, start: f64, length: f64, equations: &[Equation]) -> Stationing {
        Stationing { name: name.to_owned(), start, drawn_length: length, unit: 1.0, equations: equations.to_vec(), of_another_line: false }
    }

    pub fn of_section(doc: &CadDocument, frame: &EntityType, unit: f64, start: f64) -> Stationing {
        let stations = as_profiel::recorded_line(doc, frame)
            .or_else(|| as_profiel::line_by_name(doc, frame))
            .and_then(|axis| Alignment::from_entity(&axis))
            .map(|axis| axis.stationing(unit));
        match stations {
            Some(stations) if stations.has_equations() => stations,
            Some(Stationing { name, of_another_line, .. }) => Stationing { name, of_another_line, ..Stationing::without_equations(start) },
            None => Stationing::without_equations(start),
        }
    }

    pub fn has_equations(&self) -> bool {
        !self.equations.is_empty()
    }

    fn length(&self) -> f64 {
        self.drawn_length / self.unit
    }

    fn regions(&self) -> Vec<Region> {
        let mut regions = vec![Region { s0: 0.0, s1: self.length(), number: self.start, down: false }];
        for equation in &self.equations {
            regions.last_mut().unwrap().s1 = equation.s;
            regions.push(Region { s0: equation.s, s1: self.length(), number: equation.ahead, down: equation.down });
        }
        regions
    }

    fn region_of(regions: &[Region], s: f64) -> usize {
        regions.iter().rposition(|region| region.s0 <= s + 1e-6).unwrap_or(0)
    }

    fn places_of(regions: &[Region], number: f64) -> Vec<(usize, f64)> {
        let mut places: Vec<(usize, f64)> = Vec::new();
        for (i, region) in regions.iter().enumerate() {
            if let Some(s) = region.distance_of(number).filter(|s| places.iter().all(|(_, other)| (other - s).abs() > SAME_PLACE)) {
                places.push((i, s));
            }
        }
        places
    }

    fn told_apart(&self, s: f64, rounded: impl Fn(f64) -> f64) -> (f64, Option<usize>) {
        let regions = self.regions();
        let own = Self::region_of(&regions, s);
        let number = regions[own].at(s);
        let elsewhere = Self::places_of(&regions, rounded(number)).into_iter().any(|(other, at)| other != own && (at - s).abs() > SAME_PLACE);
        (number, elsewhere.then_some(own + 1))
    }

    pub fn shown(&self, s: f64) -> String {
        self.shown_as(s, 0.01, station)
    }

    pub fn shown_at(&self, raw: f64) -> String {
        if self.equations.is_empty() { station(raw) } else { self.shown(raw - self.start) }
    }

    pub fn shown_as(&self, s: f64, finest: f64, written: impl Fn(f64) -> String) -> String {
        self.numbered(s, self.start + s, finest, written)
    }

    pub fn numbered(&self, s: f64, without_equations: f64, finest: f64, written: impl Fn(f64) -> String) -> String {
        if self.equations.is_empty() {
            return written(without_equations);
        }
        match self.told_apart(s, |number| (number / finest).round() * finest) {
            (number, Some(region)) => format!("{} R{region}", written(number)),
            (number, None) => written(number),
        }
    }

    pub fn beside(&self, mut answer: Value, at: &[(&str, f64)]) -> Value {
        if let (true, Some(answer)) = (self.has_equations(), answer.as_object_mut()) {
            answer.extend(at.iter().map(|(key, s)| (format!("{key}_tekst"), self.shown(*s).into())));
        }
        answer
    }

    pub fn typed(&self, s: f64) -> String {
        let millimetres = |number: f64| (number * 1000.0).round() / 1000.0;
        if self.equations.is_empty() {
            return millimetres(self.start + s).to_string();
        }
        let (number, region) = self.told_apart(s, millimetres);
        format!("{}{}", millimetres(number), region.map(|region| format!("R{region}")).unwrap_or_default())
    }

    pub fn typed_at(&self, raw: f64, decimals: usize) -> String {
        if self.equations.is_empty() { format!("{raw:.decimals$}") } else { self.typed(raw - self.start) }
    }

    pub fn distance(&self, typed: Typed) -> Result<f64, String> {
        if self.equations.is_empty() && typed.region.is_none_or(|region| region == 1) {
            return Ok(typed.number - self.start);
        }
        let of_it = if self.name.is_empty() { tr("de as", "the alignment").to_owned() } else { self.name.clone() };
        let said = station(typed.number);
        if self.of_another_line {
            return Err(tr_format!("station {said} R{} is nu niet te vinden. {}", "station {said} R{} cannot be found now. {}", typed.region.unwrap_or(1), not_used(&self.name)));
        }
        if self.equations.is_empty() {
            return Err(tr_format!("{said} R{}: {of_it} heeft geen stationssprongen, dus laat R weg", "{said} R{}: {of_it} has no station equations, so leave out R", typed.region.unwrap_or(1)));
        }
        let regions = self.regions();
        let places = Self::places_of(&regions, typed.number);
        let listed = |places: &[(usize, f64)]| -> Vec<String> {
            places.iter().map(|(i, s)| tr_format!("{said} R{} ({} m vanaf het begin)", "{said} R{} ({} m from the start)", i + 1, format!("{s:.2}").with_decimal_mark())).collect()
        };
        if let (Some(region), false) = (typed.region, places.is_empty()) {
            return regions.get(region - 1).and_then(|region| region.distance_of(typed.number)).ok_or_else(|| {
                tr_format!("station {said} bestaat niet in R{region} van {of_it}, wel als {}. {}", "station {said} does not exist in R{region} of {of_it}, but it does as {}. {}", listed(&places).join(tr(" en ", " and ")), what_r_means())
            });
        }
        match places.as_slice() {
            [(_, s)] => Ok(*s),
            [] => Err(self.nowhere(&regions, typed.number, &of_it)),
            several => {
                let ways = several.iter().map(|(i, _)| format!("{}R{}", typed.number, i + 1)).collect::<Vec<_>>();
                Err(tr_format!(
                    "station {said} bestaat {} keer op {of_it}: {}. Typ {}. {}",
                    "station {said} exists {} times on {of_it}: {}. Type {}. {}",
                    several.len(),
                    listed(several).join(tr(" en ", " and ")),
                    ways.join(tr(" of ", " or ")),
                    what_r_means()
                ))
            }
        }
    }

    pub fn distance_to(&self, spot: Spot) -> Result<f64, String> {
        match spot {
            Spot::Typed(typed) => self.distance(typed),
            Spot::FromStart(s) => Ok(s),
        }
    }

    fn nowhere(&self, regions: &[Region], number: f64, of_it: &str) -> String {
        let said = station(number);
        let between = |ends: &[f64; 2]| ends[0].min(ends[1]) < number && number < ends[0].max(ends[1]);
        let skipped = regions.windows(2).map(|pair| [pair[0].ends()[1], pair[1].number]).find(between);
        if let Some([back, ahead]) = skipped {
            return tr_format!(
                "station {said} bestaat niet op {of_it}: de stations springen daar van {} naar {}",
                "station {said} does not exist on {of_it}: the stations jump there from {} to {}",
                station(back),
                station(ahead)
            );
        }
        let (low, high) = regions.iter().flat_map(Region::ends).fold((f64::MAX, f64::MIN), |(low, high), end| (low.min(end), high.max(end)));
        tr_format!("station {said} ligt niet op {of_it}, die loopt van {} tot {}", "station {said} is not on {of_it}, which runs from {} to {}", station(low), station(high))
    }

    pub fn raw(&self, s: f64) -> f64 {
        self.start + s
    }

    pub fn number(&self, s: f64) -> f64 {
        if self.equations.is_empty() {
            return self.start + s;
        }
        let regions = self.regions();
        regions[Self::region_of(&regions, s)].at(s)
    }

    pub fn nearest_round(&self, s: f64, step: f64) -> f64 {
        if self.equations.is_empty() {
            let start = self.start * self.unit;
            return ((start + s) / step).round() * step - start;
        }
        self.rounds(step).into_iter().map(|(at, _)| at).min_by(|a, b| (a - s).abs().total_cmp(&(b - s).abs())).unwrap_or(s)
    }

    pub fn round_before(&self, s: f64, step: f64) -> f64 {
        if self.equations.is_empty() {
            let start = self.start * self.unit;
            return ((start + s) / step).floor() * step - start;
        }
        self.rounds(step).into_iter().map(|(at, _)| at).rfind(|at| *at <= s + 1e-6 * self.unit).unwrap_or(s)
    }

    pub fn counts_down(&self, s: f64) -> bool {
        let regions = self.regions();
        regions[Self::region_of(&regions, s)].down
    }

    pub fn rounds(&self, step: f64) -> Vec<(f64, f64)> {
        let (regions, unit) = (self.regions(), self.unit);
        let mut found = Vec::new();
        for (i, region) in regions.iter().enumerate() {
            let (from, number) = (region.s0 * unit, region.number * unit);
            let end = if i + 1 == regions.len() { self.drawn_length - from + 1e-9 } else { (region.s1 - region.s0) * unit - 1e-6 * unit };
            let steps = number / step;
            let whole = Some(steps.round()).filter(|whole| (steps - whole).abs() < 1e-6);
            let first = whole.unwrap_or(if region.down { steps.floor() } else { steps.ceil() }) * step;
            let mut along = if region.down { number - first } else { first - number };
            while along <= end {
                found.push((from + along.max(0.0), if region.down { number - along } else { number + along } / unit));
                along += step;
            }
        }
        found
    }

    pub fn steps_from_the_start(&self, step: f64) -> Vec<(f64, f64)> {
        let equation = self.equations.first().map_or(f64::INFINITY, |equation| (equation.s - 1e-6) * self.unit);
        let before = (0..).map(|i| f64::from(i) * step).take_while(|s| *s <= self.drawn_length + 1e-9 && *s < equation).map(|s| (s, self.start + s / self.unit));
        before.chain(self.rounds(step).into_iter().filter(|(s, _)| *s >= equation)).collect()
    }

    pub fn listed(&self) -> Vec<Value> {
        self.equations().into_iter().map(|(_, back, equation)| {
            serde_json::json!({"afstand_m": equation.s, "station_terug": back, "station_vooruit": equation.ahead, "aflopend": equation.down})
        }).collect()
    }

    pub fn said(&self, equation: &Equation) -> String {
        let regions = self.regions();
        let back = regions.iter().find(|region| (region.s1 - equation.s).abs() < 1e-9).map_or(self.start + equation.s, |region| region.at(equation.s));
        let down = if equation.down { tr(", aflopend", ", decreasing") } else { "" };
        tr_format!("{} → {}{down}", "{} → {}{down}", station(back), station(equation.ahead))
    }

    pub fn equations(&self) -> Vec<(f64, f64, Equation)> {
        self.regions().iter().zip(&self.equations).map(|(before, equation)| (self.start + equation.s, before.at(equation.s), *equation)).collect()
    }
}

fn what_r_means() -> &'static str {
    tr("R2 = na de eerste stationssprong.", "R2 = after the first equation.")
}

impl Alignment {
    pub fn stationing(&self, unit: f64) -> Stationing {
        if self.equations.of_another_line {
            api::add_note(NOT_USED, not_used(&self.name));
        }
        Stationing { name: self.name.clone(), start: self.start, drawn_length: self.length(), unit, equations: self.equations.list.clone(), of_another_line: self.equations.of_another_line }
    }
}

pub fn not_used(name: &str) -> String {
    tr_format!(
        "Let op: de lijn van as {name} is veranderd nadat zijn stationssprongen zijn vastgelegd. Ze zijn daarom niet gebruikt: de stations tellen door vanaf het begin. Lees het LandXML-bestand opnieuw in om ze terug te krijgen, of geef de as aan CIV_ALIGNMENT om ze te laten vervallen.",
        "Note: the line of alignment {name} was changed after its station equations were stored. So they were not used: the stations count on from the start. Import the LandXML file again to get them back, or give the alignment to CIV_ALIGNMENT to drop them."
    )
}

fn bends(segs: &[Seg]) -> Vec<[f64; 4]> {
    let corners = segs.windows(2).map(|pair| {
        let turned = pair[1].at(0.0).1 - pair[0].at(pair[0].length()).1;
        turned.sin().atan2(turned.cos())
    });
    segs.iter().zip([0.0].into_iter().chain(corners)).map(|(seg, corner)| {
        let length = seg.length();
        [length, seg.curvature(0.0) * length, seg.curvature(length) * length, corner]
    }).collect()
}

fn ends(al: &Alignment) -> [XY; 2] {
    [al.at(0.0).0, al.at(al.length()).0]
}

fn apart(a: XY, b: XY) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

pub fn records_of(al: &Alignment, drawn: &LwPolyline, with: &[(&str, String)]) -> Result<Vec<(String, String)>, String> {
    if al.equations.list.is_empty() {
        return Ok(Vec::new());
    }
    let mut line = EntityType::LwPolyline(drawn.clone());
    line.common_mut().extended_data.add_record(super::whole_record(with)?);
    Ok(records(al, &line))
}

pub fn records(al: &Alignment, drawn: &EntityType) -> Vec<(String, String)> {
    let Some(drawn) = Alignment::from_entity(drawn).filter(|_| !al.equations.list.is_empty()) else { return Vec::new() };
    let equations = al.equations.list.iter().map(|one| format!("{}:{}:{}", one.s, one.ahead, if one.down { "down" } else { "up" })).collect::<Vec<_>>().join(";");
    let [from, to] = ends(&drawn);
    let corners = format!("{:.3};{:.4}:{:.4};{:.4}:{:.4}", al.start, from[0], from[1], to[0], to[1]);
    let parts = bends(&drawn.segs).into_iter().map(|[length, begins, ends, corner]| format!(";{length:.4}:{begins:.6}:{ends:.6}:{corner:.6}")).collect::<String>();
    vec![(EQUATIONS.into(), equations), (LINE.into(), corners + &parts)]
}

pub fn read(e: &EntityType, al: &Alignment) -> Equations {
    let Some(text) = crate::object_data::value(e, EQUATIONS) else {
        return Equations { list: Vec::new(), of_another_line: crate::object_data::value(e, LINE).is_some() };
    };
    let equation = |text: &str| {
        let [s, ahead, way] = text.split(':').collect::<Vec<_>>().try_into().ok()?;
        let finite = |text: &str| text.parse::<f64>().ok().filter(|number| number.is_finite());
        Some(Equation { s: finite(s)?, ahead: finite(ahead)?, down: match way { "up" => false, "down" => true, _ => return None } })
    };
    let list = text.split(';').map(equation).collect::<Option<Vec<_>>>().filter(|list| list.windows(2).all(|pair| pair[0].s < pair[1].s));
    let same = crate::object_data::value(e, LINE).is_some_and(|line| is_line_of(line, al));
    match list.filter(|_| same) {
        Some(list) => Equations { list, of_another_line: false },
        None => Equations { list: Vec::new(), of_another_line: true },
    }
}

fn is_line_of(text: &str, al: &Alignment) -> bool {
    let numbers = |text: &str| text.split(':').map(|number| number.parse::<f64>().ok()).collect::<Option<Vec<_>>>();
    let Some(written) = text.split(';').map(numbers).collect::<Option<Vec<_>>>() else { return false };
    let [start, from, to, parts @ ..] = written.as_slice() else { return false };
    let (&[start], &[x0, y0], &[x1, y1]) = (start.as_slice(), from.as_slice(), to.as_slice()) else { return false };
    let now = bends(&al.segs);
    let [from, to] = ends(al);
    let turned_round = apart(from, to) > SAME_LENGTH && apart(from, [x1, y1]) < SAME_LENGTH && apart(to, [x0, y0]) < SAME_LENGTH;
    !turned_round
        && (start - al.start).abs() < SAME_LENGTH
        && parts.len() == now.len()
        && parts.iter().zip(&now).all(|(then, now)| then.len() == 4 && (then[0] - now[0]).abs() < SAME_LENGTH && (1..4).all(|i| (then[i] - now[i]).abs() < SAME_TURN))
}

pub fn settle(al: &mut Alignment, before: Option<&Alignment>, unit: f64) -> String {
    let of_another_line = al.equations.of_another_line || before.is_some_and(|before| before.equations.of_another_line);
    if al.equations.list.is_empty() {
        al.equations.list = before.map(|before| before.equations.list.iter().filter(|one| same_up_to(before, al, one.s * unit)).copied().collect()).unwrap_or_default();
    }
    al.equations.of_another_line = false;
    if of_another_line {
        return tr(
            " De stationssprongen hoorden bij de lijn zoals hij eerder was en zijn vervallen. De stations tellen nu door vanaf het begin.",
            " The station equations belonged to the line as it was before and are dropped. The stations now count on from the start.",
        )
        .to_owned();
    }
    before.map(|before| renumbered_said(before, al, unit) + &dropped_said(before, al, unit)).unwrap_or_default()
}

fn renumbered_said(before: &Alignment, after: &Alignment, unit: f64) -> String {
    if after.equations.list.is_empty() || (before.start - after.start).abs() < SAME_LENGTH {
        return String::new();
    }
    let kept = said_all(after, unit);
    tr_format!(
        " Het nieuwe beginstation geldt tot de eerste stationssprong; daarna blijven de stations zoals ze waren ({kept}).",
        " The new start station holds up to the first station equation; after it the stations stay as they were ({kept})."
    )
}

pub fn same_up_to(before: &Alignment, after: &Alignment, s: f64) -> bool {
    if after.length() < s + SAME_LENGTH {
        return false;
    }
    let mut at: Vec<f64> = [before, after].iter().flat_map(|al| al.seg_starts()).filter(|start| *start < s).chain([0.0, s]).collect();
    at.sort_by(f64::total_cmp);
    let between: Vec<f64> = at.windows(2).map(|pair| (pair[0] + pair[1]) / 2.0).collect();
    at.into_iter().chain(between).all(|s| apart(before.at(s).0, after.at(s).0) < SAME_LENGTH)
}

pub fn said_all(al: &Alignment, unit: f64) -> String {
    let stations = al.stationing(unit);
    al.equations.list.iter().map(|equation| stations.said(equation)).collect::<Vec<_>>().join(", ")
}

pub fn same_equations(a: &Alignment, b: &Alignment) -> bool {
    let (a, b) = (&a.equations.list, &b.equations.list);
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a.s - b.s).abs() < SAME_LENGTH && (a.ahead - b.ahead).abs() < SAME_LENGTH && a.down == b.down)
}

pub fn dropped_said(before: &Alignment, after: &Alignment, unit: f64) -> String {
    let dropped: Vec<&Equation> = before.equations.list.iter().filter(|one| !after.equations.list.contains(one)).collect();
    if dropped.is_empty() {
        return String::new();
    }
    let stations = before.stationing(unit);
    let named = dropped.iter().map(|equation| stations.said(equation)).collect::<Vec<_>>().join(", ");
    tr_format!(
        " Vervallen stationssprongen: {named}. De stations tellen daar nu gewoon door, dus opschriften kunnen iets anders zeggen dan eerst. Ongedaan maken zet ze terug.",
        " Dropped station equations: {named}. The stations now simply count on there, so labels can say something else than before. Undo brings them back."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::tr;

    fn on(start: f64, length: f64, equations: &[(f64, f64, bool)]) -> Stationing {
        let equations: Vec<Equation> = equations.iter().map(|(s, ahead, down)| Equation { s: *s, ahead: *ahead, down: *down }).collect();
        Stationing::of_file("A", start, length, &equations)
    }

    fn typed(stations: &Stationing, text: &str) -> Result<f64, String> {
        stations.distance(Typed::parse(text)?)
    }

    #[test]
    fn every_station_shown_leads_back_to_its_own_place_and_a_doubtful_one_is_refused() {
        let gap_and_overlap = on(0.0, 300.0, &[(100.0, 150.0, false), (200.0, 220.0, false)]);
        for (s, shown) in [(50.0, "0+050"), (100.0, "0+150"), (120.0, "0+170"), (180.0, "0+230 R2"), (210.0, "0+230 R3"), (300.0, "0+320")] {
            assert_eq!(gap_and_overlap.shown(s), shown);
            assert_eq!(typed(&gap_and_overlap, &gap_and_overlap.typed(s)), Ok(s));
            assert_eq!(typed(&gap_and_overlap, &shown.replace(' ', "")), Ok(s));
        }
        for (text, named) in [("120", ["0+100", "0+150"]), ("230", ["0+230 R2", "0+230 R3"]), ("330", ["0+000", "0+320"]), ("230R1", ["0+230 R2", "0+230 R3"])] {
            let why = typed(&gap_and_overlap, text).unwrap_err();
            assert!(named.iter().all(|station| why.contains(station)), "{text}: {why}");
        }
        assert_eq!(typed(&gap_and_overlap, "50r1"), Ok(50.0));
        let down = on(0.0, 200.0, &[(100.0, 500.0, true)]);
        assert_eq!((down.shown(150.0).as_str(), typed(&down, "0+450")), ("0+450", Ok(150.0)));
        let round: Vec<f64> = down.rounds(40.0).into_iter().map(|(s, _)| s).collect();
        assert_eq!(round, [0.0, 40.0, 80.0, 120.0, 160.0, 200.0]);
        let without = on(100.0, 50.0, &[]);
        assert!(typed(&without, "120R2").unwrap_err().contains(tr("geen stationssprongen", "no station equations")));
    }
}
