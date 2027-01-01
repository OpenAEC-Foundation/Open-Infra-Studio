use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Serialize, Serializer};

use crate::gis::crs::XY;
use crate::lang::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Datum {
    Known(u32),
    Named(&'static str),
}

const LONGEST_NAME: usize = 120;

enum Term {
    Offset(f64),
    Slope { at: XY, offset: f64, per_radian: XY },
    Grid(&'static str),
}

struct Published {
    from: u32,
    to: u32,
    accuracy: Option<f64>,
    area: [f64; 4],
    terms: Vec<(f64, Term)>,
}

#[derive(Default)]
struct Table {
    names: HashMap<u32, &'static str>,
    codes: HashMap<String, u32>,
    units: HashMap<u32, u32>,
    published: Vec<Published>,
}

fn table() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Table::default();
        for line in include_str!("../assets/crs/vertical.tsv").lines() {
            match line.split('\t').collect::<Vec<_>>().as_slice() {
                ["D", code, name, others, written] => {
                    let code = code.parse().unwrap_or(0);
                    table.names.insert(code, name);
                    table.codes.extend(written.split('|').filter(|w| !w.is_empty()).chain([*name]).map(|w| (key(w), code)));
                    table.units.extend(others.split_whitespace().filter_map(|o| Some((o.parse().ok()?, code))));
                }
                ["V", from, to, accuracy, area, terms] => {
                    let area = numbers(area);
                    let (Ok(from), Ok(to), Ok(area)) = (from.parse(), to.parse(), area.try_into()) else { continue };
                    let Some(terms) = terms.split(';').filter(|t| !t.is_empty()).map(term).collect() else { continue };
                    table.published.push(Published { from, to, accuracy: accuracy.parse().ok(), area, terms });
                }
                _ => {}
            }
        }
        table
    })
}

fn numbers(words: &str) -> Vec<f64> {
    words.split(' ').filter_map(|w| w.parse().ok()).collect()
}

fn term(words: &'static str) -> Option<(f64, Term)> {
    let (kind, rest) = words.split_once(' ')?;
    let sign = if kind.starts_with('-') { -1.0 } else { 1.0 };
    let term = match (&kind[1..], numbers(rest).as_slice()) {
        ("offset", [metres]) => Term::Offset(*metres),
        ("slope", [lat, lon, offset, along_lat, along_lon]) => {
            let (semi_major, eccentricity_squared) = (6_378_137.0, 0.006_694_380_022_900_8);
            let curve = 1.0 - eccentricity_squared * lat.to_radians().sin().powi(2);
            let arcsec = |v: &f64| (v / 3600.0).to_radians();
            let per_radian = [arcsec(along_lon) * semi_major / curve.sqrt(), arcsec(along_lat) * semi_major * (1.0 - eccentricity_squared) / curve.powf(1.5)];
            Term::Slope { at: [*lon, *lat], offset: *offset, per_radian }
        }
        ("grid", _) => Term::Grid(rest),
        _ => return None,
    };
    Some((sign, term))
}

fn key(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn spaced(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn epsg(code: &str) -> Option<u32> {
    let number = code.strip_prefix("EPSG:")?;
    (!number.is_empty() && number.len() <= 6 && number.bytes().all(|b| b.is_ascii_digit())).then(|| number.parse().ok()).flatten()
}

impl Datum {
    pub const NAP: Datum = Datum::Known(5709);

    pub fn known(code: u32) -> Datum {
        Datum::Known(table().units.get(&code).copied().unwrap_or(code))
    }

    pub fn named(name: &str) -> Option<Datum> {
        static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
        let name = spaced(name);
        if name.is_empty() || name.chars().any(char::is_control) {
            return None;
        }
        if let Some(code) = epsg(&name) {
            return Some(Datum::known(code));
        }
        let mut names = NAMES.lock().unwrap();
        let folded = name.to_lowercase();
        let kept = names.iter().find(|n| n.to_lowercase() == folded).copied().unwrap_or_else(|| Box::leak(name.into_boxed_str()));
        names.insert(kept);
        Some(Datum::Named(kept))
    }

    pub fn written(text: &str) -> Option<Datum> {
        if text.to_ascii_uppercase().starts_with("EPSG:") {
            return epsg(text).map(Datum::known);
        }
        let (name, whose) = text.strip_suffix(')')?.rsplit_once(" (")?;
        let whole = |part: &str| !part.trim().is_empty() && part.trim() == part;
        (whole(name) && whole(whose) && text.len() <= LONGEST_NAME && spaced(text) == text && Datum::coded(name).is_none()).then(|| Datum::named(text)).flatten()
    }

    pub(crate) fn resembles_code(text: &str) -> bool {
        if !text.is_ascii() || !text.ends_with(|c: char| c.is_ascii_digit()) { return false; }
        let name = key(text);
        table().codes.keys().any(|known| {
            known.len() == name.len() && known.ends_with(|c: char| c.is_ascii_digit())
                && known.bytes().zip(name.bytes()).filter(|(a, b)| a != b).count() == 1
        })
    }

    pub fn coded(text: &str) -> Option<Datum> {
        let mentioned = text.to_ascii_uppercase().split("EPSG:").nth(1).and_then(|t| t.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok());
        let named = || {
            let whole = key(text);
            let codes = &table().codes;
            codes.get(&whole).or_else(|| codes.get(whole.strip_suffix("height")?)).copied()
        };
        mentioned.map(Datum::known).or_else(|| named().map(Datum::Known))
    }

    pub(crate) fn recognized(text: &str) -> Option<Datum> {
        let datum = Datum::coded(text).filter(|datum| datum.code().is_some_and(|code| table().names.contains_key(&code)))?;
        let Some(at) = text.to_ascii_uppercase().find("EPSG:") else { return Some(datum) };
        let (before, mentioned) = text.split_at(at);
        let after = mentioned["EPSG:".len()..].trim_start_matches(|c: char| c.is_ascii_digit());
        let code = &mentioned[..mentioned.len() - after.len()];
        let rest = format!("{before} {after}");
        let registered = || crate::gis::crs::known(code).is_some_and(|system| key(&system.name) == key(&rest));
        (key(&rest).is_empty() || registered() || Datum::recognized(&rest) == Some(datum)).then_some(datum)
    }

    pub fn declared(text: &str) -> Option<Datum> {
        Datum::coded(text).or_else(|| Datum::named(text))
    }

    pub fn code(self) -> Option<u32> {
        match self {
            Datum::Known(code) => Some(code),
            Datum::Named(_) => None,
        }
    }

    pub fn said_in(self, words: &str) -> bool {
        match self {
            Datum::Known(_) => false,
            Datum::Named(name) => key(words).contains(&key(name.rsplit_once(" (").map_or(name, |(own, _)| own))),
        }
    }

    pub fn name(self) -> String {
        match self {
            Datum::Known(code) => table().names.get(&code).map_or_else(|| self.to_string(), |n| n.to_string()),
            Datum::Named(name) => name.to_owned(),
        }
    }
}

impl std::fmt::Display for Datum {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Datum::Known(code) => write!(f, "EPSG:{code}"),
            Datum::Named(name) => f.write_str(name),
        }
    }
}

impl Serialize for Datum {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Datum::Known(code) => s.serialize_u32(*code),
            Datum::Named(name) => s.serialize_str(name),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shift {
    pub metres: f64,
    pub accuracy: Option<f64>,
    pub better: Option<Refusal>,
}

const FAILED_RECENTLY: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub struct Asked(Option<Instant>);

impl Asked {
    pub fn now() -> Asked {
        Asked(Instant::now().checked_sub(FAILED_RECENTLY))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refusal {
    Unpublished,
    Elsewhere,
    Unplaced,
    Unfetched(String),
}

impl Refusal {
    pub fn says(&self) -> String {
        match self {
            Refusal::Unpublished => tr("er is geen omrekening gepubliceerd", "no conversion is published").into(),
            Refusal::Elsewhere => tr("de gepubliceerde omrekening geldt hier niet", "the published conversion does not hold here").into(),
            Refusal::Unplaced => tr("de tekening heeft geen projectlocatie, en de omrekening hangt van de plaats af", "the drawing has no project location, and the conversion depends on the place").into(),
            Refusal::Unfetched(why) => format!("{} ({why})", tr("het gepubliceerde correctiegrid was niet op te halen", "the published correction grid could not be fetched")),
        }
    }
}

fn holds(area: &[f64; 4], [lon, lat]: XY) -> bool {
    let [west, south, east, north] = *area;
    (south..=north).contains(&lat) && if west <= east { (west..=east).contains(&lon) } else { lon >= west || lon <= east }
}

impl Published {
    fn metres(&self, place: XY, asked: Asked) -> Result<f64, Refusal> {
        self.terms.iter().try_fold(0.0, |sum, (sign, term)| {
            let metres = match term {
                Term::Offset(metres) => *metres,
                Term::Slope { at, offset, per_radian } => {
                    offset + per_radian[1] * (place[1] - at[1]).to_radians() + per_radian[0] * (place[0] - at[0]).to_radians() * place[1].to_radians().cos()
                }
                Term::Grid(file) => crate::gis::crs::height_grid(file, asked.0).map_err(Refusal::Unfetched)?.height(place).ok_or(Refusal::Elsewhere)?,
            };
            Ok(sum + sign * metres)
        })
    }
}

pub fn conversions(from: Datum) -> BTreeSet<Datum> {
    let Datum::Known(code) = from else { return BTreeSet::new() };
    table().published.iter().filter_map(|p| if p.from == code { Some(p.to) } else { (p.to == code).then_some(p.from) }).map(Datum::Known).collect()
}

pub fn shift(from: Datum, to: Datum, place: Option<XY>, asked: Asked) -> Result<Shift, Refusal> {
    if from == to {
        return Ok(Shift { metres: 0.0, accuracy: Some(0.0), better: None });
    }
    let (Datum::Known(a), Datum::Known(b)) = (from, to) else { return Err(Refusal::Unpublished) };
    let mut refusal = Refusal::Unpublished;
    for p in table().published.iter().filter(|p| (p.from, p.to) == (a, b) || (p.from, p.to) == (b, a)) {
        let place = place.ok_or(Refusal::Unplaced)?;
        if !holds(&p.area, place) {
            refusal = refusal.max(Refusal::Elsewhere);
            continue;
        }
        match p.metres(place, asked) {
            Ok(metres) => {
                let better = matches!(refusal, Refusal::Unfetched(_)).then_some(refusal);
                return Ok(Shift { metres: if p.from == a { metres } else { -metres }, accuracy: p.accuracy, better });
            }
            Err(why) => refusal = refusal.max(why),
        }
    }
    Err(refusal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metres(from: u32, to: u32, place: XY) -> Shift {
        shift(Datum::Known(from), Datum::Known(to), Some(place), Asked::now()).unwrap()
    }

    #[test]
    fn a_level_is_converted_as_proj_converts_it() {
        const BLUFF_1955: &str = "nz_linz_blufht1955-nzvd2016.tif";
        crate::gis::crs::keep_grid(BLUFF_1955, &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/grids").join(BLUFF_1955));
        for (from, to, place, by_proj_9_8_1) in [
            (5760, 7839, [168.35, -46.41], -0.28455),
            (7839, 5760, [168.35, -46.41], 0.28455),
            (5760, 7839, [168.8, -46.3], -0.251),
            (5728, 5621, [7.4, 46.9], -0.213465),
            (5728, 5621, [8.5, 47.4], -0.286395),
        ] {
            let found = metres(from, to, place);
            assert!((found.metres - by_proj_9_8_1).abs() < 1e-5, "{from} → {to} at {place:?}: {found:?}");
        }
    }

    #[test]
    fn a_coarser_conversion_tells_which_better_one_failed() {
        let found = metres(5759, 5764, [175.3, -37.6]);
        assert!((found.metres + 0.1).abs() < 1e-9 && found.accuracy == Some(0.11), "{found:?}");
        assert!(matches!(found.better, Some(Refusal::Unfetched(_))), "{found:?}");
    }
}
